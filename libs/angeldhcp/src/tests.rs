//! Host tests for the DHCP codec and the exchange state machine.
//!
//! `cargo test -p angeldhcp --target x86_64-unknown-linux-gnu` runs these on the
//! build machine. They need no NIC, no clock and no allocator: the DISCOVER is
//! compared byte for byte with a sequence written from the message layout, the
//! replies are assembled here, and the exchange is driven one input at a time.

use super::*;

const OUR_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const TRANSACTION: u32 = 0x3D2A_4F11;
const OFFERED: Ipv4 = [10, 0, 2, 20];
const SERVER: Ipv4 = [10, 0, 2, 2];
const ROUTER: Ipv4 = [10, 0, 2, 2];
const DNS: Ipv4 = [10, 0, 2, 3];
const LEASE_SECONDS: u32 = 86_400;

/// A DISCOVER for [`OUR_MAC`], transaction [`TRANSACTION`] and host name
/// `angel`, written from RFC 2131 §2 and RFC 2132 §9: fixed part, cookie,
/// option 53, option 12, option 55, end marker, padding to 300 octets.
/// It is a record of the layout, not a recording of the builder.
const DISCOVER_HEX: &str = concat!(
    // op 1, htype 1, hlen 6, hops 0
    "010106003d2a4f110000800000000000",
    // zero addresses, then chaddr 52:54:00:12:34:56 and its 10 pad bytes
    "00000000000000000000000052540012",
    "34560000000000000000000000000000",
    // sname, 64 bytes
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    // file, 128 bytes
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    "00000000000000000000000000000000",
    // cookie 99.130.83.99
    "00000000000000000000000063825363",
    // 53/1/1 DISCOVER, 12/5 "angel", 55/4 mask router dns lease
    "3501010c05616e67656c370401030633",
    // end marker, then padding to the 300-octet minimum
    "ff000000000000000000000000000000",
    "00000000000000000000000000000000",
    "000000000000000000000000",
);

fn nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => panic!("DISCOVER_HEX contains a character that is not a hex digit"),
    }
}

fn hex_into(text: &str, out: &mut [u8]) -> usize {
    let text = text.as_bytes();
    assert!(text.len() % 2 == 0, "hex text has an odd number of digits");
    let count = text.len() / 2;
    assert!(count <= out.len(), "hex text does not fit the buffer");
    for index in 0..count {
        out[index] = nibble(text[index * 2]) * 16 + nibble(text[index * 2 + 1]);
    }
    count
}

/// One option in a server reply: code, length and up to 16 value bytes (four
/// DNS servers).
#[derive(Clone, Copy)]
struct ReplyOption {
    code: u8,
    length: u8,
    value: [u8; 16],
}

struct ReplySpec<'a> {
    kind: Kind,
    transaction: u32,
    your_address: Ipv4,
    server: Option<Ipv4>,
    lease_seconds: Option<u32>,
    mask: Option<Ipv4>,
    router: Option<Ipv4>,
    dns: &'a [Ipv4],
    reversed: bool,
}

impl<'a> ReplySpec<'a> {
    fn offer(dns: &'a [Ipv4]) -> Self {
        ReplySpec {
            kind: Kind::Offer,
            transaction: TRANSACTION,
            your_address: OFFERED,
            server: Some(SERVER),
            lease_seconds: Some(LEASE_SECONDS),
            mask: Some([255, 255, 255, 0]),
            router: Some(ROUTER),
            dns,
            reversed: false,
        }
    }

    fn ack() -> Self {
        ReplySpec {
            kind: Kind::Ack,
            transaction: TRANSACTION,
            your_address: OFFERED,
            server: Some(SERVER),
            lease_seconds: Some(LEASE_SECONDS),
            mask: Some([255, 255, 255, 0]),
            router: Some(ROUTER),
            dns: &[DNS],
            reversed: false,
        }
    }
}

