#include "ipc_util.h"

static i64 recv_with_retry(u32 handle) {
    for (int tries = 0; tries < 200; tries++) {
        i64 count = ipc_recv(handle);
        if (count > 16) return count;
        user_sleep(10);
    }
    return -1;
}

int main(void) {
    i64 pty = ipc_create(3), channel = ipc_create(5);
    if (pty < 0 || channel < 0) return 1;
    char pty_text[11], channel_text[11];
    ipc_print_u32((u32)pty, pty_text);
    ipc_print_u32((u32)channel, channel_text);
    char app[] = "ipc_peer";
    char *args[] = {app, pty_text, channel_text, 0};
    i64 child = user_spawn_args(app, args, 3, 0, 0);
    if (child <= 0) return 2;
    if (ipc_grant((u32)pty, (u32)child) < 0 || ipc_grant((u32)channel, (u32)child) < 0) return 3;
    if (ipc_send((u32)pty, "hello", 5) != 16) return 4;
    if (ipc_send((u32)channel, "ping", 4) != 16) return 5;
    if (user_wait(child) != 0) return 8;
    i64 pty_count = recv_with_retry((u32)pty);
    if (pty_count != 22 || ipc_reply[16] != 'p') {
        puts("[ipc] parent PTY receive count="); put_i64(pty_count);
        puts(" first="); put_i64(ipc_reply[16]); puts("\n");
        return 6;
    }
    i64 channel_count = recv_with_retry((u32)channel);
    if (channel_count != 22 || ipc_reply[16] != 'm') return 7;
    ipc_close((u32)pty); ipc_close((u32)channel);
    puts("[ipc] cross-app PTY and channel: PASS\n");
    return 0;
}
