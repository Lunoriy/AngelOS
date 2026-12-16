#include "runtime.h"

int main(void) {
    unsigned char request[17] = {'A', 'I', 'P', 'C', 1, 0, 1, 0, 17, 0, 0, 0, 0, 0, 0, 0, 3};
    unsigned char reply[256];
    if (syscall4(SYS_IPC, (i64)request, sizeof(request), (i64)reply, sizeof(reply)) != 16)
        return 1;
    puts("[ipc] crash probe has open PTY handle\n");
    *(volatile unsigned char *)0 = 1;
    return 2;
}
