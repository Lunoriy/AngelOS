# AngelOS! network architecture — UDP, TCP and the socket surface

Status: M6b. On top of the M6a Ethernet/ARP/IPv4/ICMP layer this slice adds UDP,
a real TCP connection state machine and a socket table, and defines where the
descriptor layer attaches to it. The device path is unchanged: one Intel e1000,
polled receive, no interrupts.

Files:

| file | role |
| --- | --- |
| `kernel/src/net/checksum.rs` | one's-complement accumulator and the IPv4 pseudo header |
| `kernel/src/net/udp.rs` | UDP header, checksum, parse and build |
| `kernel/src/net/tcp.rs` | segment parse/build, sequence arithmetic, the state machine |
| `kernel/src/net/socket.rs` | socket table: ports, queues, accept backlog, errors |
| `kernel/src/net/sockfd.rs` | kernel glue: locking, transmit, blocking calls, receive hooks |
| `kernel/src/net/mod.rs` | IPv4 protocol demultiplexer and counters |
| `kernel/src/net/tests.rs` | in-kernel suite that runs on every boot |

## Packet flow

```text
TX: socket -> sockfd -> ethernet::write -> ipv4::write -> udp::write | tcp::write_segment
    -> e1000::transmit

RX: e1000::receive -> net::poll -> ethernet::parse -> ipv4::parse
    -> ICMP: icmp::parse (echo) | icmp::parse_unreachable (errors)
    -> UDP:  udp::parse  -> sockfd::on_udp -> socket::on_udp -> socket queue
    -> TCP:  tcp::Segment::parse -> sockfd::on_tcp -> socket::on_tcp
             -> tcp::Connection::on_segment -> segments to transmit
```

The receive path never takes the socket lock and then waits: it takes it, applies
one segment, drops it, and only then transmits the answer. That ordering is what
keeps the blocking calls deadlock-free.

## UDP

- The header is the 8-byte RFC 768 form. `parse` rejects a datagram shorter than
  the header, a length field below 8, and a length field past the bytes the IPv4
  layer handed in.
- The checksum covers the IPv4 pseudo header (addresses, protocol, UDP length)
  and the whole datagram, which is why `udp::parse` needs both addresses.
- A checksum field of zero means "the sender did not compute one". IPv4 allows
  it, so the datagram is accepted and the `unchecked` flag is set instead of
  pretending it was verified.
- A non-zero checksum that does not verify is dropped and counted. Nothing above
  the transport sees it.
- A computed checksum of zero is transmitted as `0xFFFF`, the documented way to
  keep zero meaning "not computed".
- Demultiplexing: one bound socket per port. A socket that was `connect`ed also
  matches the peer address, so an unrelated sender cannot fill its queue.
- Each socket holds four datagrams of up to 512 bytes. When the queue is full the
  oldest datagram is dropped and counted; a slow reader costs datagrams, never
  memory.
- No ICMP errors are generated for an unbound port. The datagram is counted as
  unmatched and dropped; a sender that needs to detect that uses a TCP connect or
  its own timeout. This is a stated limit, not an oversight.

## TCP

### Sequence numbers

All comparisons use the RFC 793 signed difference (`(a - b) as i32 < 0`), so the
space wraps correctly: `seq_lt(0xFFFF_FFFF, 0)` is true. The initial sequence
number is a counter (`0x2000_0000` plus 65536 per connection), not a random
value, because this kernel has no entropy source yet. That is a known weakness
against off-path injection.

### States and transitions

| state | entered by | leaves to |
| --- | --- | --- |
| `CLOSED` | start, reset, retry limit, TIME_WAIT expiry | `SYN-SENT` (connect), `LISTEN` |
| `LISTEN` | listen | child connection on SYN |
| `SYN-SENT` | connect, SYN sent | `ESTABLISHED` on SYN-ACK, `CLOSED` on RST (refused) or timeout |
| `SYN-RECEIVED` | listener accepted a SYN, SYN-ACK sent | `ESTABLISHED` on ACK |
| `ESTABLISHED` | handshake done | `FIN-WAIT-1` (our FIN), `CLOSE-WAIT` (peer FIN), `CLOSED` (RST) |
| `FIN-WAIT-1` | our FIN sent | `FIN-WAIT-2` (FIN acked), `CLOSING` (peer FIN first) |
| `FIN-WAIT-2` | our FIN acked | `TIME-WAIT` on peer FIN |
| `CLOSING` | peer FIN before our FIN was acked | `TIME-WAIT` when our FIN is acked |
| `CLOSE-WAIT` | peer FIN received | `LAST-ACK` when we close |
| `LAST-ACK` | our FIN sent after CLOSE-WAIT | `CLOSED` when acked |
| `TIME-WAIT` | final ACK sent | `CLOSED` after 4 s |

