# Network

The network code on `main` is a polled IPv4 stack on one wired NIC selected by a PCI registry, plus a separate minimal TCP/TLS client inside the browser. The kernel stack itself has Ethernet, ARP, IPv4, ICMP, UDP, DNS and a DHCP client. It does not have a general TCP implementation or a socket API on `main`; that exists on the unmerged branch `origin/feat/net-tcp`. Intel e1000 and e1000e have only been run under QEMU; the Realtek r8169 driver has only host fake-register-bus tests.

## NIC selection and link layer

`kernel/src/net/nic.rs` holds the PCI ID table for three drivers: Intel e1000 (82540EM/82544GC/82545EM: `8086:100e`, `100c`, `100f`), Intel e1000e (82574L `10d3`, 82571/82572/82573/82583, ICH/PCH 82566/82567/82577/82578/82579, I217/I218/I219 IDs including `15b7`, `15b8`, `15bb`, `15bc`, `15df`) and Realtek r8169 (RTL8168/8111/810x/8125: `10ec:8168`, `8161`, `8169`, `8136`, `8125` and relatives). `net::init` binds the first class `02/00` match; a second supported NIC is ignored. All stacked protocols use the same `net::transmit_frame` / `net::receive_frame` dispatch.

The e1000/e1000e driver (`e1000.rs` + `e1000_ring.rs`) maps BAR0 uncached, enables memory space and bus mastering, resets with a bounded wait, reads the MAC from `RAL0`/`RAH0` (e1000e requires `RAH.AV` and falls back to EEPROM `EERD` words 0..2), sets up the receive filter and multicast table, and installs 32 receive and 8 transmit descriptors. e1000e keeps `RCTL.DTYP` at zero for legacy descriptors and waits up to 1.5 s for link. The r8169 driver (`r8169.rs` + `r8169_core.rs`) uses Realtek's register set (`ChipCmd` reset, `CFG_9346` unlock/lock, `TxDescStartAddr`/`RxDescAddr` rings, `TxConfig`/`RxConfig`, `TxPoll` NPQ doorbell, MAC from `MAC0..MAC5`) with 16-byte descriptors whose options word comes first. Each driver owns 32 receive and 8 transmit 2 KiB buffers in a fixed BSS arena. Receive drains on demand and clamps the length; transmit sends one frame per call and waits for completion with a 20 ms TSC deadline. `tests/net_drivers.rs` (18 cases) checks the ID table, MAC parsing, register setup and descriptor layouts on a fake register bus; `scripts/test-net.sh` (28 assertions) and `scripts/test-net-drivers.sh` prove DHCP and ping on QEMU `e1000` and `e1000e`. Realtek r8169 has no QEMU model in QEMU 7.2 and no real card has been tried; `docs/NETWORK.md` has the full support matrix and untested list.

The interrupt mask stays zero: there are no NIC interrupts, no MSI/MSI-X, no checksum offload, no scatter/gather, no multiple queues, no VLAN or jumbo frames and no link-state change handling. `net::poll` drains the ring. Polling means an unsolicited frame waits until the next poll; the UI and fetch paths poll while they wait.

Above the link layer:

| Layer | What exists |
| --- | --- |
| Ethernet | 14-byte header parse; frames padded to the 60-byte minimum; oversized/error frames dropped and counted |
| ARP | Request/reply for our address; cache of 8 entries, 60 s expiry, 250 ms retry inside a caller budget; only Ethernet/IPv4 ARP |
| IPv4 | Version, IHL, length, header checksum and fragment bits checked; checksum on transmit; no forwarding, no fragmentation or reassembly |
| ICMP | Echo reply for requests to our address; echo matching for the boot probe; unreachable errors parsed on the TCP branch |
| UDP | 8-byte RFC 768 header, checksum over the IPv4 pseudo header; zero checksum accepted as unchecked; computed zero sent as `0xFFFF` |

