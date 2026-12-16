#include "runtime.h"

int main(void) {
    // Yield actively for about a second (250 Hz ticks): the BSP and AP children
    // must both be running ring-3 code at the same time for the parallel test,
    // even when the host schedules the two vCPUs with a delay.
    for (int index = 0; index < 250; index++) {
        user_yield();
    }
    // Keep the test processes alive for a real sleep as well; 1 s plus the
    // yields stays well inside the shell's 5 s synchronous wait timeout.
    if (user_sleep(1000) != 0) {
        puts("sleepyield: sleep FAILED\n");
        return 1;
    }
    puts("sleepyield: yield/sleep PASS\n");
    return 0;
}