fn build_reply(spec: ReplySpec<'_>) -> [u8; 500] {
    let mut bytes = [0u8; 500];
    bytes[0] = BOOTREPLY;
    bytes[1] = HTYPE_ETHERNET;
    bytes[2] = HLEN_ETHERNET;
    bytes[3] = 0;
    bytes[4..8].copy_from_slice(&spec.transaction.to_be_bytes());
    bytes[16..20].copy_from_slice(&spec.your_address);
    bytes[28..34].copy_from_slice(&OUR_MAC);
    bytes[236..240].copy_from_slice(&MAGIC_COOKIE);
    let mut options = [ReplyOption {
        code: 0,
        length: 0,
        value: [0; 16],
    }; 6];
    let mut count = 0usize;
    options[count] = ReplyOption {
        code: OPTION_MESSAGE_TYPE,
        length: 1,
        value: [spec.kind.code(), 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    };
    count += 1;
    if let Some(server) = spec.server {
        let mut value = [0u8; 16];
        value[..4].copy_from_slice(&server);
        options[count] = ReplyOption {
            code: OPTION_SERVER_IDENTIFIER,
            length: 4,
            value,
        };
        count += 1;
    }
    if let Some(lease) = spec.lease_seconds {
        let mut value = [0u8; 16];
        value[..4].copy_from_slice(&lease.to_be_bytes());
        options[count] = ReplyOption {
            code: OPTION_LEASE_TIME,
            length: 4,
            value,
        };
        count += 1;
    }
    if let Some(mask) = spec.mask {
        let mut value = [0u8; 16];
        value[..4].copy_from_slice(&mask);
        options[count] = ReplyOption {
            code: OPTION_SUBNET_MASK,
            length: 4,
            value,
        };
        count += 1;
    }
    if let Some(router) = spec.router {
        let mut value = [0u8; 16];
        value[..4].copy_from_slice(&router);
        options[count] = ReplyOption {
            code: OPTION_ROUTER,
            length: 4,
            value,
        };
        count += 1;
    }
    if !spec.dns.is_empty() {
        let mut value = [0u8; 16];
        let stored = spec.dns.len().min(MAX_DNS_SERVERS);
        for (slot, address) in spec.dns.iter().take(stored).enumerate() {
            value[slot * 4..slot * 4 + 4].copy_from_slice(address);
        }
        options[count] = ReplyOption {
            code: OPTION_DOMAIN_NAME_SERVER,
            length: (stored * 4) as u8,
            value,
        };
        count += 1;
    }
    if spec.reversed {
        options[..count].reverse();
    }
    let mut index = HEADER_LEN;
    for option in &options[..count] {
        bytes[index] = option.code;
        bytes[index + 1] = option.length;
        let length = option.length as usize;
        bytes[index + 2..index + 2 + length].copy_from_slice(&option.value[..length]);
        index += 2 + length;
    }
    bytes[index] = OPTION_END;
    bytes
}

fn offer(mask: Option<Ipv4>, reversed: bool) -> [u8; 500] {
    let mut spec = ReplySpec::offer(&[DNS]);
    spec.mask = mask;
    spec.reversed = reversed;
    build_reply(spec)
}

fn ack(mask: Option<Ipv4>) -> [u8; 500] {
    let mut spec = ReplySpec::ack();
    spec.mask = mask;
    build_reply(spec)
}

#[test]
fn discover_matches_the_written_bytes() {
    let mut expected = [0u8; 300];
    let expected_len = hex_into(DISCOVER_HEX, &mut expected);
    assert_eq!(expected_len, MIN_MESSAGE, "the written DISCOVER is 300 octets");

    let mut actual = [0u8; 400];
    let written = match write_discover(&mut actual, OUR_MAC, TRANSACTION, Some("angel")) {
        Ok(written) => written,
        Err(_) => panic!("write_discover refused a 400-byte buffer"),
    };
    assert_eq!(written, MIN_MESSAGE, "builder pads to the minimum message");
    assert_eq!(actual[0], BOOTREQUEST, "op is BOOTREQUEST");
    assert_eq!(actual[1], HTYPE_ETHERNET, "hardware type is Ethernet");
    assert_eq!(actual[2], HLEN_ETHERNET, "hardware length is 6");
    assert_eq!(actual[3], 0, "hops start at zero");
    assert_eq!(
        u32::from_be_bytes([actual[4], actual[5], actual[6], actual[7]]),
        TRANSACTION,
        "the transaction id is the one the caller passed"
    );
    assert_eq!(&actual[8..10], &[0, 0], "seconds start at zero");
    assert_eq!(
        u16::from_be_bytes([actual[10], actual[11]]),
        FLAG_BROADCAST,
        "the broadcast flag is set"
    );
    assert_eq!(&actual[12..28], &[0u8; 16], "ciaddr, yiaddr, siaddr and giaddr are zero");
    assert_eq!(&actual[28..34], &OUR_MAC, "chaddr carries the client MAC");
    assert_eq!(&actual[34..44], &[0u8; 10], "chaddr padding is zero");
    assert_eq!(&actual[44..108], &[0u8; 64], "sname is zero");
    assert_eq!(&actual[108..236], &[0u8; 128], "file is zero");
    assert_eq!(&actual[236..240], &MAGIC_COOKIE, "cookie at 236");
    assert_eq!(&actual[240..243], &[53, 1, 1], "message type is DISCOVER");
    assert_eq!(&actual[243..250], &[12, 5, b'a', b'n', b'g', b'e', b'l'], "host name option 12");
    assert_eq!(&actual[250..256], &[55, 4, 1, 3, 6, 51], "parameter list option 55");
    assert_eq!(actual[256], OPTION_END, "end marker follows the options");
    assert!(&actual[257..300].iter().all(|byte| *byte == OPTION_PAD), "padding to 300 octets");
    assert_eq!(&actual[..written], &expected[..], "DISCOVER bytes differ");
}

#[test]
fn request_names_the_offered_address_and_server() {
    let mut bytes = [0u8; 400];
    let written = match write_request(&mut bytes, OUR_MAC, TRANSACTION, OFFERED, SERVER, None) {
        Ok(written) => written,
        Err(_) => panic!("write_request refused a 400-byte buffer"),
    };
    assert_eq!(written, MIN_MESSAGE, "builder pads to the minimum message");
    assert_eq!(bytes[0], BOOTREQUEST);
    assert_eq!(
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        TRANSACTION
    );
    assert_eq!(
        u16::from_be_bytes([bytes[10], bytes[11]]),
        FLAG_BROADCAST,
        "the initial REQUEST also asks for a broadcast answer"
    );
    assert_eq!(&bytes[12..20], &[0u8; 8], "ciaddr and yiaddr are zero");
    assert_eq!(&bytes[240..243], &[53, 1, 3], "message type is REQUEST");
    assert_eq!(&bytes[243..249], &[50, 4, 10, 0, 2, 20], "option 50");
    assert_eq!(&bytes[249..255], &[54, 4, 10, 0, 2, 2], "option 54");
    assert_eq!(&bytes[255..261], &[55, 4, 1, 3, 6, 51], "option 55");
    assert_eq!(bytes[261], OPTION_END, "end marker follows the last option");
}

#[test]
fn renew_is_unicast_with_ciaddr_and_no_requested_address() {
    let mut bytes = [0u8; 400];
    let written = match write_renew(&mut bytes, OUR_MAC, TRANSACTION, OFFERED, None) {
        Ok(written) => written,
        Err(_) => panic!("write_renew refused a 400-byte buffer"),
    };
    assert_eq!(written, MIN_MESSAGE, "builder pads to the minimum message");
    assert_eq!(bytes[0], BOOTREQUEST);
    assert_eq!(
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        TRANSACTION
    );
    assert_eq!(
        u16::from_be_bytes([bytes[10], bytes[11]]),
        0,
        "the renewal clears the broadcast flag"
    );
    assert_eq!(&bytes[12..16], &OFFERED, "ciaddr holds the bound address");
    assert_eq!(&bytes[16..28], &[0u8; 12], "yiaddr, siaddr and giaddr are zero");
    assert_eq!(&bytes[28..34], &OUR_MAC);
    assert_eq!(&bytes[240..243], &[53, 1, 3], "message type is REQUEST");
    assert_eq!(&bytes[243..249], &[55, 4, 1, 3, 6, 51], "option 55");
    assert_eq!(bytes[249], OPTION_END, "end marker follows the options");
    assert_eq!(bytes[250..].iter().filter(|byte| **byte != 0).count(), 0, "padding is zero");
}

#[test]
fn server_reply_reads_the_fields_it_needs() {
    let bytes = offer(Some([255, 255, 255, 0]), false);
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("a well-formed OFFER was refused"),
    };
    assert_eq!(reply.kind, Kind::Offer);
    assert_eq!(reply.transaction, TRANSACTION);
    assert_eq!(reply.your_address, OFFERED);
    assert_eq!(reply.server, Some(SERVER));
    assert_eq!(reply.lease_seconds, LEASE_SECONDS);
    assert_eq!(reply.subnet_mask, Some([255, 255, 255, 0]));
    assert_eq!(reply.router, Some(ROUTER));
    assert_eq!(reply.dns_count, 1);
    assert_eq!(reply.dns_servers[0], DNS);
    assert_eq!(reply.dns_first(), Some(DNS));
    let lease = reply.lease().expect("the OFFER yields a lease");
    assert_eq!(lease.address, OFFERED);
    assert_eq!(lease.mask, [255, 255, 255, 0]);
    assert_eq!(lease.prefix, 24);
    assert_eq!(lease.gateway, Some(ROUTER));
    assert_eq!(lease.server, SERVER);
    assert_eq!(lease.lease_seconds, LEASE_SECONDS);
    assert_eq!(lease.dns_first(), Some(DNS));
    assert_eq!(lease.dns_count, 1);
}

