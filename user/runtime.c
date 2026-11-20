#include "runtime.h"

static u64 string_length(const char *text) {
    u64 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

u64 strlen(const char *text) { return string_length(text); }

void puts(const char *text) { user_write(1, text, string_length(text)); }

void *memcpy(void *destination, const void *source, u64 length) {
    unsigned char *out = (unsigned char *)destination;
    const unsigned char *in = (const unsigned char *)source;
    for (u64 index = 0; index < length; index++) {
        out[index] = in[index];
    }
    return destination;
}

void *memset(void *destination, int value, u64 length) {
    unsigned char *out = (unsigned char *)destination;
    for (u64 index = 0; index < length; index++) {
        out[index] = (unsigned char)value;
    }
    return destination;
}

static void put_unsigned(u64 value, int base, int width) {
    char buffer[32];
    int index = 0;
    if (value == 0) {
        buffer[index++] = '0';
    } else {
        while (value != 0) {
            u64 digit = value % (u64)base;
            buffer[index++] = (char)(digit < 10 ? '0' + digit : 'a' + digit - 10);
            value /= (u64)base;
        }
    }
    while (index < width) {
        buffer[index++] = '0';
    }
    while (index > 0) {
        index--;
        user_write(1, &buffer[index], 1);
    }
}

void put_u64(u64 value) { put_unsigned(value, 10, 1); }

void put_i64(i64 value) {
    if (value < 0) {
        user_write(1, "-", 1);
        put_unsigned((u64)(-value), 10, 1);
    } else {
        put_unsigned((u64)value, 10, 1);
    }
}

/* The kernel enters here with RSP pointing at argc, argv, envp. Keep this
 * entry in assembly: a C prologue would adjust RSP before reading the words. */
__asm__(
    ".section .text._start,\"ax\"\n"
    ".globl _start\n"
    "_start:\n"
    "    movl (%rsp), %edi\n"
    "    movq 8(%rsp), %rsi\n"
    "    movq 16(%rsp), %rdx\n"
    "    xorl %ebp, %ebp\n"
    "    andq $-16, %rsp\n"
    "    call main\n"
    "    movl %eax, %edi\n"
    "    movl $2, %eax\n"
    "    syscall\n"
    "1:  hlt\n"
    "    jmp 1b\n"
    ".previous\n"
);
