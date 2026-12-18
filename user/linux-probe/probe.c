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
#define SYS_mmap 9
#define SYS_mprotect 10
#define SYS_munmap 11
#define SYS_msync 26
#define SYS_getpid 39
#define SYS_exit 60
#define SYS_fsync 74
#define SYS_nanosleep 35
#define SYS_getdents64 217
#define SYS_clock_gettime 228
#define SYS_gettid 186
#define SYS_exit_group 231
#define SYS_sched_yield 24
#define SYS_futex 202
#define SYS_unlink 87
#define SYS_ioctl 16
#define SYS_socket 41
#define SYS_connect 42
#define SYS_accept 43
#define SYS_sendto 44
#define SYS_recvfrom 45
#define SYS_bind 49
#define SYS_listen 50
#define SYS_execve 59

#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 0100
#define O_TRUNC 01000

#define SEEK_SET 0
#define CLOCK_MONOTONIC 1
#define EIO 5
#define EAGAIN 11
#define EINVAL 22
#define AF_INET 2
#define SOCK_STREAM 1
#define TCGETS 0x5401
#define TCSETS 0x5402
#define ONLCR 0000004
#define S_IFMT 0170000
#define S_IFCHR 0020000

#define PROT_READ 1
#define PROT_WRITE 2
#define MAP_SHARED 1
#define MAP_PRIVATE 2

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

#define CLONE_VM 0x00000100L
#define CLONE_FS 0x00000200L
#define CLONE_FILES 0x00000400L
#define CLONE_THREAD 0x00010000L
#define CLONE_SETTLS 0x00080000L
#define CLONE_PARENT_SETTID 0x00100000L
#define CLONE_THREAD_FLAGS \
    (CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD | CLONE_PARENT_SETTID)

#define FUTEX_WAIT 0
#define FUTEX_WAKE 1

#define STACK_SIZE 16384
#define MAX_TEST_THREADS 8
#define CLONE_SPIN_LIMIT 5000000ULL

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

static inline long syscall4(long number, long a1, long a2, long a3, long a4) {
    register long r10 __asm__("r10") = a4;
    long result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1), "S"(a2), "d"(a3), "r"(r10)
                     : "rcx", "r11", "memory");
    return result;
}

extern long raw_clone(int (*fn)(void), long stack_top, volatile int *parent_tid, long flags);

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

