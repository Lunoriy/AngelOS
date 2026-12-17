# AngelOS! — Network stack and NIC support

Status: polled Ethernet/ARP/IPv4/ICMP/UDP/DNS/DHCP stack in `kernel/src/net/`,
started from `kernel/src/main.rs` after the VFS so `/etc/network.conf` can be
read, over one physical NIC selected by a PCI NIC registry. TCP is the browser's
minimal client in `kernel/src/browser/`; the kernel stack also carries TCP
segments through `kernel/src/net/socket.rs`.

## Supported controllers

`kernel/src/net/nic.rs` holds the one ID table; `net::init` scans the PCI table
for class `02/00` and binds the owning driver. Every layer above the driver
(DHCP, DNS, ARP, ICMP ping, UDP, TCP) calls the same `net::transmit_frame` /
`net::receive_frame` interface, so the protocol code does not know which
controller is present.

| Driver | PCI IDs (vendor `8086` Intel, `10ec` Realtek) | Status | Evidence |
| --- | --- | --- | --- |
| Intel e1000 | `8086:100e` 82540EM, `8086:100c` 82544GC, `8086:100f` 82545EM | `works` in QEMU; real hardware untested | `scripts/test-net.sh`, `scripts/test-net-drivers.sh`; DHCP lease and 3/3 ping replies |
| Intel e1000e | 82571/82572/82573/82574/82583 (`105e`–`10da`, `108b`/`108c`/`109a`, `10d3`, `10f6`, `150c`), 80003ES2LAN, ICH/PCH 82566/82567/82577/82578/82579 (`1049`–`104d`, `10bd`–`10f5`, `1501`–`1503`), I217 (`153a`/`153b`), I218 (`1559`/`155a`, `15a0`–`15a3`), I219 (`156f`, `1570`, `15b7`–`15be`, `15d6`–`15e3`, `0d4c`–`0d55`, `15f4`–`15fc`, `0dc5`–`0dc8`, `1a1c`–`1a1f`, `550a`–`5511`, `57a0`–`57ba`) | 82574L (`8086:10d3`) `works` in QEMU; other IDs implemented from the Intel register definitions, untested on hardware | `scripts/test-net.sh` and `scripts/test-net-drivers.sh` with `-device e1000e`; DHCP lease and 3/3 ping replies |
| Realtek r8169 | `10ec:8168`/`8161` RTL8168/8111, `8169`/`8162`/`8167` RTL8169, `8136` RTL810xE, `8125`/`8126`/`8127` RTL812x, `2502`/`2600`/`3000`/`5000`/`0e10` | `untested` on hardware; no QEMU model | host tests in `tests/net_drivers.rs` with a fake register bus only; QEMU 7.2 has no RTL8168 model (`-device rtl8139` is a different register set and is not supported) |

The table has 120+ IDs and rejects duplicates, wrong class/subclass and unknown
IDs in the host test. Only one controller is used; a second supported NIC is
ignored, not reported.

### Intel e1000 and e1000e

The shared logic lives in `kernel/src/net/e1000_ring.rs`; `kernel/src/net/e1000.rs`
owns the fixed BSS descriptor/buffer arena and the state lock. Both generations
use the legacy 16-byte descriptor layout (32 receive + 8 transmit descriptors,
2 KiB buffers), `RAL0`/`RAH0` for the MAC, `RDBAL`/`RDLEN`/`RDH`/`RDT`,
`TDBAL`/`TDLEN`/`TDH`/`TDT`, `TIPG`, `TCTL`, `RCTL`, `MTA` and the 128 KiB BAR0
window.

e1000e differences implemented:

- `RAH.AV` (bit 31) must be set before `RAL0`/`RAH0` are trusted. Otherwise the
  driver reads EEPROM words 0..2 through `EERD` (bounded polling) and finally
  uses the fixed fallback address. Legacy e1000 keeps the older rule: a valid
  unicast address in `RAL0`/`RAH0` is accepted without the AV check.