#[test]
fn all_dns_servers_from_option_6_are_kept_up_to_the_cap() {
    let dns = [
        DNS,
        [10, 0, 2, 4],
        [1, 1, 1, 1],
        [8, 8, 8, 8],
        [9, 9, 9, 9],
    ];
    let bytes = build_reply(ReplySpec::offer(&dns));
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("an OFFER with five DNS servers was refused"),
    };
    assert_eq!(reply.dns_count, MAX_DNS_SERVERS as u8, "the list is capped at four");
    assert_eq!(&reply.dns_servers, &[DNS, [10, 0, 2, 4], [1, 1, 1, 1], [8, 8, 8, 8]]);
    let lease = reply.lease().expect("the OFFER yields a lease");
    assert_eq!(lease.dns_count, MAX_DNS_SERVERS as u8);
    assert_eq!(lease.dns_first(), Some(DNS));

    let two = build_reply(ReplySpec::offer(&[DNS, [10, 0, 2, 4]]));
    let reply = parse(&two[..]).expect("an OFFER with two DNS servers parses");
    assert_eq!(reply.dns_count, 2);
    assert_eq!(reply.dns_servers[0], DNS);
    assert_eq!(reply.dns_servers[1], [10, 0, 2, 4]);
}

#[test]
fn an_offer_without_dns_option_has_no_dns_server() {
    let bytes = build_reply(ReplySpec::offer(&[]));
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("an OFFER without option 6 was refused"),
    };
    assert_eq!(reply.dns_count, 0, "no DNS server is claimed");
    assert_eq!(reply.dns_first(), None);
    assert_eq!(reply.server, Some(SERVER));
    assert_eq!(reply.router, Some(ROUTER));
    let lease = reply.lease().expect("the OFFER still yields a lease");
    assert_eq!(lease.dns_count, 0);
    assert_eq!(lease.dns_first(), None);
    assert_eq!(lease.gateway, Some(ROUTER));
}

