#include "runtime.h"

int main(void) {
    /* The page immediately below the first mapped stack page is the guard. */
    volatile u64 *guard = (volatile u64 *)0x4fff0000ULL;
    *guard = 0xdeadbeefULL;
    puts("fault: guard write unexpectedly survived\n");
    return 0;
}