- `RCTL.DTYP` stays zero (`RCTL = EN | BAM | SECRC`), so the e1000e uses legacy
  descriptors instead of its 32-byte extended or packet-split descriptors.
- Interrupts stay masked: `ICR` is read to clear a pending cause and `IMS` is
  written to zero. Receive is polled from `net::poll`.
- Reset waits for `CTRL.RST` to self-clear for up to 200 ms; link waits for
  `STATUS.LU` for up to 1.5 s (legacy e1000 keeps 500 ms). QEMU reports link at
  once, so the emulator boot time is unchanged.

### Realtek r8169

`kernel/src/net/r8169_core.rs` holds the register/descriptor logic and
`kernel/src/net/r8169.rs` the BSS arena and state lock. Bring-up follows the
r8169 register definitions in the Linux kernel:

- unlock `CFG_9346` (0x50 = 0xC0), mask/ack interrupts (`0x3c`/`0x3e`, or the
  RTL8125 aliases `0x38`/`0x3c`), reset through `ChipCmd` bit 4 (`0x37`) and
  poll until it clears;
- read the MAC from the six byte registers `MAC0..MAC5` (IDR0-5 at `0x00..0x05`),
  fall back to the two dword reads at `0x00`/`0x04`, then the shared fallback;
- program the TX ring base (`0x20`/`0x24`) and RX ring base (`0xe4`/`0xe8`),
  require 256-byte ring alignment, set `RxMaxSize` (0xda = 1536), `TxConfig`
  (0x40 = `0x03000700`), `RxConfig` (0x44 = accept unicast/broadcast/multicast,
  128-byte interrupt setting and unlimited DMA burst), disable coalescing
  (`0xe2 = 0`), lock `CFG_9346`, then enable `ChipCmd` TX/RX;
- 16-byte descriptors with `opts1`/`opts2` first and the buffer address at
  offset 8. `DescOwn` (bit 31) means the NIC owns the descriptor; TX sets
  `FirstFrag | LastFrag | length` (and `RingEnd` on the last slot), RX posts
  `DescOwn | buffer size` (and `RingEnd`), and received length has the 4-byte
  FCS removed. A doorbell write to `TxPoll` (0x38 = `NPQ`) starts TX (RTL8125
  uses `0x90` bit 0). Link is read from `PHYstatus` (0x6c) bit 1.
- Limits: no firmware upload, no PHY page/EPHY workarounds, no MSI or offloads,
  no jumbo frames. RTL8125 gets only the basic register compatibility path and
  is especially unverified; RTL8168/8111 is the target of the driver.

## What works

- **NIC discovery.** PCI class `02/00` functions are matched against
  `kernel/src/net/nic.rs`. The boot log prints vendor, ID, driver name, model,
  slot, BAR0 and ring sizes; with no supported NIC it prints `none` and the
  reason.
- **Bring-up.** BAR0 is mapped uncached with `paging::map_mmio`, the PCI command
  register is switched to memory space and bus mastering, the controller is
  reset with a bounded wait, the MAC is read, the receive filter is programmed,
  and descriptors are installed. `kernel/src/pci.rs` config writes stay limited
  to this command-register enable.
- **Transmit.** One frame per call, copied into the descriptor's buffer and
  completed with a bounded spin and TSC deadline (20 ms). A timeout is counted,
  not hidden.
- **Receive.** Descriptors are drained on demand. The device-supplied length is
  clamped to the posted buffer before copy; a descriptor without end-of-frame
  or with an error status is dropped and counted, then returned to the device.
- **Ethernet.** Parsing checks the 14-byte header before it hands out a payload.
  Building appends through a bounded packet type and pads to the 60-byte minimum.
- **ARP.** Requests for our address are answered, requests and replies update the
  cache, and resolution retries every 250 ms inside the caller's budget. The cache
  holds 8 entries, expires after 60 s and evicts the entry that expires first.
