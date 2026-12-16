#include "runtime.h"

int main(void) {
    unsigned char request[17] = {'A', 'I', 'P', 'C', 1, 0, 1, 0, 17, 0, 0, 0, 0, 0, 0, 0, 3};
    unsigned char reply[256];
    if (syscall4(SYS_IPC, (i64)request, sizeof(request), (i64)reply, sizeof(reply)) != 16)
        return 1;
    request[16] = 4;
    for (int index = 0; index < 4; index++) {
        if (syscall4(SYS_IPC, (i64)request, sizeof(request), (i64)reply, sizeof(reply)) != 16)
            return 2;
    }
    puts("[ipc] crash probe has open PTY and socket handles\n");
    *(volatile unsigned char *)0 = 1;
    return 2;
}
