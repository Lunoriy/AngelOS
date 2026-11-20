#include "runtime.h"

int main(void) {
    u64 *page = (u64 *)user_mmap(4096, PROT_READ | PROT_WRITE);
    if ((i64)page < 0) {
        return 1;
    }
    page[0] = 0xbbbbbbbbbbbbbbbbULL;
    if (page[0] != 0xbbbbbbbbbbbbbbbbULL) {
        return 2;
    }
    return 0;
}