- **IPv4.** Version, IHL, total length, header checksum and the fragment bits are
  checked; the header checksum is computed on transmit. A frame for another
  address is counted and dropped — there is no forwarding.
- **ICMP.** Echo requests for our address are answered with a reply that keeps
  identifier, sequence and payload. `ping <ipv4>` in the kernel shell sends three
  echo requests; the boot probe also resolves the gateway and pings it when a
  static `/etc/network.conf` is present.
- **UDP, DNS and DHCP.** UDP checksum and pseudo header, the DNS client state
  machine with a 32-entry cache, and the background DHCP client with renewal and
  a 169.254 link-local fallback. `ip`, `ip renew`, `dns` and `dhcp` are the shell
  commands.
- **TCP.** `kernel/src/net/socket.rs` receives TCP segments from `net::poll`; the
  browser's TCP/TLS client goes through `net::transmit_frame` /
  `net::receive_frame`, so it uses whichever driver is bound.
- **Configuration.** `/etc/network.conf` in the persistent `AngelData` store:

  ```text
  address=10.0.2.15/24
  gateway=10.0.2.2
  ```

  Tokens are separated by newlines or spaces, `#` starts a comment. Without a
  usable file the interface starts unconfigured and the DHCP client asks for a
  lease.

## Decisions

- **NIC registry instead of one hard-coded driver.** Real hardware has Intel
  e1000e and Realtek r8169 controllers far more often than the QEMU 82540EM. A
  small ID table plus a dispatch layer keeps the protocol stack unchanged and
  keeps the legacy e1000 path untouched.
- **Polling, not interrupts.** Interrupt masks stay zero on all drivers. The
  boot path is single-threaded, there is no receive consumer thread yet, and an
  interrupt handler sharing a descriptor ring needs a lock-free hand-off that
  this tree does not have. `net::poll` drains the active ring.
- **Buffer ownership.** Each descriptor owns one 2 KiB buffer in a fixed BSS
  arena per driver; the kernel identity-maps its image, so the physical address
  handed to the device is the CPU address. The e1000 and r8169 arenas are
  separate (about 80 KiB each).
- **No shared DMA pool.** `dma::Buffer` has eight pages and is used by the
  storage paths; the NICs own their own arenas.
- **Tests behind a register bus.** `kernel/src/net/regs.rs` defines
  `RegisterBus`; `e1000_ring.rs` and `r8169_core.rs` hold the pure register and
  descriptor logic. `tests/net_drivers.rs` drives them with a fake register file
  and EEPROM model, so ring setup, ID selection, MAC parsing, reset timeout and
  descriptor layout are checked on the host without hardware.

## Packet flow

```text
TX:  Packet -> ethernet::write -> ipv4::write -> icmp/udp/tcp write
     -> net::transmit_frame -> e1000::transmit | r8169::transmit

RX:  e1000::receive | r8169::receive -> net::poll -> ethernet::parse
     -> ARP:  arp::parse -> learn -> reply to a request for our address
     -> IPv4: ipv4::parse -> ICMP: icmp::parse -> echo reply or ping match
                          -> UDP: dhcp / dns
                          -> TCP: socket::handle_segment
```

## Tests

Host unit tests (`tests/net_drivers.rs`, 18 cases):

```sh
rustc --edition 2021 --test tests/net_drivers.rs -o build/net_drivers_test
./build/net_drivers_test
```

They cover the PCI ID table and selection (including wrong class/subclass and
duplicate IDs), MAC parsing (RAL/RAH AV bit, EEPROM words, IDR0-5 bytes and
dwords, fallback), e1000/e1000e descriptor layout and status bits, reset
timeouts, ring programming registers, interrupted masking and `RCTL.DTYP`
clearing, r8169 TX/RX descriptor layout and FCS removal, r8169 init sequence
with EEPROM/MAC and 8125 aliases, and IPv4/ICMP checksums plus Ethernet frame
bounds. The fake bus is `tests/net_drivers.rs::FakeBus`; no real device is used.

