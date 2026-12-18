#define ANGEL_MAIN_ARGS 1
#include "runtime.h"

#define WNOHANG 1
#define LINUX_PIPE 22
#define LINUX_DUP 32
#define LINUX_DUP2 33
#define LINUX_WAIT4 61

typedef struct {
    u32 pid;
    u32 parent;
    u32 state;
    u32 uid;
    u32 gid;
    char name[16];
    u32 threads;
} proc_info;

static unsigned char payload[16384];
static unsigned char receive_buf[16384];

static int same(const char *left, const char *right) {
    u64 index = 0;
    while (left[index] != 0 && right[index] != 0) {
        if (left[index] != right[index]) {
            return 0;
        }
        index++;
    }
    return left[index] == right[index];
}

static void copy_text(char *destination, const char *source, u64 limit) {
    u64 index = 0;
    while (index + 1 < limit && source[index] != 0) {
        destination[index] = source[index];
        index++;
    }
    destination[index] = 0;
}

static i64 parse_number(const char *text) {
    i64 value = 0;
    if (text == 0) {
        return -1;
    }
    while (*text != 0) {
        if (*text < '0' || *text > '9') {
            return -1;
        }
        value = value * 10 + (*text - '0');
        text++;
    }
    return value;
}

static void text_number(char *destination, i64 value) {
    char digits[24];
    int count = 0;
    if (value == 0) {
        destination[0] = '0';
        destination[1] = 0;
        return;
    }
    if (value < 0) {
        *destination++ = '-';
        value = -value;
    }
    while (value > 0 && count < 23) {
        digits[count++] = (char)('0' + value % 10);
        value /= 10;
    }
    while (count > 0) {
        *destination++ = digits[--count];
    }
    *destination = 0;
}

static i64 spawn_role(const char *role, const char *a1, const char *a2, const char *a3) {
    char arg0[16];
    char arg1[32];
    char arg2[32];
    char arg3[32];
    char arg4[32];
    copy_text(arg0, "ipc_test", sizeof(arg0));
    copy_text(arg1, role, sizeof(arg1));
    char *argv[6] = {arg0, arg1, arg2, arg3, arg4, 0};
    int argc = 2;
    if (a1 != 0) {
        copy_text(arg2, a1, sizeof(arg2));
        argc = 3;
    }
    if (a2 != 0) {
        copy_text(arg3, a2, sizeof(arg3));
        argc = 4;
    }
    if (a3 != 0) {
        copy_text(arg4, a3, sizeof(arg4));
        argc = 5;
    }
    return user_spawn_args("ipc_test", argv, argc, 0, 0);
}

static i64 wait_pid_retry(i64 pid, int *status, int max_ms) {
    int loops = max_ms / 10;
    for (int attempt = 0; attempt < loops; attempt++) {
        i64 result = user_wait4(pid, status, WNOHANG, 0);
        if (result == pid || result < 0) {
            return result;
        }
        user_sleep(10);
    }
    user_kill(pid, SIGKILL);
    for (int attempt = 0; attempt < 100; attempt++) {
        i64 result = user_wait4(pid, status, WNOHANG, 0);
        if (result == pid || result < 0) {
            break;
        }
        user_sleep(10);
    }
    return 0;
}

static i64 process_state(i64 pid) {
    proc_info infos[16];
    i64 count = syscall2(SYS_PROC_LIST, (i64)infos, 16);
    if (count <= 0) {
        return -1;
    }
    for (i64 index = 0; index < count; index++) {
        if ((i64)infos[index].pid == pid) {
            return (i64)infos[index].state;
        }
    }
    return -1;
}

static void fill_pattern(unsigned char *buffer, u64 length, u64 seed) {
    for (u64 index = 0; index < length; index++) {
        buffer[index] = (unsigned char)((seed + index) % 251);
    }
}

static int verify_pattern(const unsigned char *buffer, u64 length, u64 seed) {
    for (u64 index = 0; index < length; index++) {
        if (buffer[index] != (unsigned char)((seed + index) % 251)) {
            return 0;
        }
    }
    return 1;
}

