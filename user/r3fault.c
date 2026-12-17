#include "runtime.h"

/* Boot-volume Ring-3 program: writes one word just below the user window.
 * No page is mapped there, so the CPU delivers a ring-3 page fault and the
 * kernel kills only this process. */
int main(void) {
    puts("Ring3 fault test: writing to unmapped address 0x7ffffffff000\n");
    volatile u64 *bad = (volatile u64 *)0x00007ffffffff000ULL;
    *bad = 0xdeadbeefULL;
    puts("Ring3 fault test: write survived (BUG)\n");
    return 0;
}