### Handshake and retransmission

- Active open sends SYN with the chosen ISS and moves to `SYN-SENT`. SYN-ACK with
  an acceptable ACK sets `rcv_nxt = seq + 1`, `snd_una = ack`, moves to
  `ESTABLISHED` and sends the third segment.
- Passive open: a segment for a listening port with SYN and without ACK or RST
  creates a **new** connection object with its own ISS, answers SYN-ACK, and
  leaves the listener listening.
- Every segment that consumes sequence numbers is queued in `unacked` (at most
  four). The timer retransmits the oldest one when `now - last_send >= rto`.
- The first timeout is 500 ms and doubles to 8 s. After five retries the
  connection moves to `CLOSED` with `Timeout`, so a silent peer costs about 16 s,
  not forever. A caller's own deadline normally fires first.
- An ACK covers every queued segment whose last sequence number it reaches; a
  fully acknowledged queue resets the retry count and the RTO.

### Data

- Sender: `Connection::write` cuts the buffer into segments of at most 536 bytes
  (the RFC 1122 minimum reassembly size), respects the peer window and stops when
  four segments are unacknowledged. The caller gets the segments to transmit and
  the count of bytes accepted.
- Receiver: data at `rcv_nxt` is appended and acknowledged. Data before
  `rcv_nxt` is a retransmission; the already-received prefix is dropped, any new
  tail is kept. Data after `rcv_nxt` is held in a four-segment window and
  acknowledged with the current receive point; when the gap fills, the held
  segments are drained in order.
- There is no SACK, no window scaling, no timestamps and no urgent data. The
  advertised window is a fixed 4096 bytes and the receive buffer holds 8192.

### Close and reset

- `close` on `ESTABLISHED` sends FIN and enters `FIN-WAIT-1`. The entry stays in
  the table while the close runs so the FIN can be retransmitted; `tick` reclaims
  it when the state reaches `CLOSED` without an error.
- `TIME-WAIT` lasts 4 s, not the RFC 793 two minutes. Two minutes would hold a
  socket slot for too long in an 8-slot table; the shorter value is a deliberate
  trade and is documented rather than implied.
- A RST always ends the connection. Before the handshake it is reported as
  `Refused`, afterwards as `Reset`.
- A segment for no existing connection is answered with a RST (RFC 793 rules for
  the sequence and acknowledgement fields). That includes a SYN for a port that
  is not listening, which is what makes "connect to a closed port" fail instead
  of hang.
- A connection that ended with an error stays in the table until the caller reads
  the error or closes the socket, so a refusal is never turned into a stale id.

### ICMP errors

`icmp::parse_unreachable` accepts type 3 with a quoted IPv4 header and a quoted
UDP or TCP header. `net::handle_icmp_error` passes the quoted source address and
destination port to the socket table, which ends the matching attempt with
`Refused`. Every field is bounds-checked; a malformed quote is counted and
dropped. The stack does not emit ICMP errors of its own.

## Socket interface

A socket is identified by a `u32` id that indexes an eight-entry table. A file
descriptor is not a socket id: the descriptor layer keeps its own mapping and
passes the id back on every call. The calls are:

```text
socket(kind)                    kind 1 = TCP stream, 2 = UDP datagram
bind(id, port)                  port 0 picks an ephemeral port, returns the port
connect(id, address, port, ms)  UDP: records the peer; TCP: blocking handshake
listen(id, backlog)             TCP only, backlog clamped to 1..4
accept(id, ms)                  blocking; returns a child id and its peer
send(id, data)                  UDP needs a peer; TCP respects window and queue
recv(id, buffer, ms)            blocking; Ok(0) is end of stream for TCP
close(id)                       UDP frees at once; TCP sends FIN
```

