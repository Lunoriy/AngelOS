#include "runtime.h"

/* Descriptor layer smoke test. Every check prints one line on success; the
 * first failure prints the label and returns a non-zero status. The kernel
 * shell runs this image from `user test`, scripts/test.sh asserts the lines. */

static int failures;

static void pass(const char *label) {
    puts("[fd] ");
    puts(label);
    puts(" PASS\n");
}

static int expect(const char *label, int ok) {
    if (ok) {
        pass(label);
        return 1;
    }
    puts("[fd] ");
    puts(label);
    puts(" FAILED\n");
    failures++;
    return 0;
}

static int same(const char *a, const char *b, u64 length) {
    for (u64 index = 0; index < length; index++) {
        if (a[index] != b[index]) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    i64 pid = user_getpid();
    if (pid <= 0) {
        puts("syscall: getpid FAILED\n");
        return 1;
    }
    if (user_write(1, "syscall: write PASS\n", 20) <= 0) {
        return 2;
    }
    /* An invalid system-call number must return an error, not execute. */
    if (syscall1(0x7fffffff, 1) >= 0) {
        puts("syscall: invalid number accepted\n");
        return 3;
    }
    /* A user pointer into unmapped space must be rejected. */
    if (user_write(1, (const void *)0x00004000dead0000ULL, 8) >= 0) {
        puts("syscall: invalid pointer accepted\n");
        return 4;
    }
    if ((i64)user_mmap(4096, PROT_WRITE | PROT_EXEC) >= 0) {
        puts("syscall: W+X mmap accepted\n");
        return 5;
    }
    if (user_munmap((void *)0x60000000ULL, 4096) >= 0) {
        puts("syscall: unmapped munmap accepted\n");
        return 6;
    }
    if (user_close(2) != 0) {
        puts("syscall: close stderr FAILED\n");
        return 7;
    }
    if (user_close(2) == 0) {
        puts("syscall: double close accepted\n");
        return 8;
    }
    puts("syscall: invalid number/pointer/W+X PASS\n");

    /* Descriptor layer. fds 0 and 1 are the console, 2 was closed above, so the
     * lowest free descriptor is 2. */
    const char *path = "/tmp/fd-smoke";
    i64 fd = user_open(path, O_RDWR | O_CREAT | O_TRUNC);
    if (!expect("create", fd == 2)) {
        return 9;
    }
    if (!expect("write", user_write(fd, "hello fd", 8) == 8)) {
        return 10;
    }

    char buffer[16];
    expect("lseek", user_lseek(fd, 0, SEEK_SET) == 0);
    i64 count = user_read(fd, buffer, 8);
    expect("seek-then-read", count == 8 && same(buffer, "hello fd", 8));
    expect("short-read", user_read(fd, buffer, 8) == 0);

    angel_stat info;
    if (!expect("fstat", user_fstat(fd, &info) == 0)) {
        return 11;
    }
    expect("fstat-size", info.size == 8 && info.kind == KIND_FILE);

    char extra[2] = {'!', 0};
    i64 appender = user_open(path, O_WRONLY | O_APPEND);
    if (!expect("append", appender >= 0 && user_write(appender, extra, 1) == 1)) {
        return 12;
    }
    expect("append-offset", user_lseek(appender, 0, SEEK_END) == 9);
    user_close(appender);
    expect("stat", user_stat(path, &info) == 0 && info.size == 9);

    expect("seek-negative", user_lseek(fd, -1, SEEK_SET) == -EINVAL);
    expect("double-close", user_close(fd) == 0 && user_close(fd) == -EBADF);
    expect("read-closed", user_read(fd, buffer, 1) == -EBADF);
    expect("open-missing", user_open("/tmp/fd-missing", O_RDONLY) == -ENOENT);
    expect("open-bad-flags", user_open(path, 04000) == -EINVAL);

    i64 write_only = user_open(path, O_WRONLY);
    if (!expect("open-write-only", write_only >= 0)) {
        return 13;
    }
    expect("read-write-only", user_read(write_only, buffer, 1) == -EBADF);
    user_close(write_only);

    /* Exhaust the table: 0, 1 and the free slot 2 are the only used slots, so
     * 62 opens succeed and the next one fails with EMFILE. */
    i64 opened = 0;
    i64 last = 0;
    i64 holders[64];
    for (i64 index = 0; index < 64; index++) {
        last = user_open(path, O_RDONLY);
        if (last < 0) {
            break;
        }
        holders[opened++] = last;
    }
    expect("emfile", last == -EMFILE && opened == 62);
    for (i64 index = 0; index < opened; index++) {
        user_close(holders[index]);
    }
    if (!expect("slot-reuse", user_open(path, O_RDONLY) == 2)) {
        return 14;
    }
    user_close(2);

    if (failures == 0) {
        puts("[fd] summary 17 checks, 0 failures: PASS\n");
        return 0;
    }
    puts("[fd] summary has failures: FAIL\n");
    return 20;
}
