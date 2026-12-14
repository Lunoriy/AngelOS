//! Host tests for UDP, TCP and the socket table.
//!
//! Everything here runs without hardware: segments are built with the kernel's
//! own builder, parsed with its own parser, and applied to a connection.

use angelos_net_host::net::ipv4;
use angelos_net_host::net::packet::Packet;
use angelos_net_host::net::socket::{self, Error, Endpoint, SocketTable};
use angelos_net_host::net::tcp::{
    self, Connection, Segment, State, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN,
    MAX_RETRIES, TIME_WAIT_MS,
};
use angelos_net_host::net::udp;

const CLIENT: [u8; 4] = [10, 0, 2, 15];
const SERVER: [u8; 4] = [10, 0, 2, 2];
const CLIENT_PORT: u16 = 40000;
const SERVER_PORT: u16 = 80;

/// Build one TCP segment the way the kernel transmits it.
fn segment_bytes(
    source: [u8; 4],
    destination: [u8; 4],
    source_port: u16,
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let outgoing = tcp::Outgoing {
        local_port: source_port,
        remote_ip: destination,
        remote_port: destination_port,
        sequence,
        acknowledgement,
        flags,
        payload: payload.to_vec(),
    };
    let mut packet = Packet::new();
    assert!(tcp::write_segment(&mut packet, source, &outgoing));
    packet.as_slice().to_vec()
}

/// A connection that has finished the handshake with `SERVER:80`.
fn established() -> Connection {
    let mut connection = Connection::new();
    connection.local_ip = CLIENT;
    connection.local_port = CLIENT_PORT;
    let syn = connection.connect(SERVER, SERVER_PORT, 0, 1000);
    assert_eq!(syn.flags, FLAG_SYN);
    assert_eq!(syn.sequence, 1000);
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5000, 1001, FLAG_SYN | FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("syn-ack parses");
    let reaction = connection.on_segment(&parsed, 10);
    assert_eq!(connection.state, State::Established);
    assert_eq!(reaction.out.len(), 1);
    assert_eq!(reaction.out[0].flags, FLAG_ACK);
    assert_eq!(reaction.out[0].acknowledgement, 5001);
    connection
}

// --- checksums --------------------------------------------------------------