Errors are a fixed enum with negative errno values (`Error::code`): `-9` bad
socket, `-11` no data yet, `-12` table full, `-90` datagram too long, `-98`
address in use, `-104` reset, `-106` already connected, `-107` not connected,
`-110` timeout, `-111` refused. `docs/api/syscalls.md` lists the syscall numbers
and the argument order the descriptor slice should use.

### Where the descriptor layer attaches

`kernel/src/net/sockfd.rs` is the whole interface. It owns the table lock and
exports:

```rust
socket(kind) -> Result<u32, Error>
bind(id, port) -> Result<u16, Error>
listen(id, backlog) -> Result<(), Error>
connect(id, address, port, timeout_ms) -> Result<(), Error>
accept(id, timeout_ms) -> Result<(u32, Option<Endpoint>), Error>
send(id, data) -> Result<usize, Error>
recv(id, buffer, timeout_ms) -> Result<usize, Error>
close(id) -> Result<(), Error>
service()            // timer work; call it from the shell loop or an idle hook
state(id), peer(id), report()   // diagnostics
```

The descriptor slice has to: keep a per-process table that maps a descriptor
number to either a file or a socket id, allocate descriptors above 2, call these
functions with the stored id, copy user buffers itself (with
`paging::user_range_ok`), and call `close` when a process exits so the slot is
released. Nothing in `sockfd.rs` writes to `process.rs` or `vfs.rs`.

## Timeouts and blocking behaviour

- `recv` and `accept` poll the link, check the deadline, and otherwise call
  `crate::sched::sleep_ms(1)`: the thread leaves the run queue, so a blocked read
  costs no CPU. The timeout is checked before every sleep, so no wait is
  unbounded.
- `connect` does the same and additionally services the retransmission timer.
  It ends on `ESTABLISHED`, on a reported error, or on its own deadline.
- Every timeout is clamped to 30 s. A timeout of 0 still allows one poll before
  the deadline check, so "non-blocking with a timeout of zero" behaves like a
  single attempt.
- Blocking calls re-enable interrupts through the scheduler sleep, so the timer
  and the receive path stay live while a process waits.

## Tests

Host tests (`host-tests/`, `scripts/test-net-host.sh`) compile the real
`packet.rs`, `ipv4.rs`, `checksum.rs`, `udp.rs`, `tcp.rs` and `socket.rs` for the
host and cover:

- the RFC 1071 worked example and a header vector for the Internet checksum;
- UDP checksum vectors computed outside the kernel, the zero-checksum rule, a
  wrong checksum, a wrong source address, and three bad length fields;
- sequence comparison and the handshake across `0xFFFF_FFFF`;
- the full handshake, a refusal by RST, retransmission with the timeout and the
  retry limit, in-order and out-of-order data, duplicate data, send queueing and
  acknowledgement, the FIN/ACK/`TIME-WAIT` close from both sides, reset, and the
  RST that answers an unmatched segment;
- the socket table: port demultiplexing, queue depth and drops, UDP send without
  a peer, listener acceptance of a child, unknown-port RST, connect plus
  refusal, ICMP unreachable, and the table bound.

The in-kernel suite (`[net] self-test` at boot) adds UDP and TCP checks, a
socket-table round trip, and one loopback datagram that prints
`[net] sock       udp loopback 5 bytes: PASS`.

`scripts/test.sh` now also asserts the boot socket line and the UDP loopback
line.

### What has not been run

The kernel build and QEMU were not available in the environment that produced
this slice. The host tests pass there; the in-kernel checks, the shell command and
the new `scripts/test.sh` assertions have not been executed, and the
`[net] self-test` total printed by the M6a documentation (66) is from the parent
branch, not from this one. Run `make build`, `scripts/test.sh` and
`scripts/test-net.sh` on a machine with the pinned toolchain and QEMU before
treating the boot path as verified.

## Limits

- Socket syscalls are **PLANNED**. The table and the calls exist; the descriptor
  table and `syscall.rs` dispatch belong to the descriptor slice and are not
  edited here.
- No loopback interface. The boot suite injects one real datagram into the
  receive path instead of pretending to have a loopback device.
- One client and one listener per connection pair; the accept backlog is a queue
  of ids, not a second table.
- A closed or failed TCP socket holds its slot until the caller observes the
  error or closes it.
- No congestion control, no Nagle, no keepalive, no path-MTU discovery, no
  selective acknowledgement, no window scaling, no timestamps.
- No RST rate limiting: a peer that floods segments for unknown ports floods
  resets back.
