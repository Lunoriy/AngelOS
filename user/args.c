#define ANGEL_MAIN_ARGS 1
#include "runtime.h"

static int same(const char *left, const char *right) {
    u64 index = 0;
    while (left[index] != 0 && right[index] != 0) {
        if (left[index] != right[index]) {
            return 0;
        }
        index++;
    }
    return left[index] == right[index];
}

int main(int argc, char **argv, char **envp) {
    int ok = argc == 3;
    puts("args: argc=");
    put_i64(argc);
    for (int index = 0; index < argc; index++) {
        if (argv == 0 || argv[index] == 0) {
            ok = 0;
            continue;
        }
        puts(" argv[");
        put_i64(index);
        puts("]=");
        puts(argv[index]);
    }
    for (int index = 0; envp != 0 && envp[index] != 0; index++) {
        puts(" env[");
        put_i64(index);
        puts("]=");
        puts(envp[index]);
    }
    if (argc != 3 || argv == 0 || envp == 0) {
        ok = 0;
    } else if (!same(argv[0], "args") || !same(argv[1], "alpha") ||
               !same(argv[2], "beta") || !same(envp[0], "ANGEL=1") ||
               envp[1] != 0) {
        ok = 0;
    }
    puts(ok ? ": PASS\n" : ": FAIL\n");
    return ok ? 0 : 1;
}
