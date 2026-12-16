/* Tiny freestanding Linux x86-64 probe. No libc, no AngelOS runtime: every
   service is a raw Linux syscall using the SysV register convention. */

typedef unsigned long u64;
typedef long i64;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;

#define SYS_read 0
#define SYS_write 1
#define SYS_open 2
#define SYS_close 3
#define SYS_fstat 5
#define SYS_lseek 8
#define SYS_ioctl 16
#define SYS_getpid 39
#define SYS_socket 41
#define SYS_connect 42
#define SYS_accept 43
#define SYS_sendto 44
#define SYS_recvfrom 45
#define SYS_bind 49
#define SYS_listen 50
#define SYS_execve 59
#define SYS_exit 60
#define SYS_getdents64 217
#define SYS_clock_gettime 228

#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 0100
#define O_TRUNC 01000

#define AF_INET 2
#define SOCK_STREAM 1
#define TCGETS 0x5401
#define TCSETS 0x5402
#define ONLCR 0000004
#define S_IFMT 0170000
#define S_IFCHR 0020000

#define SEEK_SET 0
#define CLOCK_MONOTONIC 1
#define EIO 5

struct linux_sockaddr_in {
    u16 sin_family;
    u16 sin_port;
    u32 sin_addr;
    u8 sin_zero[8];
};

_Static_assert(sizeof(struct linux_sockaddr_in) == 16, "sockaddr_in is 16 bytes");

struct linux_termios {
    u32 c_iflag;
    u32 c_oflag;
    u32 c_cflag;
    u32 c_lflag;
    u8 c_line;
    u8 c_cc[19];
};

_Static_assert(sizeof(struct linux_termios) == 36, "termios is 36 bytes");

struct timespec {
    i64 tv_sec;
    i64 tv_nsec;
};

/* Linux x86-64 struct stat (144 bytes). */
struct linux_stat {
    u64 st_dev;
    u64 st_ino;
    u64 st_nlink;
    unsigned int st_mode;
    unsigned int st_uid;
    unsigned int st_gid;
    int __pad0;
    u64 st_rdev;
    i64 st_size;
    i64 st_blksize;
    i64 st_blocks;
    i64 st_atime_sec;
    i64 st_atime_nsec;
    i64 st_mtime_sec;
    i64 st_mtime_nsec;
    i64 st_ctime_sec;
    i64 st_ctime_nsec;
    i64 __reserved[3];
};

_Static_assert(sizeof(struct linux_stat) == 144, "Linux struct stat is 144 bytes");

static inline long syscall0(long number) {
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number) : "rcx", "r11", "memory");
    return result;
}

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

static void probe_fail(const char *call, long result) {
    i64 errno = -result;
    if (errno <= 0) {
        errno = EIO;
    }
    write_str("linux-probe: ");
    write_str(call);
    write_str(" failed errno=");
    write_dec(errno);
    write_str("\n");
    syscall1(SYS_exit, errno);
    for (;;) {
    }
}

static long checked(const char *call, long result) {
    if (result < 0) {
        probe_fail(call, result);
    }
    return result;
}

static void checked_equal(const char *call, long got, long want) {
    if (got != want) {
        probe_fail(call, -EIO);
    }
}

static u16 load_u16(const char *bytes) {
    return (u16)((u8)bytes[0] | ((u16)(u8)bytes[1] << 8));
}

static int text_equal(const char *left, const char *right) {
    while (*left != 0 && *left == *right) {
        left++;
        right++;
    }
    return *left == *right;
}

static int parse_u16(const char *text, u16 *out) {
    if (text == 0 || *text == 0) {
        return 0;
    }
    u32 value = 0;
    for (long index = 0; text[index] != 0; index++) {
        if (text[index] < '0' || text[index] > '9') {
            return 0;
        }
        value = value * 10 + (u32)(text[index] - '0');
        if (value > 65535) {
            return 0;
        }
    }
    if (value == 0) {
        return 0;
    }
    *out = (u16)value;
    return 1;
}

