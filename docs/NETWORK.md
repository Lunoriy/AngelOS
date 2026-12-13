# AngelOS! — Network baseline (M6a)

Status: first slice, Ethernet/ARP/IPv4/ICMP echo over one Intel e1000.
Implemented in `kernel/src/net/`, started from `kernel/src/main.rs` after the VFS
so that `/etc/network.conf` can be read. There is no TCP, UDP, DHCP, IPv6, socket
API, routing table or firewall yet.

## What works

- **NIC discovery.** The PCIe ECAM table is scanned for vendor `8086` with device
  `100e`, `100f`, `100c`, `10d3` or `153a` in class `02/00`. QEMU's `e1000` is a
  `100e`; QEMU's default q35 NIC is an `e1000e` (`10d3`), and both were driven.
  The boot log prints the slot, BAR0 and ring sizes; with no NIC it prints `none`
  and the reason.
- **Bring-up.** BAR0 is mapped uncached with `paging::map_mmio`, the PCI command
  register is switched to memory space and bus mastering (the only configuration
  write in the tree), the controller is reset with a bounded wait, the MAC is read
  from `RAL0`/`RAH0`, the receive filter and multicast table are programmed, and
  32 receive plus 8 transmit descriptors are installed. Link state is read from
  `STATUS` (see the emulator note below: it reports link up before the host stack
  accepts frames).
- **Transmit.** One frame per call, copied into the descriptor's buffer, `EOP |
  IFCS | RS` set, tail pointer advanced, completion waited for with a bounded
  spin and a TSC deadline (20 ms). A timeout is counted, not hidden.
- **Receive.** Descriptors are drained on demand. The length written by the device
  is clamped to the posted buffer (2048 bytes) before it is used, a frame without
  `EOP` or with an error status is dropped and counted, and the descriptor is
  returned to the hardware only after the copy.
- **Ethernet.** Parsing checks the 14-byte header before it hands out a payload.
  Building appends through a bounded packet type and pads to the 60-byte minimum.
- **ARP.** Requests for our address are answered, requests and replies update the
  cache, and resolution retries every 250 ms inside the caller's budget. The cache
  holds 8 entries, expires after 60 s and evicts the entry that expires first.
- **IPv4.** Version, IHL, total length, header checksum and the fragment bits are
  checked; the header checksum is computed on transmit. A frame for another
  address is counted and dropped — there is no forwarding.
- **ICMP.** Echo requests for our address are answered with a reply that keeps
  identifier, sequence and payload. Echo replies with our identifier and the
  sequence currently being waited for are counted, so the probe can report a
  round-trip time.
- **Boot probe.** After bring-up the kernel resolves the gateway over ARP and
  sends three echo requests, then prints one line with the counts, the minimum
  round-trip time and the elapsed time. It is bounded, sends nothing when no NIC
  came up, and skips the pings when the gateway does not answer.
- **Configuration.** `/etc/network.conf` in the persistent `AngelData` store:

  ```text
  address=10.0.2.15/24
  gateway=10.0.2.2
  ```

  Tokens are separated by newlines or spaces, `#` starts a comment. Without a
  usable file the stack uses `10.0.2.15/24` with gateway `10.0.2.2`, the QEMU
  user-mode network default, and says `source default` in the boot log.

## Decisions

- **NIC: Intel e1000, not virtio-net.** The tree already maps PCI BARs at identity
  addresses and has no virtio or MSI-X code. e1000 is a plain MMIO register file
  with 16-byte descriptor rings; virtio-net would add a virtqueue, feature
  negotiation and a second handshake protocol before the first frame. The driver
  additions here are one file plus two PCI configuration helpers.
- **Polling, not interrupts.** The controller's interrupt mask stays zero. The
  boot path is single-threaded, there is no receive consumer thread yet, and an
  interrupt handler sharing the receive ring needs a lock-free hand-off that this
  slice does not have. `net::poll` drains the ring; the boot probe polls while it
  waits. Consequence: after boot, an unsolicited frame waits for the next `poll`
  call, and nothing calls it until a later slice adds a consumer.
- **Buffer ownership.** Each descriptor owns one 2 KiB buffer in a fixed BSS
  arena; the kernel identity-maps its image, so the physical address handed to the
  device is the CPU address. A descriptor belongs to the hardware until its status
  word is cleared, and to the CPU afterwards. Transmit is synchronous: the call
  returns only after the descriptor reported completion or the wait expired, so no
  buffer outlives a call. The receive path copies out of the ring into a `Packet`;
  this is deliberately not zero-copy.
