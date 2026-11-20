#include "runtime.h"

static int same(const char *a, const char *b) {
    while (*a != 0 && *b != 0) {
        if (*a != *b) {
            return 0;
        }
        a++;
        b++;
    }
    return *a == 0 && *b == 0;
}

int main(void) {
    char line[64];
    puts("angel-ush: type hello, info, memtest, exit\n");
    for (;;) {
        puts("ush> ");
        i64 count = 0;
        while (count < (i64)sizeof(line) - 1) {
            char ch;
            i64 got = user_read(0, &ch, 1);
            if (got <= 0) {
                user_yield();
                continue;
            }
            if (ch == '\r' || ch == '\n') {
                break;
            }
            line[count++] = ch;
        }
        line[count] = 0;
        if (same(line, "hello")) {
            i64 child = user_spawn("hello");
            if (child > 0) {
                user_wait(child);
            }
        } else if (same(line, "info")) {
            i64 child = user_spawn("info");
            if (child > 0) {
                user_wait(child);
            }
        } else if (same(line, "memtest")) {
            i64 child = user_spawn("memtest");
            if (child > 0) {
                user_wait(child);
            }
        } else if (same(line, "exit")) {
            return 0;
        } else if (count != 0) {
            puts("ush: unknown command\n");
        }
    }
}