#[test]
fn options_in_a_different_order_are_read_the_same() {
    let forward = offer(Some([255, 255, 255, 0]), false);
    let reversed = offer(Some([255, 255, 255, 0]), true);
    let first = match parse(&forward[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("a well-formed OFFER was refused"),
    };
    let second = match parse(&reversed[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("an OFFER with reversed options was refused"),
    };
    assert_eq!(first, second, "option order changed the reply");
    assert_eq!(second.subnet_mask, Some([255, 255, 255, 0]));
    assert_eq!(second.dns_first(), Some(DNS));
    assert_eq!(second.lease_seconds, LEASE_SECONDS);
}

#[test]
fn missing_subnet_mask_falls_back_to_the_class_default() {
    let bytes = offer(None, false);
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("an OFFER without option 1 was refused"),
    };
    assert_eq!(reply.subnet_mask, None, "option 1 is absent");
    let lease = match reply.lease() {
        Ok(lease) => lease,
        Err(_) => panic!("an OFFER without option 1 produced no lease"),
    };
    assert_eq!(lease.mask, [255, 0, 0, 0], "class A default mask for 10/8");
    assert_eq!(lease.mask_source, MaskSource::ClassDefault, "fallback reported");
    assert_eq!(lease.prefix, 8, "prefix from the fallback mask");
    assert_eq!(
        class_default_mask([255, 255, 255, 0]),
        [255, 255, 255, 0],
        "a class D address takes the class C mask"
    );
    assert_eq!(class_default_mask([10, 0, 2, 20]), [255, 0, 0, 0], "class A");
    assert_eq!(class_default_mask([172, 16, 0, 1]), [255, 255, 0, 0], "class B");
    assert_eq!(prefix_of([255, 255, 255, 0]), 24, "prefix of a class C mask");
    assert_eq!(prefix_of([255, 255, 0, 0]), 16, "prefix of a class B mask");
}

#[test]
fn a_supplied_mask_is_reported_as_such() {
    let bytes = offer(Some([255, 255, 255, 128]), false);
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("an OFFER was refused"),
    };
    let lease = match reply.lease() {
        Ok(lease) => lease,
        Err(_) => panic!("a well-formed OFFER produced no lease"),
    };
    assert_eq!(lease.mask_source, MaskSource::Option);
    assert_eq!(lease.mask, [255, 255, 255, 128]);
    assert_eq!(lease.prefix, 25);
    assert_eq!(lease.gateway, Some(ROUTER));
    assert_eq!(lease.dns_first(), Some(DNS));
    assert_eq!(lease.server, SERVER);
}

