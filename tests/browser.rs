//! Host-side unit tests for the browser in `kernel/src/browser/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/browser.rs -o build/browser_test
//!   ./build/browser_test
//!
//! Nothing here touches a network. The TCP client is driven through its `Wire`
//! trait by a scripted peer, so the handshake, the request and a split response
//! are exercised as real segments with real checksums.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/browser/address.rs"]
mod address;
#[path = "../kernel/src/browser/dns.rs"]
mod dns;
#[path = "../kernel/src/browser/http.rs"]
mod http;
#[path = "../kernel/src/browser/render.rs"]
mod render;
#[path = "../kernel/src/browser/session.rs"]
mod session;
#[path = "../kernel/src/browser/tcp.rs"]
mod tcp;
#[path = "../kernel/src/browser/text.rs"]
mod text;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use std::collections::VecDeque;

// ---------------------------------------------------------------------------
// Address bar and the URL-versus-search decision.
// ---------------------------------------------------------------------------

#[test]
fn a_phrase_is_a_search() {
    assert_eq!(
        address::classify("angel os browser"),
        Some(address::Target::Search {
            query: "angel os browser".to_string()
        })
    );
    assert_eq!(
        address::classify("  rust  "),
        Some(address::Target::Search {
            query: "rust".to_string()
        })
    );
}

#[test]
fn an_empty_bar_has_no_target() {
    assert_eq!(address::classify(""), None);
    assert_eq!(address::classify("   \t "), None);
}

#[test]
fn a_bare_host_is_a_url() {
    assert_eq!(
        address::classify("example.com"),
        Some(address::Target::Url {
            host: "example.com".to_string(),
            port: 80,
            path: "/".to_string()
        })
    );
    assert_eq!(
        address::classify("example.com:8080/a?b=1"),
        Some(address::Target::Url {
            host: "example.com".to_string(),
            port: 8080,
            path: "/a?b=1".to_string()
        })
    );
    assert_eq!(
        address::classify("http://Example.COM/path"),
        Some(address::Target::Url {
            host: "example.com".to_string(),
            port: 80,
            path: "/path".to_string()
        })
    );
    assert_eq!(
        address::classify("10.0.2.2/status"),
        Some(address::Target::Url {
            host: "10.0.2.2".to_string(),
            port: 80,
            path: "/status".to_string()
        })
    );
}

#[test]
fn https_is_a_target_and_other_schemes_are_reported_not_searched() {
    assert_eq!(
        address::classify("https://example.com/"),
        Some(address::Target::SecureUrl {
            host: "example.com".to_string(),
            port: 443,
            path: "/".to_string()
        })
    );
    assert_eq!(
        address::classify("https://example.com:8443/a?b=1"),
        Some(address::Target::SecureUrl {
            host: "example.com".to_string(),
            port: 8443,
            path: "/a?b=1".to_string()
        })
    );
    // A host-less https URL is not a target, and it is not a search either.
    assert_eq!(address::classify("https://:443/"), None);
    assert_eq!(
        address::classify("ftp://example.com/file"),
        Some(address::Target::Unsupported {
            scheme: "ftp".to_string()
        })
    );
    // The scheme is matched without case.
    assert_eq!(
        address::classify("HTTPS://EXAMPLE.COM/"),
        Some(address::Target::SecureUrl {
            host: "example.com".to_string(),
            port: 443,
            path: "/".to_string()
        })
    );
}

#[test]
fn a_bad_port_makes_the_line_a_search() {
    // "example.com:http" is not a URL, so it must not be fetched as one.
    assert!(matches!(
        address::classify("example.com:http"),
        Some(address::Target::Search { .. })
    ));
    // An http:// line with an empty host has no target at all.
    assert_eq!(address::classify("http://:80/"), None);
}

#[test]
fn the_search_url_is_the_documented_template() {
    assert_eq!(
        address::search_url("angel os"),
        "https://html.duckduckgo.com/html/?q=angel+os"
    );
    assert_eq!(address::SEARCH_TEMPLATE, "https://html.duckduckgo.com/html/?q=");
}