#[test]
fn internet_checksum_matches_known_vectors() {
    // RFC 1071 worked example.
    let bytes = [0x00u8, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
    assert_eq!(ipv4::checksum(&bytes), 0x220d);
    // The header from the same document.
    let header = [
        0x45u8, 0x00, 0x00, 0x3c, 0x1c, 0x46, 0x40, 0x00, 0x40, 0x06, 0x00, 0x00, 0xac, 0x10,
        0x0a, 0x63, 0xac, 0x10, 0x0a, 0x0c,
    ];
    assert_eq!(ipv4::checksum(&header), 0xb1e6);
}

#[test]
fn udp_checksum_matches_independent_vectors() {
    // Values computed outside the kernel from RFC 768's definition.
    let mut packet = Packet::new();
    assert!(udp::write(&mut packet, CLIENT, SERVER, 1234, 5678, b"ANGEL"));
    assert_eq!(&packet.as_slice()[6..8], &[0xf8, 0x2f]);

    let mut empty = Packet::new();
    assert!(udp::write(&mut empty, CLIENT, SERVER, 1234, 5678, b""));
    assert_eq!(&empty.as_slice()[6..8], &[0xcc, 0xcd]);

    let mut odd = Packet::new();
    assert!(udp::write(&mut odd, [192, 168, 10, 1], [192, 168, 10, 2], 1087, 13, b"A"));
    assert_eq!(&odd.as_slice()[6..8], &[0x25, 0x3c]);
}

#[test]
fn udp_parse_accepts_valid_zero_and_rejects_wrong_checksums() {
    let mut packet = Packet::new();
    assert!(udp::write(&mut packet, CLIENT, SERVER, 1234, 5678, b"ANGEL"));
    let datagram = packet.as_slice().to_vec();

    let parsed = udp::parse(CLIENT, SERVER, &datagram).expect("valid datagram");
    assert_eq!(parsed.source_port, 1234);
    assert_eq!(parsed.destination_port, 5678);
    assert_eq!(parsed.payload_len, 5);
    assert!(!parsed.unchecked);

    // Zero means "not computed" and must be accepted, not treated as corrupt.
    let mut zero = datagram.clone();
    zero[6] = 0;
    zero[7] = 0;
    let parsed = udp::parse(CLIENT, SERVER, &zero).expect("zero checksum is legal");
    assert!(parsed.unchecked);

    let mut wrong = datagram.clone();
    wrong[7] ^= 0xFF;
    assert!(udp::parse(CLIENT, SERVER, &wrong).is_err());

    // A checksum computed for another source address must not validate.
    let mut packet = Packet::new();
    assert!(udp::write(&mut packet, CLIENT, SERVER, 1234, 5678, b"ANGEL"));
    assert!(udp::parse([10, 0, 2, 16], SERVER, packet.as_slice()).is_err());
}

#[test]
fn udp_parse_rejects_bad_lengths() {
    let mut packet = Packet::new();
    assert!(udp::write(&mut packet, CLIENT, SERVER, 1234, 5678, b"ANGEL"));
    let datagram = packet.as_slice().to_vec();

    assert!(udp::parse(CLIENT, SERVER, &datagram[..7]).is_err());

    let mut short_length = datagram.clone();
    short_length[4..6].copy_from_slice(&7u16.to_be_bytes());
    assert!(udp::parse(CLIENT, SERVER, &short_length).is_err());

    let mut long_length = datagram.clone();
    long_length[4..6].copy_from_slice(&64u16.to_be_bytes());
    assert!(udp::parse(CLIENT, SERVER, &long_length).is_err());
}

// --- sequence numbers -------------------------------------------------------

#[test]
fn sequence_numbers_compare_across_the_wrap() {
    assert!(tcp::seq_lt(0xFFFF_FFFF, 0));
    assert!(tcp::seq_lt(0xFFFF_FFFE, 1));
    assert!(!tcp::seq_lt(0, 0xFFFF_FFFF));
    assert!(tcp::seq_le(7, 7));
    assert!(tcp::seq_le(0xFFFF_FFFF, 0xFFFF_FFFF));
    // The implementation uses the RFC 793 signed difference; distances below
    // the half space compare in the expected direction.
    assert!(tcp::seq_lt(0, 0x7FFF_FFFF));
    assert!(!tcp::seq_lt(0x7FFF_FFFF, 0));
}

#[test]
fn handshake_wraps_the_sequence_space() {
    let iss = 0xFFFF_FFFEu32;
    let mut connection = Connection::new();
    connection.local_ip = CLIENT;
    connection.local_port = CLIENT_PORT;
    let syn = connection.connect(SERVER, SERVER_PORT, 0, iss);
    assert_eq!(syn.sequence, iss);
    // The SYN consumes one sequence number, which wraps to the top of the space.
    assert_eq!(connection.snd_nxt(), 0xFFFF_FFFF);

    let bytes = segment_bytes(
        SERVER,
        CLIENT,
        SERVER_PORT,
        CLIENT_PORT,
        0xFFFF_FFFF,
        0xFFFF_FFFF,
        FLAG_SYN | FLAG_ACK,
        b"",
    );
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("syn-ack parses");
    let reaction = connection.on_segment(&parsed, 5);
    assert_eq!(connection.state, State::Established);
    assert_eq!(connection.rcv_nxt(), 0);
    assert_eq!(connection.snd_una(), 0xFFFF_FFFF);
    assert_eq!(reaction.out[0].acknowledgement, 0);
}

// --- handshake --------------------------------------------------------------

#[test]
fn three_way_handshake_establishes() {
    let connection = established();
    assert_eq!(connection.snd_nxt(), 1001);
    assert_eq!(connection.rcv_nxt(), 5001);
    assert_eq!(connection.unacked_len(), 0);
}

#[test]
fn reset_during_handshake_is_refused() {
    let mut connection = Connection::new();
    connection.local_ip = CLIENT;
    connection.local_port = CLIENT_PORT;
    connection.connect(SERVER, SERVER_PORT, 0, 1000);
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 0, 1001, FLAG_RST | FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("rst parses");
    connection.on_segment(&parsed, 5);
    assert_eq!(connection.state, State::Closed);
    assert_eq!(connection.error(), Some(tcp::Error::Refused));
    assert_eq!(connection.unacked_len(), 0);
}

#[test]
fn syn_is_retransmitted_then_the_attempt_times_out() {
    let mut connection = Connection::new();
    connection.local_ip = CLIENT;
    connection.local_port = CLIENT_PORT;
    connection.connect(SERVER, SERVER_PORT, 0, 1000);

    assert!(connection.poll(499).is_none());
    let first = connection.poll(500).expect("first retransmission");
    assert_eq!(first.flags, FLAG_SYN);
    assert_eq!(first.sequence, 1000);
    assert_eq!(connection.retries(), 1);

    let mut now = 500u64;
    let mut rounds = 0usize;
    loop {
        now += tcp::RTO_MAX_MS;
        let retransmission = connection.poll(now);
        rounds += 1;
        if retransmission.is_none() {
            break;
        }
        assert!(rounds < 16, "retransmission must be bounded");
    }
    assert_eq!(connection.state, State::Closed);
    assert_eq!(connection.error(), Some(tcp::Error::Timeout));
    assert_eq!(connection.unacked_len(), 0);
    assert!(MAX_RETRIES >= 1);
}

// --- data -------------------------------------------------------------------

#[test]
fn in_order_data_is_delivered_and_acknowledged() {
    let mut connection = established();
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1001, FLAG_ACK, b"hello");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("data parses");
    let reaction = connection.on_segment(&parsed, 20);
    assert!(reaction.delivered);
    assert_eq!(connection.rcv_nxt(), 5006);
    assert_eq!(reaction.out.len(), 1);
    assert_eq!(reaction.out[0].flags, FLAG_ACK);
    assert_eq!(reaction.out[0].acknowledgement, 5006);

    let mut buffer = [0u8; 16];
    assert_eq!(connection.try_read(&mut buffer), 5);
    assert_eq!(&buffer[..5], b"hello");
    assert_eq!(connection.try_read(&mut buffer), 0);
}

