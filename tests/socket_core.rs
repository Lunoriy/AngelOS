// Host checks for the pure socket table: TCP bind/listen/accept for two
// connections, UDP queues and peer filtering, socket pairs, options, shutdown,
// poll readiness and owner cleanup.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/linux_syscall.rs"]
mod linux_syscall;

#[path = "../kernel/src/net/tcp_core.rs"]
mod tcp_core;

#[path = "../kernel/src/net/socket_core.rs"]
mod socket_core;

use linux_syscall::{
    EADDRINUSE, EADDRNOTAVAIL, EBADF, ECONNREFUSED, EINVAL, EISCONN, EMFILE, ENOPROTOOPT,
    ENOTCONN, EOPNOTSUPP, EPIPE, IPPROTO_TCP, POLLIN, POLLNVAL, POLLOUT, SHUT_RD, SHUT_RDWR,
    SHUT_WR, SO_BROADCAST, SO_ERROR, SO_KEEPALIVE, SO_RCVBUF, SO_REUSEADDR, SO_SNDBUF, SO_TYPE,
    SOCK_DGRAM, SOCK_STREAM, SOL_SOCKET, TCP_NODELAY, SockAddrIn,
};
use socket_core::{
    ReadOutcome, SendOutcome, SocketKind, SocketTable, MAX_SOCKETS, UDP_QUEUE_MAX,
};
use tcp_core::{State, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN};

const LOCAL_IP: [u8; 4] = [10, 0, 2, 15];
const PEER_IP: [u8; 4] = [10, 0, 2, 2];

fn segment(
    source_ip: [u8; 4],
    source_port: u16,
    destination_ip: [u8; 4],
    destination_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut buffer = vec![0u8; 1500];
    let length = tcp_core::build_segment(
        &mut buffer,
        source_port,
        destination_port,
        sequence,
        acknowledgement,
        flags,
        tcp_core::DEFAULT_WINDOW,
        payload,
        source_ip,
        destination_ip,
    )
    .expect("segment fits");
    buffer.truncate(length);
    buffer
}

fn connected_listener(table: &mut SocketTable, port: u16) -> usize {
    let id = table
        .create(1, SocketKind::Tcp, false, LOCAL_IP)
        .expect("listener slot");
    table.bind(id, [0, 0, 0, 0], port, LOCAL_IP).expect("bind");
    table.listen(id, 4).expect("listen");
    id
}

#[test]
fn tcp_bind_conflicts_and_ephemeral_ports() {
    let mut table = SocketTable::new();
    let first = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    assert_eq!(
        table.bind(first, [192, 0, 2, 1], 80, LOCAL_IP),
        Err(EADDRNOTAVAIL)
    );
    assert_eq!(table.bind(first, [0, 0, 0, 0], 8080, LOCAL_IP), Ok(()));
    assert_eq!(table.bind(first, [0, 0, 0, 0], 8080, LOCAL_IP), Err(EINVAL));

    let second = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    assert_eq!(
        table.bind(second, [0, 0, 0, 0], 8080, LOCAL_IP),
        Err(EADDRINUSE)
    );
    let udp = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(
        table.bind(udp, [0, 0, 0, 0], 8080, LOCAL_IP),
        Ok(()),
        "UDP and TCP port spaces are separate"
    );
    let ephemeral = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    assert_eq!(table.bind(ephemeral, [0, 0, 0, 0], 0, LOCAL_IP), Ok(()));
    let name = table.getsockname(ephemeral).unwrap();
    assert!(name.port >= 49152, "ephemeral port is in the private range");
    assert_eq!(name.address, LOCAL_IP);
    assert_eq!(table.bind(999, [0, 0, 0, 0], 0, LOCAL_IP), Err(EBADF));
}

