#include "runtime.h"

int main(void) {
    i64 pid = user_getpid();
    puts("angel-info: pid=");
    put_i64(pid);
    puts(" ring=3\n");
    return 0;
}
