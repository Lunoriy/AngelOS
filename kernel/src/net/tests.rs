//! ANGEL NET TESTS — malformed input and buffer bounds.
//!
//! These run inside the kernel from `net test`; they touch no device. Every case
//! mutates a real, checksum-correct packet so the parser is exercised on the
//! field under test and not on a packet that fails earlier.

use super::arp::{self, Cache};
use super::config;
use super::ethernet::{self, Mac};
use super::icmp;
use super::ipv4;
use super::packet::Packet;
use super::udp;

const OUR_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const PEER_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x57];
const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const PEER_IP: [u8; 4] = [10, 0, 2, 2];

struct Report {
    checks: usize,
    failures: usize,
}

impl Report {
    fn check(&mut self, condition: bool, label: &str) {
        self.checks += 1;
        if !condition {
            self.failures += 1;
            crate::kprintln!("[ net ] FAIL       {}", label);
        }
    }
}

fn build_echo(identifier: u16, sequence: u16) -> Packet {
    let mut packet = Packet::new();
    let _ = ethernet::write(
        &mut packet,
        PEER_MAC,
        OUR_MAC,
        ethernet::ETHERTYPE_IPV4,
    );
    let _ = ipv4::write(
        &mut packet,
        OUR_IP,
        PEER_IP,
        ipv4::PROTOC_ICMP,
        64,
        1,
        icmp::HEADER_LEN + 5,
    );
    let _ = icmp::write_request(&mut packet, identifier, sequence, b"ANGEL");
    packet
}

fn resign(header: &mut [u8]) {
    header[10] = 0;
    header[11] = 0;
    let sum = ipv4::checksum(header);
    header[10..12].copy_from_slice(&sum.to_be_bytes());
}