#[test]
fn tcp_listener_accepts_two_connections_in_fifo_order() {
    let mut table = SocketTable::new();
    let listener = connected_listener(&mut table, 8080);

    let syn_one = segment(
        PEER_IP,
        40000,
        LOCAL_IP,
        8080,
        100,
        0,
        FLAG_SYN,
        &[],
    );
    let reply_one = table
        .handle_segment(PEER_IP, LOCAL_IP, &syn_one)
        .expect("first SYN-ACK");
    assert_eq!(reply_one.flags, FLAG_SYN | FLAG_ACK);
    assert!(reply_one.core.send_seq != 0);
    let ack_one = segment(
        PEER_IP,
        40000,
        LOCAL_IP,
        8080,
        101,
        reply_one.core.send_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &ack_one).is_none());

    let syn_two = segment(
        PEER_IP,
        40001,
        LOCAL_IP,
        8080,
        200,
        0,
        FLAG_SYN,
        &[],
    );
    let reply_two = table
        .handle_segment(PEER_IP, LOCAL_IP, &syn_two)
        .expect("second SYN-ACK");
    let ack_two = segment(
        PEER_IP,
        40001,
        LOCAL_IP,
        8080,
        201,
        reply_two.core.send_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &ack_two).is_none());

    assert_eq!(table.poll_events(listener) & POLLIN, POLLIN);
    let (first, first_peer) = table.accept_ready(listener).unwrap().expect("first accept");
    assert_eq!(first_peer.port, 40000);
    assert_eq!(first_peer.address, PEER_IP);
    let (second, second_peer) = table.accept_ready(listener).unwrap().expect("second accept");
    assert_eq!(second_peer.port, 40001);
    assert!(table.accept_ready(listener).unwrap().is_none());
    assert_eq!(table.poll_events(listener) & POLLIN, 0);
    assert!(table.get(first).unwrap().parent_listener.is_none());

    let payload = b"hello";
    let data_one = segment(
        PEER_IP,
        40000,
        LOCAL_IP,
        8080,
        101,
        reply_one.core.send_seq.wrapping_add(1),
        FLAG_PSH | FLAG_ACK,
        payload,
    );
    let ack = table.handle_segment(PEER_IP, LOCAL_IP, &data_one).unwrap();
    assert_eq!(ack.flags, FLAG_ACK);
    assert_eq!(data_two_len(&table, second), 0);
    let mut buffer = [0u8; 32];
    match table.try_recv(first, &mut buffer).unwrap() {
        ReadOutcome::Data { amount, source } => {
            assert_eq!(amount, payload.len());
            assert_eq!(&buffer[..amount], payload);
            assert_eq!(source, Some(SockAddrIn { port: 40000, address: PEER_IP }));
        }
        other => panic!("expected data, got {other:?}"),
    }
    assert_eq!(table.poll_events(first) & POLLOUT, POLLOUT);
    assert_eq!(table.getpeername(first).unwrap().port, 40000);
    assert_eq!(
        table.getsockname(first).unwrap(),
        SockAddrIn { port: 8080, address: LOCAL_IP }
    );

    let data_two = segment(
        PEER_IP,
        40001,
        LOCAL_IP,
        8080,
        201,
        reply_two.core.send_seq.wrapping_add(1),
        FLAG_PSH | FLAG_ACK,
        b"second",
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &data_two).is_some());
    assert!(matches!(
        table.try_recv(second, &mut buffer).unwrap(),
        ReadOutcome::Data { amount: 6, .. }
    ));
    assert_eq!(&buffer[..6], b"second");

    let fin_one = segment(
        PEER_IP,
        40000,
        LOCAL_IP,
        8080,
        106,
        reply_one.core.send_seq.wrapping_add(1),
        FLAG_FIN | FLAG_ACK,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &fin_one).is_some());
    assert_eq!(table.poll_events(first) & POLLIN, POLLIN);
    assert_eq!(table.try_recv(first, &mut buffer).unwrap(), ReadOutcome::Eof);
}

fn data_two_len(table: &SocketTable, id: usize) -> usize {
    table.get(id).map(|entry| entry.recv_buf.len()).unwrap_or(0)
}

