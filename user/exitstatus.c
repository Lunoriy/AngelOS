#include "runtime.h"

int main(void) {
    i64 child = user_spawn("exitcode");
    if (child <= 0) {
        puts("exitstatus: spawn FAILED\n");
        return 1;
    }
    i64 status = user_wait(child);
    if (status != 7) {
        puts("exitstatus: wrong status ");
        put_i64(status);
        puts("\n");
        return 2;
    }
    puts("exitstatus: child status 7 PASS\n");
    return 0;
}