#[test]
fn a_query_is_percent_encoded() {
    assert_eq!(address::encode_query("a b&c=d"), "a+b%26c%3Dd");
    assert_eq!(address::encode_query("A-Z_0.9~"), "A-Z_0.9~");
    assert_eq!(address::encode_query("caf\u{e9}"), "caf%C3%A9");
}

#[test]
fn the_bar_types_deletes_and_clears() {
    let mut bar = address::AddressBar::new();
    for byte in b"duck" {
        assert_eq!(bar.feed(*byte), address::BarOutcome::Edited);
    }
    assert_eq!(bar.text(), "duck");
    assert_eq!(bar.feed(0x08), address::BarOutcome::Edited);
    assert_eq!(bar.text(), "duc");
    assert_eq!(bar.feed(0x7F), address::BarOutcome::Edited);
    assert_eq!(bar.text(), "du");
    assert_eq!(bar.feed(b'\r'), address::BarOutcome::Submit);
    // Enter does not change the line; the caller reads it after Submit.
    assert_eq!(bar.text(), "du");
    assert_eq!(bar.feed(0x1B), address::BarOutcome::Cleared);
    assert!(bar.is_empty());
}

#[test]
fn the_bar_ignores_non_printable_bytes() {
    let mut bar = address::AddressBar::new();
    for byte in [0x00u8, 0x01, 0x09, 0x1C, 0x80, 0xFF] {
        bar.feed(byte);
    }
    assert_eq!(bar.text(), "");
}

#[test]
fn the_bar_stops_at_its_limit() {
    let mut bar = address::AddressBar::new();
    for _ in 0..(address::MAX_ADDRESS + 32) {
        bar.feed(b'x');
    }
    assert_eq!(bar.len(), address::MAX_ADDRESS);
}

// ---------------------------------------------------------------------------
// HTTP response parsing.
// ---------------------------------------------------------------------------

#[test]
fn a_length_framed_response_parses() {
    let raw = b"HTTP/1.0 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: 5\r\n\r\nhello";
    let response = http::parse(raw).expect("a complete response must parse");
    assert_eq!(response.status, 200);
    assert_eq!(response.reason, "OK");
    assert_eq!(response.body, b"hello");
    assert!(!response.truncated);
    assert!(!response.chunked);
    assert_eq!(response.media_type(), "text/html; charset=utf-8".split(';').next().unwrap());
    assert!(response.is_textual());
    assert_eq!(response.header("content-length"), Some("5"));
    assert_eq!(response.header("CONTENT-TYPE"), Some("text/html; charset=utf-8"));
    assert_eq!(response.header("missing"), None);
}

#[test]
fn a_chunked_response_parses() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n";
    let response = http::parse(raw).expect("chunked must parse");
    assert!(response.chunked);
    assert_eq!(response.body, b"hello world");
    assert!(!response.truncated);
}

#[test]
fn a_truncated_chunked_response_is_flagged() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel";
    let response = http::parse(raw).expect("the header block is complete");
    assert!(response.truncated, "a chunk shorter than its own size is truncated");
    assert_eq!(response.body, b"");
    assert!(!http::is_complete(raw), "an unfinished chunk list is not complete");
    // The same frames arriving whole are not truncated.
    let whole = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let response = http::parse(whole).expect("a complete chunk list parses");
    assert!(!response.truncated);
    assert!(http::is_complete(whole));
}

#[test]
fn a_body_shorter_than_its_length_is_flagged() {
    let raw = b"HTTP/1.0 200 OK\r\nContent-Length: 10\r\n\r\nfour";
    let response = http::parse(raw).expect("the header block is complete");
    assert_eq!(response.body, b"four");
    assert!(response.truncated);
    assert!(!http::is_complete(raw));
}

