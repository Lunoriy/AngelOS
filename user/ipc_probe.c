#include "runtime.h"

static unsigned char request[256];
static unsigned char reply[256];

static void header(unsigned short op, unsigned int handle, unsigned int length) {
    request[0] = 'A'; request[1] = 'I'; request[2] = 'P'; request[3] = 'C';
    request[4] = 1; request[5] = 0;
    request[6] = (unsigned char)op; request[7] = (unsigned char)(op >> 8);
    request[8] = (unsigned char)length; request[9] = (unsigned char)(length >> 8);
    request[10] = 0; request[11] = 0;
    request[12] = (unsigned char)handle; request[13] = (unsigned char)(handle >> 8);
    request[14] = (unsigned char)(handle >> 16); request[15] = (unsigned char)(handle >> 24);
}

static i64 ipc(unsigned int length) {
    return syscall4(SYS_IPC, (i64)request, length, (i64)reply, sizeof(reply));
}

static unsigned int returned_handle(void) {
    return (unsigned int)reply[12] | ((unsigned int)reply[13] << 8)
         | ((unsigned int)reply[14] << 16) | ((unsigned int)reply[15] << 24);
}

int main(void) {
    for (unsigned char kind = 1; kind <= 4; kind++) {
        header(1, 0, 17); request[16] = kind;
        if (ipc(17) != 16) return 1;
        unsigned int handle = returned_handle();
        if (kind != 2) {
            header(2, handle, 20);
            request[16] = 'P'; request[17] = '5'; request[18] = '!'; request[19] = kind;
            if (ipc(20) != 16) return 2;
            header(3, handle, 16);
            if (ipc(16) != 20 || reply[16] != 'P' || reply[17] != '5') return 3;
        } else {
            header(2, handle, 17); request[16] = 'x';
            if (ipc(17) != -1) return 4;
        }
        header(4, handle, 16);
        if (ipc(16) != 16) return 5;
        if (ipc(16) != -1) return 6;
    }
    header(1, 0, 17); request[16] = 3; request[8] = 99;
    if (ipc(17) != -1) return 7;
    header(99, 0, 16);
    if (ipc(16) != -1) return 8;
    if (user_mmap(16 * 1024 * 1024 + 4096, PROT_READ | PROT_WRITE) != (void *)-1)
        return 9;
    puts("[ipc] handle protocol, malformed input, mmap quota: PASS\n");
    return 0;
}
