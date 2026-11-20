#include "runtime.h"

int main(void) {
    for (int index = 0; index < 10; index++) {
        user_yield();
    }
    // Keep the test processes alive long enough that the BSP+AP spawn
    // sequencing cannot hide the overlap assertion; this is a real sleep.
    // The shell's synchronous wait has a 5 s timeout, so 2 s keeps the
    // `user test` path and the parallel-overlap path consistent.
    if (user_sleep(2000) != 0) {
        puts("sleepyield: sleep FAILED\n");
        return 1;
    }
    puts("sleepyield: yield/sleep PASS\n");
    return 0;
}