#[test]
fn an_unfinished_header_block_is_incomplete() {
    assert_eq!(
        http::parse(b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n"),
        Err(http::ParseError::Incomplete)
    );
    assert_eq!(http::parse(b""), Err(http::ParseError::Incomplete));
    assert!(!http::is_complete(b"HTTP/1.0 200 OK\r\n"));
}

#[test]
fn malformed_responses_are_refused() {
    assert_eq!(
        http::parse(b"NOT-HTTP 200 OK\r\n\r\n"),
        Err(http::ParseError::BadStatusLine)
    );
    assert_eq!(
        http::parse(b"HTTP/1.0 twenty OK\r\n\r\n"),
        Err(http::ParseError::BadStatusLine)
    );
    assert_eq!(
        http::parse(b"HTTP/1.0 200 OK\r\nBroken header\r\n\r\n"),
        Err(http::ParseError::BadHeader)
    );
    assert_eq!(
        http::parse(b"HTTP/1.0 200 OK\r\nContent-Length: not-a-number\r\n\r\n"),
        Err(http::ParseError::BadHeader)
    );
    assert_eq!(
        http::parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"),
        Err(http::ParseError::BadChunk)
    );
}

#[test]
fn a_redirect_keeps_its_location() {
    let raw = b"HTTP/1.0 301 Moved Permanently\r\nLocation: https://duckduckgo.com/\r\nContent-Length: 0\r\n\r\n";
    let response = http::parse(raw).expect("a redirect must parse");
    assert_eq!(response.status, 301);
    assert_eq!(response.header("location"), Some("https://duckduckgo.com/"));
    assert!(http::is_complete(raw));
}

#[test]
fn a_connection_close_body_completes_at_the_last_byte() {
    let raw = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\nall of it";
    let response = http::parse(raw).expect("no framing headers is legal");
    assert_eq!(response.body, b"all of it");
    // Without a length, only the connection ending can complete the body.
    assert!(!http::is_complete(raw));
}

// ---------------------------------------------------------------------------
// HTML to text, entities and wrapping.
// ---------------------------------------------------------------------------

#[test]
fn tags_disappear_and_blocks_break_lines() {
    let html = "<html><body><h1>Title</h1><p>first <b>bold</b> text</p><div>second</div></body></html>";
    assert_eq!(
        text::html_to_text(html),
        "Title\nfirst bold text\nsecond"
    );
}

#[test]
fn a_line_break_tag_breaks_a_line() {
    assert_eq!(text::html_to_text("one<br>two<br/>three"), "one\ntwo\nthree");
}

#[test]
fn script_and_style_content_is_dropped() {
    let html = "<style>body{color:red}</style><script>let x = 1 < 2;</script><p>visible</p>";
    assert_eq!(text::html_to_text(html), "visible");
}

#[test]
fn a_list_item_gets_a_dash() {
    assert_eq!(text::html_to_text("<ul><li>one</li><li>two</li></ul>"), "- one\n- two");
}

#[test]
fn whitespace_is_collapsed() {
    assert_eq!(
        text::html_to_text("<p>a   b\n\n\tc</p>"),
        "a b c"
    );
}

#[test]
fn entities_are_decoded() {
    assert_eq!(text::html_to_text("<p>a &amp; b &lt;tag&gt; &quot;q&quot;</p>"), "a & b <tag> \"q\"");
    assert_eq!(text::decode_entities("&amp;"), "&");
    assert_eq!(text::decode_entities("&#65;&#x42;"), "AB");
    assert_eq!(text::decode_entities("&hellip;&mdash;&nbsp;"), "\u{2026}\u{2014} ");
    // An unknown entity stays as written; it is data, not markup.
    assert_eq!(text::decode_entities("&bogus;"), "&bogus;");
    assert_eq!(text::decode_entities("&"), "&");
}

#[test]
fn a_comment_is_not_text() {
    assert_eq!(text::html_to_text("a<!-- hidden -->b"), "ab");
}

#[test]
fn malformed_markup_does_not_hang() {
    assert_eq!(text::html_to_text("<p>unclosed <b>bold"), "unclosed bold");
    assert_eq!(text::html_to_text("<p"), "");
}

#[test]
fn wrapping_respects_the_width() {
    assert_eq!(text::wrap("alpha beta gamma", 10), vec!["alpha beta", "gamma"]);
    assert_eq!(text::wrap("alpha", 5), vec!["alpha"]);
    assert_eq!(text::wrap("alpha beta", 5), vec!["alpha", "beta"]);
}

#[test]
fn a_long_word_is_split_at_the_width() {
    assert_eq!(text::wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    // The split must not swallow the word after it.
    assert_eq!(text::wrap("abcdefghij k", 4), vec!["abcd", "efgh", "ij k"]);
}

#[test]
fn wrapping_keeps_paragraphs() {
    let lines = text::wrap("one\n\ntwo", 10);
    assert_eq!(lines, vec!["one", "", "two"]);
}

// ---------------------------------------------------------------------------
// DNS message format.
// ---------------------------------------------------------------------------

#[test]
fn a_query_has_the_documented_bytes() {
    let query = dns::build_query("a.io", 0x1234).expect("a short name must build");
    assert_eq!(&query[0..2], &[0x12, 0x34]);
    assert_eq!(&query[2..4], &[0x01, 0x00], "recursion desired");
    assert_eq!(&query[4..6], &[0x00, 0x01], "one question");
    assert_eq!(&query[6..12], &[0, 0, 0, 0, 0, 0]);
    // 1 'a', 2 'io', 0 terminator, type A, class IN.
    assert_eq!(&query[12..], &[1, b'a', 2, b'i', b'o', 0, 0, 1, 0, 1]);
}

#[test]
fn a_bad_name_is_refused() {
    assert_eq!(dns::build_query("", 1), Err(dns::DnsError::BadName));
    assert_eq!(
        dns::build_query("a..b", 1),
        Err(dns::DnsError::BadName)
    );
    let long_label = "x".repeat(64);
    assert_eq!(dns::build_query(&long_label, 1), Err(dns::DnsError::BadName));
}

/// One response with one A record, in the layout a resolver returns.
fn answer_packet(id: u16, address: [u8; 4], rcode: u8) -> Vec<u8> {
    let mut packet = Vec::new();
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&(0x8180u16 | rcode as u16).to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(&[1, b'a', 2, b'i', b'o', 0, 0, 1, 0, 1]);
    // Answer name as a pointer to the question at offset 12.
    packet.extend_from_slice(&[0xC0, 12]);
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&1u16.to_be_bytes());
    packet.extend_from_slice(&0u32.to_be_bytes());
    packet.extend_from_slice(&4u16.to_be_bytes());
    packet.extend_from_slice(&address);
    packet
}

#[test]
fn an_a_record_is_read_back() {
    let packet = answer_packet(0x1234, [93, 184, 216, 34], 0);
    assert_eq!(dns::parse_address(&packet, 0x1234), Ok([93, 184, 216, 34]));
}

#[test]
fn a_wrong_id_or_a_refusal_is_named() {
    let packet = answer_packet(0x1234, [1, 2, 3, 4], 0);
    assert_eq!(
        dns::parse_address(&packet, 0x9999),
        Err(dns::DnsError::WrongId)
    );
    let refused = answer_packet(0x1234, [0, 0, 0, 0], 3);
    assert_eq!(
        dns::parse_address(&refused, 0x1234),
        Err(dns::DnsError::Refused(3))
    );
    let truncated = answer_packet(0x1234, [1, 2, 3, 4], 0);
    assert_eq!(
        dns::parse_address(&truncated[..20], 0x1234),
        Err(dns::DnsError::Truncated)
    );
}

#[test]
fn an_answer_without_an_a_record_says_so() {
    let mut packet = answer_packet(7, [1, 2, 3, 4], 0);
    // Name pointer (2), type (2), class (2), TTL (4), record length (2), data (4).
    let last = packet.len();
    packet[last - 14] = 0;
    packet[last - 13] = 5;
    assert_eq!(
        dns::parse_address(&packet, 7),
        Err(dns::DnsError::NoAddress)
    );
}

// ---------------------------------------------------------------------------
// TCP client, driven by a scripted peer.
// ---------------------------------------------------------------------------

const CLIENT_IP: [u8; 4] = [10, 0, 2, 15];
const SERVER_IP: [u8; 4] = [10, 0, 2, 2];
const CLIENT_PORT: u16 = 49152;
const SERVER_PORT: u16 = 80;

struct Peer {
    queue: VecDeque<Vec<u8>>,
    sent: Vec<(u8, Vec<u8>)>,
    clock: u64,
    server_sequence: u32,
    body: Vec<u8>,
    split: usize,
    reset: bool,
    silent: bool,
}

impl Peer {
    fn new(body: &[u8], split: usize) -> Self {
        Peer {
            queue: VecDeque::new(),
            sent: Vec::new(),
            clock: 1,
            server_sequence: 1000,
            body: body.to_vec(),
            split,
            reset: false,
            silent: false,
        }
    }

    fn silent() -> Self {
        let mut peer = Peer::new(b"", 0);
        peer.silent = true;
        peer
    }

    fn resetting() -> Self {
        let mut peer = Peer::new(b"", 0);
        peer.reset = true;
        peer
    }

    fn segment(&self, sequence: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        tcp::build_segment(
            SERVER_PORT,
            CLIENT_PORT,
            sequence,
            0,
            flags,
            payload,
            SERVER_IP,
            CLIENT_IP,
        )
    }
}

impl tcp::Wire for Peer {
    fn local_ip(&self) -> [u8; 4] {
        CLIENT_IP
    }

    fn now_ms(&mut self) -> u64 {
        self.clock
    }

    fn send(&mut self, protocol: u8, payload: &[u8]) -> bool {
        self.sent.push((protocol, payload.to_vec()));
        if self.reset {
            if let Some(segment) = tcp::parse(payload) {
                let rst = self.segment(0, tcp::FLAG_RST | tcp::FLAG_ACK, &[]);
                let _ = segment;
                self.queue.push_back(rst);
            }
            return true;
        }
        if self.silent {
            return true;
        }
        let Some(segment) = tcp::parse(payload) else {
            return false;
        };
        if segment.flags & tcp::FLAG_SYN != 0 && segment.flags & tcp::FLAG_ACK == 0 {
            self.server_sequence = 1000;
            let syn_ack = self.segment(999, tcp::FLAG_SYN | tcp::FLAG_ACK, &[]);
            self.server_sequence = 1000;
            self.queue.push_back(syn_ack);
            return true;
        }
        if !segment.payload.is_empty() {
            // Answer the request with the body in `split` segments, then FIN.
            let split = if self.split == 0 { self.body.len().max(1) } else { self.split };
            let mut offset = 0usize;
            while offset < self.body.len() {
                let end = (offset + split).min(self.body.len());
                let data = self.segment(self.server_sequence, tcp::FLAG_PSH | tcp::FLAG_ACK, &self.body[offset..end]);
                self.server_sequence = self.server_sequence.wrapping_add((end - offset) as u32);
                self.queue.push_back(data);
                offset = end;
            }
            let fin = self.segment(self.server_sequence, tcp::FLAG_FIN | tcp::FLAG_ACK, &[]);
            self.queue.push_back(fin);
        }
        true
    }

    fn receive(&mut self, _protocol: u8, out: &mut Vec<u8>) -> bool {
        self.clock += 1;
        match self.queue.pop_front() {
            Some(segment) => {
                out.clear();
                out.extend_from_slice(&segment);
                true
            }
            None => false,
        }
    }
}

#[test]
fn a_segment_built_here_has_a_valid_checksum() {
    let segment = tcp::build_segment(
        CLIENT_PORT,
        SERVER_PORT,
        1,
        2,
        tcp::FLAG_ACK,
        b"payload",
        CLIENT_IP,
        SERVER_IP,
    );
    assert_eq!(segment.len(), tcp::HEADER_LEN + 7);
    assert_eq!(
        tcp::checksum(CLIENT_IP, SERVER_IP, &segment),
        0,
        "a complete segment sums to zero"
    );
    // One flipped bit must break the sum.
    let mut broken = segment.clone();
    broken[20] ^= 0x01;
    assert_ne!(tcp::checksum(CLIENT_IP, SERVER_IP, &broken), 0);
}

#[test]
fn a_short_segment_is_refused() {
    assert!(tcp::parse(&[0u8; 19]).is_none());
    let mut segment = tcp::build_segment(1, 2, 3, 4, tcp::FLAG_ACK, &[], CLIENT_IP, SERVER_IP);
    segment[12] = 0x60; // data offset 6 words in a 20-byte segment
    assert!(tcp::parse(&segment).is_none());
}

#[test]
fn a_page_crosses_the_handshake() {
    let body = b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok";
    let mut peer = Peer::new(body, body.len());
    let request = b"GET / HTTP/1.0\r\nHost: x\r\n\r\n";
    let response = tcp::get(
        &mut peer,
        SERVER_IP,
        SERVER_PORT,
        CLIENT_PORT,
        request,
        5_000,
        &http::is_complete,
    )
    .expect("the scripted peer answers");
    assert_eq!(response, body);
    // SYN, ACK, request, ACK after the data, and the response is already
    // complete when the FIN arrives.
    assert!(peer.sent.len() >= 3);
    let first = tcp::parse(&peer.sent[0].1).expect("SYN parses");
    assert_eq!(first.flags & tcp::FLAG_SYN, tcp::FLAG_SYN);
    assert_eq!(peer.sent[0].0, tcp::PROTO_TCP);
    let request_segment = peer
        .sent
        .iter()
        .filter_map(|(_, payload)| tcp::parse(payload))
        .find(|segment| !segment.payload.is_empty())
        .expect("the request goes out");
    assert_eq!(request_segment.payload, request);
    assert_eq!(request_segment.destination_port, SERVER_PORT);
}

#[test]
fn a_split_response_is_reassembled_in_order() {
    let body = b"HTTP/1.0 200 OK\r\nContent-Length: 11\r\n\r\nhello world";
    let mut peer = Peer::new(body, 4);
    let response = tcp::get(
        &mut peer,
        SERVER_IP,
        SERVER_PORT,
        CLIENT_PORT,
        b"GET / HTTP/1.0\r\n\r\n",
        5_000,
        &http::is_complete,
    )
    .expect("segments arrive one by one");
    assert_eq!(response, body);
    let parsed = http::parse(&response).expect("the reassembled bytes parse");
    assert_eq!(parsed.body, b"hello world");
}

#[test]
fn a_reset_is_reported() {
    let mut peer = Peer::resetting();
    assert_eq!(
        tcp::get(
            &mut peer,
            SERVER_IP,
            SERVER_PORT,
            CLIENT_PORT,
            b"GET / HTTP/1.0\r\n\r\n",
            5_000,
            &http::is_complete,
        ),
        Err(tcp::TcpError::Reset)
    );
}

#[test]
fn a_silent_peer_times_out() {
    let mut peer = Peer::silent();
    assert_eq!(
        tcp::get(
            &mut peer,
            SERVER_IP,
            SERVER_PORT,
            CLIENT_PORT,
            b"GET / HTTP/1.0\r\n\r\n",
            2_000,
            &http::is_complete,
        ),
        Err(tcp::TcpError::ConnectTimeout)
    );
    // The SYN was retried, so the peer saw more than one SYN.
    let syns = peer
        .sent
        .iter()
        .filter_map(|(_, payload)| tcp::parse(payload))
        .filter(|segment| segment.flags & tcp::FLAG_SYN != 0)
        .count();
    assert!(syns >= 2, "a lost SYN is retried, saw {}", syns);
}

#[test]
fn a_udp_exchange_returns_the_answer() {
    struct Datagram {
        queue: VecDeque<Vec<u8>>,
        clock: u64,
    }
    impl tcp::Wire for Datagram {
        fn local_ip(&self) -> [u8; 4] {
            CLIENT_IP
        }
        fn now_ms(&mut self) -> u64 {
            self.clock
        }
        fn send(&mut self, protocol: u8, payload: &[u8]) -> bool {
            assert_eq!(protocol, tcp::PROTO_UDP);
            let question = tcp::parse_datagram(payload).expect("a datagram we can read");
            let answer = tcp::build_datagram(SERVER_PORT, CLIENT_PORT, b"answer", CLIENT_IP, SERVER_IP);
            assert_eq!(question.0, CLIENT_PORT);
            self.queue.push_back(answer);
            true
        }
        fn receive(&mut self, _protocol: u8, out: &mut Vec<u8>) -> bool {
            self.clock += 1;
            match self.queue.pop_front() {
                Some(datagram) => {
                    out.clear();
                    out.extend_from_slice(&datagram);
                    true
                }
                None => false,
            }
        }
    }
    let mut wire = Datagram {
        queue: VecDeque::new(),
        clock: 1,
    };
    let answer = tcp::udp_exchange(
        &mut wire,
        SERVER_IP,
        SERVER_PORT,
        CLIENT_PORT,
        b"question",
        1_000,
        &|payload| payload == b"answer",
    )
    .expect("the peer answers");
    assert_eq!(answer, b"answer");
}

// ---------------------------------------------------------------------------
// Window layout and the session state machine.
// ---------------------------------------------------------------------------

#[test]
fn the_font_is_the_splash_font() {
    assert_eq!(render::glyph_size(), (13, 15));
    let glyph = render::glyph('A').expect("the font covers printable ASCII");
    assert_eq!(glyph.len(), 13 * 15);
    assert!(glyph.iter().any(|pixel| *pixel != 0), "'A' has ink");
    assert!(render::glyph(' ').is_some());
}

#[test]
fn the_window_is_centred_and_fits() {
    let window = render::window_rect(1280, 800);
    assert_eq!(window.width, 1216);
    assert_eq!(window.height, 680);
    assert_eq!(window.x, 32);
    assert_eq!(window.y, 60);
    assert!(window.right() <= 1280);
    assert!(window.bottom() <= 800);
    assert!(window.contains(window.x, window.y));
    assert!(!window.contains(window.right(), window.y));
}

#[test]
fn the_layout_gives_a_usable_text_grid() {
    let layout = render::layout(1280, 800).expect("1280x800 is large enough");
    assert_eq!(layout.cell_width, 13);
    assert_eq!(layout.cell_height, 15);
    assert!(layout.columns >= 60, "columns {}", layout.columns);
    assert!(layout.rows >= 20, "rows {}", layout.rows);
    assert!(layout.title.bottom() < layout.address.y);
    assert!(layout.address.bottom() < layout.status.y);
    assert!(layout.status.bottom() < layout.content.y);
    assert!(layout.content.bottom() <= layout.window.bottom());
}

#[test]
fn a_tiny_screen_has_no_window() {
    assert!(render::layout(100, 60).is_none());
}

#[test]
fn long_lines_are_cut_for_the_chrome() {
    assert_eq!(render::fit_head("abcdef", 4), "abc>");
    assert_eq!(render::fit_head("abc", 4), "abc");
    assert_eq!(render::fit_tail("abcdef", 4), "<def");
    assert_eq!(render::fit_tail("abc", 4), "abc");
    assert_eq!(render::fit_head("abcdef", 0), "");
}

#[test]
fn typing_and_enter_submits_a_search() {
    let mut session = session::Session::new(80, 24);
    for byte in b"angel os" {
        assert_eq!(session.key(*byte), session::Action::None);
    }
    assert_eq!(session.bar(), "angel os");
    match session.key(b'\r') {
        session::Action::Fetch(address::Target::Search { query }) => assert_eq!(query, "angel os"),
        other => panic!("expected a search, got {:?}", other),
    }
}

#[test]
fn a_url_line_submits_a_url_and_https_is_a_secure_target() {
    let mut session = session::Session::new(80, 24);
    for byte in b"example.com" {
        session.key(*byte);
    }
    assert!(matches!(
        session.key(b'\r'),
        session::Action::Fetch(address::Target::Url { .. })
    ));

    let mut session = session::Session::new(80, 24);
    for byte in b"https://example.com" {
        session.key(*byte);
    }
    match session.key(b'\r') {
        session::Action::Fetch(address::Target::SecureUrl { host, port, path }) => {
            assert_eq!(host, "example.com");
            assert_eq!(port, 443);
            assert_eq!(path, "/");
        }
        other => panic!("expected an https target, got {:?}", other),
    }
}

#[test]
fn an_empty_enter_does_nothing() {
    let mut session = session::Session::new(80, 24);
    assert_eq!(session.key(b'\r'), session::Action::None);
    assert_eq!(session.mode(), session::Mode::Address);
}

#[test]
fn escape_clears_the_line_and_a_page_quits() {
    let mut session = session::Session::new(80, 24);
    for byte in b"abc" {
        session.key(*byte);
    }
    assert_eq!(session.key(0x1B), session::Action::None);
    assert_eq!(session.bar(), "");

    session.show("title", "200 OK", "one\ntwo\nthree");
    assert_eq!(session.mode(), session::Mode::Page);
    assert_eq!(session.key(b'q'), session::Action::Quit);
    assert_eq!(session.key(0x1B), session::Action::Quit);
}

#[test]
fn a_page_scrolls_and_clamps() {
    let mut session = session::Session::new(20, 3);
    let body: String = (0..20)
        .map(|index| alloc::format!("line {}\n", index))
        .collect();
    session.show("title", "200 OK", &body);
    assert_eq!(session.mode(), session::Mode::Page);
    assert_eq!(session.top(), 0);
    assert_eq!(session.visible()[0], "line 0");
    session.key(b'j');
    assert_eq!(session.top(), 1);
    session.key(b' ');
    assert_eq!(session.top(), 4);
    for _ in 0..100 {
        session.key(b'j');
    }
    assert!(session.top() <= session.lines().len());
    assert_eq!(session.visible().len(), 3);
    session.key(b'g');
    assert_eq!(session.top(), 0);
    session.key(b'G');
    assert!(session.at_end());
    session.key(b'k');
    assert!(!session.at_end());
}

#[test]
fn enter_returns_to_the_address_bar() {
    let mut session = session::Session::new(20, 3);
    session.show("title", "200 OK", "body");
    assert_eq!(session.mode(), session::Mode::Page);
    session.key(b'\r');
    assert_eq!(session.mode(), session::Mode::Address);
    assert_eq!(session.bar(), "");
}

#[test]
fn an_error_message_replaces_the_page() {
    let mut session = session::Session::new(40, 5);
    session.show("title", "200 OK", "body");
    session.message("fetch failed", "no SYN-ACK within 6000 ms");
    assert_eq!(session.mode(), session::Mode::Page);
    assert_eq!(session.status(), "fetch failed");
    assert_eq!(session.lines()[0], "no SYN-ACK within 6000 ms");
}

#[test]
fn a_resize_rewraps_the_kept_text() {
    let mut session = session::Session::new(20, 3);
    session.show("title", "200 OK", "alpha beta gamma delta");
    let before = session.lines().len();
    session.resize(10, 3, "alpha beta gamma delta");
    assert!(session.lines().len() > before);
    assert_eq!(session.lines().join(" ").replace("  ", " "), "alpha beta gamma delta");
}

#[test]
fn strict_response_framing() {
    for headers in ["Content-Length: 1\r\nContent-Length: 1","Content-Length: 1\r\nTransfer-Encoding: chunked","Transfer-Encoding: notchunked","Content-Length : 1"]{
        let data=format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n0\r\n\r\n");
        assert!(http::parse(data.as_bytes()).is_err());
        assert!(!http::is_complete(data.as_bytes()));
    }
    for body in ["FFFFFFFFFFFFFFFF\r\n","0\r\n","1\r\na0\r\n\r\n","1\ra\r\n0\r\n\r\n"]{
        let data=format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{body}");
        assert!(!http::is_complete(data.as_bytes()));
    }
}

#[test]
fn bounded_fixture_mutations(){
    let seed=b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let mut state=17u32;
    for i in 0..16384{
        let mut data=*seed;
        for _ in 0..1+i%8{
            state=state.wrapping_mul(1664525).wrapping_add(1013904223);
            data[state as usize%seed.len()]=(state>>24) as u8;
        }
        let input=&data[..if i%2==0{seed.len()}else{i%(seed.len()+1)}];
        if let Ok(r)=http::parse(input){assert!(r.body.len()<=http::MAX_BODY);}
        let _=dns::parse_address(input,0x4854);
        let _=tcp::parse(input);
    }
}
