#include "ipc_util.h"

int main(void) {
    i64 socket = ipc_create(4);
    if (socket < 0) return 1;
    int connected = 0;
    for (int tries = 0; tries < 200; tries++) {
        ipc_header(6, (u32)socket, 22);
        ipc_request[16] = 10; ipc_request[17] = 0;
        ipc_request[18] = 2; ipc_request[19] = 2;
        ipc_request[20] = 0x30; ipc_request[21] = 0x39; /* TCP 12345 */
        if (ipc_call(22) == 16) { connected = 1; break; }
        user_sleep(10);
    }
    if (!connected) return 2;
    int sent = 0;
    for (int tries = 0; tries < 200; tries++) {
        if (ipc_send((u32)socket, "PING", 4) == 16) { sent = 1; break; }
        user_sleep(10);
    }
    if (!sent) return 3;
    for (int tries = 0; tries < 200; tries++) {
        i64 count = ipc_recv((u32)socket);
        if (count == 20 && ipc_reply[16] == 'P' && ipc_reply[17] == 'O'
            && ipc_reply[18] == 'N' && ipc_reply[19] == 'G') {
            ipc_close((u32)socket);
            puts("[ipc] TCP socket through IPC: PASS\n");
            return 0;
        }
        if (count > 16) {
            puts("[ipc] TCP unexpected bytes count="); put_i64(count);
            puts(" first="); put_i64(ipc_reply[16]); puts("\n");
        }
        user_sleep(10);
    }
    puts("[ipc] TCP receive timeout\n");
    return 4;
}