#[test]
fn out_of_order_data_waits_in_the_window() {
    let mut connection = established();
    let ahead = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5006, 1001, FLAG_ACK, b"world");
    let parsed = Segment::parse(SERVER, CLIENT, &ahead).expect("segment parses");
    let reaction = connection.on_segment(&parsed, 20);
    assert!(!reaction.delivered);
    assert_eq!(connection.rcv_nxt(), 5001);
    // The gap is acknowledged so the peer retransmits from the right point.
    assert_eq!(reaction.out[0].acknowledgement, 5001);

    let gap = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1001, FLAG_ACK, b"hello");
    let parsed = Segment::parse(SERVER, CLIENT, &gap).expect("segment parses");
    let reaction = connection.on_segment(&parsed, 30);
    assert!(reaction.delivered);
    assert_eq!(connection.rcv_nxt(), 5011);

    let mut buffer = [0u8; 16];
    assert_eq!(connection.try_read(&mut buffer), 10);
    assert_eq!(&buffer[..10], b"helloworld");
}

#[test]
fn duplicate_segment_is_acknowledged_without_repeating_data() {
    let mut connection = established();
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1001, FLAG_ACK, b"hello");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("segment parses");
    connection.on_segment(&parsed, 20);
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("segment parses");
    let reaction = connection.on_segment(&parsed, 30);
    assert!(!reaction.delivered);
    assert_eq!(connection.rcv_nxt(), 5006);
    assert_eq!(reaction.out[0].acknowledgement, 5006);
    assert_eq!(connection.buffered(), 5);
}

#[test]
fn send_data_is_queued_and_retransmitted() {
    let mut connection = established();
    let segments = connection.write(b"ping", 20);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].sequence, 1001);
    assert_eq!(segments[0].payload, b"ping");
    assert_eq!(segments[0].flags & FLAG_PSH, FLAG_PSH);
    assert_eq!(connection.snd_nxt(), 1005);

    let ack = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1005, FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &ack).expect("ack parses");
    connection.on_segment(&parsed, 30);
    assert_eq!(connection.unacked_len(), 0);
    assert!(connection.poll(10_000).is_none());
}

