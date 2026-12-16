#include "runtime.h"

typedef struct {
    u32 pid;
    u32 parent;
    u32 state;
    u32 uid;
    u32 gid;
    char name[16];
} proc_info;

static void field(const char *label, i64 value) {
    puts(label);
    put_i64(value);
}

static void name_field(const char *name) {
    char safe[17];
    safe[0] = 0;
    for (int index = 0; index < 16; index++) {
        char ch = name[index];
        safe[index + 1] = 0;
        if (ch == 0) {
            break;
        }
        safe[index] = (ch >= 32 && ch < 127) ? ch : '?';
    }
    puts(safe);
}

int main(void) {
    proc_info infos[16];
    i64 count = syscall2(SYS_PROC_LIST, (i64)infos, 16);
    if (count < 0) {
        puts("[ps] process list failed\n");
        return 1;
    }

    puts("[ps] pid ppid state uid gid name\n");
    for (i64 index = 0; index < count; index++) {
        proc_info *info = &infos[index];
        puts("[ps] ");
        field("pid=", info->pid);
        field(" ppid=", info->parent);
        if (info->state == 2) {
            puts(" state=zombie");
        } else if (info->state == 3) {
            puts(" state=not-responding");
        } else if (info->state == 4) {
            puts(" state=stopped");
        } else {
            puts(" state=run");
        }
        field(" uid=", info->uid);
        field(" gid=", info->gid);
        puts(" name=");
        name_field(info->name);
        puts("\n");
    }
    puts("[ps] done\n");
    return 0;
}
