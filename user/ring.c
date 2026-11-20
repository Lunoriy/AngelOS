#include "runtime.h"

int main(void) {
    unsigned short cs;
    __asm__ volatile("mov %%cs, %0" : "=r"(cs));
    puts("ring: cs=");
    put_u64(cs);
    if ((cs & 3) != 3) {
        puts(" NOT-RING3\n");
        return 1;
    }
    puts(" CPL=3 PASS\n");
    return 0;
}
