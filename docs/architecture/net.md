# Network

This page was written against commit `e091c09`, when the tree had no network
stack. The network slice has landed since: `kernel/src/net/` brings up an Intel
e1000 and speaks Ethernet, ARP, IPv4, ICMP echo, UDP and DNS, documented in
[the network baseline](../NETWORK.md). Line numbers below still refer to
`e091c09`, and the sections on the PCI inventory and the Bluetooth transport are
unchanged.

## Status by layer

| Layer | State | Evidence |
| --- | --- | --- |
| Network device discovery | present | PCI enumeration in `kernel/src/pci.rs`; `kernel/src/net/nic.rs` maps e1000, e1000e and r8169 IDs to drivers |
| Device driver | present | polled Intel e1000/e1000e (`e1000.rs`, `e1000_ring.rs`) and Realtek r8169 (`r8169.rs`, `r8169_core.rs`), 32 receive and 8 transmit descriptors each; QEMU e1000/e1000e tested, r8169 fake-bus host tested only (`docs/NETWORK.md`) |
| Packet buffer, RX/TX ring | present | fixed buffers in each driver arena, copied into `kernel/src/net/packet.rs` |
| Link layer (Ethernet/ARP) | present | `kernel/src/net/ethernet.rs`, `kernel/src/net/arp.rs` |
| IP, ICMP, UDP, TCP | partial | IPv4, ICMP echo, UDP and the DNS client in `kernel/src/net/`; TCP is not written |
| Sockets and syscalls | missing | the syscall table has no socket or send/recv call |
| Bluetooth HCI transport | partial | H4 framing over COM2 to a host-side test controller (`kernel/src/bluetooth.rs:1`) |

## PCI inventory

`manager network` walks the PCI devices that the enumeration in
`kernel/src/pci.rs` already found and prints every function whose class byte is
`0x02`. The listing is informational.

The boundary line in `kernel/src/shell.rs:1998` still says there is no e1000
driver and no IP stack, and the help text above it (`kernel/src/shell.rs:1992`)
still says no network or USB driver is implemented. Both lines are older than
the drivers: `kernel/src/net/e1000.rs` binds the device and moves frames, and
`kernel/src/xhci.rs` drives the USB controller. `manager` looks at the PCI table
and not at either driver.

The listing itself is read-only: `kernel/src/pci.rs:298` reads the class byte
and writes nothing.

## Bluetooth transport

`kernel/src/bluetooth.rs` is the only code in the tree that moves frames off
the machine. It speaks H4 over the second 16550 UART. The test controller is
supplied by a host harness, because QEMU has no emulated radio
(`kernel/src/bluetooth.rs:3`).

| Item | Value | Where |
| --- | --- | --- |
| Port | COM2, `0x2F8` | `kernel/src/bluetooth.rs:10` |
| Line | 115200 8N1, FIFO on, DTR/RTS raised | `kernel/src/bluetooth.rs:62` |
| Command packet | type `0x01`, opcode little-endian, 1-byte parameter length | `kernel/src/bluetooth.rs:121` |
| Event packet | type `0x04`, event code, 1-byte length, parameters | `kernel/src/bluetooth.rs:139` |
| Command timeout | 1500 ms, measured with the TSC | `kernel/src/bluetooth.rs:162` |
| Byte timeout | 1000 ms per byte of an event | `kernel/src/bluetooth.rs:141` |

The command set is deliberately small and synchronous:

| Opcode | Command | Purpose |
| --- | --- | --- |
| `0x0C03` | HCI Reset | bring the controller to a known state |
| `0x1001` | Read Local Version | HCI version, revision, LMP version, manufacturer |
| `0x1009` | Read BD_ADDR | controller address |
| `0x1005` | Read Buffer Size | ACL and SCO packet sizes |
| `0x0C01` | Set Event Mask | select the events the controller may send |

Constants: `kernel/src/bluetooth.rs:12`. The bring-up is `init()` at
`kernel/src/bluetooth.rs:203`. It fails on the first malformed or timed-out
response and records the reason in `Report::error`
(`kernel/src/bluetooth.rs:24`).

`send_command` writes the four-byte header and then the parameters
(`kernel/src/bluetooth.rs:121`). `read_event` rejects any packet whose type byte
is not `0x04` and any event longer than 255 bytes
(`kernel/src/bluetooth.rs:139`). `command` skips Command Status events, matches
Command Complete by the returned opcode, and gives up after the deadline
(`kernel/src/bluetooth.rs:162`). Each transmitted command increments
`Report::commands`, each received event increments `Report::events`
(`kernel/src/bluetooth.rs:133`, `kernel/src/bluetooth.rs:157`).

The module comment is explicit about what this is not:

```
kernel/src/bluetooth.rs:4  This module does not claim over-the-air
kernel/src/bluetooth.rs:5  Bluetooth, pairing, L2CAP, SDP or GATT.
```

Shell access: `bluetooth [info|init|test]` (`kernel/src/shell.rs:316`,
`kernel/src/shell.rs:2071`). `manager` prints the transport state next to
`radio: no` (`kernel/src/shell.rs:1783`).

## Control flow

```
shell: bluetooth init
  -> bluetooth::init()                     kernel/src/bluetooth.rs:203
     -> uart_init()                        kernel/src/bluetooth.rs:62
     -> command(HCI_RESET)                 kernel/src/bluetooth.rs:162
        -> send_command()                  kernel/src/bluetooth.rs:121
        -> read_event() x n                kernel/src/bluetooth.rs:139
     -> command(HCI_READ_LOCAL_VERSION)    kernel/src/bluetooth.rs:224
     -> command(HCI_READ_BD_ADDR)          kernel/src/bluetooth.rs:238
     -> command(HCI_READ_BUFFER_SIZE)      kernel/src/bluetooth.rs:237
     -> command(HCI_SET_EVENT_MASK)        kernel/src/bluetooth.rs:251
```