static int child_reader(char **argv) {
    i64 read_fd = parse_number(argv[2]);
    i64 write_fd = parse_number(argv[3]);
    if (read_fd < 0 || write_fd < 0) {
        return 1;
    }
    user_close((int)write_fd);
    char buffer[32];
    i64 got = user_read((int)read_fd, buffer, sizeof(buffer));
    if (got != 10) {
        return 2;
    }
    const char expected[] = "hello-pipe";
    for (int index = 0; index < 10; index++) {
        if (buffer[index] != expected[index]) {
            return 3;
        }
    }
    i64 eof = user_read((int)read_fd, buffer, sizeof(buffer));
    if (eof != 0) {
        return 4;
    }
    user_close((int)read_fd);
    return 0;
}

static int child_ring_reader(char **argv, int slow) {
    i64 read_fd = parse_number(argv[2]);
    i64 write_fd = parse_number(argv[3]);
    i64 total = parse_number(argv[4]);
    if (read_fd < 0 || write_fd < 0 || total < 0) {
        return 1;
    }
    user_close((int)write_fd);
    unsigned char buffer[128];
    i64 received = 0;
    while (received < total) {
        i64 got = user_read((int)read_fd, buffer, sizeof(buffer));
        if (got <= 0) {
            return 2;
        }
        for (i64 index = 0; index < got; index++) {
            u64 position = (u64)(received + index);
            if (buffer[index] != (unsigned char)(position % 251)) {
                return 3;
            }
        }
        received += got;
        if (slow) {
            user_sleep(4);
        }
    }
    i64 eof = user_read((int)read_fd, buffer, sizeof(buffer));
    if (eof != 0) {
        return 4;
    }
    user_close((int)read_fd);
    return 0;
}

static int child_epipe_writer(char **argv) {
    i64 write_fd = parse_number(argv[2]);
    i64 read_fd = parse_number(argv[3]);
    if (write_fd < 0 || read_fd < 0) {
        return 1;
    }
    user_close((int)read_fd);
    fill_pattern(payload, 8192, 17);
    i64 result = user_write((int)write_fd, payload, 8192);
    user_close((int)write_fd);
    return result == EPIPE ? 0 : 5;
}

static int child_watchdog(char **argv) {
    i64 parent = parse_number(argv[2]);
    if (parent <= 0) {
        return 1;
    }
    user_sleep(60000);
    i64 result = user_kill(parent, SIGKILL);
    return result == 0 ? 0 : 2;
}

static int child_pending_self(void) {
    u64 bit = 1ULL << SIGTERM;
    i64 old = user_sigmask(bit);
    (void)old;
    i64 result = user_kill(user_getpid(), SIGTERM);
    if (result != 0) {
        return 1;
    }
    puts("[ipc] pending: survived blocked return\n");
    user_sigmask(0);
    puts("[ipc] pending: FAILED not delivered on unblock return\n");
    return 2;
}

static int dispatch_role(int argc, char **argv) {
    if (argc < 2) {
        return 99;
    }
    if (same(argv[1], "reader")) {
        return child_reader(argv);
    }
    if (same(argv[1], "ring_reader")) {
        return child_ring_reader(argv, 0);
    }
    if (same(argv[1], "slow_reader")) {
        return child_ring_reader(argv, 1);
    }
    if (same(argv[1], "epipe_writer")) {
        return child_epipe_writer(argv);
    }
    if (same(argv[1], "watchdog")) {
        return child_watchdog(argv);
    }
    if (same(argv[1], "sleep_loop") || same(argv[1], "stop_loop")) {
        for (;;) {
            user_sleep(30);
        }
    }
    if (same(argv[1], "ignore_kill")) {
        user_sigmask(~0ULL);
        user_signal(SIGKILL, 1);
        for (;;) {
            user_sleep(50);
        }
    }
    if (same(argv[1], "pending_self")) {
        return child_pending_self();
    }
    if (same(argv[1], "selfkill")) {
        user_kill(user_getpid(), SIGTERM);
        puts("[ipc] selfkill: FAILED survived kill return\n");
        return 1;
    }
    if (same(argv[1], "exit42")) {
        return 42;
    }
    if (same(argv[1], "sleepy")) {
        user_sleep(300);
        return 5;
    }
    return 98;
}