// --- close and reset --------------------------------------------------------

#[test]
fn close_runs_fin_ack_and_time_wait() {
    let mut connection = established();
    let fin = connection.close(100);
    assert_eq!(fin.len(), 1);
    assert_eq!(fin[0].flags & FLAG_FIN, FLAG_FIN);
    assert_eq!(fin[0].sequence, 1001);
    assert_eq!(connection.state, State::FinWait1);
    assert_eq!(connection.snd_nxt(), 1002);

    let ack = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1002, FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &ack).expect("ack parses");
    connection.on_segment(&parsed, 200);
    assert_eq!(connection.state, State::FinWait2);

    let fin = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1002, FLAG_FIN | FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &fin).expect("fin parses");
    let reaction = connection.on_segment(&parsed, 300);
    assert_eq!(connection.state, State::TimeWait);
    assert_eq!(reaction.out[0].flags, FLAG_ACK);
    assert_eq!(connection.rcv_nxt(), 5002);

    assert!(connection.poll(300 + TIME_WAIT_MS - 1).is_none());
    connection.poll(300 + TIME_WAIT_MS);
    assert_eq!(connection.state, State::Closed);
}

#[test]
fn peer_close_moves_to_close_wait_then_last_ack() {
    let mut connection = established();
    let fin = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1001, FLAG_FIN | FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &fin).expect("fin parses");
    connection.on_segment(&parsed, 50);
    assert_eq!(connection.state, State::CloseWait);
    assert!(connection.peer_fin());

    let mut buffer = [0u8; 4];
    assert_eq!(connection.try_read(&mut buffer), 0);

    let fin = connection.close(60);
    assert_eq!(connection.state, State::LastAck);
    assert_eq!(fin.len(), 1);

    let ack = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5002, 1002, FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &ack).expect("ack parses");
    connection.on_segment(&parsed, 70);
    assert_eq!(connection.state, State::Closed);
}

#[test]
fn reset_after_handshake_ends_the_connection() {
    let mut connection = established();
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 5001, 1001, FLAG_RST, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("rst parses");
    connection.on_segment(&parsed, 40);
    assert_eq!(connection.state, State::Closed);
    assert_eq!(connection.error(), Some(tcp::Error::Reset));
}

#[test]
fn segment_for_no_connection_is_answered_with_reset() {
    let bytes = segment_bytes(SERVER, CLIENT, SERVER_PORT, CLIENT_PORT, 7000, 8000, FLAG_SYN, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &bytes).expect("syn parses");
    let reset = Connection::reset_for(&parsed);
    assert_eq!(reset.flags, FLAG_RST | FLAG_ACK);
    assert_eq!(reset.sequence, 0);
    assert_eq!(reset.acknowledgement, 7001);
    assert_eq!(reset.remote_port, SERVER_PORT);
    assert_eq!(reset.local_port, CLIENT_PORT);
}

// --- socket table -----------------------------------------------------------

fn table() -> SocketTable {
    let mut table = SocketTable::new();
    table.set_local(CLIENT);
    table
}

#[test]
fn udp_socket_receives_its_port_only() {
    let mut table = table();
    let id = table.socket(socket::KIND_UDP).expect("socket");
    assert_eq!(table.bind(id, 7777), Ok(7777));
    let source = Endpoint::new(SERVER, 9999);
    assert!(table.on_udp(7777, source, b"hello"));
    assert!(!table.on_udp(7000, source, b"ignored"));

    let mut buffer = [0u8; 8];
    assert_eq!(table.try_recv(id, &mut buffer), Ok(5));
    assert_eq!(&buffer[..5], b"hello");
    assert_eq!(table.try_recv(id, &mut buffer), Err(Error::WouldBlock));
}

#[test]
fn udp_queue_is_bounded_and_counts_drops() {
    let mut table = table();
    let id = table.socket(socket::KIND_UDP).expect("socket");
    table.bind(id, 7777).expect("bind");
    for index in 0..(socket::QUEUE_DEPTH + 2) {
        assert!(table.on_udp(7777, Endpoint::new(SERVER, 9999), &[index as u8]));
    }
    assert_eq!(table.dropped(id), 2);
    let mut buffer = [0u8; 1];
    // The oldest entries were dropped, so the first byte read is the third.
    assert_eq!(table.try_recv(id, &mut buffer), Ok(1));
    assert_eq!(buffer[0], 2);
}