There is no interrupt path: the transport polls the UART status register and
calls `interrupts::idle()` while it waits (`kernel/src/bluetooth.rs:106`). No
vector is allocated, so the transport cannot disturb the APIC routing.

## Invariants

- The transport runs in ring 0 from the kernel shell only. No syscall reaches
  it, so a user process cannot send HCI commands.
- A missing or silent controller cannot hang the kernel: every read has a TSC
  deadline and every write is bounded (`kernel/src/bluetooth.rs:95`,
  `kernel/src/bluetooth.rs:141`).
- `init()` resets `REPORT` before it touches the UART, so a second call cannot
  inherit counters from the first (`kernel/src/bluetooth.rs:204`).
- The link is synchronous: one command in flight, one expected Command
  Complete.

## Name resolution

`kernel/src/net/dns.rs` turns a name into an address over UDP port 53. The wire
format, the parser and the cache live in the `libs/angeldns` crate, so host tests
can feed them captured packets; the kernel side owns the socket, the deadline and
the retry. Neither half grows a second IP stack: the query leaves through
`net::udp_send`, which builds Ethernet, IPv4 and UDP on top of the existing ARP
cache and transmit path.

| Piece | Where | What it does |
| --- | --- | --- |
| Datagram framing | `kernel/src/net/udp.rs` | UDP header and checksum over the IPv4 pseudo header; the parser keeps the length field inside the received bytes |
| Query builder | `libs/angeldns/src/lib.rs` | one question, recursion desired, labels written out in full, never a pointer |
| Response parser | `libs/angeldns/src/lib.rs` | answer section, backwards pointers, A, AAAA and CNAME |
| Resolver | `kernel/src/net/dns.rs` | transaction, deadline, one retry, cache |
| Cache | `libs/angeldns/src/lib.rs` | 32 entries, expiry from the record TTL |

A caller uses `dns::resolve4(&str) -> Result<[u8; 4], DnsError>`, and
`dns::cache_status()` reports occupancy and counters. A shell command would go
into `kernel/src/shell.rs`: one entry in the command table, then `resolve4` and
either `net::ip_text(address)` or `DnsError::as_str()`.

| Error | Text | When |
| --- | --- | --- |
| `Timeout` | `timeout` | no answer inside the deadline |
| `ServerFailure` | `server failure` | rcode 2, 4 or 5 from the server |
| `NameNotFound` | `name not found` | rcode 3, the name does not exist |
| `Malformed` | `malformed answer` | the packet does not decode, or it carries no record for the question |
| `InvalidName` | `invalid name` | the name we were asked for cannot be encoded |
| `Unavailable` | `network unavailable` | no adapter, no server address, or no ARP answer for the server |

Limits and decisions:

- One query is in flight. The identification is mixed from a counter and the TSC,
  and a datagram with another identification, another port or another question is
  dropped without ending the wait.
- The wait is bounded: 400 ms per attempt, two attempts, then `timeout`. Nothing
  polls in the background, so a dead server costs the caller under a second.
- A pointer must point strictly backwards. That alone rules out a loop, and a
  counter caps the chain. A name that does not decode is an error, never an index
  out of bounds: every read is checked against the packet first.
- CNAME chains are followed up to eight hops, in any record order; a ninth is
  refused as malformed.
- The cache holds 32 names, expires each one from its record TTL and evicts the
  entry that expires first. A TTL of zero is not stored. Only A records are
  cached; AAAA is parsed and returned but not stored.
- A truncated answer (TC set) is refused. There is no TCP fallback and no search
  list; the caller passes a fully qualified name.
- The server address comes from `/etc/network.conf` (`dns=`), falling back to
  `10.0.2.3`. There is no DHCP client in this tree, so the file is the only
  source today.

Host tests live in `libs/angeldns/tests/resolver.rs` and run on the host:
`cargo test -p angeldns --target x86_64-unknown-linux-gnu`. They feed the parser
real packets: a good A answer, a CNAME chain, a name that follows two pointers, a
pointer that loops, a truncated packet, a wrong identification, SERVFAIL,
NXDOMAIN, TTL expiry and the 32-entry limit.

## Limits

- No TCP and no IPv6, and no socket interface: user space cannot reach the
  network. UDP exists for the DNS client only.
- One driver: Intel e1000. There is no Wi-Fi and no virtio-net, and any other
  network-class function is printed and then ignored.
- No DHCP client in this tree. The address and the DNS server come from
  `/etc/network.conf`; `feat/dhcp` has a client that is not merged.
- The Bluetooth path is a protocol test double. It needs a host harness on the
  other end of COM2 and it does no pairing, no L2CAP, no SDP and no GATT.
- COM2 is a fixed port. A machine without a second UART cannot run the test
  double, and the code has no fallback.
- There is no RX queue or worker thread: the shell blocks while a command
  waits for its 1500 ms deadline.
- No statistics beyond command and event counters, and no error recovery: after
  `fail()` the only way back is another `init()`.
- USB networking is out of reach. The xHCI driver carries one HID boot keyboard
  and no other class.

## See also

- [Documentation index](../README.md)
- [Storage](storage.md)
- [Interrupts](interrupts.md)
- [Driver and hardware status](../hardware/support-matrix.md)
- [Syscalls](syscalls.md)
- [Security](security.md)
- [Build](../guides/build.md)
- [Boot](../guides/boot.md)
- [Test](../guides/test.md)
