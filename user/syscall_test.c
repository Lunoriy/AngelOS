// Ring-3 check of the descriptor layer. The kernel prints one line per check
// and the boot test in scripts/test.sh matches on them.
#include "runtime.h"

static int failures;
static int checks;

static void expect(int condition, const char *name) {
    checks++;
    if (!condition) failures++;
    angel_print("[fd] ");
    angel_print(name);
    angel_print(condition ? " PASS\n" : " FAIL\n");
}

static int match(const char *left, const char *right, uint64_t length) {
    for (uint64_t index = 0; index < length; index++) {
        if (left[index] != right[index]) return 0;
    }
    return 1;
}

void main_impl(int argc, char **argv) {
    (void)argc;
    (void)argv;
    struct angel_stat info;
    char buffer[32];

    // stdin, stdout and stderr exist and are the console.
    expect(angel_fstat(0, &info) == 0 && info.kind == ANGEL_KIND_CONSOLE,
           "stdin is the console");
    expect(angel_fstat(1, &info) == 0 && info.kind == ANGEL_KIND_CONSOLE,
           "stdout is the console");
    expect(angel_fstat(2, &info) == 0, "stderr exists");

    // A fresh handle sits above the three console slots.
    long fd = angel_open("/fdt/one", ANGEL_O_RDWR | ANGEL_O_CREAT | ANGEL_O_TRUNC);
    expect(fd >= 3, "open returns a descriptor above stdio");
    expect(angel_write(fd, "hello", 5) == 5, "write through the descriptor");
    expect(angel_lseek(fd, 0, 0) == 0, "seek to the start");
    long got = angel_read(fd, buffer, 5);
    expect(got == 5 && match(buffer, "hello", 5), "read back through the descriptor");
    expect(angel_lseek(fd, 0, 1) == 5, "seek relative to the current offset");
    expect(angel_fstat(fd, &info) == 0 && info.size == 5, "fstat reports the size");

    // A second open gets its own offset, the first one keeps its own.
    long other = angel_open("/fdt/one", ANGEL_O_RDONLY);
    expect(other > fd, "a second open gets a new slot");
    expect(angel_read(other, buffer, 1) == 1 && buffer[0] == 'h',
           "independent offset on a second descriptor");
    expect(angel_lseek(fd, 0, 1) == 5, "first descriptor keeps its own offset");

    // Append mode writes at the end even after a seek.
    long tail = angel_open("/fdt/one", ANGEL_O_WRONLY | ANGEL_O_APPEND);
    expect(angel_lseek(tail, 0, 0) == 0, "seek works on an append descriptor");
    expect(angel_write(tail, "!", 1) == 1, "append write");
    expect(angel_fstat(tail, &info) == 0 && info.size == 6, "append grew the file");

    // stat by path and short read at end of file.
    expect(angel_stat("/fdt/one", &info) == 0 && info.size == 6, "stat by path");
    expect(angel_read(other, buffer, sizeof buffer) == 5, "short read at end of file");

    // Real error numbers, not -1.
    expect(angel_close(fd) == 0, "close");
    expect(angel_close(fd) == -9, "double close is EBADF");
    expect(angel_read(fd, buffer, 1) == -9, "read on a closed descriptor is EBADF");
    expect(angel_open("/fdt/missing", ANGEL_O_RDONLY) == -2, "missing file is ENOENT");
    expect(angel_open("fdt/one", ANGEL_O_RDONLY) == -22, "relative path is EINVAL");
    expect(angel_lseek(0, 0, 0) == -29, "seek on the console is ESPIPE");
    expect(angel_stat("/fdt/one", (struct angel_stat *)16) == -14, "bad stat pointer is EFAULT");

    // Exhaust the table, then close everything again so the leak check passes.
    long fds[64];
    int opened = 0;
    for (; opened < 64; opened++) {
        fds[opened] = angel_open("/fdt/one", ANGEL_O_RDONLY);
        if (fds[opened] < 0) break;
    }
    expect(angel_open("/fdt/one", ANGEL_O_RDONLY) == -24, "full table is EMFILE");
    for (int index = 0; index < opened; index++) angel_close(fds[index]);
    expect(angel_close(other) == 0 && angel_close(tail) == 0, "cleanup closes the rest");

    angel_print("[fd] summary ");
    angel_print_int(checks);
    angel_print(" checks, ");
    angel_print_int(failures);
    angel_print(failures == 0 ? " failures: PASS\n" : " failures: FAIL\n");
    angel_exit(failures == 0 ? 0 : 1);
}