pub fn run() -> (usize, usize) {
    let mut report = Report {
        checks: 0,
        failures: 0,
    };

    // --- Ethernet -----------------------------------------------------------
    report.check(
        ethernet::parse(&[]).is_err(),
        "ethernet: empty input rejected",
    );
    report.check(
        ethernet::parse(&[0u8; 13]).is_err(),
        "ethernet: 13-byte input rejected",
    );
    let mut header = [0u8; 14];
    header[0..6].copy_from_slice(&PEER_MAC);
    header[6..12].copy_from_slice(&OUR_MAC);
    header[12..14].copy_from_slice(&ethernet::ETHERTYPE_ARP.to_be_bytes());
    match ethernet::payload(&header) {
        Ok((parsed, payload)) => {
            report.check(
                parsed.destination == PEER_MAC && parsed.source == OUR_MAC,
                "ethernet: header fields decoded",
            );
            report.check(
                parsed.ethertype == ethernet::ETHERTYPE_ARP,
                "ethernet: ethertype decoded",
            );
            report.check(
                payload.is_empty(),
                "ethernet: header-only frame yields an empty payload",
            );
        }
        Err(_) => report.check(false, "ethernet: valid header rejected"),
    }
    report.check(
        !ethernet::is_unicast_for(&ethernet::BROADCAST, &OUR_MAC),
        "ethernet: broadcast is not our unicast address",
    );

    // --- ARP ----------------------------------------------------------------
    report.check(arp::parse(&[]).is_err(), "arp: empty input rejected");
    report.check(
        arp::parse(&[0u8; 27]).is_err(),
        "arp: 27-byte input rejected",
    );
    let mut request = Packet::new();
    let _ = arp::write_request(&mut request, OUR_MAC, OUR_IP, PEER_IP);
    let request = &request.as_slice()[ethernet::HEADER_LEN..];
    report.check(
        request.len() >= arp::LEN,
        "arp: request builder writes the 28-byte body",
    );
    match arp::parse(request) {
        Ok(message) => {
            report.check(
                message.operation == arp::OP_REQUEST,
                "arp: request operation decoded",
            );
            report.check(
                message.target_ip == PEER_IP && message.sender_ip == OUR_IP,
                "arp: addresses decoded",
            );
        }
        Err(_) => report.check(false, "arp: valid request rejected"),
    }
    let mut broken = [0u8; arp::LEN];
    broken.copy_from_slice(&request[..arp::LEN]);
    let mut wrong_htype = broken;
    wrong_htype[0..2].copy_from_slice(&2u16.to_be_bytes());
    report.check(
        arp::parse(&wrong_htype).is_err(),
        "arp: hardware type other than Ethernet rejected",
    );
    let mut wrong_ptype = broken;
    wrong_ptype[2..4].copy_from_slice(&0x86DDu16.to_be_bytes());
    report.check(
        arp::parse(&wrong_ptype).is_err(),
        "arp: non-IPv4 protocol type rejected",
    );
    let mut wrong_hlen = broken;
    wrong_hlen[4] = 8;
    report.check(
        arp::parse(&wrong_hlen).is_err(),
        "arp: hardware length other than 6 rejected",
    );
    let mut wrong_op = broken;
    wrong_op[6..8].copy_from_slice(&3u16.to_be_bytes());
    report.check(
        arp::parse(&wrong_op).is_err(),
        "arp: unsupported operation rejected",
    );

    // --- IPv4 ---------------------------------------------------------------
    report.check(ipv4::parse(&[]).is_err(), "ipv4: empty input rejected");
    report.check(
        ipv4::parse(&[0u8; 19]).is_err(),
        "ipv4: 19-byte input rejected",
    );
    let frame = build_echo(0x414E, 7);
    let ip_start = ethernet::HEADER_LEN;
    let ip = &frame.as_slice()[ip_start..];
    let mut bytes = [0u8; 48];
    bytes[..ip.len()].copy_from_slice(ip);
    match ipv4::parse(&bytes[..ip.len()]) {
        Ok((header, body)) => {
            report.check(
                header.total_length as usize == ip.len(),
                "ipv4: total length accepted",
            );
            report.check(
                body.len() == icmp::HEADER_LEN + 5,
                "ipv4: payload length matches the header",
            );
        }
        Err(_) => report.check(false, "ipv4: valid packet rejected"),
    }
    let mut wrong_version = bytes;
    wrong_version[0] = 0x65;
    report.check(
        ipv4::parse(&wrong_version[..ip.len()]).is_err(),
        "ipv4: version 6 rejected",
    );
    let mut short_ihl = bytes;
    short_ihl[0] = 0x44;
    report.check(
        ipv4::parse(&short_ihl[..ip.len()]).is_err(),
        "ipv4: IHL of 4 words rejected",
    );
    let mut long_ihl = bytes;
    long_ihl[0] = 0x6F;
    report.check(
        ipv4::parse(&long_ihl[..ip.len()]).is_err(),
        "ipv4: header longer than the frame rejected",
    );
    let mut short_total = bytes;
    short_total[2..4].copy_from_slice(&19u16.to_be_bytes());
    report.check(
        ipv4::parse(&short_total[..ip.len()]).is_err(),
        "ipv4: total length below the header rejected",
    );
    let mut long_total = bytes;
    long_total[2..4].copy_from_slice(&1500u16.to_be_bytes());
    report.check(
        ipv4::parse(&long_total[..ip.len()]).is_err(),
        "ipv4: total length beyond the frame rejected",
    );
    let mut bad_checksum = bytes;
    bad_checksum[10] ^= 0xFF;
    report.check(
        ipv4::parse(&bad_checksum[..ip.len()]).is_err(),
        "ipv4: corrupted header checksum rejected",
    );
    let mut fragment = bytes;
    fragment[6] = 0x20; // more fragments
    resign(&mut fragment[..ipv4::HEADER_MIN]);
    report.check(
        ipv4::parse(&fragment[..ip.len()]).is_err(),
        "ipv4: fragmented datagram rejected",
    );

    // --- ICMP ---------------------------------------------------------------
    report.check(icmp::parse(&[]).is_err(), "icmp: empty input rejected");
    report.check(
        icmp::parse(&[0u8; 7]).is_err(),
        "icmp: 7-byte input rejected",
    );
    let icmp_start = ip_start + ipv4::HEADER_MIN;
    let body = &frame.as_slice()[icmp_start..];
    let mut icmp_bytes = [0u8; 32];
    icmp_bytes[..body.len()].copy_from_slice(body);
    match icmp::parse(&icmp_bytes[..body.len()]) {
        Ok(echo) => {
            report.check(
                echo.kind == icmp::ECHO_REQUEST,
                "icmp: echo request decoded",
            );
            report.check(
                echo.identifier == 0x414E && echo.sequence == 7,
                "icmp: identifier and sequence decoded",
            );
            report.check(echo.payload_len == 5, "icmp: payload length decoded");
        }
        Err(_) => report.check(false, "icmp: valid request rejected"),
    }
    let mut bad_icmp = icmp_bytes;
    bad_icmp[4] ^= 0xFF;
    report.check(
        icmp::parse(&bad_icmp[..body.len()]).is_err(),
        "icmp: corrupted checksum rejected",
    );
    let mut other_type = icmp_bytes;
    other_type[0] = 3;
    other_type[2] = 0;
    other_type[3] = 0;
    let sum = ipv4::checksum(&other_type[..body.len()]);
    other_type[2..4].copy_from_slice(&sum.to_be_bytes());
    report.check(
        icmp::parse(&other_type[..body.len()]).is_err(),
        "icmp: destination-unreachable type rejected",
    );

    let mut reply = Packet::new();
    let built = icmp::write_reply(&mut reply, &icmp_bytes[..2 + 2 + 4 + 5]);
    report.check(built, "icmp: echo reply built");
    match icmp::parse(&reply.as_slice()[..reply.len()]) {
        Ok(echo) => {
            report.check(echo.kind == icmp::ECHO_REPLY, "icmp: reply type is 0");
            report.check(
                echo.identifier == 0x414E && echo.sequence == 7,
                "icmp: reply keeps identifier and sequence",
            );
            report.check(
                reply.as_slice()[icmp::HEADER_LEN..] == b"ANGEL"[..],
                "icmp: reply keeps the payload",
            );
        }
        Err(_) => report.check(false, "icmp: built reply does not parse"),
    }

    // --- Bounds -------------------------------------------------------------
    let mut packet = Packet::new();
    report.check(packet.canary_intact(), "bounds: canary starts intact");
    let full = [0xABu8; 1536];
    report.check(packet.push(&full), "bounds: 1536-byte append accepted");
    report.check(
        packet.len() == 1536 && packet.canary_intact(),
        "bounds: length and canary after a full frame",
    );
    report.check(
        !packet.push(&[0u8; 1]),
        "bounds: append past the capacity refused",
    );
    report.check(
        packet.len() == 1536 && packet.canary_intact(),
        "bounds: refused append changed nothing",
    );
    report.check(
        !packet.copy_from(&[0u8; 1537]),
        "bounds: oversize copy refused",
    );
    report.check(
        !packet.set_u16_be(1535, 1),
        "bounds: patch past the written prefix refused",
    );

    let mut built = Packet::new();
    let _ = ethernet::write(
        &mut built,
        PEER_MAC,
        OUR_MAC,
        ethernet::ETHERTYPE_IPV4,
    );
    report.check(
        built.len() == ethernet::HEADER_LEN,
        "bounds: ethernet header is 14 bytes",
    );
    report.check(
        !built.push(&[0u8; 2000]),
        "bounds: oversize ethernet payload refused",
    );
    report.check(
        built.len() == ethernet::HEADER_LEN && built.canary_intact(),
        "bounds: refused payload left the frame intact",
    );
    report.check(built.pad_to_min(), "bounds: padding to 60 bytes");
    report.check(built.len() == 60, "bounds: padded length is 60");

    report.check(
        !ipv4::write(&mut Packet::new(), OUR_IP, PEER_IP, 1, 64, 1, 2000),
        "bounds: ipv4 payload above the MTU refused",
    );

    let mut tight = Packet::new();
    let _ = tight.push(&[0u8; 1530]);
    report.check(
        !icmp::write_reply(&mut tight, &icmp_bytes[..body.len()]),
        "bounds: icmp reply refused when the packet is nearly full",
    );
    report.check(tight.canary_intact(), "bounds: icmp refusal kept the canary");

    // A descriptor may report any length; the receive path clamps it to the
    // posted buffer, and the copy itself refuses anything above the packet.
    let mut oversized = [0u8; 2048];
    let mut destination = Packet::new();
    report.check(
        !destination.copy_from(&oversized[..]),
        "bounds: oversize receive clamped and refused",
    );
    oversized[0] = 0;
    report.check(
        destination.copy_from(&oversized[..1514]),
        "bounds: a 1514-byte frame is accepted",
    );
    report.check(
        destination.canary_intact() && destination.len() == 1514,
        "bounds: receive copy stayed inside the buffer",
    );

    // --- Configuration ------------------------------------------------------
    report.check(
        ipv4::parse_text("10.0.2.15") == Some([10, 0, 2, 15]),
        "config: dotted-decimal address parsed",
    );
    report.check(
        ipv4::parse_text("10.0.2") .is_none(),
        "config: three octets rejected",
    );
    report.check(
        ipv4::parse_text("10.0.2.256").is_none(),
        "config: octet above 255 rejected",
    );
    report.check(
        ipv4::parse_text("10.0.2.15x").is_none(),
        "config: non-digit octet rejected",
    );
    match config::parse("address=10.0.2.20/24\ngateway=10.0.2.2\n") {
        Some(parsed) => report.check(
            parsed.address == [10, 0, 2, 20]
                && parsed.prefix == 24
                && parsed.gateway == [10, 0, 2, 2],
            "config: stored file parsed",
        ),
        None => report.check(false, "config: valid stored file rejected"),
    }
    report.check(
        config::parse("address=10.0.2.300/24\ngateway=10.0.2.2\n").is_none(),
        "config: invalid address rejected",
    );
    report.check(
        config::parse("# empty\n").is_none(),
        "config: empty file keeps the default",
    );

    // --- DHCP ---------------------------------------------------------------
    // The exchange itself is proven by the host tests in `libs/angeldhcp`. These
    // checks prove that the kernel links that crate and drives its two entry
    // points, so a regression in the wiring cannot hide behind green host tests.
    let mut discover = [0u8; angeldhcp::MIN_MESSAGE];
    match angeldhcp::write_discover(&mut discover, OUR_MAC, 0x3D2A_4F11, Some("angel")) {
        Ok(len) => {
            report.check(
                len == angeldhcp::MIN_MESSAGE,
                "dhcp: DISCOVER is the minimum 300 octets",
            );
            report.check(
                discover[240] == angeldhcp::OPTION_MESSAGE_TYPE && discover[242] == 1,
                "dhcp: DISCOVER carries message type 1",
            );
            report.check(
                discover[236..240] == angeldhcp::MAGIC_COOKIE,
                "dhcp: magic cookie sits at offset 236",
            );
        }
        Err(_) => report.check(false, "dhcp: DISCOVER refused a 300-byte buffer"),
    }
    report.check(
        angeldhcp::parse(&[0u8; 12]).is_err(),
        "dhcp: reply shorter than the header rejected",
    );
    let mut client = angeldhcp::Client::new(0x3D2A_4F11);
    let _ = client.begin();
    report.check(
        matches!(
            client.on_deadline(),
            angeldhcp::Step::Failed(angeldhcp::Error::Timeout)
        ),
        "dhcp: a deadline ends the exchange in timeout",
    );
    report.check(
        matches!(
            client.retry(),
            angeldhcp::Step::SendDiscover { retry: true, .. }
        ),
        "dhcp: the retry asks for a fresh DISCOVER",
    );

    // --- ARP cache ----------------------------------------------------------
    let mut cache = Cache::new();
    cache.insert(PEER_IP, PEER_MAC, 1_000);
    report.check(
        cache.lookup(PEER_IP, 1_000) == Some(PEER_MAC),
        "arp cache: fresh entry resolves",
    );
    report.check(
        cache.lookup(PEER_IP, 1_000 + arp::TIMEOUT_MS).is_none(),
        "arp cache: entry expires at the timeout",
    );
    cache.insert(PEER_IP, PEER_MAC, 0);
    report.check(
        cache.expire(arp::TIMEOUT_MS) == 1,
        "arp cache: expire removes one entry",
    );
    for index in 0..(arp::MAX_ENTRIES + 4) {
        cache.insert([10, 0, 2, index as u8], PEER_MAC, 0);
    }
    report.check(
        cache.len(0) == arp::MAX_ENTRIES,
        "arp cache: stays bounded under pressure",
    );

    // --- UDP ----------------------------------------------------------------
    let mut datagram = Packet::new();
    report.check(
        udp::write(&mut datagram, OUR_IP, PEER_IP, 53000, 53, b"ANGEL"),
        "udp: datagram built",
    );
    report.check(
        datagram.len() == udp::HEADER_LEN + 5,
        "udp: header and payload written",
    );
    match udp::parse(datagram.as_slice(), OUR_IP, PEER_IP) {
        Ok((parsed, body)) => {
            report.check(
                parsed.source_port == 53000 && parsed.destination_port == 53,
                "udp: ports decoded",
            );
            report.check(
                parsed.length as usize == udp::HEADER_LEN + 5 && parsed.payload_len == 5,
                "udp: lengths decoded",
            );
            report.check(body == &b"ANGEL"[..], "udp: payload decoded");
        }
        Err(_) => report.check(false, "udp: valid datagram rejected"),
    }
    report.check(
        udp::parse(&[], OUR_IP, PEER_IP).is_err(),
        "udp: empty input rejected",
    );
    let mut bytes = [0u8; 32];
    bytes[..datagram.len()].copy_from_slice(datagram.as_slice());
    let written = datagram.len();
    let mut short = bytes;
    short[4] = 0;
    short[5] = 4;
    report.check(
        udp::parse(&short[..written], OUR_IP, PEER_IP).is_err(),
        "udp: length below the header rejected",
    );
    let mut long = bytes;
    long[4] = 0;
    long[5] = 200;
    report.check(
        udp::parse(&long[..written], OUR_IP, PEER_IP).is_err(),
        "udp: length beyond the datagram rejected",
    );
    let mut corrupt = bytes;
    corrupt[10] ^= 0xFF;
    report.check(
        udp::parse(&corrupt[..written], OUR_IP, PEER_IP).is_err(),
        "udp: checksum mismatch rejected",
    );
    let mut unchecked = bytes;
    unchecked[6] = 0;
    unchecked[7] = 0;
    report.check(
        udp::parse(&unchecked[..written], OUR_IP, PEER_IP).is_ok(),
        "udp: absent checksum accepted",
    );
    report.check(
        udp::parse(&bytes[..written], [10, 0, 2, 99], PEER_IP).is_err(),
        "udp: checksum covers the addresses",
    );

    // --- DNS ----------------------------------------------------------------
    let mut query = [0u8; 64];
    match angeldns::build_query("angel.example", angeldns::TYPE_A, 0x1234, &mut query) {
        Ok(length) => {
            report.check(
                length == angeldns::HEADER_LEN + 19,
                "dns: query length for a two-label name",
            );
            report.check(
                angeldns::query_id(&query[..length]) == Some(0x1234),
                "dns: identification kept",
            );
            report.check(query[2] == angeldns::FLAG_RD, "dns: recursion desired set");
            report.check(
                angeldns::parse_answer(&query[..12], 0x1234, angeldns::TYPE_A).is_err(),
                "dns: a question is not an answer",
            );
        }
        Err(_) => report.check(false, "dns: query built"),
    }
    report.check(
        angeldns::parse_answer(&[], 1, angeldns::TYPE_A).is_err(),
        "dns: empty answer rejected",
    );
    report.check(
        angeldns::build_query("angel/example", angeldns::TYPE_A, 1, &mut query).is_err(),
        "dns: unusable name refused",
    );
    report.check(
        angeldns::DnsError::NameNotFound.as_str() == "name not found"
            && angeldns::DnsError::Timeout.as_str() == "timeout",
        "dns: error names are stable",
    );
    report.check(
        super::dns::cache_status().capacity == angeldns::MAX_CACHE_ENTRIES,
        "dns: cache is capped at 32 entries",
    );
    let mut query = angeldns::Query::new();
    let _ = query.start("angel.example", angeldns::TYPE_A, 0x1234, 0);
    report.check(
        query.tick(0) == angeldns::QueryTick::Send
            && angeldns::RETRY_TIMEOUTS_MS == [1_000, 3_000]
            && angeldns::ATTEMPTS == 3,
        "dns: state machine starts with the 1 s/3 s retry schedule",
    );
    report.check(
        config::parse("address=10.0.2.20/24\ngateway=10.0.2.2\ndns=10.0.2.9\n")
            .map(|parsed| parsed.dns == [10, 0, 2, 9])
            .unwrap_or(false),
        "dns: server address read from the network config",
    );

    (report.checks, report.failures)
}
