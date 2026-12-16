#ifndef ANGEL_IPC_UTIL_H
#define ANGEL_IPC_UTIL_H
#include "runtime.h"

static unsigned char ipc_request[256];
static unsigned char ipc_reply[256];

static inline void ipc_header(u32 op, u32 handle, u32 length) {
    ipc_request[0] = 'A'; ipc_request[1] = 'I'; ipc_request[2] = 'P'; ipc_request[3] = 'C';
    ipc_request[4] = 1; ipc_request[5] = 0;
    ipc_request[6] = (unsigned char)op; ipc_request[7] = (unsigned char)(op >> 8);
    ipc_request[8] = (unsigned char)length; ipc_request[9] = (unsigned char)(length >> 8);
    ipc_request[10] = 0; ipc_request[11] = 0;
    ipc_request[12] = (unsigned char)handle; ipc_request[13] = (unsigned char)(handle >> 8);
    ipc_request[14] = (unsigned char)(handle >> 16); ipc_request[15] = (unsigned char)(handle >> 24);
}
static inline i64 ipc_call(u32 length) {
    return syscall4(SYS_IPC, (i64)ipc_request, length, (i64)ipc_reply, sizeof(ipc_reply));
}
static inline u32 ipc_result_handle(void) {
    return (u32)ipc_reply[12] | ((u32)ipc_reply[13] << 8)
         | ((u32)ipc_reply[14] << 16) | ((u32)ipc_reply[15] << 24);
}
static inline i64 ipc_create(unsigned char kind) {
    ipc_header(1, 0, 17); ipc_request[16] = kind;
    return ipc_call(17) == 16 ? (i64)ipc_result_handle() : -1;
}
static inline i64 ipc_send(u32 handle, const void *data, u32 length) {
    if (length == 0 || length > 240) return -1;
    ipc_header(2, handle, 16 + length);
    memcpy(&ipc_request[16], data, length);
    return ipc_call(16 + length);
}
static inline i64 ipc_recv(u32 handle) { ipc_header(3, handle, 16); return ipc_call(16); }
static inline i64 ipc_close(u32 handle) { ipc_header(4, handle, 16); return ipc_call(16); }
static inline i64 ipc_grant(u32 handle, u32 target) {
    ipc_header(5, handle, 20);
    memcpy(&ipc_request[16], &target, 4);
    return ipc_call(20) == 16 ? (i64)ipc_result_handle() : -1;
}
static inline i64 ipc_claim(u32 parent_handle) {
    ipc_header(7, 0, 20);
    memcpy(&ipc_request[16], &parent_handle, 4);
    return ipc_call(20) == 16 ? (i64)ipc_result_handle() : -1;
}
static inline u32 ipc_parse_u32(const char *text) {
    u32 value = 0;
    for (; *text >= '0' && *text <= '9'; text++) value = value * 10 + (u32)(*text - '0');
    return value;
}
static inline void ipc_print_u32(u32 value, char *out) {
    char reverse[11]; u32 count = 0;
    do { reverse[count++] = '0' + value % 10; value /= 10; } while (value);
    for (u32 i = 0; i < count; i++) out[i] = reverse[count - i - 1];
    out[count] = 0;
}
#endif