static int test_blocking_eof(void) {
    int fds[2];
    if (user_pipe(fds) != 0) {
        return 0;
    }
    char r[16];
    char w[16];
    text_number(r, fds[0]);
    text_number(w, fds[1]);
    i64 child = spawn_role("reader", r, w, 0);
    if (child <= 0) {
        return 0;
    }
    user_close(fds[0]);
    user_sleep(120);
    const char message[] = "hello-pipe";
    i64 wrote = user_write(fds[1], message, 10);
    user_sleep(40);
    user_close(fds[1]);
    int status = -1;
    i64 result = wait_pid_retry(child, &status, 4000);
    return wrote == 10 && result == child && status == 0;
}

static int test_ring_wrap(void) {
    int fds[2];
    if (user_pipe(fds) != 0) {
        return 0;
    }
    for (u64 round = 0; round < 3; round++) {
        fill_pattern(payload, 3000, round * 3000);
        i64 wrote = user_write(fds[1], payload, 3000);
        if (wrote != 3000) {
            return 0;
        }
        i64 got = user_read(fds[0], receive_buf, 3000);
        if (got != 3000 || !verify_pattern(receive_buf, 3000, round * 3000)) {
            return 0;
        }
    }
    user_close(fds[0]);
    user_close(fds[1]);
    return 1;
}

static int test_ring_blocking(void) {
    int fds[2];
    if (user_pipe(fds) != 0) {
        return 0;
    }
    char r[16];
    char w[16];
    char total[16];
    text_number(r, fds[0]);
    text_number(w, fds[1]);
    text_number(total, 8192);
    i64 child = spawn_role("ring_reader", r, w, total);
    if (child <= 0) {
        return 0;
    }
    user_close(fds[0]);
    fill_pattern(payload, 8192, 0);
    i64 wrote = user_write(fds[1], payload, 8192);
    user_close(fds[1]);
    int status = -1;
    i64 result = wait_pid_retry(child, &status, 6000);
    return wrote == 8192 && result == child && status == 0;
}

static int test_epipe(void) {
    int fds[2];
    if (user_pipe(fds) != 0) {
        return 0;
    }
    user_close(fds[0]);
    char byte = 'x';
    i64 direct = user_write(fds[1], &byte, 1);
    user_close(fds[1]);
    if (direct != EPIPE) {
        return 0;
    }
    if (user_pipe(fds) != 0) {
        return 0;
    }
    char r[16];
    char w[16];
    text_number(r, fds[0]);
    text_number(w, fds[1]);
    i64 child = spawn_role("epipe_writer", w, r, 0);
    if (child <= 0) {
        return 0;
    }
    user_sleep(120);
    user_close(fds[0]);
    int status = -1;
    i64 result = wait_pid_retry(child, &status, 4000);
    user_close(fds[1]);
    return result == child && status == 0;
}

