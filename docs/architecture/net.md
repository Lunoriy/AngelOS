# Network

Read from commit `e091c09`. Line numbers refer to that tree.

There is no network stack in AngelOS. There is no network driver, no packet
buffer, no address resolution, no transport protocol and no socket call. The
shell says so itself, and the code search agrees with it: `kernel/src` contains
no `e1000`, `virtio`, `eth`, `tcp`, `udp`, `arp` or socket code. The one
exception is a comment in `kernel/src/pci.rs:12` that names Ethernet as future
work.

The rest of this page describes the two things that do exist on the network
side - a read-only PCI inventory and a Bluetooth HCI transport - and then lists
the layers that are missing.

> The layers below are out of date for `kernel/src/net/`: that directory now has
> an e1000 driver, Ethernet, ARP, IPv4 and ICMP echo, and the boot path can
> obtain an address over DHCP. `kernel/src/net/` is the reference; the missing
> layers named further down still hold for everything it does not list (TCP,
> IPv6, sockets, a routing table).

## Obtaining an address

Nobody types an address. When the adapter is up and `/etc/network.conf` holds no
static configuration, the boot path runs one DHCP exchange. The packet codec and
the exchange state machine live in `libs/angeldhcp`, where host tests prove them;
`kernel/src/net/dhcp.rs` owns the device side.

One transaction id covers the whole exchange:

| Step | Message | Direction |
| --- | --- | --- |
| 1 | DISCOVER, option 53 = 1, option 55 asks for mask/router/DNS/lease | client broadcast, UDP 68 -> 67 |
| 2 | OFFER, option 53 = 2, with option 54, 51, 1, 3, 6 | server -> client |
| 3 | REQUEST, option 53 = 3, option 50 = offered address, option 54 from the OFFER | client broadcast |
| 4 | ACK, option 53 = 5 | server -> client |

The ACK's `yiaddr`, option 1 (subnet mask), option 3 (router) and option 6
domain name server go into the one configuration store in
`kernel/src/net/config.rs`, `source` becomes `dhcp`, and ARP, IPv4 and the boot
probe read them back through `net::configuration()`. A missing option 1 is
replaced by the class default mask of the offered address and the boot line says
`mask class default`, so the stack never runs with a zero mask.

Waiting is bounded. Each step waits 1000 ms; after the first timeout the client
spends one retry with the same transaction id and 2000 ms per step, then prints
one `[dhcp] address    none | <reason> | ...` line and boot continues. The worst
case on a network that is not there is six seconds.

Out of scope in this slice:

- no renewal, no release and no decline: the lease is used for the session and no
  timer is armed, so it expires without the stack noticing;
- no static fallback beyond `/etc/network.conf` and the documented QEMU default,
  and no DHCP when a static address is configured;
- no IPv6 and no DHCPv6, no relay agent, and only the first address of a
  multi-address option list is kept;
- no UDP socket layer: the DHCP client is the only UDP user and builds its own
  datagram. The UDP checksum is verified when the server sets one; a zero
  checksum means the sender did not compute it, which IPv4 allows.

## Status by layer

| Layer | State | Evidence |
| --- | --- | --- |
| Network device discovery | partial | PCI class `0x02` functions are listed, nothing is bound to them (`kernel/src/shell.rs:1743`, `kernel/src/shell.rs:1823`) |
| Device driver | missing | `[pm] boundary   no e1000/virtio driver, no RX/TX, no IP stack` (`kernel/src/shell.rs:1826`) |
| Packet buffer, RX/TX ring | missing | no code; `kernel/src/dma.rs` provides a fixed DMA pool that no network code uses |
| Link layer (Ethernet/ARP) | missing | no code |
| IP, ICMP, UDP, TCP | missing | no code |
| Sockets and syscalls | missing | the syscall table has no socket or send/recv call |
| Bluetooth HCI transport | partial | H4 framing over COM2 to a host-side test controller (`kernel/src/bluetooth.rs:1`) |

## PCI inventory

`manager network` walks the PCI devices that the enumeration in
`kernel/src/pci.rs` already found and prints every function whose class byte is
`0x02`. The listing is informational.

```
kernel/src/shell.rs:1823  fn manager_network() {
kernel/src/shell.rs:1825      manager_list(0x02, None, "network");
kernel/src/shell.rs:1826      kprintln!("[pm] boundary   no e1000/virtio driver, no RX/TX, no IP stack");
```

No BAR is programmed and no function is enabled (`kernel/src/pci.rs:298` reads
the class byte; enumeration is read-only), so the listing cannot be turned into
a working interface without a driver.

The `manager` help text states the same boundary for all buses:

```
kernel/src/shell.rs:1820  [pm] boundary   inventory only; network/USB/HDMI/DP drivers are not implemented
```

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

## Limits

- No IP stack, so no address, no route and no name resolution. A machine with
  this kernel has no way to reach another machine.
- No Ethernet or Wi-Fi driver. Network-class PCI functions are printed and
  then ignored.
- The Bluetooth path is a protocol test double. It needs a host harness on the
  other end of COM2 and it does no pairing, no L2CAP, no SDP and no GATT.
- COM2 is a fixed port. A machine without a second UART cannot run the test
  double, and the code has no fallback.
- There is no RX queue or worker thread: the shell blocks while a command
  waits for its 1500 ms deadline.
- No statistics beyond command and event counters, and no error recovery: after
  `fail()` the only way back is another `init()`.
- USB networking is out of reach as long as there is no USB host controller
  driver (`kernel/src/shell.rs:1832`).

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