#[test]
fn tcp_rejects_invalid_operations_and_handles_rst_and_shutdown() {
    let mut table = SocketTable::new();
    let listener = connected_listener(&mut table, 8080);
    assert_eq!(table.listen(listener, 8), Ok(()));
    assert_eq!(table.get(listener).unwrap().backlog, 8);
    let plain = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    assert_eq!(table.accept_ready(plain), Err(EINVAL));
    let udp = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(table.listen(udp, 1), Err(EOPNOTSUPP));
    assert_eq!(table.accept_ready(udp), Err(EOPNOTSUPP));

    let client = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    let isn = table
        .begin_tcp_connect(client, PEER_IP, 80, LOCAL_IP, 10)
        .unwrap();
    assert_eq!(table.get(client).unwrap().core.state, State::SynSent);
    assert!(table.syn_retransmit_due(10 + 499).is_none());
    let retry = table.syn_retransmit_due(10 + 500).expect("retransmit due");
    assert_eq!(retry.send_seq, isn);
    assert_eq!(
        table.begin_tcp_connect(client, PEER_IP, 80, LOCAL_IP, 1000),
        Err(linux_syscall::EALREADY)
    );

    let synack = segment(
        PEER_IP,
        80,
        LOCAL_IP,
        client_port(&table, client),
        500,
        isn.wrapping_add(1),
        FLAG_SYN | FLAG_ACK,
        &[],
    );
    let reply = table.handle_segment(PEER_IP, LOCAL_IP, &synack).unwrap();
    assert_eq!(reply.flags, FLAG_ACK);
    assert_eq!(table.get(client).unwrap().core.state, State::Established);
    assert_eq!(
        table.begin_tcp_connect(client, PEER_IP, 80, LOCAL_IP, 2000),
        Err(EISCONN)
    );
    let (core, sequence, acknowledgement) = table.tcp_send_info(client).unwrap();
    assert_eq!(sequence, core.send_seq);
    assert_eq!(acknowledgement, core.recv_seq);
    assert!(table.tcp_advance_send(client, 4));
    assert_eq!(
        table.tcp_send_info(client).unwrap().1,
        core.send_seq.wrapping_add(4)
    );
    assert_eq!(table.get_option(client, SOL_SOCKET, SO_ERROR), Ok(0));
    assert_eq!(
        table.getpeername(client),
        Ok(SockAddrIn { port: 80, address: PEER_IP })
    );

    let fin = table.shutdown(client, SHUT_WR).unwrap().unwrap();
    assert_eq!(fin.send_seq, core.send_seq.wrapping_add(4));
    assert!(table.shutdown(client, SHUT_WR).unwrap().is_none());
    assert!(matches!(table.tcp_send_info(client), Err(EPIPE)));
    assert!(matches!(table.shutdown(client, 9), Err(EINVAL)));
    assert!(matches!(table.shutdown(client, SHUT_RD), Ok(None)));
    assert_eq!(
        table.try_recv(client, &mut [0u8; 4]).unwrap(),
        ReadOutcome::Eof
    );

    let refused = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    let refused_isn = table
        .begin_tcp_connect(refused, PEER_IP, 81, LOCAL_IP, 0)
        .unwrap();
    let rst = segment(
        PEER_IP,
        81,
        LOCAL_IP,
        client_port(&table, refused),
        700,
        refused_isn.wrapping_add(1),
        FLAG_RST,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &rst).is_none());
    assert_eq!(table.get(refused).unwrap().core.state, State::Closed);
    assert_eq!(
        table.get(refused).unwrap().core.error,
        Some(ECONNREFUSED)
    );
    assert_eq!(
        table.get_option(refused, SOL_SOCKET, SO_ERROR),
        Ok(ECONNREFUSED as i32)
    );
    assert_eq!(table.get_option(refused, SOL_SOCKET, SO_ERROR), Ok(0));
    assert_eq!(table.poll_events(refused) & POLLIN, POLLIN);
    assert!(matches!(table.shutdown(refused, SHUT_RDWR), Err(ENOTCONN)));

    let failed_udp = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert!(matches!(table.shutdown(failed_udp, SHUT_RDWR), Err(ENOTCONN)));
    assert_eq!(table.connect_udp(udp, PEER_IP, 53, LOCAL_IP), Ok(()));
    assert!(matches!(table.shutdown(udp, SHUT_RDWR), Ok(None)));
}

fn client_port(table: &SocketTable, id: usize) -> u16 {
    table.get(id).unwrap().core.local_port
}

