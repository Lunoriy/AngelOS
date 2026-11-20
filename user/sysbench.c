#include "runtime.h"

static inline u64 rdtsc(void) {
    unsigned int low;
    unsigned int high;
    __asm__ volatile("rdtsc" : "=a"(low), "=d"(high));
    return ((u64)high << 32) | low;
}

int main(void) {
    const int iterations = 100000;
    u64 start = rdtsc();
    for (int index = 0; index < iterations; index++) {
        if (user_getpid() <= 0) {
            puts("sysbench: getpid FAILED\n");
            return 1;
        }
    }
    u64 elapsed = rdtsc() - start;
    puts("sysbench: getpid ");
    put_i64(iterations);
    puts(" calls, cycles/call ");
    put_u64(elapsed / (u64)iterations);
    puts("\n");
    return 0;
}