#[test]
fn a_short_lease_renews_at_half_its_time() {
    let mut spec = ReplySpec::offer(&[DNS]);
    spec.lease_seconds = Some(4);
    let bytes = build_reply(spec);
    let reply = parse(&bytes[..]).expect("the short-lease OFFER parses");
    assert_eq!(reply.lease_seconds, 4);
    let lease = reply.lease().expect("the short-lease OFFER yields a lease");
    assert_eq!(lease.lease_seconds, 4);
    assert_eq!(lease.renew_after_ms(), Some(2_000), "T1 is half the lease time");

    let mut one = lease;
    one.lease_seconds = 1;
    assert_eq!(one.renew_after_ms(), Some(500));
    let mut infinite = lease;
    infinite.lease_seconds = u32::MAX;
    assert_eq!(infinite.renew_after_ms(), None, "an infinite lease never renews");
    let mut zero = lease;
    zero.lease_seconds = 0;
    assert_eq!(zero.renew_after_ms(), None, "a zero lease has no renewal time");
    let mut normal = lease;
    normal.lease_seconds = 86_400;
    assert_eq!(normal.renew_after_ms(), Some(43_200_000));
}

#[test]
fn a_truncated_packet_is_refused() {
    let bytes = offer(Some([255, 255, 255, 0]), false);
    assert_eq!(parse(&[]), Err(Error::Truncated));
    assert_eq!(parse(&bytes[..1]), Err(Error::Truncated));
    assert_eq!(parse(&bytes[..12]), Err(Error::Truncated));
    assert_eq!(parse(&bytes[..236]), Err(Error::Truncated));
    assert_eq!(parse(&bytes[..239]), Err(Error::Truncated), "cookie cut short");
    assert_eq!(parse(&bytes[..240]), Err(Error::NoMessageType), "header only has no options");
    assert_eq!(parse(&bytes[..242]), Err(Error::OptionOverrun), "type option without its value");

    let mut broken = [0u8; 280];
    broken[0] = BOOTREPLY;
    broken[4..8].copy_from_slice(&TRANSACTION.to_be_bytes());
    broken[16..20].copy_from_slice(&OFFERED);
    broken[236..240].copy_from_slice(&MAGIC_COOKIE);
    broken[240] = OPTION_SUBNET_MASK;
    broken[241] = 40; // 40 value bytes claimed, 38 left in the packet
    assert_eq!(parse(&broken[..]), Err(Error::OptionOverrun));
    // A packet that ends right after an option code has no length byte at all.
    broken[240] = OPTION_SUBNET_MASK;
    broken[241] = 0;
    assert_eq!(parse(&broken[..241]), Err(Error::OptionOverrun));
    // A reply whose message is not a server reply, and a wrong cookie.
    broken[0] = BOOTREQUEST;
    assert_eq!(parse(&broken[..243]), Err(Error::NotAReply));
    broken[0] = BOOTREPLY;
    broken[236] = 0;
    assert_eq!(parse(&broken[..243]), Err(Error::BadCookie));
}

