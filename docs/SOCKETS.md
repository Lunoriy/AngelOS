# User-space sockets

Linux-ABI processes can use the standard socket calls:

- 41 `socket`, 42 `connect`, 43 `accept`, 44 `sendto`, 45 `recvfrom`,
  46 `sendmsg`, 47 `recvmsg`, 48 `shutdown`, 49 `bind`, 50 `listen`,
  51 `getsockname`, 52 `getpeername`, 53 `socketpair`, 54 `setsockopt`,
  55 `getsockopt`.
- 7 `poll` and 23 `select` wait on socket descriptors with millisecond or
  timeval timeouts.
- Existing `read`, `write` and `close` work on socket descriptors.

`kernel/src/net/socket_core.rs` holds the single socket table: one slot per
socket descriptor, owned by the process that created it. It binds TCP and UDP
endpoints to ports, tracks TCP connections and listener accept queues, stores
UDP datagrams, and connects `AF_UNIX` socket pairs. Process exit releases every
socket owned by that process and sends a best-effort FIN for established TCP
connections.

`kernel/src/net/socket.rs` wraps the table with frame transmit, received
segment and datagram delivery, SYN retry ticks, and scheduler waits.
Non-blocking sockets return the Linux errno (`EINPROGRESS`, `EALREADY`,
`EAGAIN`, `ENOTCONN`, `EADDRINUSE`, `EAFNOSUPPORT` and others). Blocking TCP
connect, accept, send and receive poll the network and sleep the process
between tries; blocking connect times out after 5 seconds.

IPv4 TCP and UDP use the configured address (default `10.0.2.15/24`, gateway
`10.0.2.2`). `socketpair` accepts `AF_UNIX` stream and datagram pairs. IPv6,
routing tables and multicast options are not supported.

The guest probe is `user/socket-probe.c`, built as the embedded
`/system/bin/socket-probe`. It prints PASS or FAIL per step and uses only
`10.0.2.2` and ports 47201-47205 through QEMU user networking. Run the host
proof with `bash scripts/socket-probe-proof.sh`; host tests are
`tests/socket_core.rs` and `tests/socket_syscalls.rs`.