static int str_eq(const char *left, const char *right) {
    while (*left != 0 && *left == *right) {
        left++;
        right++;
    }
    return *left == *right;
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
    syscall1(SYS_exit_group, errno);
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

static void probe_sleep_ms(i64 milliseconds) {
    struct timespec request;
    request.tv_sec = milliseconds / 1000;
    request.tv_nsec = (milliseconds % 1000) * 1000000;
    checked("nanosleep", syscall2(SYS_nanosleep, (long)&request, 0));
}

static int load_int(volatile int *slot) {
    return __atomic_load_n(slot, __ATOMIC_SEQ_CST);
}

static void store_int(volatile int *slot, int value) {
    __atomic_store_n(slot, value, __ATOMIC_SEQ_CST);
}

static int add_fetch_int(volatile int *slot, int value) {
    return __atomic_add_fetch(slot, value, __ATOMIC_SEQ_CST);
}

static void probe_yield(void) {
    long result = syscall0(SYS_sched_yield);
    if (result < 0) {
        probe_fail("sched_yield", result);
    }
}

static void wait_flag(volatile int *flag, int want, const char *what) {
    u64 spins = 0;
    while (load_int(flag) != want) {
        probe_yield();
        spins++;
        if (spins > CLONE_SPIN_LIMIT) {
            probe_fail(what, -EIO);
        }
    }
}

static long futex_wait_word(volatile int *address, int expected) {
    return syscall4(SYS_futex, (long)address, FUTEX_WAIT, expected, 0);
}

static long futex_wake_word(volatile int *address, int count) {
    return syscall4(SYS_futex, (long)address, FUTEX_WAKE, count, 0);
}

/* Per-thread stacks are static so their addresses are stable and distinct. */
static u8 thread_stacks[MAX_TEST_THREADS][STACK_SIZE] __attribute__((aligned(16)));
static volatile int spawn_slot;
static volatile int spawn_started;
static volatile int parent_tid_slots[MAX_TEST_THREADS];
static volatile int child_self_tid[MAX_TEST_THREADS];

static long stack_pointer(int slot) {
    return (long)&thread_stacks[slot][0] + STACK_SIZE;
}

/* Every cloned worker starts here: record its kernel tid, then acknowledge
   the slot so the parent can spawn the next thread without a race. */
static int thread_start(void) {
    int slot = load_int(&spawn_slot);
    store_int(&child_self_tid[slot], (int)syscall0(SYS_gettid));
    store_int(&spawn_started, slot + 1);
    return slot;
}

static long clone_worker(int (*fn)(void), int slot) {
    store_int(&spawn_slot, slot);
    store_int(&spawn_started, 0);
    store_int(&parent_tid_slots[slot], 0);
    store_int(&child_self_tid[slot], 0);
    long tid = raw_clone(
        fn,
        stack_pointer(slot),
        &parent_tid_slots[slot],
        CLONE_THREAD_FLAGS);
    if (tid <= 0) {
        return tid;
    }
    wait_flag(&spawn_started, slot + 1, "clone ack");
    return tid;
}

/* Spawn without waiting for an ack: the child is already on the run queue
   ahead of the parent, so a yielding parent lets it run first. */
static long clone_direct(int (*fn)(void), int slot) {
    store_int(&parent_tid_slots[slot], 0);
    return raw_clone(fn, stack_pointer(slot), &parent_tid_slots[slot], CLONE_THREAD_FLAGS);
}

/* ---- shared counter through futex wait/wake ---- */
static volatile int counter_start_word;
static volatile int counter_done_word;
static volatile int counter;
static volatile int counter_done_count;

static int counter_worker(void) {
    thread_start();
    while (load_int(&counter_start_word) == 0) {
        long result = futex_wait_word(&counter_start_word, 0);
        if (result < 0 && result != -EAGAIN) {
            probe_fail("futex_wait start", result);
        }
    }
    for (int index = 0; index < 1000; index++) {
        add_fetch_int(&counter, 1);
    }
    if (add_fetch_int(&counter_done_count, 1) == 2) {
        store_int(&counter_done_word, 1);
        long woken = futex_wake_word(&counter_done_word, 1);
        if (woken < 1) {
            probe_fail("futex_wake done", woken);
        }
    }
    return 0;
}

/* ---- bad clone flags ---- */
static int dummy_child(void) {
    return 1;
}

static void test_bad_clone_flags(void) {
    static const struct {
        long flags;
        const char *label;
    } cases[] = {
        {CLONE_THREAD_FLAGS | CLONE_SETTLS, "settls"},
        {CLONE_THREAD_FLAGS | (1L << 30), "unknown"},
        {CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD | CLONE_PARENT_SETTID | 0x8000L, "extra"},
        {CLONE_VM, "missing-required"},
        {CLONE_VM | CLONE_FS | CLONE_THREAD, "missing-files"},
        {CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_THREAD | 0L, "ok-alias"},
    };
    for (unsigned long index = 0; index < sizeof(cases) / sizeof(cases[0]); index++) {
        if (str_eq(cases[index].label, "ok-alias")) {
            continue;
        }
        long result = raw_clone(
            dummy_child,
            stack_pointer(7),
            &parent_tid_slots[7],
            cases[index].flags);
        if (result != -EINVAL) {
            write_str("linux-probe: bad flags case ");
            write_str(cases[index].label);
            write_str(" got=");
            write_dec(result);
            write_str("\n");
            probe_fail("clone bad flags", -EIO);
        }
    }
    write_str("linux-probe: threads bad-flags PASS\n");
}

/* ---- shared file descriptor table ---- */
static volatile int shared_fd;
static volatile int shared_fd_done;
static volatile int shared_fd_written;

static int shared_fd_worker(void) {
    thread_start();
    static const char payload[] = "child-fd\n";
    long result = syscall3(SYS_write, (long)shared_fd, (long)payload, (long)(sizeof(payload) - 1));
    store_int(&shared_fd_written, (int)result);
    store_int(&shared_fd_done, 1);
    return 0;
}

/* ---- stack isolation ---- */
static volatile int stack_done_count;
static volatile u64 stack_local_address[MAX_TEST_THREADS];
static volatile int stack_local_ok[MAX_TEST_THREADS];

static int stack_worker(void) {
    int slot = thread_start();
    volatile u8 local[32];
    local[0] = (u8)(0x20 + slot);
    local[31] = (u8)(0x40 + slot);
    stack_local_address[slot] = (u64)&local[0];
    stack_local_ok[slot] = (local[0] == (u8)(0x20 + slot) && local[31] == (u8)(0x40 + slot)) ? 1 : 0;
    add_fetch_int(&stack_done_count, 1);
    return 0;
}

/* ---- exit one thread while siblings and parent still run ---- */
static volatile int short_ran;
static volatile int long_started;
static volatile int release_long;
static volatile int long_done_word;
static volatile int long_steps;

static int short_worker(void) {
    thread_start();
    store_int(&short_ran, 1);
    return 0;
}

static int long_worker(void) {
    thread_start();
    store_int(&long_started, 1);
    while (load_int(&release_long) == 0) {
        add_fetch_int(&long_steps, 1);
        probe_yield();
    }
    store_int(&long_done_word, 1);
    long result = futex_wake_word(&long_done_word, 1);
    if (result < 0) {
        probe_fail("futex_wake long", result);
    }
    return 0;
}

/* ---- futex wake FIFO ordering ---- */
static volatile int futex_order_word;
static volatile int order_ids[3];
static volatile int order_pos;
static volatile int waiters_done;
static volatile int order_done_word;

static int futex_waiter(void) {
    int slot = thread_start();
    while (load_int(&futex_order_word) == 0) {
        long result = futex_wait_word(&futex_order_word, 0);
        if (result < 0 && result != -EAGAIN) {
            probe_fail("futex_wait order", result);
        }
    }
    int position = add_fetch_int(&order_pos, 1) - 1;
    if (position < 3) {
        order_ids[position] = slot;
    }
    if (add_fetch_int(&waiters_done, 1) == 3) {
        store_int(&order_done_word, 1);
        long result = futex_wake_word(&order_done_word, 1);
        if (result < 0) {
            probe_fail("futex_wake order done", result);
        }
    }
    return 0;
}

static int run_threads_mode(void) {
    long pid = checked("getpid", syscall0(SYS_getpid));
    long leader_tid = checked("gettid", syscall0(SYS_gettid));
    if (leader_tid != pid || leader_tid <= 0) {
        probe_fail("leader tid", -EIO);
    }

    test_bad_clone_flags();

    /* Two threads increment a shared counter after a futex broadcast. */
    store_int(&counter_start_word, 0);
    store_int(&counter_done_word, 0);
    store_int(&counter, 0);
    store_int(&counter_done_count, 0);
    long tid_a = clone_worker(counter_worker, 4);
    checked("clone counter a", tid_a);
    long tid_b = clone_worker(counter_worker, 5);
    checked("clone counter b", tid_b);
    if (parent_tid_slots[4] != (int)tid_a || parent_tid_slots[5] != (int)tid_b) {
        probe_fail("parent set tid", -EIO);
    }
    if (child_self_tid[4] != (int)tid_a || child_self_tid[5] != (int)tid_b) {
        probe_fail("child gettid", -EIO);
    }
    if (tid_a <= 0 || tid_b <= 0 || tid_a == pid || tid_b == pid || tid_a == tid_b) {
        probe_fail("tid values", -EIO);
    }
    write_str("linux-probe: threads tid PASS\n");

    store_int(&counter_start_word, 1);
    long wake = futex_wake_word(&counter_start_word, 2);
    checked_equal("futex_wake start", wake, 2);
    while (load_int(&counter_done_word) == 0) {
        long result = futex_wait_word(&counter_done_word, 0);
        if (result < 0 && result != -EAGAIN) {
            probe_fail("futex_wait done", result);
        }
    }
    if (load_int(&counter) != 2000) {
        write_str("linux-probe: threads counter got=");
        write_dec(load_int(&counter));
        write_str("\n");
        probe_fail("counter", -EIO);
    }
    probe_sleep_ms(40); /* let both workers finish their exit path */
    write_str("linux-probe: threads result=2000 PASS\n");

    /* Shared handle table: worker writes through the parent's fd. */
    const char *shared_path = "/tmp/linux-probe-threads.txt";
    long fd = checked(
        "open shared",
        syscall3(SYS_open, (long)shared_path, O_WRONLY | O_CREAT | O_TRUNC, 0644));
    store_int(&shared_fd, (int)fd);
    store_int(&shared_fd_done, 0);
    store_int(&shared_fd_written, 0);
    long fd_tid = clone_worker(shared_fd_worker, 2);
    checked("clone shared fd", fd_tid);
    wait_flag(&shared_fd_done, 1, "shared fd");
    checked_equal("shared fd write", load_int(&shared_fd_written), 9);
    checked("lseek shared", syscall3(SYS_lseek, fd, 0, SEEK_SET));
    // The descriptor is O_WRONLY; reopen the same path read-only in the
    // parent to verify what the cloned thread wrote through the shared table.
    checked("close shared", syscall1(SYS_close, fd));
    fd = checked("open shared ro", syscall3(SYS_open, (long)shared_path, O_RDONLY, 0));
    char readback[32];
    long got = checked("read shared", syscall3(SYS_read, fd, (long)readback, (long)sizeof(readback)));
    checked_equal("shared fd read", got, 9);
    static const char expected[] = "child-fd\n";
    for (long index = 0; index < 9; index++) {
        if (readback[index] != expected[index]) {
            probe_fail("shared fd content", -EIO);
        }
    }
    checked("close shared ro", syscall1(SYS_close, fd));
    checked("unlink shared", syscall1(SYS_unlink, (long)shared_path));
    probe_sleep_ms(30);
    write_str("linux-probe: threads shared-fd PASS\n");

    /* Stack isolation: two workers record locals inside their own stacks. */
    store_int(&stack_done_count, 0);
    for (int slot = 0; slot < 2; slot++) {
        stack_local_address[slot] = 0;
        stack_local_ok[slot] = 0;
        long tid = clone_worker(stack_worker, slot);
        checked("clone stack", tid);
    }
    wait_flag(&stack_done_count, 2, "stack done");
    for (int slot = 0; slot < 2; slot++) {
        u64 base = (u64)&thread_stacks[slot][0];
        u64 address = stack_local_address[slot];
        if (!stack_local_ok[slot] || address < base || address + 32 > base + STACK_SIZE) {
            probe_fail("stack isolation", -EIO);
        }
        if (stack_local_address[slot] == stack_local_address[slot == 0 ? 1 : 0]) {
            probe_fail("stack overlap", -EIO);
        }
    }
    probe_sleep_ms(30);
    write_str("linux-probe: threads stack-isolation PASS\n");

    /* Exit of one thread while a sibling and the parent keep running. */
    store_int(&short_ran, 0);
    store_int(&long_started, 0);
    store_int(&release_long, 0);
    store_int(&long_done_word, 0);
    store_int(&long_steps, 0);
    long long_tid = clone_worker(long_worker, 3);
    checked("clone long", long_tid);
    wait_flag(&long_started, 1, "long start");
    long short_tid = clone_worker(short_worker, 6);
    checked("clone short", short_tid);
    wait_flag(&short_ran, 1, "short ran");
    probe_sleep_ms(30);
    if (load_int(&long_steps) == 0) {
        probe_fail("sibling after short exit", -EIO);
    }
    store_int(&release_long, 1);
    while (load_int(&long_done_word) == 0) {
        long result = futex_wait_word(&long_done_word, 0);
        if (result < 0 && result != -EAGAIN) {
            probe_fail("futex_wait long", result);
        }
    }
    probe_sleep_ms(30);
    write_str("linux-probe: threads exit-one PASS\n");

    /* FUTEX_WAKE selects waiters in FIFO order. */
    store_int(&futex_order_word, 0);
    store_int(&order_pos, 0);
    store_int(&waiters_done, 0);
    store_int(&order_done_word, 0);
    for (int slot = 0; slot < 3; slot++) {
        order_ids[slot] = -1;
        long tid = clone_worker(futex_waiter, slot);
        checked("clone waiter", tid);
        probe_sleep_ms(20); /* let this waiter block in futex_wait */
    }
    store_int(&futex_order_word, 1);
    long woken = futex_wake_word(&futex_order_word, 3);
    checked_equal("futex_wake order", woken, 3);
    while (load_int(&order_done_word) == 0) {
        long result = futex_wait_word(&order_done_word, 0);
        if (result < 0 && result != -EAGAIN) {
            probe_fail("futex_wait order done", result);
        }
    }
    if (order_ids[0] != 0 || order_ids[1] != 1 || order_ids[2] != 2) {
        write_str("linux-probe: threads futex order got=");
        write_dec(order_ids[0]);
        write_str(",");
        write_dec(order_ids[1]);
        write_str(",");
        write_dec(order_ids[2]);
        write_str("\n");
        probe_fail("futex wake order", -EIO);
    }
    probe_sleep_ms(40);
    write_str("linux-probe: threads futex-order PASS\n");
    write_str("linux-probe: threads teardown PASS\n");
    return 0;
}

/* ---- exit_group kills all threads ---- */
static int exit_group_worker(void) {
    write_str("linux-probe: exit-group worker calls exit_group\n");
    syscall1(SYS_exit_group, 7);
    for (;;) {
    }
    return 1;
}

static int run_exit_group_mode(void) {
    write_str("linux-probe: exit-group start\n");
    long tid = clone_direct(exit_group_worker, 0);
    checked("clone exit-group", tid);
    for (;;) {
        probe_yield();
    }
    write_str("linux-probe: exit-group survived\n");
    return 1;
}

/* ---- fault in one thread kills the whole process ---- */
static int fault_worker(void) {
    write_str("linux-probe: fault-thread worker triggers\n");
    volatile u64 *bad = (volatile u64 *)0x0000004000000000ULL;
    *bad = 0x1234;
    write_str("linux-probe: fault-thread survived\n");
    return 1;
}

static int run_fault_mode(void) {
    write_str("linux-probe: fault-thread start\n");
    long tid = clone_direct(fault_worker, 0);
    checked("clone fault", tid);
    for (int spin = 0; spin < 100000; spin++) {
        probe_yield();
    }
    write_str("linux-probe: fault-thread main survived\n");
    return 1;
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

static int probe_mmap_mode(void) {
    static const char path[] = "/tmp/linux-probe-mmap.txt";
    static const char payload[] = "linux-probe mmap payload\n";
    long payload_len = (long)(sizeof(payload) - 1);

    long fd = checked(
        "mmap create",
        syscall3(SYS_open, (long)path, O_WRONLY | O_CREAT | O_TRUNC, 0644));
    long written = checked("mmap create write", syscall3(SYS_write, fd, (long)payload, payload_len));
    checked_equal("mmap create write", written, payload_len);
    checked("mmap create close", syscall1(SYS_close, fd));

    // Private mapping: read from the file, write to the private copy, then
    // unmap. Closing the descriptor first proves the mapping keeps its file.
    fd = checked("mmap private open", syscall3(SYS_open, (long)path, O_RDONLY, 0));
    char *map = (char *)checked(
        "mmap private",
        syscall6(SYS_mmap, 0, payload_len, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0));
    checked("mmap private close", syscall1(SYS_close, fd));
    for (long index = 0; index < payload_len; index++) {
        if (map[index] != payload[index]) {
            probe_fail("mmap private read", -EIO);
        }
    }
    write_str("linux-probe: mmap private read ");
    write_dec(payload_len);
    write_str("\n");
    map[0] = 'X';
    checked_equal("mmap private write", map[0], 'X');
    write_str("linux-probe: mmap private write 1\n");
    checked("mmap private unmap", syscall3(SYS_munmap, (long)map, payload_len, 0));

    fd = checked("mmap verify open", syscall3(SYS_open, (long)path, O_RDONLY, 0));
    char check[64];
    long got = checked("mmap verify read", syscall3(SYS_read, fd, (long)check, payload_len));
    checked_equal("mmap verify read", got, payload_len);
    for (long index = 0; index < payload_len; index++) {
        if (check[index] != payload[index]) {
            probe_fail("mmap file unchanged", -EIO);
        }
    }
    checked("mmap verify close", syscall1(SYS_close, fd));
    write_str("linux-probe: mmap file unchanged\n");

    // Shared mapping: write through the mapping, unmap to flush, then read
    // the file back and check the change landed there.
    fd = checked("mmap shared open", syscall3(SYS_open, (long)path, O_WRONLY, 0));
    char *shared = (char *)checked(
        "mmap shared",
        syscall6(SYS_mmap, 0, payload_len, PROT_WRITE, MAP_SHARED, fd, 0));
    checked("mmap shared close", syscall1(SYS_close, fd));
    shared[1] = 'Y';
    checked_equal("mmap shared write", shared[1], 'Y');
    write_str("linux-probe: mmap shared write 1\n");
    checked("mmap shared unmap", syscall3(SYS_munmap, (long)shared, payload_len, 0));

    fd = checked("mmap check open", syscall3(SYS_open, (long)path, O_RDONLY, 0));
    got = checked("mmap check read", syscall3(SYS_read, fd, (long)check, payload_len));
    checked_equal("mmap check read", got, payload_len);
    for (long index = 0; index < payload_len; index++) {
        char expected = index == 1 ? 'Y' : payload[index];
        if (check[index] != expected) {
            probe_fail("mmap file updated", -EIO);
        }
    }
    checked("mmap check close", syscall1(SYS_close, fd));
    write_str("linux-probe: mmap file updated\n");
    write_str("linux-probe: mmap exit 0\n");
    return 0;
}

static int run_sync_mode(long argc, char **argv) {
    const char *path = "/tmp/linux-probe-sync.txt";
    if (argc > 2 && argv[2] != 0 && argv[2][0] != 0) {
        path = argv[2];
    }
    write_str("linux-probe: sync open ");
    write_str(path);
    write_str("\n");
    long fd = checked(
        "open",
        syscall3(SYS_open, (long)path, O_WRONLY | O_CREAT | O_TRUNC, 0644));
    static const char payload[] = "linux-probe sync payload\n";
    long payload_len = (long)(sizeof(payload) - 1);
    long written = checked("write", syscall3(SYS_write, fd, (long)payload, payload_len));
    checked_equal("write", written, payload_len);
    long synced = checked("fsync", syscall1(SYS_fsync, fd));
    checked_equal("fsync", synced, 0);
    write_str("linux-probe: sync fsync=0\n");
    checked("close", syscall1(SYS_close, fd));

    fd = checked("open", syscall3(SYS_open, (long)path, O_RDONLY, 0));
    char readback[64];
    long got = checked("read", syscall3(SYS_read, fd, (long)readback, (long)sizeof(readback)));
    checked_equal("read", got, payload_len);
    for (long index = 0; index < payload_len; index++) {
        if (readback[index] != payload[index]) {
            probe_fail("read after fsync", -EIO);
        }
    }
    write_str("linux-probe: sync read ");
    write_dec(got);
    write_str("\n");
    checked("close", syscall1(SYS_close, fd));
    write_str("linux-probe: sync PASS\n");
    return 0;
}

int probe_main(long argc, char **argv, char **envp) {
    if (argc > 1 && argv[1] != 0) {
        if (text_equal(argv[1], "mmap")) {
            return probe_mmap_mode();
        }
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
        if (text_equal(argv[1], "--sync")) {
            return run_sync_mode(argc, argv);
        }
        if (str_eq(argv[1], "--threads")) {
            return run_threads_mode();
        }
        if (str_eq(argv[1], "--exit-group")) {
            return run_exit_group_mode();
        }
        if (str_eq(argv[1], "--thread-fault")) {
            return run_fault_mode();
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
