# Network

The network stack is a polled IPv4 stack on one wired NIC selected by a PCI registry, plus a minimal TCP/TLS client on top of it. The kernel side has Ethernet, ARP, IPv4, ICMP, UDP, DNS, DHCP and TCP/UDP socket state in `kernel/src/net/` (`socket.rs`, `tcp.rs`, `udp.rs`). Intel e1000 and e1000e have been run under QEMU; the Realtek r8169 driver has only host fake-register-bus tests. The full status is in [Network](../NETWORK.md).

## NIC selection and link layer

`kernel/src/net/nic.rs` holds the PCI ID table for three drivers: Intel e1000, Intel e1000e and Realtek r8169. `net::init` binds the first class `02/00` match; a second supported NIC is ignored. All stacked protocols use the same `net::transmit_frame` / `net::receive_frame` dispatch.

The interrupt mask stays zero: there are no NIC interrupts, no MSI/MSI-X, no checksum offload, no scatter/gather, no multiple queues, no VLAN or jumbo frames and no link-state change handling. `net::poll` drains the ring.

| Layer | What exists |
| --- | --- |
| Ethernet | 14-byte header parse; frames padded to the 60-byte minimum; oversized/error frames dropped and counted |
| ARP | Request/reply for our address; cache of 8 entries, 60 s expiry, 250 ms retry inside a caller budget |
| IPv4 | Version, IHL, length, header checksum and fragment bits checked; no forwarding, no fragmentation or reassembly |
| ICMP | Echo reply for requests to our address; echo matching for the boot probe |
| UDP | 8-byte header, checksum over the IPv4 pseudo header; zero checksum accepted as unchecked |
| TCP | Socket state machine in `socket.rs`/`tcp.rs`; the browser and package manager use the client in `kernel/src/browser/` |

Boot does a bounded probe: it resolves the gateway over ARP (1.5 s budget) and sends three ICMP echo requests, then prints one line with replies, timeouts, minimum round-trip time and elapsed time. With no NIC it prints `none` and the reason.

## Configuration, DHCP and DNS

`/etc/network.conf` holds `key=value` lines for a static `address=`, `gateway=` and `dns=`. Without a usable file the interface starts unconfigured and the DHCP client in `kernel/src/net/dhcp.rs` runs in the background, sending DISCOVER, reading OFFER, sending REQUEST and reading ACK inside a 7 s budget, with renewal at half the lease time and a 169.254/16 link-local fallback. The shell commands are `ip`, `ip renew`, `ping`, `dns` and `dhcp` (an alias for `ip renew`).

DNS lives in `kernel/src/net/dns.rs` and the `libs/angeldns` crate. A query goes over UDP port 53 to the active server, which is the first server from the DHCP lease, `dns=` in `/etc/network.conf`, or the value set with `dns set <ipv4>`. The resolver caches A records in a 32-entry TTL cache. There is no IPv6, no DNSSEC, no search domains and no `/etc/hosts`.

## TCP, TLS and the browser

`kernel/src/browser/tcp.rs` is the TCP client used for HTTPS page and package fetches: one connection at a time, in-order receive, bounded retries and timeouts. `kernel/src/browser/tls.rs` implements TLS 1.3 with real certificate chain validation against the 19 compiled trust anchors in `kernel/src/browser/trust_store.rs`, host name checks, validity dates against the RTC, OCSP/CRL revocation checks and signature verification for RSA, ECDSA P-256/P-384 and Ed25519. The browser also supports HTTP, HTML/CSS layout, PNG/BMP images, a JavaScript subset, DOM events and `fetch` resources. It does not follow plain-HTTP fallbacks for public URLs; a host outside the trust store is refused.

Package downloads use the same TCP/TLS client and trust store. See [Packages](../PACKAGES.md).

## Limits and test status

- QEMU only. The e1000 and e1000e drivers and the network probes were observed only under QEMU with OVMF and QEMU's user-mode network; no physical NIC has been tried. The Realtek r8169 path has host fake-bus tests only.
- No IPv6, no routing table, no forwarding, no firewall, no AAAA caching and no native socket syscalls. `linux-run` has a partial Linux socket ABI.
- HTTPS trusts the compiled anchors and refuses unknown hosts. There is no Certificate Transparency, client certificate or 0-RTT support.
- No entropy pool beyond `RDRAND`; TCP initial sequence numbers on the kernel socket path are counters.