#[test]
fn udp_delivery_peer_filter_and_queue_limit() {
    let mut table = SocketTable::new();
    let socket = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(table.get_option(socket, SOL_SOCKET, SO_TYPE), Ok(SOCK_DGRAM as i32));
    assert_eq!(
        table.getpeername(socket),
        Err(ENOTCONN)
    );
    assert_eq!(table.bind(socket, [0, 0, 0, 0], 5000, LOCAL_IP), Ok(()));
    assert!(table.poll_events(socket) & POLLOUT != 0);
    assert_eq!(table.poll_events(socket) & POLLIN, 0);
    assert_eq!(
        table.try_recv(socket, &mut [0u8; 16]).unwrap(),
        ReadOutcome::WouldBlock
    );

    assert!(table.handle_udp([10, 0, 2, 2], 7000, 5000, b"one"));
    assert!(table.handle_udp([10, 0, 2, 3], 7001, 5000, b"two"));
    assert_eq!(table.poll_events(socket) & POLLIN, POLLIN);
    let mut buffer = [0u8; 16];
    match table.try_recv(socket, &mut buffer).unwrap() {
        ReadOutcome::Data { amount, source } => {
            assert_eq!(amount, 3);
            assert_eq!(&buffer[..3], b"one");
            assert_eq!(
                source,
                Some(SockAddrIn { port: 7000, address: [10, 0, 2, 2] })
            );
        }
        other => panic!("expected UDP data, got {other:?}"),
    }
    match table.try_recv(socket, &mut buffer).unwrap() {
        ReadOutcome::Data { amount, .. } => {
            assert_eq!(amount, 3);
            assert_eq!(&buffer[..3], b"two");
        }
        other => panic!("expected second UDP datagram, got {other:?}"),
    }
    assert_eq!(
        table.try_recv(socket, &mut buffer).unwrap(),
        ReadOutcome::WouldBlock
    );

    assert_eq!(table.connect_udp(socket, [10, 0, 2, 2], 7000, LOCAL_IP), Ok(()));
    assert_eq!(
        table.getpeername(socket),
        Ok(SockAddrIn { port: 7000, address: [10, 0, 2, 2] })
    );
    assert!(!table.handle_udp([10, 0, 2, 3], 7001, 5000, b"wrong peer"));
    assert!(table.handle_udp([10, 0, 2, 2], 7000, 5000, b"good peer"));
    match table.try_recv(socket, &mut buffer).unwrap() {
        ReadOutcome::Data { amount, .. } => {
            assert_eq!(amount, 9);
            assert_eq!(&buffer[..9], b"good peer");
        }
        other => panic!("expected connected peer datagram, got {other:?}"),
    }

    let mut queued = 0usize;
    for index in 0..(UDP_QUEUE_MAX + 3) {
        if table.handle_udp([10, 0, 2, 2], 7000, 5000, &[index as u8]) {
            queued += 1;
        }
    }
    assert_eq!(queued, UDP_QUEUE_MAX);
    for _ in 0..UDP_QUEUE_MAX {
        assert!(matches!(
            table.try_recv(socket, &mut buffer).unwrap(),
            ReadOutcome::Data { amount: 1, .. }
        ));
    }
    assert_eq!(
        table.try_recv(socket, &mut buffer).unwrap(),
        ReadOutcome::WouldBlock
    );

    let unbound = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    let port = table.ensure_udp_bound(unbound, LOCAL_IP).unwrap();
    assert!(port >= 49152);
    assert_eq!(table.ensure_udp_bound(unbound, LOCAL_IP), Ok(port));
    assert!(table.handle_udp(PEER_IP, 9000, port, &[]));
    match table.try_recv(unbound, &mut [0u8; 8]).unwrap() {
        ReadOutcome::Data { amount, .. } => assert_eq!(amount, 0),
        other => panic!("zero-length UDP datagram failed: {other:?}"),
    }
    assert_eq!(table.get(socket).unwrap().core.local_port, 5000);
}

#[test]
fn socket_pair_exchange_shutdown_and_release() {
    let mut table = SocketTable::new();
    let (first, second) = table.create_pair(1, false, LOCAL_IP).unwrap();
    assert_eq!(table.poll_events(first) & POLLOUT, POLLOUT);
    assert_eq!(
        table.pair_send_try(first, b"pair").unwrap(),
        SendOutcome::Data(4)
    );
    assert_eq!(table.poll_events(second) & POLLIN, POLLIN);
    let mut buffer = [0u8; 8];
    match table.try_recv(second, &mut buffer).unwrap() {
        ReadOutcome::Data { amount, source } => {
            assert_eq!(amount, 4);
            assert_eq!(&buffer[..4], b"pair");
            assert_eq!(source, None);
        }
        other => panic!("expected pair data, got {other:?}"),
    }
    assert_eq!(table.get_option(first, SOL_SOCKET, SO_TYPE), Ok(SOCK_STREAM as i32));
    assert_eq!(table.getsockname(first), Err(EOPNOTSUPP));
    assert_eq!(table.getpeername(first), Err(EOPNOTSUPP));

    assert!(matches!(table.shutdown(first, SHUT_WR), Ok(None)));
    assert_eq!(table.try_recv(second, &mut buffer).unwrap(), ReadOutcome::Eof);
    assert_eq!(table.pair_send_try(first, b"no").unwrap_err(), EPIPE);
    assert_eq!(
        table.pair_send_try(second, b"back").unwrap(),
        SendOutcome::Data(4)
    );
    assert!(matches!(
        table.try_recv(first, &mut buffer).unwrap(),
        ReadOutcome::Data { amount: 4, .. }
    ));

    let closed = table.release(first);
    assert_eq!(closed.len(), 1);
    assert_eq!(table.pair_send_try(second, b"x"), Err(EPIPE));
    assert_eq!(table.try_recv(second, &mut buffer).unwrap(), ReadOutcome::Eof);
    assert_eq!(table.poll_events(first), POLLNVAL);
    let closed = table.release(second);
    assert_eq!(closed.len(), 1);
    assert_eq!(table.release(second).len(), 0);
}

