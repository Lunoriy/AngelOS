/* Freestanding Linux x86-64 socket probe. No libc: every call is a raw Linux
   syscall. It talks only to the QEMU user-network host (10.0.2.2). */

typedef unsigned long u64;
typedef long i64;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;

#define SYS_read 0
#define SYS_write 1
#define SYS_close 3
#define SYS_poll 7
#define SYS_select 23
#define SYS_socket 41
#define SYS_connect 42
#define SYS_accept 43
#define SYS_sendto 44
#define SYS_recvfrom 45
#define SYS_sendmsg 46
#define SYS_recvmsg 47
#define SYS_shutdown 48
#define SYS_bind 49
#define SYS_listen 50
#define SYS_getsockname 51
#define SYS_getpeername 52
#define SYS_socketpair 53
#define SYS_setsockopt 54
#define SYS_getsockopt 55

#define EBADF 9
#define EAGAIN 11
#define EINVAL 22
#define EPIPE 32
#define ECONNRESET 104
#define ENOTSOCK 88
#define EDESTADDRREQ 89
#define EMSGSIZE 90
#define ENOPROTOOPT 92
#define EPROTONOSUPPORT 93
#define ESOCKTNOSUPPORT 94
#define EOPNOTSUPP 95
#define EAFNOSUPPORT 97
#define EADDRINUSE 98
#define EADDRNOTAVAIL 99
#define ENOTCONN 107
#define ETIMEDOUT 110
#define EINPROGRESS 115

#define AF_UNIX 1
#define AF_INET 2
#define AF_INET6 10
#define SOCK_STREAM 1
#define SOCK_DGRAM 2
#define SOCK_NONBLOCK 04000
#define SOCK_CLOEXEC 02000000
#define SOL_SOCKET 1
#define SO_REUSEADDR 2
#define SO_TYPE 3
#define SO_ERROR 4
#define SO_BROADCAST 6
#define SO_SNDBUF 7
#define SO_RCVBUF 8
#define SO_KEEPALIVE 9
#define TCP_NODELAY 1
#define IPPROTO_TCP 6
#define SHUT_RD 0
#define SHUT_WR 1
#define SHUT_RDWR 2
#define POLLIN 0x0001
#define POLLOUT 0x0004
#define POLLERR 0x0008
#define POLLHUP 0x0010
#define POLLNVAL 0x0020

#define HOST_TCP_PORT 47201
#define HOST_UDP_PORT 47202
#define GUEST_TCP_PORT 47203
#define HOST_CONTROL_PORT 47205
#define LOCAL_TEST_PORT 47206

#define LOCAL_IP_0 10
#define LOCAL_IP_1 0
#define LOCAL_IP_2 2
#define LOCAL_IP_3 15
#define HOST_IP_0 10
#define HOST_IP_1 0
#define HOST_IP_2 2
#define HOST_IP_3 2

struct sockaddr_in {
    u16 sin_family;
    u16 sin_port;
    u8 sin_addr[4];
    u8 sin_zero[8];
};

struct pollfd {
    int fd;
    short events;
    short revents;
};

struct timeval {
    i64 tv_sec;
    i64 tv_usec;
};

struct iovec {
    void *iov_base;
    u64 iov_len;
};

struct msghdr {
    void *msg_name;
    u32 msg_namelen;
    u32 __pad;
    void *msg_iov;
    u64 msg_iovlen;
    void *msg_control;
    u64 msg_controllen;
    int msg_flags;
    int __pad2;
};

_Static_assert(sizeof(struct sockaddr_in) == 16, "sockaddr_in is 16 bytes");
_Static_assert(sizeof(struct pollfd) == 8, "pollfd is 8 bytes");
_Static_assert(sizeof(struct timeval) == 16, "timeval is 16 bytes");
_Static_assert(sizeof(struct iovec) == 16, "iovec is 16 bytes");
_Static_assert(sizeof(struct msghdr) == 56, "msghdr is 56 bytes");

static inline long syscall1(long number, long a1) {
    long result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1)
                     : "rcx", "r11", "memory");
    return result;
}

static inline long syscall2(long number, long a1, long a2) {
    long result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1), "S"(a2)
                     : "rcx", "r11", "memory");
    return result;
}

static inline long syscall3(long number, long a1, long a2, long a3) {
    long result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1), "S"(a2), "d"(a3)
                     : "rcx", "r11", "memory");
    return result;
}

static inline long syscall6(
    long number, long a1, long a2, long a3, long a4, long a5, long a6) {
    long result;
    register long r10 __asm__("r10") = a4;
    register long r8 __asm__("r8") = a5;
    register long r9 __asm__("r9") = a6;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1), "S"(a2), "d"(a3), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return result;
}