#[test]
fn the_exchange_reaches_the_ack_in_four_messages() {
    let mut client = Client::new(TRANSACTION);
    assert_eq!(client.phase(), Phase::Discover);
    assert_eq!(
        client.begin(),
        Step::SendDiscover {
            transaction: TRANSACTION,
            retry: false
        },
        "step 1 is sending the DISCOVER"
    );
    assert_eq!(client.sent(), 1);
    assert_eq!(client.attempt(), 0);
    assert_eq!(client.timeout_ms(), 1_000);

    let offer_bytes = offer(Some([255, 255, 255, 0]), true);
    assert_eq!(
        client.on_packet(&offer_bytes[..]),
        Step::SendRequest {
            transaction: TRANSACTION,
            requested: OFFERED,
            server: SERVER,
            retry: false
        },
        "step 2 is reading the OFFER and answering with the REQUEST"
    );
    assert_eq!(client.phase(), Phase::Request);
    assert_eq!((client.sent(), client.received()), (2, 1));

    let ack_bytes = ack(Some([255, 255, 255, 0]));
    match client.on_packet(&ack_bytes[..]) {
        Step::Complete(lease) => {
            assert_eq!(lease.address, OFFERED, "step 4 is the ACK");
            assert_eq!(lease.prefix, 24);
            assert_eq!(lease.dns_first(), Some(DNS));
        }
        other => panic!("the ACK did not complete the exchange: {:?}", other),
    }
    assert_eq!(client.phase(), Phase::Bound);
    assert_eq!((client.sent(), client.received()), (2, 2), "four messages");
    assert!(client.lease().is_some(), "the lease is kept");
}

#[test]
fn the_retry_schedule_doubles_and_ends_in_timeout() {
    assert_eq!(RETRY_TIMEOUTS_MS, [1_000, 2_000, 4_000]);
    assert_eq!(TOTAL_TIMEOUT_MS, 7_000);
    assert_eq!(MAX_ATTEMPTS, 3);
    let mut client = Client::new(TRANSACTION);
    client.begin();
    assert_eq!(client.timeout_ms(), 1_000);
    assert_eq!(client.on_deadline(), Step::Failed(Error::Timeout));
    assert_eq!(
        client.retry(),
        Step::SendDiscover {
            transaction: TRANSACTION,
            retry: true
        }
    );
    assert_eq!(client.attempt(), 1);
    assert_eq!(client.timeout_ms(), 2_000);
    assert_eq!(client.on_deadline(), Step::Failed(Error::Timeout));
    assert_eq!(
        client.retry(),
        Step::SendDiscover {
            transaction: TRANSACTION,
            retry: true
        }
    );
    assert_eq!(client.attempt(), 2);
    assert_eq!(client.timeout_ms(), 4_000);
    assert_eq!(client.on_deadline(), Step::Failed(Error::Timeout));
    assert_eq!(
        client.retry(),
        Step::Failed(Error::Timeout),
        "no fourth attempt after the schedule is spent"
    );
    assert_eq!(Error::Timeout.as_str(), "no reply before the deadline");
}

#[test]
fn a_deadline_in_each_waiting_step_ends_in_timeout() {
    // Step 1: waiting for the OFFER.
    let mut first = Client::new(TRANSACTION);
    first.begin();
    assert_eq!(first.on_deadline(), Step::Failed(Error::Timeout));

    // Step 2: waiting for the ACK after the OFFER.
    let mut second = Client::new(TRANSACTION);
    second.begin();
    let offer_bytes = offer(Some([255, 255, 255, 0]), false);
    assert_eq!(
        second.on_packet(&offer_bytes[..]),
        Step::SendRequest {
            transaction: TRANSACTION,
            requested: OFFERED,
            server: SERVER,
            retry: false
        }
    );
    assert_eq!(second.on_deadline(), Step::Failed(Error::Timeout));

    // After the retry the exchange starts at DISCOVER again.
    assert_eq!(
        second.retry(),
        Step::SendDiscover {
            transaction: TRANSACTION,
            retry: true
        }
    );
    assert_eq!(second.phase(), Phase::Discover);
    assert_eq!(second.on_deadline(), Step::Failed(Error::Timeout));
}

