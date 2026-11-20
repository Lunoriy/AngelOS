#include "runtime.h"

int main(void) {
    i64 first = user_spawn("info");
    i64 second = user_spawn("info");
    if (first <= 0 || second <= 0 || first == second) {
        puts("multi: spawn FAILED\n");
        return 1;
    }
    if (user_wait(first) != 0 || user_wait(second) != 0) {
        puts("multi: wait FAILED\n");
        return 2;
    }
    puts("multi: two isolated processes PASS\n");
    return 0;
}
