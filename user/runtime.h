#ifndef ANGEL_USER_RUNTIME_H
#define ANGEL_USER_RUNTIME_H

typedef unsigned long u64;
typedef long i64;
typedef unsigned int u32;

#define SYS_WRITE 0
#define SYS_READ 1
#define SYS_EXIT 2
#define SYS_GETPID 3
#define SYS_YIELD 4
#define SYS_SLEEP 5
#define SYS_MMAP 6
#define SYS_MUNMAP 7
#define SYS_SPAWN 8
#define SYS_WAIT 9
#define SYS_CLOSE 10
#define SYS_SPAWN_ARGS 11
#define SYS_GETUID 12
#define SYS_GETGID 13
#define SYS_PROC_LIST 14
#define SYS_OPEN 15
#define SYS_LSEEK 16
#define SYS_STAT 17
#define SYS_FSTAT 18
#define SYS_DUP2 19

/* open(2) flags. O_CREAT, O_TRUNC and O_APPEND use the octal values from
 * docs/api/syscalls.md so a guest of another Unix sees familiar numbers. */
#define O_RDONLY 0
#define O_WRONLY 1
#define O_RDWR 2
#define O_ACCMODE 3
#define O_CREAT 0100
#define O_TRUNC 01000
#define O_APPEND 02000

#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2

/* Descriptor syscalls return -errno on failure. */
#define ENOENT 2
#define EBADF 9
#define EACCES 13
#define EINVAL 22
#define EMFILE 24
#define ENOSPC 28

#define KIND_FILE 0
#define KIND_DIR 1
#define KIND_CONSOLE 2

/* Result of stat/fstat: 32 bytes, repr(C), the layout in
 * docs/api/syscalls.md. */
typedef struct {
    u64 ino;
    u64 size;
    u32 mode;
    u32 uid;
    u32 gid;
    u32 kind;
} angel_stat;

#define PROT_READ 1
#define PROT_WRITE 2
#define PROT_EXEC 4

static inline i64 syscall0(i64 number) {
    i64 result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number) : "rcx", "r11", "memory");
    return result;
}

static inline i64 syscall1(i64 number, i64 a) {
    i64 result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number), "D"(a) : "rcx", "r11", "memory");
    return result;
}

static inline i64 syscall2(i64 number, i64 a, i64 b) {
    i64 result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number), "D"(a), "S"(b) : "rcx", "r11", "memory");
    return result;
}

static inline i64 syscall3(i64 number, i64 a, i64 b, i64 c) {
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a), "S"(b), "d"(c)
                     : "rcx", "r11", "memory");
    return result;
}

static inline i64 syscall5(i64 number, i64 a, i64 b, i64 c, i64 d, i64 e) {
    register i64 r10 __asm__("r10") = c;
    register i64 r8 __asm__("r8") = d;
    register i64 r9 __asm__("r9") = e;
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a), "S"(b), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return result;
}

static inline i64 syscall4(i64 number, i64 a, i64 b, i64 c, i64 d) {
    register i64 r10 __asm__("r10") = c;
    register i64 r8 __asm__("r8") = d;
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a), "S"(b), "r"(r10), "r"(r8)
                     : "rcx", "r11", "memory");
    return result;
}

static inline void user_exit(int code) {
    syscall1(SYS_EXIT, code);
    for (;;) {
    }
}

static inline i64 user_write(int fd, const void *buffer, u64 length) {
    return syscall3(SYS_WRITE, fd, (i64)buffer, (i64)length);
}

static inline i64 user_read(int fd, void *buffer, u64 length) {
    return syscall3(SYS_READ, fd, (i64)buffer, (i64)length);
}

static inline i64 user_getpid(void) { return syscall0(SYS_GETPID); }
static inline i64 user_getuid(void) { return syscall0(SYS_GETUID); }
static inline i64 user_getgid(void) { return syscall0(SYS_GETGID); }
static inline i64 user_yield(void) { return syscall0(SYS_YIELD); }
static inline i64 user_sleep(u64 milliseconds) { return syscall1(SYS_SLEEP, (i64)milliseconds); }
static inline void *user_mmap(u64 length, i64 prot) {
    return (void *)syscall2(SYS_MMAP, (i64)length, prot);
}
static inline i64 user_munmap(void *address, u64 length) {
    return syscall2(SYS_MUNMAP, (i64)address, (i64)length);
}
static inline i64 user_spawn(const char *name) { return syscall1(SYS_SPAWN, (i64)name); }
static inline i64 user_spawn_args(const char *name, char *const argv[], i64 argc,
                                  char *const envp[], i64 envc) {
    return syscall5(SYS_SPAWN_ARGS, (i64)name, (i64)argv, argc, (i64)envp, envc);
}
static inline i64 user_wait(i64 pid) { return syscall2(SYS_WAIT, pid, 0); }
static inline i64 user_close(int fd) { return syscall1(SYS_CLOSE, fd); }
static inline i64 user_dup2(int fd, int target) { return syscall2(SYS_DUP2, fd, target); }
static inline i64 user_open(const char *path, i64 flags) {
    return syscall2(SYS_OPEN, (i64)path, flags);
}
static inline i64 user_lseek(int fd, i64 offset, int whence) {
    return syscall3(SYS_LSEEK, fd, offset, whence);
}
static inline i64 user_stat(const char *path, angel_stat *out) {
    return syscall2(SYS_STAT, (i64)path, (i64)out);
}
static inline i64 user_fstat(int fd, angel_stat *out) {
    return syscall2(SYS_FSTAT, fd, (i64)out);
}

#ifdef ANGEL_MAIN_ARGS
int main(int argc, char **argv, char **envp);
#else
int main(void);
#endif

#ifdef __cplusplus
extern "C" {
#endif
void puts(const char *text);
void put_u64(u64 value);
void put_i64(i64 value);
u64 strlen(const char *text);
void *memcpy(void *destination, const void *source, u64 length);
void *memset(void *destination, int value, u64 length);
#ifdef __cplusplus
}
#endif

#endif
