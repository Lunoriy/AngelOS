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
#define SYS_PIPE 15
#define SYS_DUP 16
#define SYS_DUP2 17
#define SYS_KILL 18
#define SYS_WAIT4 19
#define SYS_SIGMASK 20
#define SYS_SIGNAL 21

#define SIGINT 2
#define SIGKILL 9
#define SIGTERM 15
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define EPIPE (-32)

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
    register i64 r10 __asm__("r10") = d;
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a), "S"(b), "d"(c), "r"(r10)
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

static inline i64 user_pipe(int fds[2]) {
    return syscall1(SYS_PIPE, (i64)fds);
}
static inline i64 user_dup(int fd) { return syscall1(SYS_DUP, fd); }
static inline i64 user_dup2(int oldfd, int newfd) {
    return syscall2(SYS_DUP2, oldfd, newfd);
}
static inline i64 user_kill(i64 pid, i64 signal) {
    return syscall2(SYS_KILL, pid, signal);
}
static inline i64 user_wait4(i64 pid, int *status, i64 options, void *rusage) {
    return syscall4(SYS_WAIT4, pid, (i64)status, options, (i64)rusage);
}
static inline i64 user_sigmask(u64 mask) {
    return syscall1(SYS_SIGMASK, (i64)mask);
}
static inline i64 user_signal(int signal, int ignore) {
    return syscall2(SYS_SIGNAL, signal, ignore);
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
