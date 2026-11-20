#include "runtime.h"

int main(void) {
    u64 *page = (u64 *)user_mmap(4096, PROT_READ | PROT_WRITE);
    if ((i64)page < 0) {
        puts("isolation: parent mmap FAILED\n");
        return 1;
    }
    page[0] = 0xaaaaaaaaaaaaaaaaULL;

    i64 child = user_spawn("isolation_child");
    if (child <= 0 || user_wait(child) != 0) {
        puts("isolation: child FAILED\n");
        return 2;
    }
    if (page[0] != 0xaaaaaaaaaaaaaaaaULL) {
        puts("isolation: child modified parent memory\n");
        return 3;
    }
    puts("isolation: separate address spaces PASS\n");
    return 0;
}