#[test]
fn a_nak_ends_in_a_clear_error() {
    let mut client = Client::new(TRANSACTION);
    client.begin();
    let nak = build_reply(ReplySpec {
        kind: Kind::Nak,
        transaction: TRANSACTION,
        your_address: [0; 4],
        server: Some(SERVER),
        lease_seconds: None,
        mask: None,
        router: None,
        dns: &[],
        reversed: false,
    });
    assert_eq!(client.on_packet(&nak[..]), Step::Failed(Error::Nak));
    assert_eq!(Error::Nak.as_str(), "server refused the request with a NAK");
    assert_eq!(client.phase(), Phase::Discover, "the NAK did not advance");
}

#[test]
fn the_retry_keeps_the_transaction_id() {
    let mut client = Client::new(TRANSACTION);
    let first = client.begin();
    let mut frame = [0u8; 400];
    let first_len = match first {
        Step::SendDiscover { transaction, .. } => {
            assert_eq!(transaction, TRANSACTION);
            match write_discover(&mut frame, OUR_MAC, transaction, Some("angel")) {
                Ok(len) => len,
                Err(_) => panic!("write_discover refused a 400-byte buffer"),
            }
        }
        other => panic!("begin did not ask for a DISCOVER: {:?}", other),
    };
    let first_id = u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]);
    assert_eq!(first_len, MIN_MESSAGE);

    assert_eq!(client.on_deadline(), Step::Failed(Error::Timeout));
    let step = client.retry();
    match step {
        Step::SendDiscover { transaction, retry } => {
            assert!(retry, "the second DISCOVER is marked as a retry");
            assert_eq!(
                transaction, first_id,
                "the retry uses the same transaction id"
            );
            let mut second = [0u8; 400];
            let len = match write_discover(&mut second, OUR_MAC, transaction, Some("angel")) {
                Ok(len) => len,
                Err(_) => panic!("write_discover refused a 400-byte buffer"),
            };
            assert_eq!(len, first_len);
            assert_eq!(&second[..len], &frame[..first_len], "the retry is the same frame");
            assert_eq!(
                u32::from_be_bytes([second[4], second[5], second[6], second[7]]),
                first_id
            );
        }
        other => panic!("retry did not ask for a DISCOVER: {:?}", other),
    }
    assert!(client.has_retried());
    assert_eq!(client.phase(), Phase::Discover);
    assert_eq!(client.sent(), 2, "two DISCOVERs, one retry");
}

#[test]
fn replies_that_do_not_belong_are_ignored() {
    let mut client = Client::new(TRANSACTION);
    client.begin();
    // Another transaction.
    let mut other = offer(Some([255, 255, 255, 0]), false);
    other[4..8].copy_from_slice(&0x0000_1111u32.to_be_bytes());
    assert_eq!(client.on_packet(&other[..]), Step::Ignore);
    // Too short to be a message.
    assert_eq!(client.on_packet(&[0u8; 12]), Step::Ignore);
    // A REQUEST is not something a server sends us.
    let mut request = ReplySpec::offer(&[DNS]);
    request.kind = Kind::Request;
    let request = build_reply(request);
    assert_eq!(client.on_packet(&request[..]), Step::Ignore);
    // An ACK before an OFFER is not part of the exchange.
    let early = ack(Some([255, 255, 255, 0]));
    assert_eq!(client.on_packet(&early[..]), Step::Ignore);
    assert_eq!(client.phase(), Phase::Discover);
    assert_eq!((client.sent(), client.received()), (1, 0));
}

#[test]
fn a_reply_without_a_server_identifier_is_refused() {
    let mut spec = ReplySpec::offer(&[DNS]);
    spec.server = None;
    let bytes = build_reply(spec);
    let reply = match parse(&bytes[..]) {
        Ok(reply) => reply,
        Err(_) => panic!("the packet was refused before the option walk"),
    };
    assert_eq!(reply.kind, Kind::Offer);
    assert_eq!(reply.server, None);
    assert_eq!(reply.lease(), Err(Error::NoServerIdentifier));
}

#[test]
fn a_message_without_a_type_is_refused() {
    let mut bytes = [0u8; 260];
    bytes[0] = BOOTREPLY;
    bytes[236..240].copy_from_slice(&MAGIC_COOKIE);
    bytes[240] = OPTION_SUBNET_MASK;
    bytes[241] = 4;
    bytes[242..246].copy_from_slice(&[255, 255, 255, 0]);
    bytes[246] = OPTION_END;
    assert_eq!(parse(&bytes[..]), Err(Error::NoMessageType));
}