QEMU boots without shell input (`scripts/test-net.sh`, 28 assertions):

1. `-netdev user` plus `-device e1000`: adapter `Intel 8086:100e (e1000)`,
   link, MAC, default config, parser self-test and the background DHCP lease.
2. `-netdev user` plus `-device e1000e`: adapter `Intel 8086:10d3 (e1000e)`,
   link, MAC, self-test and the same DHCP lease.
3. `-nic none`: missing adapter, unavailable stack, no DHCP start and no live
   probe.

QEMU proof with shell ping (`scripts/test-net-drivers.sh`): boots e1000 and
e1000e, logs in, waits for the DHCP lease, runs `ip` and `ping 10.0.2.2`, and
asserts `3/3 replies`. Example lines from the run:

```text
[ net ] adapter    Intel 8086:100e (e1000) at 00:02.0 | BAR0 0xc1040000 | rx 32 tx 8 descriptors
[dhcp] lease      10.0.2.15/24 gw 10.0.2.2 dns 10.0.2.3 | server 10.0.2.2 | lease 86400 s
[ping] 10.0.2.2 | mac 52:55:0a:00:02:02 | 3/3 replies | ...

[ net ] adapter    Intel 8086:10d3 (e1000e) at 00:02.0 | BAR0 0xc1060000 | rx 32 tx 8 descriptors
[dhcp] lease      10.0.2.15/24 gw 10.0.2.2 dns 10.0.2.3 | server 10.0.2.2 | lease 86400 s
[ping] 10.0.2.2 | mac 52:55:0a:00:02:02 | 3/3 replies | ...
```

`scripts/test-dhcp.sh` adds the shell `ip` and DNS lookup proof. The pings and
leases come from QEMU's user-mode network stack (slirp), not from real hardware
or a real DHCP server.

### Measured results

2026-12-17, QEMU 7.2.22 with OVMF, `-cpu max`, 2 vCPU, TCG, no KVM:

- `tests/net_drivers.rs`: 18 passed, 0 failed.
- `scripts/test-net.sh`: 28 assertions, 0 failed (e1000, e1000e, no NIC).
- `scripts/test-net-drivers.sh`: e1000 and e1000e both bound, adopted the
  `10.0.2.15/24 gw 10.0.2.2` lease and answered 3/3 pings in about 15 s each.
- The in-kernel parser suite (`net::self_test`, `[net] self-test`) passes with
  66 checks, 0 failures in each boot.

## Untested

- **Real hardware of any kind.** No physical Intel e1000, e1000e or Realtek NIC
  has been tried. Everything above was observed in QEMU/OVMF or on a host fake
  register bus.
- **e1000e beyond QEMU's 82574L.** ICH8/9/10, PCH, I217/I218 and I219 real PHY
  setup (PHY power gating, K1/UPLP workarounds, MDIC/MDIO access and the
  I219-specific MAC/PHY delays from the Linux e1000e driver) is not implemented
  beyond the shared register bring-up, `RAL0`/`RAH0`/EEPROM MAC lookup and
  link polling. Those IDs are accepted and initialized with the same sequence,
  but the link on a real I219 may not come up.
- **Realtek r8169.** No QEMU model exists in QEMU 7.2 and no real card was
  tried. PHY page registers, firmware upload, ASPM/clock-request handling and
  RTL8125 differences are not implemented. The basic transmit/receive path is
  covered only by the host fake-bus tests.
- Link loss and renegotiation; `STATUS.LU`/`PHYstatus` is sampled once during
  bring-up.
- Frames larger than 1514 bytes, VLAN-tagged frames and jumbo frames.
- Concurrent use from two CPUs: each driver is serialised by one lock and no test
  polls from two CPUs at the same time.
- Sustained traffic: no soak test, no counters under load.
- Reading `/etc/network.conf` from the store end to end in the driver proof:
  the parser is covered by the self-test, but the QEMU proof uses DHCP.
