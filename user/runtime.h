#ifndef ANGEL_USER_RUNTIME_H
#define ANGEL_USER_RUNTIME_H

#include <stdint.h>
#include <stddef.h>

static inline long angel_syscall6(uint64_t number, uint64_t a, uint64_t b, uint64_t c,
                                  uint64_t d, uint64_t e, uint64_t f) {
    register uint64_t r10 __asm__("r10") = d;
    register uint64_t r8 __asm__("r8") = e;
    register uint64_t r9 __asm__("r9") = f;
    register uint64_t rax __asm__("rax") = number;
    register uint64_t rdi __asm__("rdi") = a;
    register uint64_t rsi __asm__("rsi") = b;
    register uint64_t rdx __asm__("rdx") = c;
    __asm__ volatile ("syscall"
        : "+r"(rax)
        : "r"(rdi), "r"(rsi), "r"(rdx), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory");
    return (long)rax;
}

static inline long angel_syscall4(uint64_t number, uint64_t a, uint64_t b, uint64_t c,
                                  uint64_t d) {
    return angel_syscall6(number, a, b, c, d, 0, 0);
}

static inline long angel_write(long fd, const void *buffer, size_t length) {
    return angel_syscall4(0, (uint64_t)fd, (uint64_t)buffer, length, 0);
}

static inline long angel_read(long fd, void *buffer, size_t length) {
    return angel_syscall4(1, (uint64_t)fd, (uint64_t)buffer, length, 0);
}

static inline long angel_exit(int code) {
    return angel_syscall4(2, (uint64_t)(int64_t)code, 0, 0, 0);
}

static inline long angel_getpid(void) {
    return angel_syscall4(3, 0, 0, 0, 0);
}

static inline long angel_yield(void) {
    return angel_syscall4(4, 0, 0, 0, 0);
}

static inline long angel_sleep(uint64_t milliseconds) {
    return angel_syscall4(5, milliseconds, 0, 0, 0);
}

static inline long angel_spawn(const char *path) {
    return angel_syscall4(8, (uint64_t)path, 0, 0, 0);
}

static inline long angel_close(long fd) {
    return angel_syscall4(10, (uint64_t)fd, 0, 0, 0);
}

static inline long angel_getuid(void) {
    return angel_syscall4(12, 0, 0, 0, 0);
}

static inline long angel_getgid(void) {
    return angel_syscall4(13, 0, 0, 0, 0);
}

static inline long angel_proc_list(void *buffer, size_t count) {
    return angel_syscall4(14, (uint64_t)buffer, count, 0, 0);
}

static inline long angel_open(const char *path, uint64_t flags) {
    return angel_syscall4(15, (uint64_t)path, flags, 0, 0);
}

static inline long angel_lseek(long fd, int64_t offset, uint64_t whence) {
    return angel_syscall4(16, (uint64_t)fd, (uint64_t)offset, whence, 0);
}

/* Access flags, same values as the kernel and the host library. */
#define ANGEL_O_RDONLY 0
#define ANGEL_O_WRONLY 1
#define ANGEL_O_RDWR 2
#define ANGEL_O_CREAT 0100
#define ANGEL_O_TRUNC 01000
#define ANGEL_O_APPEND 02000

/* Result of stat/fstat. Layout shared with the kernel, do not reorder. */
struct angel_stat {
    uint64_t ino;
    uint64_t size;
    uint32_t mode;
    uint32_t uid;
    uint32_t gid;
    uint32_t kind;
};

#define ANGEL_KIND_FILE 0
#define ANGEL_KIND_DIR 1
#define ANGEL_KIND_CONSOLE 2

static inline long angel_stat(const char *path, struct angel_stat *out) {
    return angel_syscall4(17, (uint64_t)path, (uint64_t)out, 0, 0);
}

static inline long angel_fstat(long fd, struct angel_stat *out) {
    return angel_syscall4(18, (uint64_t)fd, (uint64_t)out, 0, 0);
}

static inline size_t angel_strlen(const char *text) {
    size_t length = 0;
    while (text[length] != 0) length++;
    return length;
}

static inline void angel_print(const char *text) {
    angel_write(1, text, angel_strlen(text));
}

static inline void angel_print_int(long value) {
    char buffer[24];
    int index = 0;
    if (value < 0) {
        buffer[index++] = '-';
        value = -value;
    }
    char digits[20];
    int count = 0;
    if (value == 0) digits[count++] = '0';
    while (value > 0) {
        digits[count++] = (char)('0' + (value % 10));
        value /= 10;
    }
    while (count > 0) buffer[index++] = digits[--count];
    angel_write(1, buffer, (size_t)index);
}

#endif
