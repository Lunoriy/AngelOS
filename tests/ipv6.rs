//! Host-side tests for the IPv6 address builder, pseudo-header checksum,
//! neighbor table and ICMPv6/NDP codecs.
//!
//! The kernel is `no_std` and bare metal, so this test compiles the plain net
//! modules into a host binary:
//!
//!   rustc --edition 2021 --test tests/ipv6.rs -o build/ipv6_test
//!   ./build/ipv6_test
//!
//! No NIC or socket is used. The neighbor table clock is passed in.

extern crate alloc;

#[path = "../kernel/src/net/packet.rs"]
mod packet;
#[path = "../kernel/src/net/ethernet.rs"]
mod ethernet;
#[path = "../kernel/src/net/ipv6.rs"]
mod ipv6;
#[path = "../kernel/src/net/icmpv6.rs"]
mod icmpv6;
#[path = "../kernel/src/net/ndp.rs"]
mod ndp;
#[path = "../kernel/src/net/neighbor.rs"]
mod neighbor;

use ethernet::Mac;
use ipv6::{Address, Ipv6};

const OUR_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const PEER_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x57];

fn text(address: Ipv6) -> String {
    ipv6::format(address)
}

fn parse(text: &str) -> Ipv6 {
    ipv6::parse_text(text).expect("address parses")
}

// --- Address builder -------------------------------------------------------

#[test]
fn link_local_uses_the_eui_64_interface_id() {
    let link_local = ipv6::link_local(OUR_MAC);
    assert_eq!(text(link_local), "fe80::5054:ff:fe12:3456");
    assert_eq!(ipv6::parse_text("fe80::5054:ff:fe12:3456"), Some(link_local));
    assert!(ipv6::is_link_local(&link_local));
    assert!(!ipv6::is_unicast_global(&link_local));
}

#[test]
fn global_address_comes_from_the_prefix_and_mac() {
    let prefix = parse("fec0::");
    let global = ipv6::from_prefix_eui64(prefix, 64, OUR_MAC).expect("64-bit prefix");
    assert_eq!(text(global), "fec0::5054:ff:fe12:3456");
    assert!(ipv6::is_unicast_global(&global));

    // Bits after the prefix length are cleared before the interface ID goes in.
    let messy = parse("2001:db8:1:2:ffff::");
    let global = ipv6::from_prefix_eui64(messy, 64, OUR_MAC).expect("64-bit prefix");
    assert_eq!(text(global), "2001:db8:1:2:5054:ff:fe12:3456");

    assert_eq!(ipv6::from_prefix_eui64(prefix, 0, OUR_MAC), None);
    assert_eq!(ipv6::from_prefix_eui64(prefix, 96, OUR_MAC), None);
    assert_eq!(ipv6::from_prefix_eui64(parse("fe80::"), 64, OUR_MAC), None);
    assert_eq!(ipv6::from_prefix_eui64(parse("ff02::"), 64, OUR_MAC), None);
}

#[test]
fn solicited_node_multicast_and_ethernet_group_match_the_address() {
    let link_local = ipv6::link_local(OUR_MAC);
    let multicast = ipv6::solicited_node_multicast(&link_local);
    assert_eq!(text(multicast), "ff02::1:ff12:3456");
    assert_eq!(
        ipv6::multicast_ethernet(&multicast),
        [0x33, 0x33, 0xff, 0x12, 0x34, 0x56]
    );
}

#[test]
fn text_parser_and_formatter_handle_compression() {
    for original in [
        "::",
        "::1",
        "fe80::1",
        "2001:db8::",
        "2001:db8:0:1::abcd",
        "fec0::5054:ff:fe12:3456",
        "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    ] {
        let address = parse(original);
        assert_eq!(text(address), original, "round-trip for {original}");
        assert_eq!(ipv6::parse_text(&text(address)), Some(address));
    }
    assert_eq!(ipv6::parse_text("fe80:::1"), None);
    assert_eq!(ipv6::parse_text("2001:db8::1::2"), None);
    assert_eq!(ipv6::parse_text("2001:db8::12345"), None);
    assert_eq!(ipv6::parse_text("10.0.2.15"), None);
    assert_eq!(ipv6::parse_text(""), None);
}

