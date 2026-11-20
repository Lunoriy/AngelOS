#include "runtime.h"

int main(void) {
    volatile unsigned char *code = (volatile unsigned char *)0x40000180ULL;
    *code = 0x90;
    puts("codewrite: unexpectedly modified RX code\n");
    return 0;
}
