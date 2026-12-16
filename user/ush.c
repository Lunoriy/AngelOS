#define ANGEL_MAIN_ARGS 1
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

static void print_prompt(const char *prompt) {
    const char *identity = prompt;
    while (*identity != 0 && *identity != ']') {
        identity++;
    }
    if (*identity == ']') {
        identity += 2;
    }
    const char *path = identity;
    while (*path != 0 && *path != ':') {
        path++;
    }
    if (*path != ':') {
        puts(prompt);
        return;
    }
    user_write(1, prompt, (i64)(identity - prompt));
    puts("\x1b[1m");
    user_write(1, identity, (i64)(path - identity));
    puts("\x1b[22m");
    puts(path);
}

static void welcome(const char *version) {
    puts("AngelOS\nangel-ush: ");
    puts(version);
    puts("  |  x86-64  |  ring 3\nType help for commands or banner off to clear the screen.\n");
}

int main(int argc, char **argv, char **envp) {
    (void)envp;
    const char *version = argc >= 3 ? argv[2] : "standalone";
    if (argc < 3) {
        welcome(version);
    }
    char line[64];
    for (;;) {
        if (argc >= 3) {
            print_prompt(argv[1]);
        } else {
            i64 uid = user_getuid();
            puts("ush [US] ");
            if (uid == 0) {
                puts("\x1b[1mroot@angelos\x1b[22m:/# ");
            } else {
                puts("\x1b[1m");
                put_i64(uid);
                puts("@angelos\x1b[22m:/$ ");
            }
        }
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
        if (same(line, "help")) {
            puts("Shell\n"
                 "  help             Show commands\n"
                 "  banner [on|off]  Show the welcome or clear the screen\n"
                 "  exit             Return to angel\n"
                 "Programs\n"
                 "  hello            Print a greeting\n"
                 "  info             Show process information\n"
                 "  memtest          Test memory\n");
        } else if (same(line, "banner") || same(line, "banner on")) {
            welcome(version);
        } else if (same(line, "banner off")) {
            puts("\x1b[2J\x1b[1H");
        } else if (same(line, "hello") || same(line, "info") || same(line, "memtest")) {
            i64 child = user_spawn(line);
            if (child > 0) {
                user_wait(child);
            } else {
                puts("ush: cannot start program\n");
            }
        } else if (same(line, "exit")) {
            return 0;
        } else if (count != 0) {
            puts("ush: unknown command\n");
        }
    }
}