#[test]
fn family_preference_requires_a_global_address() {
    let v4 = [10, 0, 2, 15];
    let v6 = parse("fec0::5054:ff:fe12:3456");
    assert_eq!(
        ipv6::prefer_v6(true, Some(v4), Some(v6)),
        Some(Address::V6(v6))
    );
    assert_eq!(
        ipv6::prefer_v6(false, Some(v4), Some(v6)),
        Some(Address::V4(v4))
    );
    assert_eq!(ipv6::prefer_v6(true, Some(v4), None), Some(Address::V4(v4)));
    assert_eq!(ipv6::prefer_v6(true, None, None), None);
}

// --- Pseudo-header checksum ------------------------------------------------

#[test]
fn pseudo_header_checksum_matches_a_known_udp_vector() {
    let source = parse("2001:db8::1");
    let destination = parse("2001:db8::2");
    let mut upper = [
        0x04, 0xd2, // source port 1234
        0x14, 0xe9, // destination port 5353
        0x00, 0x0d, // length 13
        0x00, 0x00, // checksum field
        b'A', b'N', b'G', b'E', b'L',
    ];
    let checksum = ipv6::upper_checksum(&source, &destination, ipv6::NEXT_HEADER_UDP, &upper);
    assert_eq!(checksum, 0xb610);
    assert_eq!(upper.len(), 13);
    assert_eq!(
        checksum,
        ipv6::checksum(
            &[
                source.as_slice(),
                destination.as_slice(),
                &[0, 0, 0, 13, 0, 0, 0, ipv6::NEXT_HEADER_UDP],
                &upper,
            ]
            .concat()
        )
    );
    upper[6..8].copy_from_slice(&checksum.to_be_bytes());
    assert!(ipv6::verify_upper_checksum(
        &source,
        &destination,
        ipv6::NEXT_HEADER_UDP,
        &upper
    ));

    // Any address, length or next-header change breaks the checksum.
    assert!(!ipv6::verify_upper_checksum(
        &parse("2001:db8::3"),
        &destination,
        ipv6::NEXT_HEADER_UDP,
        &upper
    ));
    assert!(!ipv6::verify_upper_checksum(
        &source,
        &destination,
        ipv6::NEXT_HEADER_TCP,
        &upper
    ));
    assert_ne!(
        ipv6::pseudo_header_sum(&source, &destination, ipv6::NEXT_HEADER_UDP, 13),
        ipv6::pseudo_header_sum(&source, &destination, ipv6::NEXT_HEADER_UDP, 0x0001_000d)
    );
}

#[test]
fn ipv6_udp_and_icmpv6_checksums_use_the_pseudo_header() {
    use packet::Packet;

    let source = parse("fe80::5054:ff:fe12:3456");
    let destination = parse("fe80::5054:ff:fe12:3457");
    let mut out = Packet::new();
    assert!(ipv6::write(
        &mut out,
        source,
        destination,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::HOP_LIMIT,
        icmpv6::HEADER_LEN + 5,
    ));
    assert!(icmpv6::write_echo_request(
        &mut out,
        source,
        destination,
        0x414e,
        3,
        b"ANGEL"
    ));
    let bytes = out.as_slice();
    let message = &bytes[ipv6::HEADER_LEN..ipv6::HEADER_LEN + icmpv6::HEADER_LEN + 5];
    let echo = icmpv6::parse_echo(source, destination, message).expect("echo parses");
    assert_eq!(echo.identifier, 0x414e);
    assert_eq!(echo.sequence, 3);
    let mut other = destination;
    other[15] ^= 1;
    assert!(icmpv6::parse_echo(source, other, message).is_err());

    let mut bad = message.to_vec();
    bad[10] ^= 0x01;
    assert!(icmpv6::parse_echo(source, destination, &bad).is_err());
}