#[test]
fn options_and_unsupported_values() {
    let mut table = SocketTable::new();
    let tcp = table.create(1, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    let udp = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_TYPE), Ok(SOCK_STREAM as i32));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_REUSEADDR, 1), Ok(()));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_REUSEADDR), Ok(1));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_KEEPALIVE, 1), Ok(()));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_KEEPALIVE), Ok(1));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_BROADCAST, 1), Ok(()));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_BROADCAST), Ok(1));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_SNDBUF, 8192), Ok(()));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_SNDBUF), Ok(8192));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_RCVBUF, 4096), Ok(()));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, SO_RCVBUF), Ok(4096));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_SNDBUF, 0), Err(EINVAL));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_RCVBUF, -1), Err(EINVAL));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_ERROR, 1), Err(ENOPROTOOPT));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, SO_TYPE, 1), Err(ENOPROTOOPT));
    assert_eq!(table.set_option(tcp, SOL_SOCKET, 99, 1), Err(ENOPROTOOPT));
    assert_eq!(table.set_option(tcp, 99, 1, 1), Err(ENOPROTOOPT));
    assert_eq!(table.set_option(tcp, IPPROTO_TCP as i32, TCP_NODELAY, 1), Ok(()));
    assert_eq!(table.get_option(tcp, IPPROTO_TCP as i32, TCP_NODELAY), Ok(1));
    assert_eq!(table.set_option(udp, IPPROTO_TCP as i32, TCP_NODELAY, 1), Err(ENOPROTOOPT));
    assert_eq!(table.get_option(udp, IPPROTO_TCP as i32, TCP_NODELAY), Err(ENOPROTOOPT));
    assert_eq!(table.get_option(tcp, SOL_SOCKET, 99), Err(ENOPROTOOPT));
    assert_eq!(table.get_option(tcp, 99, 1), Err(ENOPROTOOPT));
    assert_eq!(table.get_option(999, SOL_SOCKET, SO_TYPE), Err(EBADF));

    assert_eq!(
        table.getsockname(tcp),
        Ok(SockAddrIn { port: 0, address: [0, 0, 0, 0] })
    );
    assert_eq!(table.getpeername(tcp), Err(ENOTCONN));
    assert_eq!(table.bind(tcp, [0, 0, 0, 0], 0, LOCAL_IP), Ok(()));
    let name = table.getsockname(tcp).unwrap();
    assert_eq!(name.address, LOCAL_IP);
    assert!(name.port >= 49152);

    let mut full = SocketTable::new();
    for _ in 0..MAX_SOCKETS {
        full.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    }
    assert_eq!(full.create(1, SocketKind::Pair, false, LOCAL_IP), Err(EMFILE));
    assert_eq!(full.create_pair(1, false, LOCAL_IP), Err(EMFILE));
}