static int parse_ipv4(const char *text, u32 *out) {
    if (text == 0) {
        return 0;
    }
    u32 address = 0;
    int parts = 0;
    long index = 0;
    while (text[index] != 0) {
        u32 value = 0;
        int digits = 0;
        while (text[index] >= '0' && text[index] <= '9') {
            value = value * 10 + (u32)(text[index] - '0');
            if (value > 255) {
                return 0;
            }
            index++;
            digits++;
        }
        if (digits == 0 || parts >= 4) {
            return 0;
        }
        address |= value << (parts * 8);
        parts++;
        if (text[index] == '.') {
            index++;
            if (text[index] == 0) {
                return 0;
            }
        } else if (text[index] != 0) {
            return 0;
        }
    }
    if (parts != 4) {
        return 0;
    }
    *out = address;
    return 1;
}

static int run_exec_mode(char **argv, char **envp) {
    (void)argv;
    static char child_path[] = "/system/bin/linux-probe-child";
    static char child_arg0[] = "linux-probe-child";
    static char child_arg1[] = "--exec-child";
    char *child_argv[3];
    child_argv[0] = child_arg0;
    child_argv[1] = child_arg1;
    child_argv[2] = 0;
    write_str("linux-probe: exec ");
    write_str(child_path);
    write_str("\n");
    long result = syscall3(SYS_execve, (long)child_path, (long)child_argv, (long)envp);
    probe_fail("execve", result);
    return 1;
}

static int run_net_mode(long argc, char **argv) {
    if (argc < 4 || argv[2] == 0 || argv[3] == 0) {
        write_str("linux-probe: usage --net <ipv4> <port> [line]\n");
        return 1;
    }
    u32 address = 0;
    u16 port = 0;
    if (!parse_ipv4(argv[2], &address) || !parse_u16(argv[3], &port)) {
        write_str("linux-probe: bad --net address or port\n");
        return 1;
    }
    const char *line = "hello from linux-probe\n";
    if (argc > 4 && argv[4] != 0) {
        line = argv[4];
    }
    long fd = checked("socket", syscall3(SYS_socket, AF_INET, SOCK_STREAM, 0));
    struct linux_sockaddr_in peer;
    peer.sin_family = AF_INET;
    peer.sin_port = (u16)((port >> 8) | (u16)(port << 8));
    peer.sin_addr = address;
    for (long index = 0; index < 8; index++) {
        peer.sin_zero[index] = 0;
    }
    checked("connect", syscall3(SYS_connect, fd, (long)&peer, (long)sizeof(peer)));
    write_str("linux-probe: net connected\n");
    long line_len = (long)cstr_len(line);
    checked(
        "sendto",
        syscall6(SYS_sendto, fd, (long)line, line_len, 0, 0, 0));
    char answer[512];
    long total = 0;
    char last = '\n';
    for (;;) {
        long got = checked(
            "recvfrom",
            syscall6(
                SYS_recvfrom,
                fd,
                (long)answer,
                (long)sizeof(answer),
                0,
                0,
                0));
        if (got == 0) {
            break;
        }
        raw_write(answer, (u64)got);
        last = answer[got - 1];
        total += got;
        if (total > 65536) {
            break;
        }
    }
    if (last != '\n') {
        raw_write("\n", 1);
    }
    write_str("linux-probe: net received ");
    write_dec(total);
    write_str("\n");
    checked("close", syscall1(SYS_close, fd));
    return 0;
}

