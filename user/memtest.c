#include "runtime.h"

int main(void) {
    u64 *page = (u64 *)user_mmap(4096, PROT_READ | PROT_WRITE);
    if ((i64)page < 0) {
        puts("memtest: mmap FAILED\n");
        return 1;
    }
    page[0] = 0x1122334455667788ULL;
    page[511] = 0x8877665544332211ULL;
    if (page[0] != 0x1122334455667788ULL || page[511] != 0x8877665544332211ULL) {
        puts("memtest: data mismatch\n");
        return 2;
    }
    if (user_munmap(page, 4096) < 0) {
        puts("memtest: munmap FAILED\n");
        return 3;
    }
    puts("memtest: mmap/write/read/munmap PASS\n");
    return 0;
}