#[test]
fn release_owner_cleans_all_sockets_and_keeps_accepted_children() {
    let mut table = SocketTable::new();
    let listener = table.create(7, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    table.bind(listener, [0, 0, 0, 0], 8080, LOCAL_IP).unwrap();
    table.listen(listener, 4).unwrap();
    let syn = segment(PEER_IP, 40000, LOCAL_IP, 8080, 100, 0, FLAG_SYN, &[]);
    let reply = table.handle_segment(PEER_IP, LOCAL_IP, &syn).unwrap();
    let ack = segment(
        PEER_IP,
        40000,
        LOCAL_IP,
        8080,
        101,
        reply.core.send_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &ack).is_none());
    let (child, _) = table.accept_ready(listener).unwrap().unwrap();

    let syn_pending = segment(PEER_IP, 40001, LOCAL_IP, 8080, 200, 0, FLAG_SYN, &[]);
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &syn_pending).is_some());
    let (_first, _second) = table.create_pair(7, false, LOCAL_IP).unwrap();
    let udp = table.create(7, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(table.bind(udp, [0, 0, 0, 0], 9000, LOCAL_IP), Ok(()));

    let closed = table.release_owner(7);
    assert!(closed.len() >= 2);
    for slot in core_slots(&table) {
        assert!(slot.is_none());
    }
    assert!(table.get(child).is_none(), "accepted child still had the listener owner");
    assert!(table.get(udp).is_none());

    let rebound = table.create(8, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    assert_eq!(table.bind(rebound, [0, 0, 0, 0], 8080, LOCAL_IP), Ok(()));

    let owner_two = table.create(9, SocketKind::Tcp, false, LOCAL_IP).unwrap();
    table.bind(owner_two, [0, 0, 0, 0], 8081, LOCAL_IP).unwrap();
    table.listen(owner_two, 2).unwrap();
    let syn = segment(PEER_IP, 41000, LOCAL_IP, 8081, 300, 0, FLAG_SYN, &[]);
    let reply = table.handle_segment(PEER_IP, LOCAL_IP, &syn).unwrap();
    let ack = segment(
        PEER_IP,
        41000,
        LOCAL_IP,
        8081,
        301,
        reply.core.send_seq.wrapping_add(1),
        FLAG_ACK,
        &[],
    );
    assert!(table.handle_segment(PEER_IP, LOCAL_IP, &ack).is_none());
    let (accepted, _) = table.accept_ready(owner_two).unwrap().unwrap();
    let closed = table.release(owner_two);
    assert_eq!(closed.len(), 1);
    assert!(table.get(owner_two).is_none());
    assert!(table.get(accepted).is_some());
    table.release(accepted);
}

fn core_slots(table: &SocketTable) -> &[Option<socket_core::SocketEntry>; MAX_SOCKETS] {
    &table.slots
}

#[test]
fn poll_reports_readiness_and_invalid_descriptors() {
    let mut table = SocketTable::new();
    assert_eq!(table.poll_events(MAX_SOCKETS + 1), POLLNVAL);
    let listener = connected_listener(&mut table, 8080);
    assert_eq!(table.poll_events(listener), 0);
    let syn = segment(PEER_IP, 40000, LOCAL_IP, 8080, 100, 0, FLAG_SYN, &[]);
    let _ = table.handle_segment(PEER_IP, LOCAL_IP, &syn).unwrap();
    let synack_seq = table
        .slots
        .iter()
        .filter_map(|slot| slot.as_ref())
        .find(|entry| entry.parent_listener == Some(listener))
        .map(|entry| entry.core.send_seq)
        .unwrap()
        + 1;
    let ack = segment(PEER_IP, 40000, LOCAL_IP, 8080, 101, synack_seq, FLAG_ACK, &[]);
    let _ = table.handle_segment(PEER_IP, LOCAL_IP, &ack);
    assert_eq!(table.poll_events(listener) & POLLIN, POLLIN);

    let udp = table.create(1, SocketKind::Udp, false, LOCAL_IP).unwrap();
    assert_eq!(table.poll_events(udp), POLLOUT);
    table.bind(udp, [0, 0, 0, 0], 9001, LOCAL_IP).unwrap();
    assert!(table.handle_udp(PEER_IP, 7000, 9001, b"x"));
    assert_eq!(table.poll_events(udp), POLLIN | POLLOUT);
    let mut out = [0u8; 8];
    let _ = table.try_recv(udp, &mut out);
    assert_eq!(table.poll_events(udp), POLLOUT);
    assert_eq!(table.connect_udp(udp, PEER_IP, 7000, LOCAL_IP), Ok(()));
    assert!(matches!(table.shutdown(udp, SHUT_RDWR), Ok(None)));
    assert_eq!(table.poll_events(udp) & POLLIN, POLLIN);
    assert_eq!(table.poll_events(udp) & POLLOUT, 0);
}
