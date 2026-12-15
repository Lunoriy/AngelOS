/* Tiny freestanding Linux x86-64 probe. No libc, no AngelOS runtime: every
   service is a raw Linux syscall using the SysV register convention. */

typedef unsigned long u64;
typedef long i64;
typedef unsigned short u16;
typedef unsigned char u8;

#define SYS_read 0
#define SYS_write 1
#define SYS_open 2
#define SYS_close 3
#define SYS_fstat 5
#define SYS_lseek 8
#define SYS_getpid 39
#define SYS_exit 60
#define SYS_getdents64 217
#define SYS_clock_gettime 228

#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 0100
#define O_TRUNC 01000

#define SEEK_SET 0
#define CLOCK_MONOTONIC 1
#define EIO 5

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

int probe_main(long argc, char **argv, char **envp) {
    (void)envp;

    static const char hello[] = "linux-probe: hello\n";
    checked("write", syscall3(SYS_write, 1, (long)hello, (long)(sizeof(hello) - 1)));

    long pid = checked("getpid", syscall0(SYS_getpid));
    write_str("linux-probe: pid=");
    write_dec(pid);
    write_str("\n");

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
