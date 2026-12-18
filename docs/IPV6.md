# AngelOS! — IPv6

Status: IPv6 runs next to IPv4 in `kernel/src/net/` over the same e1000, without
adding a socket API or depending on the socket branch.

## Addresses

- **Link-local** `fe80::/64` from the NIC MAC in EUI-64 form. Duplicate address
  detection sends a Neighbor Solicitation from `::` to the solicited-node group
  and waits 1 s. A conflicting advertisement or solicitation marks the address
  duplicate and it is not used.
- **Global** unicast, one per interface: `ipv6=<addr>/<len>` in
  `/etc/network.conf`, or the prefix from a Router Advertisement with the
  autonomous flag (SLAAC, EUI-64 interface ID). The default router comes from
  `ipv6_gateway=<addr>` or from the RA source (fe80::2 on QEMU user networking).
- **Shell**: `ip` shows IPv4 and both IPv6 addresses with the ARP table; `ip6`
  shows addresses, neighbors and the default router.

## Neighbor discovery

NS, NA, RS and RA with source/target link-layer and prefix options, checked
against the ICMPv6 checksum and hop limit 255. The neighbor table holds 16
entries with a 30 s timeout and evicts the entry that expires first. The e1000
receive filter accepts multicast frames (`RCTL.MPE`); IPv6 groups are filtered in
software (all-nodes plus the solicited-node group of each of our addresses).

## ICMPv6

Echo request/reply, so `ping6 <address>` sends three echoes. An unknown next
header (including Fragment) is answered with Parameter Problem, type 4 code 1,
with the pointer to the next-header byte and the invoking packet capped to fit
the 1280-byte IPv6 minimum MTU.

## TCP and UDP

Both reuse the IPv4 state machines with a `Family::V4`/`Family::V6` tag and
separate v4/v6 entry points, so address families never mix. Checksums cover the
IPv6 pseudo header with its 32-bit upper-layer length; IPv6 UDP checksums are
mandatory (zero is refused) and TCP payload is capped at 1440 bytes. TCP sends a
Neighbor Solicitation when the next hop is not cached and the caller retries.

## DNS

`dns::lookup_host` asks for A and AAAA next to each other and caches both for
their TTL. `dns::resolve_host` prefers AAAA when the host has a global IPv6
address. AAAA queries use the configured resolver over UDP; DNS has no separate
IPv6 server setting yet.

## Tests and limits

- Host: `tests/ipv6.rs` (address builder, pseudo-header checksum, neighbor
  table, NDP/ICMPv6 framing) and `tests/dns.rs` (AAAA parse and cache); the
  in-kernel `net::self_test()` covers the same codecs on each boot.
- QEMU: `scripts/test-ipv6.sh` runs one boot with user-mode networking
  (`restrict=on`, 30 s cap): DAD passes, RA supplies `fec0::/64` and `fe80::2`,
  neighbor `fec0::2` resolves with NS/NA, and three pings to `fec0::2` get
  replies. No public internet is used.
- Limits: one interface, no fragment reassembly or path MTU discovery, no RA
  lifetime expiry, no multiple prefixes or RDNSS, no IPv6 DNS transport, and no
  NUD probes beyond the 30 s cache timeout. Tested under QEMU, not on hardware.
