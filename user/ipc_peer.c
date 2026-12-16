#define ANGEL_MAIN_ARGS 1
#include "ipc_util.h"

static i64 claim_with_retry(u32 parent_handle) {
    for (int tries = 0; tries < 200; tries++) {
        i64 handle = ipc_claim(parent_handle);
        if (handle >= 0) return handle;
        user_sleep(10);
    }
    return -1;
}

static i64 recv_with_retry(u32 handle) {
    for (int tries = 0; tries < 200; tries++) {
        i64 count = ipc_recv(handle);
        if (count > 16) return count;
        user_sleep(10);
    }
    return -1;
}

int main(int argc, char **argv, char **envp) {
    (void)envp;
    if (argc != 3) return 1;
    i64 pty = claim_with_retry(ipc_parse_u32(argv[1]));
    i64 channel = claim_with_retry(ipc_parse_u32(argv[2]));
    if (pty < 0 || channel < 0) return 2;
    if (recv_with_retry((u32)pty) != 21 || ipc_reply[16] != 'h') return 3;
    if (recv_with_retry((u32)channel) != 20 || ipc_reply[16] != 'p') return 4;
    if (ipc_send((u32)pty, "pty-ok", 6) != 16) return 5;
    if (ipc_send((u32)channel, "msg-ok", 6) != 16) return 6;
    ipc_close((u32)pty); ipc_close((u32)channel);
    puts("[ipc] peer PTY and channel: PASS\n");
    return 0;
}
