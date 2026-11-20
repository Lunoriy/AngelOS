#include "runtime.h"

int main(void) {
    char arg0[] = "args";
    char arg1[] = "alpha";
    char arg2[] = "beta";
    char env0[] = "ANGEL=1";
    char *argv[] = {arg0, arg1, arg2, 0};
    char *envp[] = {env0, 0};

    i64 child = user_spawn_args("args", argv, 3, envp, 1);
    if (child < 0) {
        puts("argspawn: spawn FAIL\n");
        return 1;
    }
    i64 code = user_wait(child);
    puts(code == 0 ? "argspawn PASS\n" : "argspawn FAIL\n");
    return code == 0 ? 0 : 1;
}
