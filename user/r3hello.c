#include "runtime.h"

/* Boot-volume Ring-3 program: prints over the serial write syscall and exits
 * with status 42 so the shell's `run` command can report the chosen code. */
int main(void) {
    puts("Ring3 boot-volume ELF: hello from ring 3\n");
    puts("Ring3 pid ");
    put_u64((u64)user_getpid());
    puts(" | write syscall ok | chosen exit status 42\n");
    return 42;
}