// --- Neighbor table --------------------------------------------------------

#[test]
fn neighbor_entry_lives_until_the_timeout() {
    let mut cache = neighbor::Cache::new();
    let address = ipv6::link_local(OUR_MAC);
    cache.insert(address, OUR_MAC, 1_000);
    assert_eq!(cache.len(1_000), 1);
    assert_eq!(
        cache.lookup(address, 1_000 + neighbor::TIMEOUT_MS - 1),
        Some(OUR_MAC)
    );
    assert_eq!(cache.lookup(address, 1_000 + neighbor::TIMEOUT_MS), None);
    assert_eq!(cache.len(1_000 + neighbor::TIMEOUT_MS), 0);
    assert_eq!(cache.expire(1_000 + neighbor::TIMEOUT_MS), 1);
    assert_eq!(cache.expire(1_000 + neighbor::TIMEOUT_MS), 0);
}

#[test]
fn neighbor_insert_refreshes_and_remove_drops_one_entry() {
    let mut cache = neighbor::Cache::new();
    let first = ipv6::link_local(OUR_MAC);
    let second = ipv6::link_local(PEER_MAC);
    cache.insert(first, OUR_MAC, 0);
    cache.insert(second, PEER_MAC, 10);
    cache.insert(first, PEER_MAC, 20);
    assert_eq!(cache.lookup(first, 20), Some(PEER_MAC));
    assert_eq!(cache.lookup(first, 0 + neighbor::TIMEOUT_MS), Some(PEER_MAC));
    assert_eq!(cache.len(20), 2);
    cache.remove(first);
    assert_eq!(cache.lookup(first, 20), None);
    assert_eq!(cache.lookup(second, 20), Some(PEER_MAC));
    assert_eq!(cache.len(20), 1);
}

#[test]
fn neighbor_table_evicts_the_entry_that_expires_first() {
    let mut cache = neighbor::Cache::new();
    let peer = ipv6::link_local(PEER_MAC);
    for index in 0..neighbor::MAX_ENTRIES {
        let mut address = peer;
        address[15] = (index + 1) as u8;
        cache.insert(address, PEER_MAC, index as u64);
    }
    assert_eq!(cache.len(100), neighbor::MAX_ENTRIES);
    let mut oldest = peer;
    oldest[15] = 1;
    let mut newest = peer;
    newest[15] = (neighbor::MAX_ENTRIES + 1) as u8;
    cache.insert(newest, OUR_MAC, 100);
    assert_eq!(cache.len(100), neighbor::MAX_ENTRIES);
    assert_eq!(cache.lookup(oldest, 100), None);
    assert_eq!(cache.lookup(newest, 100), Some(OUR_MAC));
    let mut listed = false;
    for index in 0..neighbor::MAX_ENTRIES {
        if let Some((address, mac, remaining)) = cache.at(index, 100) {
            if address == newest {
                assert_eq!(mac, OUR_MAC);
                assert_eq!(remaining, neighbor::TIMEOUT_MS);
                listed = true;
            }
        }
    }
    assert!(listed, "newest neighbor is listed with its remaining lifetime");
}

#[test]
fn neighbor_expire_drops_only_old_entries() {
    let mut cache = neighbor::Cache::new();
    let first = ipv6::link_local(OUR_MAC);
    let second = ipv6::link_local(PEER_MAC);
    cache.insert(first, OUR_MAC, 0);
    cache.insert(second, PEER_MAC, 20_000);
    assert_eq!(cache.expire(neighbor::TIMEOUT_MS), 1);
    assert_eq!(cache.lookup(first, neighbor::TIMEOUT_MS), None);
    assert_eq!(cache.lookup(second, neighbor::TIMEOUT_MS), Some(PEER_MAC));
}

// --- NDP and ICMPv6 framing ------------------------------------------------

