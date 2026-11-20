#include "runtime.h"

int main(void) {
    i64 child = user_spawn("hello");
    if (child <= 0) {
        puts("spawn: FAILED\n");
        return 1;
    }
    puts("spawn: child pid=");
    put_i64(child);
    puts("\n");
    i64 status = user_wait(child);
    if (status != 0) {
        puts("spawn: wait FAILED\n");
        return 2;
    }
    puts("spawn: wait PASS\n");
    return 0;
}