Boot does a bounded probe: it resolves the gateway over ARP (1.5 s budget) and sends three ICMP echo requests, then prints one line with replies, timeouts, minimum round-trip time and elapsed time. With no NIC it prints `none` and the reason, and sends nothing. The in-kernel parser suite runs at boot and prints `[net] self-test ... PASS`.

## Configuration, DHCP and DNS

`/etc/network.conf` holds `key=value` lines separated by whitespace or newlines, with `#` comments:

```text
address=10.0.2.15/24
gateway=10.0.2.2
dns=10.0.2.3
```

A file with `address=` and `gateway=` is a static configuration and skips DHCP. Without a usable file the interface starts unconfigured (`0.0.0.0/0`, source `default`). Boot starts the DHCP client in `kernel/src/net/dhcp.rs` in the background after the NIC is up, so login and the desktop do not wait for it. The client sends DISCOVER, reads OFFER, sends REQUEST and reads ACK with the broadcast flag and source address 0.0.0.0, retries with 1 s, 2 s and 4 s waits inside a 7 s budget, and takes the address, netmask/prefix, gateway and up to four DNS servers from option 6. At half the lease time it sends a unicast renewal REQUEST with `ciaddr` set and adopts the new ACK. If no offer arrives it adopts a 169.254/16 link-local address derived from the MAC and logs one `[dhcp] fallback` line. The gateway is the next hop for off-subnet traffic; there is no routing table. The shell commands are `ip` (address, netmask, gateway, DNS, lease time), `ip renew` (asks again) and `dns` (lists the servers); `dhcp` is an alias for `ip renew`. `scripts/test-dhcp.sh` proves the lease and a DNS lookup in QEMU within 30 s, and `cargo test -p angeldhcp --target x86_64-unknown-linux-gnu` runs the codec and state-machine host tests.

DNS lives in `kernel/src/net/dns.rs` and the `libs/angeldns` crate. A query goes over UDP port 53 to the active server, which is the first server from the DHCP lease, `dns=` in `/etc/network.conf`, or the value set with `dns set <ipv4>`. `dns` with no argument lists the servers and `dns <name>` resolves one name. The resolver caches only A records, in a 32-entry TTL cache. There is no IPv6, no AAAA use beyond parsing, no DNSSEC, no search domains and no `/etc/hosts`.

`docs/NETWORK.md` is the earlier M6a baseline and still says "no UDP, DHCP or DNS". Later slices added UDP, DNS and DHCP on `main`; the changelog and code are current. The architecture notes are in [Network architecture](../architecture/net.md).

## TCP and UDP sockets on the branch

`origin/feat/net-tcp` adds a transport slice to `kernel/src/net/`: `checksum.rs`, `udp.rs`, `tcp.rs`, `socket.rs` and `sockfd.rs`, with tests in `kernel/src/net/tests.rs` and `host-tests/tests/net.rs`, and scripts `scripts/test-net-host.sh` and `scripts/test-net.sh`. It is not merged into `main`.

What it does:

- UDP sockets: one bound socket per port, up to four queued datagrams of at most 512 bytes each; a full queue drops the oldest and counts it. No ICMP port-unreachable is generated for an unbound port; the datagram is counted and dropped. A connected socket also matches the peer address. A stored checksum of zero is accepted as unchecked; a bad non-zero checksum is dropped and counted.
- TCP state machine: eleven states from CLOSED and LISTEN through SYN-SENT, SYN-RECEIVED, ESTABLISHED, FIN-WAIT-1, FIN-WAIT-2, CLOSING, CLOSE-WAIT, LAST-ACK and TIME-WAIT. Sequence comparisons use the RFC 793 signed difference so wraparound works. The initial sequence number is a counter (`0x2000_0000` plus 65536 per connection), not random, because there is no entropy source. Passive open creates a child connection and keeps the listener listening.
- Transmission: at most 536-byte segments, a fixed 4096-byte advertised window, an 8192-byte receive buffer, at most four unacknowledged queued segments, retransmission starting at 500 ms and doubling to 8 s, and five retries before the connection closes after about 16 s. Out-of-order data is held in a four-segment window and drained when the gap fills. TIME-WAIT lasts 4 s, not two minutes.
- No SACK, window scaling, timestamps, urgent data, congestion control, Nagle, keepalive, PMTU discovery or RST rate limiting. The accept backlog is a queue of ids. There is no loopback interface (the boot test injects one real datagram into the receive path).
- The socket syscalls are planned, not wired: the socket table and blocking calls exist, but the descriptor table and `syscall.rs` dispatch are a later slice. User space cannot open a socket on this branch either.
- Host tests cover parsing, checksums, state transitions, the socket table, UDP/TCP round trips, refusal, ICMP unreachable and bounds. The in-kernel suite prints a socket loopback line at boot. The branch document states its kernel build and QEMU runs were not performed in the environment that produced the slice; the host tests passed there. Treat the in-kernel side as unrun in QEMU.

## Minimal TCP client for HTTPS fetching

On `main`, `kernel/src/browser/tcp.rs` is a small client built only for the browser's GET fetch. It handles a 20-byte header, a 64240-byte advertised window, SYN retry at 500 ms, an idle timeout of 1200 ms, in-order receive and FIN, and caps the response at 576 KiB. It is not a general TCP stack: one connection at a time, no options, no retransmission of data segments, no congestion control, no listening sockets. It only talks to one server per fetch through DNS. The browser's fetch budgets are 2000 ms for DNS, 1500 ms for ARP and 6000 ms for the fetch.

`kernel/src/browser/tls.rs` implements TLS 1.3 as a client with exactly `TLS_AES_128_GCM_SHA256`, X25519 key exchange and SHA-256/HKDF transcript handling. It requires `RDRAND` for randomness; if the CPU does not offer it, the client refuses rather than using a weak fallback. The trust model is a hard-coded leaf pin list (`PINS` in `tls.rs`), not a CA system: the only pinned host in this build is `example.com`. The certificate message is parsed and checked against the pin; there is no chain verification, no validity-date check, no revocation check and no hostname check beyond the pin. There is no session resumption or 0-RTT. A host without a pin gets `TLS: no pinned certificate for this host, so nothing is trusted`.

`kernel/src/browser/` fetches an HTML page over plain HTTP or HTTPS, strips tags to text, wraps lines and renders the result in its own window. It does not follow redirects, does not run JavaScript, and has no CSS or image support. The browser self-test runs at every boot and prints `[web ] self-test ...`; browsing itself only starts when the kernel is built with `--features browser-autostart`. Host tests are `tests/browser.rs` (54) and `tests/tls13.rs` (11) plus the shared vectors file. Package downloads on the package branch use the same TLS client and the same pin list, so an HTTPS mirror works only on `example.com` unless a pin is added.

## Limits and test status

- QEMU only. The e1000 and e1000e drivers and the network probes were observed only under QEMU with OVMF and QEMU's user-mode network; no physical NIC has been tried. The Realtek r8169 path has host fake-bus tests only (QEMU 7.2 has no rtl8168 model), and non-82574L e1000e IDs are untested on hardware. The `[net] self-test` probe and `scripts/test-net.sh` answer ICMP from QEMU's slirp stack.
- No IPv6, no routing table, no forwarding, no firewall, no sockets in user space on `main`, no AAAA caching.
- No TCP in `kernel/src/net` on `main`; full TCP/UDP sockets are on `feat/net-tcp`, not merged and not run in QEMU by its author. Only the browser's minimal TCP client and the TLS fetch are on `main`.
- HTTPS trusts only pinned leaf certificates, with a single host pinned. No CA chain, expiry or revocation. The browser does not follow redirects.
- No entropy pool for ISNs or TLS beyond `RDRAND`; the TCP branch's ISN is a counter.