static u64 cstr_len(const char *text) {
    u64 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static void raw_write(const char *text, u64 length) {
    while (length > 0) {
        long result = syscall3(SYS_write, 1, (long)text, (long)length);
        if (result <= 0) {
            return;
        }
        text += result;
        length -= (u64)result;
    }
}

static void write_str(const char *text) {
    raw_write(text, cstr_len(text));
}

static void write_dec(i64 value) {
    char buffer[24];
    u64 magnitude;
    if (value < 0) {
        raw_write("-", 1);
        magnitude = (u64)(-(value + 1)) + 1;
    } else {
        magnitude = (u64)value;
    }
    int cursor = 0;
    if (magnitude == 0) {
        raw_write("0", 1);
        return;
    }
    while (magnitude > 0) {
        buffer[cursor++] = (char)('0' + (magnitude % 10));
        magnitude /= 10;
    }
    while (cursor > 0) {
        cursor--;
        raw_write(&buffer[cursor], 1);
    }
}

static void zero_bytes(void *pointer, u64 length) {
    u8 *bytes = (u8 *)pointer;
    for (u64 index = 0; index < length; index++) {
        bytes[index] = 0;
    }
}

static int bytes_equal(const void *left, const void *right, u64 length) {
    const u8 *a = (const u8 *)left;
    const u8 *b = (const u8 *)right;
    for (u64 index = 0; index < length; index++) {
        if (a[index] != b[index]) {
            return 0;
        }
    }
    return 1;
}

static void fill_addr(
    struct sockaddr_in *address, u16 port, u8 a, u8 b, u8 c, u8 d) {
    zero_bytes(address, sizeof(*address));
    address->sin_family = AF_INET;
    address->sin_port = (u16)((port >> 8) | (port << 8));
    address->sin_addr[0] = a;
    address->sin_addr[1] = b;
    address->sin_addr[2] = c;
    address->sin_addr[3] = d;
}

static int addr_port(const struct sockaddr_in *address) {
    return (int)((u16)((address->sin_port >> 8) | (address->sin_port << 8)));
}

static int addr_is(const struct sockaddr_in *address, u8 a, u8 b, u8 c, u8 d) {
    return address->sin_family == AF_INET && address->sin_addr[0] == a
        && address->sin_addr[1] == b && address->sin_addr[2] == c
        && address->sin_addr[3] == d;
}

static int fail_result(const char *step, long result) {
    write_str("socket-probe: FAIL ");
    write_str(step);
    write_str(" result=");
    write_dec(result);
    write_str("\n");
    return 1;
}

static int fail_errno(const char *step, int error) {
    write_str("socket-probe: FAIL ");
    write_str(step);
    write_str(" errno=");
    write_dec(error);
    write_str("\n");
    return 1;
}

static int pass_step(const char *step) {
    write_str("socket-probe: PASS ");
    write_str(step);
    write_str("\n");
    return 0;
}

static long close_fd(long fd) {
    return syscall1(SYS_close, fd);
}

/* Returns 1 when ready, 0 on timeout, or a negative errno. */
static long poll_one(long fd, short events, int timeout_ms, short *revents) {
    struct pollfd entry;
    entry.fd = (int)fd;
    entry.events = events;
    entry.revents = 0;
    long result = syscall6(SYS_poll, (long)&entry, 1, timeout_ms, 0, 0, 0);
    if (result < 0) {
        return result;
    }
    if (revents != 0) {
        *revents = entry.revents;
    }
    if (result == 0) {
        return 0;
    }
    return 1;
}

/* Open a TCP connection without blocking, wait for POLLOUT and check SO_ERROR.
   Returns the connected descriptor or a negative errno. */
static long open_tcp_nonblocking(int port) {
    long fd = syscall3(SYS_socket, AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (fd < 0) {
        return fd;
    }
    struct sockaddr_in target;
    fill_addr(&target, (u16)port, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    long result = syscall3(SYS_connect, fd, (long)&target, (long)sizeof(target));
    if (result != -EINPROGRESS) {
        close_fd(fd);
        return result < 0 ? result : -EINVAL;
    }
    short revents = 0;
    result = poll_one(fd, POLLOUT, 5000, &revents);
    if (result < 0) {
        close_fd(fd);
        return result;
    }
    if (result == 0) {
        close_fd(fd);
        return -ETIMEDOUT;
    }
    if ((revents & (POLLOUT | POLLERR | POLLHUP)) == 0) {
        close_fd(fd);
        return -EINVAL;
    }
    int error_value = 0;
    u32 length = 4;
    result = syscall6(
        SYS_getsockopt, fd, SOL_SOCKET, SO_ERROR, (long)&error_value, (long)&length, 0);
    if (result < 0) {
        close_fd(fd);
        return result;
    }
    if (error_value != 0) {
        close_fd(fd);
        return -error_value;
    }
    return fd;
}

static long open_tcp_blocking(int port) {
    long fd = syscall3(SYS_socket, AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        return fd;
    }
    struct sockaddr_in target;
    fill_addr(&target, (u16)port, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    long result = syscall3(SYS_connect, fd, (long)&target, (long)sizeof(target));
    if (result < 0) {
        close_fd(fd);
        return result;
    }
    return fd;
}

static long send_stream(long fd, const void *data, u64 length) {
    const u8 *bytes = (const u8 *)data;
    u64 sent = 0;
    while (sent < length) {
        long result = syscall3(SYS_write, fd, (long)(bytes + sent), (long)(length - sent));
        if (result < 0) {
            return result;
        }
        if (result == 0) {
            return -EPIPE;
        }
        sent += (u64)result;
    }
    return (long)sent;
}

static long recv_stream(long fd, void *buffer, u64 length, int timeout_ms) {
    u8 *bytes = (u8 *)buffer;
    u64 received = 0;
    while (received < length) {
        short revents = 0;
        long ready = poll_one(fd, POLLIN, timeout_ms, &revents);
        if (ready < 0) {
            return ready;
        }
        if (ready == 0) {
            return -ETIMEDOUT;
        }
        if ((revents & (POLLIN | POLLHUP | POLLERR)) == 0) {
            return -EINVAL;
        }
        long result = syscall3(SYS_read, fd, (long)(bytes + received), (long)(length - received));
        if (result < 0) {
            return result;
        }
        if (result == 0) {
            return -ECONNRESET;
        }
        received += (u64)result;
    }
    return (long)received;
}

static int set_bit(u8 *set, int fd) {
    if (fd < 0 || fd >= 64) {
        return 0;
    }
    set[fd / 8] |= (u8)(1u << (fd % 8));
    return 1;
}

static int bit_is_set(const u8 *set, int fd) {
    if (fd < 0 || fd >= 64) {
        return 0;
    }
    return (set[fd / 8] & (u8)(1u << (fd % 8))) != 0;
}

static int step_tcp_nonblocking_connect_names(void) {
    static const char name[] = "tcp_nonblocking_connect_names";
    long fd = open_tcp_nonblocking(HOST_TCP_PORT);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    int error_value = -1;
    u32 length = 4;
    long result = syscall6(
        SYS_getsockopt, fd, SOL_SOCKET, SO_ERROR, (long)&error_value, (long)&length, 0);
    if (result < 0 || length != 4 || error_value != 0) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    struct sockaddr_in local;
    u32 local_length = (u32)sizeof(local);
    result = syscall3(SYS_getsockname, fd, (long)&local, (long)&local_length);
    if (result < 0 || local_length != sizeof(local)
        || !addr_is(&local, LOCAL_IP_0, LOCAL_IP_1, LOCAL_IP_2, LOCAL_IP_3)
        || addr_port(&local) == 0) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    struct sockaddr_in peer;
    u32 peer_length = (u32)sizeof(peer);
    result = syscall3(SYS_getpeername, fd, (long)&peer, (long)&peer_length);
    if (result < 0 || peer_length != sizeof(peer)
        || !addr_is(&peer, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3)
        || addr_port(&peer) != HOST_TCP_PORT) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_tcp_blocking_connect_echo(void) {
    static const char name[] = "tcp_blocking_connect_echo";
    static const char payload[] = "blocking-echo";
    long fd = open_tcp_blocking(HOST_TCP_PORT);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    u64 length = sizeof(payload) - 1;
    long result = send_stream(fd, payload, length);
    if (result != (long)length) {
        close_fd(fd);
        return fail_result(name, result);
    }
    char answer[32];
    result = recv_stream(fd, answer, length, 5000);
    if (result != (long)length || !bytes_equal(answer, payload, length)) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    result = syscall2(SYS_shutdown, fd, SHUT_WR);
    if (result != 0) {
        close_fd(fd);
        return fail_result(name, result);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_tcp_sendmsg_recvmsg(void) {
    static const char name[] = "tcp_sendmsg_recvmsg";
    static const char part_one[] = "sendmsg-";
    static const char part_two[] = "parts";
    long fd = open_tcp_nonblocking(HOST_TCP_PORT);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    struct iovec sent_iov[2];
    sent_iov[0].iov_base = (void *)part_one;
    sent_iov[0].iov_len = sizeof(part_one) - 1;
    sent_iov[1].iov_base = (void *)part_two;
    sent_iov[1].iov_len = sizeof(part_two) - 1;
    struct msghdr outgoing;
    zero_bytes(&outgoing, sizeof(outgoing));
    outgoing.msg_iov = sent_iov;
    outgoing.msg_iovlen = 2;
    long result = syscall3(SYS_sendmsg, fd, (long)&outgoing, 0);
    u64 total = (sizeof(part_one) - 1) + (sizeof(part_two) - 1);
    if (result != (long)total) {
        close_fd(fd);
        return fail_result(name, result);
    }
    char first[16];
    char second[16];
    zero_bytes(first, sizeof(first));
    zero_bytes(second, sizeof(second));
    struct iovec recv_iov[2];
    recv_iov[0].iov_base = first;
    recv_iov[0].iov_len = sizeof(part_one) - 1;
    recv_iov[1].iov_base = second;
    recv_iov[1].iov_len = sizeof(part_two) - 1;
    struct sockaddr_in source;
    zero_bytes(&source, sizeof(source));
    struct msghdr incoming;
    zero_bytes(&incoming, sizeof(incoming));
    incoming.msg_name = &source;
    incoming.msg_namelen = (u32)sizeof(source);
    incoming.msg_iov = recv_iov;
    incoming.msg_iovlen = 2;
    incoming.msg_flags = 0x1234;
    short revents = 0;
    result = poll_one(fd, POLLIN, 5000, &revents);
    if (result <= 0) {
        close_fd(fd);
        return fail_result(name, result == 0 ? -ETIMEDOUT : result);
    }
    result = syscall3(SYS_recvmsg, fd, (long)&incoming, 0);
    if (result != (long)total) {
        close_fd(fd);
        return fail_result(name, result);
    }
    if (!bytes_equal(first, part_one, sizeof(part_one) - 1)
        || !bytes_equal(second, part_two, sizeof(part_two) - 1)
        || incoming.msg_flags != 0 || incoming.msg_namelen != sizeof(source)
        || !addr_is(&source, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3)
        || addr_port(&source) != HOST_TCP_PORT) {
        close_fd(fd);
        return fail_result(name, -EINVAL);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_tcp_poll_select_timeout(void) {
    static const char name[] = "tcp_poll_select_timeout";
    static const char payload[] = "select-wait";
    long fd = open_tcp_nonblocking(HOST_TCP_PORT);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    u64 length = sizeof(payload) - 1;
    long result = send_stream(fd, payload, length);
    if (result != (long)length) {
        close_fd(fd);
        return fail_result(name, result);
    }
    u8 write_set[8];
    zero_bytes(write_set, sizeof(write_set));
    if (!set_bit(write_set, (int)fd)) {
        close_fd(fd);
        return fail_errno(name, EINVAL);
    }
    struct timeval wait;
    wait.tv_sec = 1;
    wait.tv_usec = 0;
    result = syscall6(
        SYS_select, fd + 1, 0, (long)write_set, 0, (long)&wait, 0);
    if (result < 1 || !bit_is_set(write_set, (int)fd)) {
        close_fd(fd);
        return fail_result(name, result);
    }
    u8 read_set[8];
    zero_bytes(read_set, sizeof(read_set));
    set_bit(read_set, (int)fd);
    wait.tv_sec = 3;
    wait.tv_usec = 0;
    result = syscall6(
        SYS_select, fd + 1, (long)read_set, 0, 0, (long)&wait, 0);
    if (result < 1 || !bit_is_set(read_set, (int)fd)) {
        close_fd(fd);
        return fail_result(name, result);
    }
    char answer[32];
    result = recv_stream(fd, answer, length, 1000);
    if (result != (long)length || !bytes_equal(answer, payload, length)) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    short revents = 1;
    result = poll_one(fd, POLLIN, 150, &revents);
    if (result != 0 || revents != 0) {
        close_fd(fd);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    zero_bytes(read_set, sizeof(read_set));
    set_bit(read_set, (int)fd);
    wait.tv_sec = 0;
    wait.tv_usec = 100000;
    result = syscall6(
        SYS_select, fd + 1, (long)read_set, 0, 0, (long)&wait, 0);
    if (result != 0 || bit_is_set(read_set, (int)fd)) {
        close_fd(fd);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_udp_sendto_recvfrom(void) {
    static const char name[] = "udp_sendto_recvfrom";
    static const char payload[] = "udp-probe";
    long fd = syscall3(SYS_socket, AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    struct sockaddr_in target;
    fill_addr(&target, HOST_UDP_PORT, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    u64 length = sizeof(payload) - 1;
    long result = syscall6(
        SYS_sendto, fd, (long)payload, (long)length, 0, (long)&target, (long)sizeof(target));
    if (result != (long)length) {
        close_fd(fd);
        return fail_result(name, result);
    }
    short revents = 0;
    result = poll_one(fd, POLLIN, 5000, &revents);
    if (result <= 0 || (revents & POLLIN) == 0) {
        close_fd(fd);
        return fail_result(name, result == 0 ? -ETIMEDOUT : result);
    }
    char answer[32];
    struct sockaddr_in source;
    zero_bytes(&source, sizeof(source));
    u32 source_length = (u32)sizeof(source);
    result = syscall6(
        SYS_recvfrom,
        fd,
        (long)answer,
        (long)sizeof(answer),
        0,
        (long)&source,
        (long)&source_length);
    if (result != (long)length || !bytes_equal(answer, payload, length)
        || source_length != sizeof(source)
        || !addr_is(&source, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3)
        || addr_port(&source) != HOST_UDP_PORT) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_udp_connected_echo(void) {
    static const char name[] = "udp_connected_echo";
    static const char payload[] = "udp-conn";
    long fd = syscall3(SYS_socket, AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    struct sockaddr_in target;
    fill_addr(&target, HOST_UDP_PORT, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    long result = syscall3(SYS_connect, fd, (long)&target, (long)sizeof(target));
    if (result != 0) {
        close_fd(fd);
        return fail_result(name, result);
    }
    struct sockaddr_in peer;
    zero_bytes(&peer, sizeof(peer));
    u32 peer_length = (u32)sizeof(peer);
    result = syscall3(SYS_getpeername, fd, (long)&peer, (long)&peer_length);
    if (result != 0 || peer_length != sizeof(peer)
        || !addr_is(&peer, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3)
        || addr_port(&peer) != HOST_UDP_PORT) {
        close_fd(fd);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    struct sockaddr_in local;
    zero_bytes(&local, sizeof(local));
    u32 local_length = (u32)sizeof(local);
    result = syscall3(SYS_getsockname, fd, (long)&local, (long)&local_length);
    if (result != 0 || local_length != sizeof(local)
        || !addr_is(&local, LOCAL_IP_0, LOCAL_IP_1, LOCAL_IP_2, LOCAL_IP_3)
        || addr_port(&local) == 0) {
        close_fd(fd);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    u64 length = sizeof(payload) - 1;
    result = send_stream(fd, payload, length);
    if (result != (long)length) {
        close_fd(fd);
        return fail_result(name, result);
    }
    short revents = 0;
    result = poll_one(fd, POLLIN, 5000, &revents);
    if (result <= 0 || (revents & POLLIN) == 0) {
        close_fd(fd);
        return fail_result(name, result == 0 ? -ETIMEDOUT : result);
    }
    char answer[32];
    result = syscall3(SYS_read, fd, (long)answer, (long)sizeof(answer));
    if (result != (long)length || !bytes_equal(answer, payload, length)) {
        close_fd(fd);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_udp_errors_nonblocking(void) {
    static const char name[] = "udp_errors_nonblocking";
    long fd = syscall3(SYS_socket, AF_INET, SOCK_DGRAM | SOCK_NONBLOCK, 0);
    if (fd < 0) {
        return fail_result(name, fd);
    }
    char buffer[16];
    struct sockaddr_in source;
    zero_bytes(&source, sizeof(source));
    u32 source_length = (u32)sizeof(source);
    long result = syscall6(
        SYS_recvfrom,
        fd,
        (long)buffer,
        (long)sizeof(buffer),
        0,
        (long)&source,
        (long)&source_length);
    if (result != -EAGAIN) {
        close_fd(fd);
        return fail_result(name, result);
    }
    short revents = 1;
    result = poll_one(fd, POLLIN, 100, &revents);
    if (result != 0) {
        close_fd(fd);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    result = syscall6(SYS_sendto, fd, (long)buffer, 1, 0, 0, 0);
    if (result != -EDESTADDRREQ) {
        close_fd(fd);
        return fail_result(name, result);
    }
    char oversized[1600];
    zero_bytes(oversized, sizeof(oversized));
    struct sockaddr_in target;
    fill_addr(&target, HOST_UDP_PORT, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    result = syscall6(
        SYS_sendto,
        fd,
        (long)oversized,
        (long)sizeof(oversized),
        0,
        (long)&target,
        (long)sizeof(target));
    if (result != -EMSGSIZE) {
        close_fd(fd);
        return fail_result(name, result);
    }
    result = syscall2(SYS_shutdown, fd, SHUT_RDWR);
    if (result != -ENOTCONN) {
        close_fd(fd);
        return fail_result(name, result);
    }
    result = close_fd(fd);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_nonblocking_accept_eagain(void) {
    static const char name[] = "nonblocking_accept_eagain";
    long listener = syscall3(SYS_socket, AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (listener < 0) {
        return fail_result(name, listener);
    }
    struct sockaddr_in local;
    fill_addr(&local, LOCAL_TEST_PORT, 0, 0, 0, 0);
    long result = syscall3(SYS_bind, listener, (long)&local, (long)sizeof(local));
    if (result == 0) {
        result = syscall2(SYS_listen, listener, 1);
    }
    if (result != 0) {
        close_fd(listener);
        return fail_result(name, result);
    }
    result = syscall6(SYS_accept, listener, 0, 0, 0, 0, 0);
    if (result != -EAGAIN) {
        close_fd(listener);
        return fail_result(name, result);
    }
    short revents = 1;
    result = poll_one(listener, POLLIN, 100, &revents);
    if (result != 0) {
        close_fd(listener);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    result = close_fd(listener);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_tcp_server_two_connections(void) {
    static const char name[] = "tcp_server_two_connections";
    static const char first_payload[] = "host-one";
    static const char second_payload[] = "host-two";
    long listener = syscall3(SYS_socket, AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (listener < 0) {
        return fail_result(name, listener);
    }
    int enabled = 1;
    long result = syscall6(
        SYS_setsockopt, listener, SOL_SOCKET, SO_REUSEADDR, (long)&enabled, 4, 0);
    if (result == 0) {
        int option = 0;
        u32 length = 4;
        result = syscall6(
            SYS_getsockopt, listener, SOL_SOCKET, SO_TYPE, (long)&option, (long)&length, 0);
        if (result == 0 && (length != 4 || option != SOCK_STREAM)) {
            result = -EINVAL;
        }
    }
    if (result == 0) {
        int option = 0;
        u32 length = 4;
        result = syscall6(
            SYS_getsockopt, listener, SOL_SOCKET, SO_REUSEADDR, (long)&option, (long)&length, 0);
        if (result == 0 && (length != 4 || option != 1)) {
            result = -EINVAL;
        }
    }
    struct sockaddr_in local;
    fill_addr(&local, GUEST_TCP_PORT, 0, 0, 0, 0);
    if (result == 0) {
        result = syscall3(SYS_bind, listener, (long)&local, (long)sizeof(local));
    }
    if (result == 0) {
        result = syscall2(SYS_listen, listener, 4);
    }
    struct sockaddr_in bound;
    zero_bytes(&bound, sizeof(bound));
    u32 bound_length = (u32)sizeof(bound);
    if (result == 0) {
        result = syscall3(SYS_getsockname, listener, (long)&bound, (long)&bound_length);
        if (result == 0
            && (bound_length != sizeof(bound)
                || !addr_is(&bound, LOCAL_IP_0, LOCAL_IP_1, LOCAL_IP_2, LOCAL_IP_3)
                || addr_port(&bound) != GUEST_TCP_PORT)) {
            result = -EINVAL;
        }
    }
    if (result != 0) {
        close_fd(listener);
        return fail_result(name, result);
    }

    static const char ready_signal[] = "guest-server-ready";
    long notify = syscall3(SYS_socket, AF_INET, SOCK_DGRAM, 0);
    if (notify < 0) {
        close_fd(listener);
        return fail_result(name, notify);
    }
    struct sockaddr_in control;
    fill_addr(&control, HOST_CONTROL_PORT, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3);
    result = syscall6(
        SYS_sendto,
        notify,
        (long)ready_signal,
        (long)(sizeof(ready_signal) - 1),
        0,
        (long)&control,
        (long)sizeof(control));
    close_fd(notify);
    if (result != (long)(sizeof(ready_signal) - 1)) {
        close_fd(listener);
        return fail_result(name, result);
    }

    for (int round = 0; round < 2; round++) {
        short revents = 0;
        result = poll_one(listener, POLLIN, 10000, &revents);
        if (result <= 0 || (revents & POLLIN) == 0) {
            close_fd(listener);
            return fail_result(name, result == 0 ? -ETIMEDOUT : result);
        }
        struct sockaddr_in peer;
        zero_bytes(&peer, sizeof(peer));
        u32 peer_length = (u32)sizeof(peer);
        long client = syscall6(
            SYS_accept, listener, (long)&peer, (long)&peer_length, 0, 0, 0);
        if (client < 0) {
            close_fd(listener);
            return fail_result(name, client);
        }
        if (peer_length != sizeof(peer)
            || !addr_is(&peer, HOST_IP_0, HOST_IP_1, HOST_IP_2, HOST_IP_3)
            || addr_port(&peer) == 0) {
            close_fd(client);
            close_fd(listener);
            return fail_result(name, -EINVAL);
        }
        const char *expected = round == 0 ? first_payload : second_payload;
        u64 payload_length = sizeof(first_payload) - 1;
        char buffer[32];
        result = recv_stream(client, buffer, payload_length, 5000);
        if (result != (long)payload_length || !bytes_equal(buffer, expected, payload_length)) {
            close_fd(client);
            close_fd(listener);
            return fail_result(name, result < 0 ? result : -EINVAL);
        }
        result = send_stream(client, buffer, payload_length);
        if (result != (long)payload_length) {
            close_fd(client);
            close_fd(listener);
            return fail_result(name, result);
        }
        result = syscall2(SYS_shutdown, client, SHUT_WR);
        if (result != 0) {
            close_fd(client);
            close_fd(listener);
            return fail_result(name, result);
        }
        result = close_fd(client);
        if (result != 0) {
            close_fd(listener);
            return fail_result(name, result);
        }
    }
    result = close_fd(listener);
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_socketpair_exchange(void) {
    static const char name[] = "socketpair_exchange";
    static const char payload[] = "pair-data";
    int pair[2];
    long result = syscall6(
        SYS_socketpair,
        AF_UNIX,
        SOCK_STREAM | SOCK_NONBLOCK,
        0,
        (long)pair,
        0,
        0);
    if (result != 0) {
        return fail_result(name, result);
    }
    u64 length = sizeof(payload) - 1;
    result = syscall3(SYS_write, pair[0], (long)payload, (long)length);
    if (result != (long)length) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result);
    }
    char answer[32];
    result = syscall3(SYS_read, pair[1], (long)answer, (long)sizeof(answer));
    if (result != (long)length || !bytes_equal(answer, payload, length)) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    struct sockaddr_in unused;
    zero_bytes(&unused, sizeof(unused));
    u32 unused_length = (u32)sizeof(unused);
    result = syscall3(SYS_getsockname, pair[0], (long)&unused, (long)&unused_length);
    if (result != -EOPNOTSUPP) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result);
    }
    result = syscall2(SYS_shutdown, pair[0], SHUT_WR);
    if (result != 0) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result);
    }
    result = syscall3(SYS_read, pair[1], (long)answer, (long)sizeof(answer));
    if (result != 0) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result);
    }
    result = close_fd(pair[0]);
    if (result == 0) {
        result = close_fd(pair[1]);
    }
    if (result != 0) {
        return fail_result(name, result);
    }

    static const char dgram_payload[] = "dgram";
    result = syscall6(
        SYS_socketpair,
        AF_UNIX,
        SOCK_DGRAM | SOCK_NONBLOCK,
        0,
        (long)pair,
        0,
        0);
    if (result != 0) {
        return fail_result(name, result);
    }
    u64 dgram_length = sizeof(dgram_payload) - 1;
    result = syscall3(SYS_write, pair[0], (long)dgram_payload, (long)dgram_length);
    if (result == (long)dgram_length) {
        result = syscall3(SYS_read, pair[1], (long)answer, (long)sizeof(answer));
        if (result == (long)dgram_length
            && !bytes_equal(answer, dgram_payload, dgram_length)) {
            result = -EINVAL;
        }
    }
    if (result != (long)dgram_length) {
        close_fd(pair[0]);
        close_fd(pair[1]);
        return fail_result(name, result < 0 ? result : -EINVAL);
    }
    result = close_fd(pair[0]);
    if (result == 0) {
        result = close_fd(pair[1]);
    }
    if (result != 0) {
        return fail_result(name, result);
    }
    return pass_step(name);
}

static int step_options_and_error_codes(void) {
    static const char name[] = "options_and_error_codes";
    long tcp = syscall3(SYS_socket, AF_INET, SOCK_STREAM, 0);
    if (tcp < 0) {
        return fail_result(name, tcp);
    }
    int one = 1;
    int value = 0;
    u32 length = 4;
    long result = syscall6(
        SYS_setsockopt, tcp, SOL_SOCKET, SO_REUSEADDR, (long)&one, 4, 0);
    if (result == 0) {
        result = syscall6(
            SYS_getsockopt, tcp, SOL_SOCKET, SO_REUSEADDR, (long)&value, (long)&length, 0);
        if (result == 0 && (value != 1 || length != 4)) {
            result = -EINVAL;
        }
    }
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, SO_KEEPALIVE, (long)&one, 4, 0);
    }
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, SO_BROADCAST, (long)&one, 4, 0);
    }
    int send_buffer = 8192;
    int receive_buffer = 4096;
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, SO_SNDBUF, (long)&send_buffer, 4, 0);
    }
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, SO_RCVBUF, (long)&receive_buffer, 4, 0);
    }
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, IPPROTO_TCP, TCP_NODELAY, (long)&one, 4, 0);
    }
    length = 4;
    value = 0;
    if (result == 0) {
        result = syscall6(
            SYS_getsockopt, tcp, SOL_SOCKET, SO_TYPE, (long)&value, (long)&length, 0);
        if (result == 0 && value != SOCK_STREAM) {
            result = -EINVAL;
        }
    }
    length = 4;
    value = 0;
    if (result == 0) {
        result = syscall6(
            SYS_getsockopt, tcp, SOL_SOCKET, SO_SNDBUF, (long)&value, (long)&length, 0);
        if (result == 0 && value != send_buffer) {
            result = -EINVAL;
        }
    }
    length = 4;
    value = 0;
    if (result == 0) {
        result = syscall6(
            SYS_getsockopt, tcp, IPPROTO_TCP, TCP_NODELAY, (long)&value, (long)&length, 0);
        if (result == 0 && value != 1) {
            result = -EINVAL;
        }
    }
    int zero = 0;
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, SO_SNDBUF, (long)&zero, 4, 0);
        if (result != -EINVAL) {
            result = result >= 0 ? -EINVAL : result;
        } else {
            result = 0;
        }
    }
    if (result == 0) {
        result = syscall6(
            SYS_setsockopt, tcp, SOL_SOCKET, 99, (long)&one, 4, 0);
        if (result != -ENOPROTOOPT) {
            result = result >= 0 ? -ENOPROTOOPT : result;
        } else {
            result = 0;
        }
    }
    if (result != 0) {
        close_fd(tcp);
        return fail_result(name, result);
    }

    long udp = syscall3(SYS_socket, AF_INET, SOCK_DGRAM, 0);
    if (udp < 0) {
        close_fd(tcp);
        return fail_result(name, udp);
    }
    length = 4;
    value = 0;
    result = syscall6(
        SYS_getsockopt, udp, SOL_SOCKET, SO_TYPE, (long)&value, (long)&length, 0);
    if (result != 0 || value != SOCK_DGRAM) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, result != 0 ? result : -EINVAL);
    }
    result = syscall6(
        SYS_setsockopt, udp, IPPROTO_TCP, TCP_NODELAY, (long)&one, 4, 0);
    if (result != -ENOPROTOOPT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, result);
    }

    long probe = syscall3(SYS_socket, AF_INET6, SOCK_STREAM, 0);
    if (probe != -EAFNOSUPPORT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall3(SYS_socket, AF_INET, 7, 0);
    if (probe != -ESOCKTNOSUPPORT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall3(SYS_socket, AF_INET, SOCK_STREAM, 99);
    if (probe != -EPROTONOSUPPORT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    struct sockaddr_in address;
    fill_addr(&address, 80, LOCAL_IP_0, LOCAL_IP_1, LOCAL_IP_2, LOCAL_IP_3);
    probe = syscall3(SYS_bind, 1, (long)&address, (long)sizeof(address));
    if (probe != -ENOTSOCK) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall3(SYS_bind, 31, (long)&address, (long)sizeof(address));
    if (probe != -EBADF) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall2(SYS_listen, udp, 1);
    if (probe != -EOPNOTSUPP) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall6(SYS_accept, tcp, 0, 0, 0, 0, 0);
    if (probe != -EINVAL) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall2(SYS_shutdown, tcp, SHUT_RDWR);
    if (probe != -ENOTCONN) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = syscall6(SYS_sendto, tcp, (long)&one, 1, 0, 0, 0);
    if (probe != -ENOTCONN) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    struct sockaddr_in bad_family;
    fill_addr(&bad_family, 80, LOCAL_IP_0, LOCAL_IP_1, LOCAL_IP_2, LOCAL_IP_3);
    bad_family.sin_family = AF_INET6;
    probe = syscall3(SYS_bind, tcp, (long)&bad_family, (long)sizeof(bad_family));
    if (probe != -EAFNOSUPPORT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    struct sockaddr_in foreign;
    fill_addr(&foreign, 80, 192, 0, 2, 1);
    probe = syscall3(SYS_bind, tcp, (long)&foreign, (long)sizeof(foreign));
    if (probe != -EADDRNOTAVAIL) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    long first = syscall3(SYS_socket, AF_INET, SOCK_STREAM, 0);
    long second = -1;
    if (first >= 0) {
        fill_addr(&address, 47204, 0, 0, 0, 0);
        probe = syscall3(SYS_bind, first, (long)&address, (long)sizeof(address));
        if (probe == 0) {
            second = syscall3(SYS_socket, AF_INET, SOCK_STREAM, 0);
            if (second >= 0) {
                probe = syscall3(
                    SYS_bind, second, (long)&address, (long)sizeof(address));
                if (probe != -EADDRINUSE) {
                    probe = probe >= 0 ? -EADDRINUSE : probe;
                } else {
                    probe = 0;
                }
            }
        }
    } else {
        probe = first;
    }
    if (first >= 0) {
        close_fd(first);
    }
    if (second >= 0) {
        close_fd(second);
    }
    if (probe != 0) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    int pair[2];
    probe = syscall6(SYS_socketpair, AF_INET, SOCK_STREAM, 0, (long)pair, 0, 0);
    if (probe != -EAFNOSUPPORT) {
        close_fd(tcp);
        close_fd(udp);
        return fail_result(name, probe);
    }
    probe = close_fd(tcp);
    if (probe == 0) {
        probe = close_fd(udp);
    }
    if (probe != 0) {
        return fail_result(name, probe);
    }
    return pass_step(name);
}

int probe_main(long argc, char **argv, char **envp) {
    (void)argc;
    (void)argv;
    (void)envp;
    int passed = 0;
    int failed = 0;
    int result;

    result = step_tcp_nonblocking_connect_names();
    if (result == 0) { passed++; } else { failed++; }
    result = step_tcp_blocking_connect_echo();
    if (result == 0) { passed++; } else { failed++; }
    result = step_tcp_sendmsg_recvmsg();
    if (result == 0) { passed++; } else { failed++; }
    result = step_tcp_poll_select_timeout();
    if (result == 0) { passed++; } else { failed++; }
    result = step_udp_sendto_recvfrom();
    if (result == 0) { passed++; } else { failed++; }
    result = step_udp_connected_echo();
    if (result == 0) { passed++; } else { failed++; }
    result = step_udp_errors_nonblocking();
    if (result == 0) { passed++; } else { failed++; }
    result = step_nonblocking_accept_eagain();
    if (result == 0) { passed++; } else { failed++; }
    result = step_tcp_server_two_connections();
    if (result == 0) { passed++; } else { failed++; }
    result = step_socketpair_exchange();
    if (result == 0) { passed++; } else { failed++; }
    result = step_options_and_error_codes();
    if (result == 0) { passed++; } else { failed++; }

    write_str("socket-probe: ");
    write_dec(passed);
    write_str(" passed, ");
    write_dec(failed);
    write_str(" failed\n");
    if (failed != 0) {
        return 1;
    }
    write_str("socket-probe: exit 0\n");
    return 0;
}
