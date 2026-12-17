#include "runtime.h"

/* Boot-volume Ring-3 program: executes CLI with CPL=3 and IOPL=0.
 * The privileged instruction raises #GP(0), which kills only this process. */
int main(void) {
    puts("Ring3 privileged test: executing cli from ring 3\n");
    __asm__ volatile("cli" ::: "memory");
    puts("Ring3 privileged test: instruction survived (BUG)\n");
    return 0;
}