#[test]
fn udp_send_needs_a_peer() {
    let mut table = table();
    let id = table.socket(socket::KIND_UDP).expect("socket");
    table.bind(id, 7777).expect("bind");
    assert!(matches!(table.send(id, b"x", 0), Err(Error::NotConnected)));
    table.connect(id, Endpoint::new(SERVER, 53), 0).expect("connect");
    match table.send(id, b"x", 0) {
        Ok(socket::Send::Datagram {
            local_port,
            remote,
            payload,
        }) => {
            assert_eq!(local_port, 7777);
            assert_eq!(remote, Endpoint::new(SERVER, 53));
            assert_eq!(payload, b"x");
        }
        _ => panic!("expected a datagram"),
    }
}

#[test]
fn listener_accepts_a_child_and_resets_unknown_ports() {
    let mut table = table();
    let listener = table.socket(socket::KIND_TCP).expect("socket");
    table.bind(listener, 80).expect("bind");
    table.listen(listener, 4).expect("listen");
    assert_eq!(table.state(listener), Some(State::Listen));

    let syn = segment_bytes(SERVER, CLIENT, 12345, 80, 100, 0, FLAG_SYN, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &syn).expect("syn parses");
    let out = table.on_tcp(&parsed, 10);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].flags, FLAG_SYN | FLAG_ACK);
    assert_eq!(out[0].acknowledgement, 101);
    assert_eq!(table.accept(listener), Err(Error::WouldBlock));

    let syn_ack_sequence = out[0].sequence;
    let ack = segment_bytes(SERVER, CLIENT, 12345, 80, 101, syn_ack_sequence + 1, FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &ack).expect("ack parses");
    table.on_tcp(&parsed, 20);
    let child = table.accept(listener).expect("child is queued");
    assert_eq!(table.state(child), Some(State::Established));

    let stray = segment_bytes(SERVER, CLIENT, 23456, 81, 1, 0, FLAG_SYN, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &stray).expect("syn parses");
    let out = table.on_tcp(&parsed, 30);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].flags, FLAG_RST | FLAG_ACK);
}

#[test]
fn tcp_connect_and_refusal_through_the_table() {
    let mut table = table();
    let id = table.socket(socket::KIND_TCP).expect("socket");
    table.bind(id, CLIENT_PORT).expect("bind");
    let out = table
        .connect(id, Endpoint::new(SERVER, 80), 0)
        .expect("connect");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].flags, FLAG_SYN);
    assert_eq!(table.state(id), Some(State::SynSent));

    let rst = segment_bytes(SERVER, CLIENT, 80, CLIENT_PORT, 0, out[0].sequence + 1, FLAG_RST | FLAG_ACK, b"");
    let parsed = Segment::parse(SERVER, CLIENT, &rst).expect("rst parses");
    table.on_tcp(&parsed, 10);
    assert_eq!(table.take_error(id), Some(Error::Refused));
    assert_eq!(table.state(id), Some(State::Closed));
}

#[test]
fn icmp_port_unreachable_refuses_the_attempt() {
    let mut table = table();
    let id = table.socket(socket::KIND_TCP).expect("socket");
    table.bind(id, CLIENT_PORT).expect("bind");
    table.connect(id, Endpoint::new(SERVER, 80), 0).expect("connect");
    assert!(table.on_unreachable(SERVER, CLIENT_PORT));
    assert_eq!(table.take_error(id), Some(Error::Refused));
    assert!(!table.on_unreachable([192, 168, 0, 1], CLIENT_PORT));
}

#[test]
fn socket_table_is_bounded() {
    let mut table = table();
    for _ in 0..socket::MAX_SOCKETS {
        assert!(table.socket(socket::KIND_UDP).is_ok());
    }
    assert_eq!(table.socket(socket::KIND_TCP), Err(Error::NoTableSpace));
    assert_eq!(table.count(), socket::MAX_SOCKETS);
    assert_eq!(table.socket(9), Err(Error::InvalidSocket));
}
