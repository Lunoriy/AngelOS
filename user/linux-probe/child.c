/* Small static Linux child used by `linux-probe --exec`. It only writes a
   short marker through the inherited stdout and exits with status 0. */

typedef unsigned long u64;

static inline long syscall3(long number, long a1, long a2, long a3) {
    long result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"(number), "D"(a1), "S"(a2), "d"(a3)
                     : "rcx", "r11", "memory");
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

static u64 cstr_len(const char *text) {
    u64 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static void write_str(const char *text) {
    syscall3(1, 1, (long)text, (long)cstr_len(text));
}

int probe_main(long argc, char **argv, char **envp) {
    (void)argc;
    (void)envp;
    if (argv != 0 && argv[0] != 0) {
        write_str("linux-probe-child: hello from ");
        write_str(argv[0]);
        write_str("\n");
    } else {
        write_str("linux-probe-child: hello from execve\n");
    }
    write_str("linux-probe-child: execve replaced the parent image\n");
    write_str("linux-probe-child: exit 0\n");
    syscall1(60, 0);
    for (;;) {
    }
}
