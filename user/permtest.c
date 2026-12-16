#include "runtime.h"

static int failures = 0;

static void check(int condition) {
    if (!condition) {
        failures++;
    }
}

int main(void) {
    struct angel_stat info;
    struct angel_stat link_info;

    i64 previous = user_umask(0077);
    check(previous == 0022);
    check(user_umask(0022) == 0077);

    i64 result = user_stat("/etc", &info);
    check(result == 0);
    if (result == 0) {
        check((info.st_mode & 0170000) == ANGEL_S_IFDIR);
        check((info.st_mode & 0777) == 0755);
        check(info.st_uid == 0);
        check(info.st_gid == 0);
    }

    i64 link_result = user_lstat("/etc", &link_info);
    check(link_result == 0);
    if (link_result == 0 && result == 0) {
        check(link_info.st_mode == info.st_mode);
        check(link_info.st_uid == info.st_uid);
        check(link_info.st_gid == info.st_gid);
    }

    check(user_stat("/does-not-exist", &info) == -2);

    if (user_getuid() == 0) {
        check(user_chmod("/etc", 0755) == 0);
        check(user_chown("/etc", 0, 0) == 0);
    } else {
        check(user_chmod("/etc", 0777) == -1);
        check(user_chown("/etc", 0, 0) == -1);
    }

    if (failures == 0) {
        puts("permtest: syscalls PASS\n");
        return 0;
    }
    puts("permtest: syscalls had failures\n");
    return 1;
}