static int test_dup_numbers(void) {
    int fds[2];
    if (syscall1(LINUX_PIPE, (i64)fds) != 0) {
        return 0;
    }
    if (user_write(fds[1], "abc", 3) != 3) {
        return 0;
    }
    i64 duplicated = syscall1(LINUX_DUP, fds[1]);
    if (duplicated < 0 || duplicated == fds[1]) {
        return 0;
    }
    if (user_write((int)duplicated, "def", 3) != 3) {
        return 0;
    }
    user_close(fds[1]);
    char buffer[16];
    i64 got = user_read(fds[0], buffer, 6);
    if (got != 6 || buffer[0] != 'a' || buffer[5] != 'f') {
        return 0;
    }
    i64 target = syscall2(LINUX_DUP2, duplicated, 9);
    if (target != 9) {
        return 0;
    }
    user_close((int)duplicated);
    if (user_write(9, "g", 1) != 1) {
        return 0;
    }
    user_close(9);
    if (user_read(fds[0], buffer, 4) != 1 || buffer[0] != 'g') {
        return 0;
    }
    if (user_read(fds[0], buffer, 4) != 0) {
        return 0;
    }
    user_close(fds[0]);
    if (syscall1(LINUX_DUP, 99) != -9) {
        return 0;
    }

    int native[2];
    if (syscall1(SYS_PIPE, (i64)native) != 0) {
        return 0;
    }
    i64 native_dup = syscall1(SYS_DUP, native[1]);
    if (native_dup < 0 || syscall2(SYS_DUP2, native_dup, 11) != 11) {
        return 0;
    }
    user_close(native[1]);
    user_close((int)native_dup);
    if (user_write(11, "xy", 2) != 2) {
        return 0;
    }
    user_close(11);
    if (user_read(native[0], buffer, 4) != 2 || buffer[0] != 'x' || buffer[1] != 'y') {
        return 0;
    }
    if (user_read(native[0], buffer, 4) != 0) {
        return 0;
    }
    user_close(native[0]);
    return 1;
}

