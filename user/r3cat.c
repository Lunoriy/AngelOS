#include "runtime.h"

static int same(const char *left, const char *right) {
    while (*left != 0 && *right != 0) {
        if (*left != *right) {
            return 0;
        }
        left++;
        right++;
    }
    return *left == *right;
}

static void report(const char *what, i64 code) {
    puts("r3cat ");
    puts(what);
    puts(" failed: ");
    put_i64(code);
    puts("\n");
}

int main(int argc, char **argv, char **envp) {
    (void)envp;
    puts("r3cat argc=");
    put_u64((u64)argc);
    puts("\n");
    for (int index = 0; index < argc; index++) {
        puts("r3cat argv[");
        put_u64((u64)index);
        puts("]=");
        puts(argv[index]);
        puts("\n");
    }
    if (argc < 2) {
        puts("r3cat usage: r3cat <path> [copy-to] | r3cat --badptr\n");
        return 1;
    }
    if (same(argv[1], "--badptr")) {
        i64 open = user_open((const char *)0x7ffffffff000ULL, ANGEL_O_RDONLY, 0);
        if (open != ANGEL_EFAULT) {
            puts("r3cat bad pointer open: FAIL\n");
            return 1;
        }
        i64 write = user_write(1, (const void *)0x7ffffffff000ULL, 8);
        if (write != ANGEL_EFAULT) {
            puts("r3cat bad pointer write: FAIL\n");
            return 1;
        }
        puts("r3cat bad pointer rejected\n");
        return 0;
    }
    struct angel_stat info;
    i64 stated = user_stat(argv[1], &info);
    if (stated < 0) {
        report("stat", stated);
        return 1;
    }
    if ((info.st_mode & ANGEL_S_IFDIR) != 0) {
        i64 fd = user_open(argv[1], ANGEL_O_RDONLY, 0);
        if (fd < 0) {
            report("open", fd);
            return 1;
        }
        char name[64];
        for (;;) {
            i64 length = user_readdir((int)fd, name, sizeof(name));
            if (length < 0) {
                report("readdir", length);
                user_close((int)fd);
                return 1;
            }
            if (length == 0) {
                break;
            }
            puts("r3cat dir ");
            puts(argv[1]);
            puts(": ");
            puts(name);
            puts("\n");
        }
        user_close((int)fd);
        puts("r3cat listed ");
        puts(argv[1]);
        puts("\n");
        return 0;
    }
    i64 fd = user_open(argv[1], ANGEL_O_RDONLY, 0);
    if (fd < 0) {
        report("open", fd);
        return 1;
    }
    i64 output = -1;
    if (argc >= 3) {
        output = user_open(argv[2], ANGEL_O_WRONLY | ANGEL_O_CREAT | ANGEL_O_TRUNC, 0600);
        if (output < 0) {
            report("create", output);
            user_close((int)fd);
            return 1;
        }
    }
    puts("r3cat read ");
    puts(argv[1]);
    puts("\n");
    char buffer[512];
    u64 total = 0;
    char last = '\n';
    for (;;) {
        i64 amount = user_read((int)fd, buffer, sizeof(buffer));
        if (amount < 0) {
            report("read", amount);
            user_close((int)fd);
            if (output >= 0) {
                user_close((int)output);
            }
            return 1;
        }
        if (amount == 0) {
            break;
        }
        if (user_write(1, buffer, (u64)amount) != amount) {
            report("write", -1);
            user_close((int)fd);
            if (output >= 0) {
                user_close((int)output);
            }
            return 1;
        }
        if (output >= 0 && user_write((int)output, buffer, (u64)amount) != amount) {
            report("copy", -1);
            user_close((int)fd);
            user_close((int)output);
            return 1;
        }
        total += (u64)amount;
        last = buffer[amount - 1];
    }
    if (last != '\n') {
        puts("\n");
    }
    user_close((int)fd);
    if (output >= 0) {
        user_close((int)output);
    }
    puts("r3cat read ");
    puts(argv[1]);
    puts(" (");
    put_u64(total);
    puts(" bytes)\n");
    if (output >= 0) {
        puts("r3cat wrote ");
        puts(argv[2]);
        puts(" (");
        put_u64(total);
        puts(" bytes)\n");
    }
    return 0;
}
