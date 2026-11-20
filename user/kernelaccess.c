#include "runtime.h"

int main(void) {
    volatile u64 *kernel = (volatile u64 *)0x100000ULL;
    u64 value = *kernel;
    puts("kernelaccess: unexpectedly read ");
    put_u64(value);
    puts("\n");
    return 0;
}