#[test]
fn neighbor_solicitation_and_advertisement_round_trip() {
    use packet::Packet;

    let our = ipv6::link_local(OUR_MAC);
    let peer = ipv6::link_local(PEER_MAC);
    let mut out = Packet::new();
    assert!(ndp::write_neighbor_solicitation(
        &mut out, OUR_MAC, our, peer, true
    ));
    let frame = &out.as_slice()[ethernet::HEADER_LEN..];
    let parsed = match ipv6::parse(frame) {
        Ok(parsed) => parsed,
        Err(_) => panic!("ipv6 header parses"),
    };
    assert_eq!(parsed.next_header, ipv6::NEXT_HEADER_ICMPV6);
    let ns = ndp::parse_ns(parsed.header.source, parsed.header.destination, parsed.upper)
        .expect("ns parses");
    assert_eq!(ns.target, peer);
    assert_eq!(ns.source_link_layer, Some(OUR_MAC));
    assert_eq!(
        ipv6::format(parsed.header.destination),
        "ff02::1:ff12:3457"
    );

    let mut out = Packet::new();
    assert!(ndp::write_neighbor_advertisement(
        &mut out, OUR_MAC, peer, our, peer, PEER_MAC, true, true
    ));
    let frame = &out.as_slice()[ethernet::HEADER_LEN..];
    let parsed = match ipv6::parse(frame) {
        Ok(parsed) => parsed,
        Err(_) => panic!("ipv6 header parses"),
    };
    let na = ndp::parse_na(parsed.header.source, parsed.header.destination, parsed.upper)
        .expect("na parses");
    assert_eq!(na.target, peer);
    assert_eq!(na.target_link_layer, Some(PEER_MAC));
    assert!(na.flags & ndp::NA_FLAG_SOLICITED != 0);
    assert!(na.flags & ndp::NA_FLAG_OVERRIDE != 0);
}

#[test]
fn parameter_problem_names_the_unknown_next_header() {
    let source = parse("fe80::5054:ff:fe12:3456");
    let destination = parse("fe80::5054:ff:fe12:3457");
    let mut out = packet::Packet::new();
    let mut packet = [0u8; 44];
    packet[0] = 0x60;
    packet[4..6].copy_from_slice(&4u16.to_be_bytes());
    packet[6] = 253;
    packet[7] = 64;
    packet[8..24].copy_from_slice(&source);
    packet[24..40].copy_from_slice(&destination);
    let failure = match ipv6::parse(&packet) {
        Err(failure) => failure,
        Ok(_) => panic!("unknown next header fails"),
    };
    match failure.kind {
        ipv6::ParseKind::UnknownNextHeader { value, pointer } => {
            assert_eq!(value, 253);
            assert_eq!(pointer, 6);
        }
        _ => panic!("wrong parse failure"),
    }
    let invoking_len = ipv6::HEADER_LEN + 4;
    let body_len = icmpv6::parameter_problem_len(invoking_len);
    assert!(body_len <= icmpv6::ERROR_INVOKING_MAX + icmpv6::HEADER_LEN);
    assert!(ipv6::write(
        &mut out,
        destination,
        source,
        ipv6::NEXT_HEADER_ICMPV6,
        ipv6::HOP_LIMIT,
        body_len,
    ));
    assert!(icmpv6::write_parameter_problem(
        &mut out,
        destination,
        source,
        icmpv6::PARAM_PROBLEM_UNRECOGNIZED_NEXT_HEADER,
        6,
        &packet[..invoking_len],
    ));
    let bytes = out.as_slice();
    let message = &bytes[ipv6::HEADER_LEN..ipv6::HEADER_LEN + body_len];
    assert_eq!(message[0], icmpv6::PARAMETER_PROBLEM);
    assert_eq!(message[1], icmpv6::PARAM_PROBLEM_UNRECOGNIZED_NEXT_HEADER);
    assert_eq!(u32::from_be_bytes([message[4], message[5], message[6], message[7]]), 6);
    assert!(icmpv6::checksum_ok(destination, source, message));
}