#[test]
fn a_small_buffer_is_refused_without_writing() {
    let mut bytes = [0u8; 128];
    assert_eq!(
        write_discover(&mut bytes, OUR_MAC, TRANSACTION, None),
        Err(Error::BufferTooSmall)
    );
    assert_eq!(&bytes[..], &[0u8; 128][..], "a refused build wrote nothing");
    assert_eq!(
        write_renew(&mut bytes, OUR_MAC, TRANSACTION, OFFERED, None),
        Err(Error::BufferTooSmall)
    );
}

fn bound_lease() -> Lease {
    let bytes = offer(Some([255, 255, 255, 0]), false);
    parse(&bytes[..]).expect("offer parses").lease().expect("offer yields lease")
}

#[test]
fn renewal_sends_a_unicast_request_and_takes_the_new_ack() {
    let lease = bound_lease();
    let mut client = Client::new(0x1122_3344);
    assert_eq!(
        client.begin_renew(lease),
        Step::SendRenew {
            transaction: 0x1122_3344,
            address: OFFERED,
            server: SERVER,
            retry: false
        }
    );
    assert_eq!(client.phase(), Phase::Renewing);
    assert_eq!(client.attempt(), 0);
    assert_eq!(client.timeout_ms(), 1_000);

    let mut spec = ReplySpec::ack();
    spec.transaction = 0x1122_3344;
    spec.lease_seconds = Some(3_600);
    spec.dns = &[DNS, [10, 0, 2, 4]];
    let bytes = build_reply(spec);
    match client.on_packet(&bytes[..]) {
        Step::Complete(renewed) => {
            assert_eq!(renewed.address, OFFERED);
            assert_eq!(renewed.lease_seconds, 3_600);
            assert_eq!(renewed.renew_after_ms(), Some(1_800_000));
            assert_eq!(renewed.dns_count, 2);
            assert_eq!(renewed.dns_first(), Some(DNS));
        }
        other => panic!("the renewal ACK did not complete: {:?}", other),
    }
    assert_eq!(client.phase(), Phase::Bound);
    assert_eq!((client.sent(), client.received()), (1, 1));
}

#[test]
fn renewal_ack_without_server_id_or_yiaddr_uses_the_bound_lease() {
    let lease = bound_lease();
    let mut client = Client::new(0x1122_3344);
    client.begin_renew(lease);
    let mut spec = ReplySpec::ack();
    spec.transaction = 0x1122_3344;
    spec.your_address = [0; 4];
    spec.server = None;
    let bytes = build_reply(spec);
    match client.on_packet(&bytes[..]) {
        Step::Complete(renewed) => {
            assert_eq!(renewed.address, OFFERED);
            assert_eq!(renewed.server, SERVER);
            assert_eq!(renewed.prefix, 24);
        }
        other => panic!("the renewal ACK was not accepted: {:?}", other),
    }
}

#[test]
fn renewal_nak_fails_and_renewal_retry_keeps_the_transaction() {
    let lease = bound_lease();
    let mut client = Client::new(0x1122_3344);
    client.begin_renew(lease);
    assert_eq!(client.on_deadline(), Step::Failed(Error::Timeout));
    assert_eq!(
        client.retry(),
        Step::SendRenew {
            transaction: 0x1122_3344,
            address: OFFERED,
            server: SERVER,
            retry: true
        }
    );
    assert_eq!(client.attempt(), 1);
    assert_eq!(client.timeout_ms(), 2_000);
    let nak = build_reply(ReplySpec {
        kind: Kind::Nak,
        transaction: 0x1122_3344,
        your_address: [0; 4],
        server: Some(SERVER),
        lease_seconds: None,
        mask: None,
        router: None,
        dns: &[],
        reversed: false,
    });
    assert_eq!(client.on_packet(&nak[..]), Step::Failed(Error::Nak));
    assert_eq!(
        angeldhcp_error_text(Error::Nak),
        "server refused the request with a NAK"
    );
}

fn angeldhcp_error_text(error: Error) -> &'static str {
    error.as_str()
}