static int test_wait4_status(void) {
    i64 child = spawn_role("exit42", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    int status = 0;
    i64 result = user_wait4(child, &status, 0, 0);
    if (result != child || status != (42 << 8)) {
        return 0;
    }

    child = spawn_role("exit42", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    int linux_status = 0;
    result = syscall4(LINUX_WAIT4, child, (i64)&linux_status, 0, 0);
    if (result != child || linux_status != (42 << 8)) {
        return 0;
    }

    child = spawn_role("sleepy", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    status = -1;
    result = user_wait4(child, &status, WNOHANG, 0);
    if (result != 0) {
        return 0;
    }
    result = wait_pid_retry(child, &status, 4000);
    if (result != child || status != (5 << 8)) {
        return 0;
    }

    if (user_wait4(999, &status, 0, 0) != -10) {
        return 0;
    }
    return 1;
}

static int signal_default(const char *role, i64 signal) {
    i64 child = spawn_role(role, 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    user_sleep(100);
    if (user_kill(child, signal) != 0) {
        return 0;
    }
    int status = 0;
    i64 result = wait_pid_retry(child, &status, 4000);
    return result == child && (status & 0x7f) == signal;
}

static int wait_stopped(i64 child, int expected_signal) {
    int status = 0;
    i64 result = user_wait4(child, &status, WUNTRACED, 0);
    return result == child && status == ((expected_signal << 8) | 0x7f);
}

static int test_signals_default(void) {
    if (!signal_default("sleep_loop", SIGTERM)) {
        return 0;
    }
    if (!signal_default("sleep_loop", SIGINT)) {
        return 0;
    }
    if (!signal_default("sleep_loop", SIGQUIT)) {
        return 0;
    }
    if (!signal_default("sleep_loop", SIGKILL)) {
        return 0;
    }
    i64 child = spawn_role("ignore_kill", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    user_sleep(150);
    if (user_kill(child, SIGKILL) != 0) {
        return 0;
    }
    int status = 0;
    i64 result = wait_pid_retry(child, &status, 4000);
    if (result != child || (status & 0x7f) != SIGKILL) {
        return 0;
    }

    child = spawn_role("stop_loop", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    user_sleep(120);
    if (user_kill(child, SIGSTOP) != 0) {
        return 0;
    }
    if (!wait_stopped(child, SIGSTOP)) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    int stop_status = -1;
    if (user_wait4(child, &stop_status, WUNTRACED | WNOHANG, 0) != 0) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    /* Process state 4 is stopped; state 3 is not-responding. */
    if (process_state(child) != 4) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    if (user_kill(child, SIGCONT) != 0) {
        return 0;
    }
    user_sleep(150);
    if (process_state(child) != 1) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    user_kill(child, SIGTSTP);
    if (!wait_stopped(child, SIGTSTP)) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    user_kill(child, SIGCONT);
    user_kill(child, SIGTTIN);
    if (!wait_stopped(child, SIGTTIN)) {
        user_kill(child, SIGKILL);
        wait_pid_retry(child, &status, 2000);
        return 0;
    }
    user_kill(child, SIGCONT);
    user_sleep(100);
    user_kill(child, SIGTERM);
    result = wait_pid_retry(child, &status, 4000);
    if (result != child || (status & 0x7f) != SIGTERM) {
        return 0;
    }

    child = spawn_role("exit42", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    result = wait_pid_retry(child, &status, 4000);
    if (result != child || status != (42 << 8)) {
        return 0;
    }
    return 1;
}

static int test_pending_delivery(void) {
    i64 child = spawn_role("pending_self", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    int status = 0;
    i64 result = wait_pid_retry(child, &status, 4000);
    if (result != child || (status & 0x7f) != SIGTERM) {
        return 0;
    }
    child = spawn_role("selfkill", 0, 0, 0);
    if (child <= 0) {
        return 0;
    }
    status = 0;
    result = wait_pid_retry(child, &status, 4000);
    return result == child && (status & 0x7f) == SIGTERM;
}

static int test_both_block(void) {
    int fds[2];
    if (user_pipe(fds) != 0) {
        return 0;
    }
    char r[16];
    char w[16];
    char total[16];
    text_number(r, fds[0]);
    text_number(w, fds[1]);
    text_number(total, 9000);
    i64 child = spawn_role("slow_reader", r, w, total);
    if (child <= 0) {
        return 0;
    }
    user_close(fds[0]);
    user_sleep(150);
    fill_pattern(payload, 9000, 0);
    i64 wrote = user_write(fds[1], payload, 9000);
    user_close(fds[1]);
    int status = -1;
    i64 result = wait_pid_retry(child, &status, 8000);
    return wrote == 9000 && result == child && status == 0;
}

static void report(const char *label, int passed, int *failures) {
    puts("[ipc] ");
    puts(label);
    puts(passed ? ": PASS\n" : ": FAIL\n");
    if (!passed) {
        (*failures)++;
    }
}

int main(int argc, char **argv, char **envp) {
    (void)envp;
    if (argc >= 2) {
        return dispatch_role(argc, argv);
    }

    char parent_text[24];
    text_number(parent_text, user_getpid());
    i64 watchdog = spawn_role("watchdog", parent_text, 0, 0);

    int failures = 0;
    int checks = 0;
    checks++;
    report("blocking and EOF", test_blocking_eof(), &failures);
    checks++;
    report("ring buffer wraparound", test_ring_wrap(), &failures);
    checks++;
    report("blocking write full", test_ring_blocking(), &failures);
    checks++;
    report("EPIPE on closed reader", test_epipe(), &failures);
    checks++;
    report("dup/dup2 numbers", test_dup_numbers(), &failures);
    checks++;
    report("wait4 status", test_wait4_status(), &failures);
    checks++;
    report("signals default actions", test_signals_default(), &failures);
    checks++;
    report("pending return to ring 3", test_pending_delivery(), &failures);
    checks++;
    report("both sides block no deadlock", test_both_block(), &failures);

    if (watchdog > 0) {
        // Kill the watchdog and reap it before the summary or exit, so it
        // cannot fire later and turn a finished run into signal -1.
        user_kill(watchdog, SIGKILL);
        int status = 0;
        user_wait4(watchdog, &status, 0, 0);
    }

    puts("[ipc] summary ");
    put_i64(checks);
    puts(" checks, ");
    put_i64(failures);
    puts(" failures: ");
    puts(failures == 0 ? "PASS\n" : "FAIL\n");
    return failures == 0 ? 0 : 1;
}
