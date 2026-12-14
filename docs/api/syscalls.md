# AngelOS! syscall interface

The boundary is documented in `kernel/src/syscall.rs`: the number is in `RAX`,
arguments are in `RDI`, `RSI`, `RDX`, `R10`, `R8`, `R9`, and the result is in
`RAX`. A negative value is an error. Calls 0 to 14 exist today and are described
in that file:

| number | call | arguments |
| --- | --- | --- |
| 0 | `SYS_WRITE` | fd, buffer, length |
| 1 | `SYS_READ` | fd, buffer, length |
| 2 | `SYS_EXIT` | code |
| 3 | `SYS_GETPID` | - |
| 4 | `SYS_YIELD` | - |
| 5 | `SYS_SLEEP` | milliseconds |
| 6 | `SYS_MMAP` | length, protection |
| 7 | `SYS_MUNMAP` | address, length |
| 8 | `SYS_SPAWN` | name pointer |
| 9 | `SYS_WAIT` | pid |
| 10 | `SYS_CLOSE` | fd |
| 11 | `SYS_SPAWN_ARGS` | name, argv, argc, envp, envc |
| 12 | `SYS_GETUID` | - |
| 13 | `SYS_GETGID` | - |
| 14 | `SYS_PROC_LIST` | buffer, count |

## Socket calls — PLANNED, reserved numbers 15 to 22

These numbers are reserved for the descriptor slice. The socket table and the
functions behind them exist in `kernel/src/net/sockfd.rs`; the dispatch entries
and the per-process descriptor table are **not wired yet**, and this table is the
contract for the two sides to meet on. If the descriptor slice picks other
numbers, this table and the constants move with it; the argument order and the
error values stay.

| number | call | `RDI` | `RSI` | `RDX` | `R10` | result |
| --- | --- | --- | --- | --- | --- | --- |
| 15 | `SYS_SOCKET` | kind (1 = TCP, 2 = UDP) | - | - | - | descriptor, or error |
| 16 | `SYS_BIND` | descriptor | port (0 = ephemeral) | - | - | port, or error |
| 17 | `SYS_CONNECT` | descriptor | IPv4 address (network order) | port | timeout ms | 0, or error |
| 18 | `SYS_LISTEN` | descriptor | backlog (1..4) | - | - | 0, or error |
| 19 | `SYS_ACCEPT` | descriptor | timeout ms | - | - | child descriptor, or error |
| 20 | `SYS_SEND` | descriptor | buffer | length | - | bytes accepted, or error |
| 21 | `SYS_RECV` | descriptor | buffer | length | timeout ms | bytes read, 0 at end of stream, or error |
| 22 | `SYS_SOCKPEER` | descriptor | buffer (16 bytes) | - | - | 0, or error |

`SYS_SOCKPEER` writes the peer address (4 bytes) and port (2 bytes, big endian)
so a listener can report who arrived. It is optional for the first wiring; the
kernel side is `sockfd::peer`.

### Arguments and validation

- Buffers are user pointers. The descriptor slice validates them with
  `paging::user_range_ok` on the current root before it copies, exactly like
  `SYS_WRITE` does. The socket calls never dereference a user pointer themselves.
- `timeout_ms` is clamped to 30 s. `0` means one attempt and then the deadline
  check. A blocking call sleeps through the scheduler; it does not spin.
- `SYS_BIND` returns the port that was actually bound, so a caller that asked for
  an ephemeral port learns it.
- `SYS_SOCKET` allocates a socket id from the network table and a descriptor
  number from the process table. When either allocation fails the other is
  released before the error is returned.
- `SYS_CLOSE` on a socket descriptor must call `sockfd::close`; a TCP socket keeps
  its slot until the close finishes, and `sockfd::service` reclaims it.

### Error values

The negative errno numbers come from `net::socket::Error::code`:

| value | meaning |
| --- | --- |
| -9 | bad socket id or descriptor |
| -11 | no data yet (a non-blocking call) |
| -12 | socket table full |
| -90 | datagram longer than 512 bytes |
| -98 | address already in use |
| -104 | connection reset by peer |
| -106 | socket already connected |
| -107 | socket is not connected |
| -110 | timeout |
| -111 | connection refused |

`-1` (the generic `ERROR` constant in `syscall.rs`) stays reserved for argument
failures the descriptor layer detects itself, such as a buffer outside the
process address space.

### Not part of these calls

- No `sendto`/`recvfrom`: a UDP socket must be `connect`ed to send, and a bound
  socket receives from any peer it is not connected to. Adding them is a later
  slice.
- No `shutdown`, no `setsockopt`, no non-blocking flag, no `poll`/`select`. A
  timeout argument covers the common blocking case.