int probe_main(long argc, char **argv, char **envp) {
    if (argc > 1 && argv[1] != 0) {
        if (text_equal(argv[1], "--exec")) {
            return run_exec_mode(argv, envp);
        }
        if (text_equal(argv[1], "--exec-child")) {
            write_str("linux-probe: unexpected --exec-child mode\n");
            return 1;
        }
        if (text_equal(argv[1], "--net")) {
            return run_net_mode(argc, argv);
        }
    }

    static const char hello[] = "linux-probe: hello\n";
    checked("write", syscall3(SYS_write, 1, (long)hello, (long)(sizeof(hello) - 1)));

    long pid = checked("getpid", syscall0(SYS_getpid));
    write_str("linux-probe: pid=");
    write_dec(pid);
    write_str("\n");

    struct linux_stat stdout_info;
    checked("fstat stdout", syscall2(SYS_fstat, 1, (long)&stdout_info));
    write_str("linux-probe: isatty stdout=");
    write_dec((stdout_info.st_mode & S_IFMT) == S_IFCHR ? 1 : 0);
    write_str("\n");

    struct linux_termios settings;
    checked("ioctl TCGETS", syscall3(SYS_ioctl, 1, TCGETS, (long)&settings));
    u32 saved_oflag = settings.c_oflag;
    settings.c_oflag &= ~ONLCR;
    checked("ioctl TCSETS", syscall3(SYS_ioctl, 1, TCSETS, (long)&settings));
    raw_write("linux-probe: onlcr off\n", sizeof("linux-probe: onlcr off\n") - 1);
    settings.c_oflag = saved_oflag;
    checked("ioctl TCSETS", syscall3(SYS_ioctl, 1, TCSETS, (long)&settings));
    write_str("linux-probe: termios restored\n");

    struct timespec moment;
    checked("clock_gettime", syscall2(SYS_clock_gettime, CLOCK_MONOTONIC, (long)&moment));
    write_str("linux-probe: clock_gettime CLOCK_MONOTONIC ");
    write_dec(moment.tv_sec);
    write_str(".");
    write_dec(moment.tv_nsec);
    write_str("\n");

    const char *file_path = "/tmp/linux-probe.txt";
    if (argc > 1 && argv[1] != 0 && argv[1][0] != 0) {
        file_path = argv[1];
    }
    write_str("linux-probe: open ");
    write_str(file_path);
    write_str("\n");

    long fd = checked(
        "open",
        syscall3(SYS_open, (long)file_path, O_WRONLY | O_CREAT | O_TRUNC, 0644));
    static const char payload[] = "linux-probe payload\n";
    long payload_len = (long)(sizeof(payload) - 1);
    long written = checked("write", syscall3(SYS_write, fd, (long)payload, payload_len));
    checked_equal("write", written, payload_len);
    write_str("linux-probe: write ");
    write_dec(written);
    write_str("\n");
    checked("close", syscall1(SYS_close, fd));

    fd = checked("open", syscall3(SYS_open, (long)file_path, O_RDONLY, 0));
    char readback[64];
    long got = checked("read", syscall3(SYS_read, fd, (long)readback, (long)sizeof(readback)));
    checked_equal("read", got, payload_len);
    for (long index = 0; index < payload_len; index++) {
        if (readback[index] != payload[index]) {
            probe_fail("read", -EIO);
        }
    }
    write_str("linux-probe: read ");
    write_dec(got);
    write_str("\n");

    long seek = checked("lseek", syscall3(SYS_lseek, fd, 0, SEEK_SET));
    checked_equal("lseek", seek, 0);
    write_str("linux-probe: lseek ");
    write_dec(seek);
    write_str("\n");

    struct linux_stat info;
    checked("fstat", syscall2(SYS_fstat, fd, (long)&info));
    checked_equal("fstat", (long)info.st_size, payload_len);
    write_str("linux-probe: fstat size=");
    write_dec(info.st_size);
    write_str("\n");
    checked("close", syscall1(SYS_close, fd));

    long dirfd = checked("open", syscall3(SYS_open, (long)"/", O_RDONLY, 0));
    char dirents[1024];
    long total = 0;
    long entries = 0;
    long rounds = 0;
    for (;;) {
        long bytes = checked(
            "getdents64",
            syscall3(SYS_getdents64, dirfd, (long)dirents, (long)sizeof(dirents)));
        if (bytes == 0) {
            break;
        }
        rounds++;
        if (rounds > 1024) {
            probe_fail("getdents64", -EIO);
        }
        total += bytes;
        long position = 0;
        while (position < bytes) {
            if (bytes - position < 19) {
                probe_fail("getdents64", -EIO);
            }
            u16 record_len = load_u16(dirents + position + 16);
            if (record_len < 20 || position + (long)record_len > bytes) {
                probe_fail("getdents64", -EIO);
            }
            entries++;
            position += record_len;
        }
    }
    write_str("linux-probe: getdents64 / bytes=");
    write_dec(total);
    write_str(" entries=");
    write_dec(entries);
    write_str("\n");
    checked("close", syscall1(SYS_close, dirfd));

    write_str("linux-probe: exit 0\n");
    return 0;
}