- **No shared DMA pool.** `dma::Buffer` has eight pages and is used by the storage
  paths; a 32-entry receive ring would exhaust it. The NIC owns its own arena.
- **Configuration is read, never invented.** The address comes from the store or
  from the documented default; the boot log always says which one is active.

## Packet flow

```text
TX:  packet::Packet -> ethernet::write -> ipv4::write -> icmp::write_request
     -> e1000::transmit (descriptor, TDT, wait for DD)

RX:  e1000::receive (DD, length clamp, copy) -> net::poll -> ethernet::parse
     -> ARP:  arp::parse -> learn -> reply to a request for our address
     -> IPv4: ipv4::parse -> ICMP: icmp::parse -> echo reply or ping match
```

Boot probe:

```text
1. ARP cache lookup, otherwise one broadcast request every 250 ms
   until the reply or the 1.5 s budget expires
2. Ethernet + IPv4 + ICMP echo request (identifier 0x414e, payload "ANGEL")
3. poll until the matching echo reply or the 500 ms timeout
4. repeat three times, print replies, timeouts, minimum RTT and elapsed time
```

## What does not work

- No TCP, UDP, DHCP, DNS, IPv6 or socket interface; nothing in user space can
  reach the network yet.
- No routing or forwarding. The gateway is only an ARP peer, not a hop.
- No IP fragmentation or reassembly; a fragmented datagram is rejected.
- No checksum offload, no scatter/gather, no multiple transmit queues, no MSI or
  MSI-X, no INTx routing, no link-state change handling, no promiscuous mode.
- No interrupt-driven receive and no receive consumer after boot.
- One NIC is used. A second supported controller is ignored, not reported.
- Only the 28-byte Ethernet/IPv4 ARP form; no RARP, no gratuitous ARP.

## Tests

`scripts/test-net.sh` boots twice, with no shell input — the slice reports from
the boot log like the other subsystem self-tests:

1. `-netdev user` plus `-device e1000,netdev=net0,mac=52:54:00:12:34:56`:
   asserts the adapter, link, MAC, default configuration, the 66-check parser
   suite with 0 failures, and the three echo replies from the gateway.
2. `-nic none`: asserts the missing adapter, the unavailable stack and that no
   probe line appears.

The pings are answered by QEMU's user-mode network stack (slirp), so the replies
come from outside the guest. This is emulator evidence, not hardware.

The in-kernel suite (`net::self_test`, printed as `[net] self-test`) covers short
Ethernet/ARP/IPv4/ICMP input, wrong ARP hardware/protocol/length/operation fields,
IPv4 version/IHL/total-length/checksum/fragment errors, ICMP checksum and type
errors, a build/parse round trip for an echo reply, the packet canary, refused
appends at the capacity, an oversize copy, a 2048-byte descriptor length clamped
by the copy, the configuration parser and the ARP cache timeout and eviction.

### Measured results

2026-12-13, QEMU 7.2.22 with OVMF, `-cpu max`, 2 vCPU, TCG, no KVM:

- `scripts/test-net.sh`: 17 assertions, 0 failed, in two consecutive runs.
- `[net] self-test`: 66 checks, 0 failures.
- `net ping` to 10.0.2.2: 3 of 3 replies, 0 timeouts, minimum RTT 4 to 8 µs.
- ARP resolution: about 1.0 s and 5 requests. QEMU's e1000 reports link up as soon
  as `CTRL.SLU` is written but its network backend drops the first exchange for
  about a second; a single request with a 1 s budget never resolved, which is why
  the budget is 1.5 s with retries. This is an emulator property, not a driver
  behaviour that hardware should show.
- The existing end-to-end suite `scripts/test.sh` still passes: 193 assertions,
  0 failed, with the probe running on QEMU's default `e1000e` (`8086:10d3`).

## Untested

- Real hardware: no physical e1000 has been tried, only QEMU with OVMF.
- A second supported NIC in the same machine, and two controllers at once.
- Link loss and renegotiation; `STATUS` is sampled once during bring-up.
- Frames larger than 1514 bytes, VLAN-tagged frames and jumbo frames.
- Concurrent use from two CPUs: the driver is serialised by one lock and no test
  polls from two CPUs at the same time.
- Sustained traffic: no soak test, no counters under load.
- Reading `/etc/network.conf` from the store end to end: the test asserts the
  default path, and the parser is covered by the self-test, but nothing in the
  QEMU run creates the file. Writing it needs a shell or a seeded image.
