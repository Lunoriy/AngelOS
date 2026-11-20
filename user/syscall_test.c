#include "runtime.h"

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
    return 0;
}
