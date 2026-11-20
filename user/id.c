#include "runtime.h"

int main(void) {
    i64 uid = user_getuid();
    i64 gid = user_getgid();
    puts("angel-id: uid=");
    put_i64(uid);
    puts(" gid=");
    put_i64(gid);
    puts(" ring=3\n");
    return (uid < 0 || gid < 0) ? 1 : 0;
}
