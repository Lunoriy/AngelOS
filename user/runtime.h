#ifndef ANGEL_USER_RUNTIME_H
#define ANGEL_USER_RUNTIME_H

typedef unsigned long u64;
typedef long i64;
typedef unsigned int u32;

#define SYS_WRITE 0
#define SYS_READ 1
#define SYS_EXIT 2
#define SYS_GETPID 3
#define SYS_STAT 4
#define SYS_SLEEP 5
#define SYS_LSTAT 6
#define SYS_MUNMAP 7
#define SYS_SPAWN 8
#define SYS_WAIT 9
#define SYS_CLOSE 10
#define SYS_SPAWN_ARGS 11
#define SYS_GETUID 12
#define SYS_GETGID 13
#define SYS_PROC_LIST 14
#define SYS_READ_FILE 15
#define SYS_KILL 16
#define SYS_INIT_CTL 17

#define INIT_CTL_STATUS 0
#define INIT_CTL_POLL 1
#define INIT_CTL_DONE 2
#define SYS_YIELD 18
#define SYS_MMAP 19
#define SYS_FSYNC 74
#define SYS_IPC 28
#define SYS_VIDEO_FRAME 29
#define SYS_VIDEO_FAIL 30
#define SYS_OPEN 31
#define SYS_BRK 34
#define SYS_READDIR 35
#define SYS_CHMOD 90
#define SYS_CHOWN 92
#define SYS_UMASK 95

#define ANGEL_S_IFDIR 040000
#define ANGEL_S_IFREG 0100000

#define ANGEL_O_RDONLY 0
#define ANGEL_O_WRONLY 1
#define ANGEL_O_RDWR 2
#define ANGEL_O_CREAT 0100
#define ANGEL_O_TRUNC 01000
#define ANGEL_O_APPEND 02000
#define ANGEL_O_DIRECTORY 0200000
#define ANGEL_EFAULT (-14)
#define ANGEL_EBADF (-9)

struct angel_stat {
    unsigned long st_dev;
    unsigned long st_ino;
    unsigned long st_nlink;
    unsigned int st_mode;
    unsigned int st_uid;
    unsigned int st_gid;
    unsigned int __pad0;
    unsigned long st_rdev;
    long st_size;
    long st_blksize;
    long st_blocks;
    long __unused[9];
};

#define SYS_PIPE 20
#define SYS_DUP 21
#define SYS_DUP2 23
#define SYS_WAIT4 24
#define SYS_SIGMASK 25
#define SYS_SIGNAL 26
#define SYS_THREAD_LIST 27

#define SIGINT 2
#define SIGQUIT 3
#define SIGKILL 9
#define SIGTERM 15
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define SIGTSTP 20
#define SIGTTIN 21
#define WUNTRACED 2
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
    register i64 r10 __asm__("r10") = d;
    register i64 r8 __asm__("r8") = e;
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8)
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
static inline i64 user_fsync(void) { return syscall0(SYS_FSYNC); }
static inline i64 user_getuid(void) { return syscall0(SYS_GETUID); }
static inline i64 user_getgid(void) { return syscall0(SYS_GETGID); }
static inline i64 user_yield(void) { return syscall0(SYS_YIELD); }
static inline i64 user_video_frame(const u32 *pixels, u32 width, u32 height,
                                   u64 pts_ms) {
    register i64 arg4 __asm__("r10") = (i64)pts_ms;
    register i64 arg5 __asm__("r8") = (i64)width * height * 4;
    i64 result;
    __asm__ volatile("syscall" : "=a"(result)
                     : "a"((i64)SYS_VIDEO_FRAME), "D"((i64)pixels),
                       "S"((i64)width), "d"((i64)height), "r"(arg4), "r"(arg5)
                     : "rcx", "r11", "memory");
    return result;
}
static inline i64 user_video_fail(i64 reason) { return syscall1(SYS_VIDEO_FAIL, reason); }
static inline i64 user_stat(const char *path, struct angel_stat *buffer) {
    return syscall2(SYS_STAT, (i64)path, (i64)buffer);
}
static inline i64 user_lstat(const char *path, struct angel_stat *buffer) {
    return syscall2(SYS_LSTAT, (i64)path, (i64)buffer);
}
static inline i64 user_chmod(const char *path, i64 mode) {
    return syscall2(SYS_CHMOD, (i64)path, mode);
}
static inline i64 user_chown(const char *path, i64 owner, i64 group) {
    return syscall3(SYS_CHOWN, (i64)path, owner, group);
}
static inline i64 user_umask(i64 mask) { return syscall1(SYS_UMASK, mask); }
static inline i64 user_sleep(u64 milliseconds) { return syscall1(SYS_SLEEP, (i64)milliseconds); }
static inline void *user_mmap(u64 length, i64 prot) {
    return (void *)syscall2(SYS_MMAP, (i64)length, prot);
}
static inline i64 user_munmap(void *address, u64 length) {
    return syscall2(SYS_MUNMAP, (i64)address, (i64)length);
}
static inline i64 user_brk(void *address) { return syscall1(SYS_BRK, (i64)address); }
static inline i64 user_open(const char *path, i64 flags, i64 mode) {
    return syscall3(SYS_OPEN, (i64)path, flags, mode);
}
static inline i64 user_readdir(int fd, char *name, u64 length) {
    return syscall3(SYS_READDIR, fd, (i64)name, (i64)length);
}
static inline i64 user_spawn(const char *name) { return syscall1(SYS_SPAWN, (i64)name); }
static inline i64 user_spawn_args(const char *name, char *const argv[], i64 argc,
                                  char *const envp[], i64 envc) {
    register i64 r10 __asm__("r10") = argc;
    register i64 r8 __asm__("r8") = (i64)envp;
    register i64 r9 __asm__("r9") = envc;
    i64 result;
    __asm__ volatile("syscall" : "=a"(result)
                     : "a"((i64)SYS_SPAWN_ARGS), "D"((i64)name), "S"((i64)argv),
                       "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory");
    return result;
}
static inline i64 user_wait(i64 pid) { return syscall2(SYS_WAIT, pid, 0); }
static inline i64 user_close(int fd) { return syscall1(SYS_CLOSE, fd); }
static inline i64 user_read_file(const char *path, void *buffer, u64 length) {
    return syscall3(SYS_READ_FILE, (i64)path, (i64)buffer, (i64)length);
}
static inline i64 user_init_status(const char *text, u64 length) {
    return syscall3(SYS_INIT_CTL, INIT_CTL_STATUS, (i64)text, (i64)length);
}
static inline i64 user_init_poll(void) {
    return syscall3(SYS_INIT_CTL, INIT_CTL_POLL, 0, 0);
}
static inline i64 user_init_done(void) {
    return syscall3(SYS_INIT_CTL, INIT_CTL_DONE, 0, 0);
}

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
