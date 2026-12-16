/*
 * Freestanding PIE test program for the AngelOS dynamic loader.
 * Own _start, no libc: it calls a function and reads a global from
 * libangel_dyn.so, prints the result with SYS_WRITE, and exits with 0 only
 * when the value is the expected 82.
 */
typedef unsigned long u64;
typedef long i64;

extern int angel_dyn_value;
extern int angel_dyn_add(int value);

static i64 sys_write(i64 fd, const void *buffer, u64 length) {
    i64 result;
    __asm__ volatile("syscall"
                     : "=a"(result)
                     : "a"((i64)0), "D"(fd), "S"(buffer), "d"(length)
                     : "rcx", "r11", "memory");
    return result;
}

static void write_text(const char *text) {
    u64 length = 0;
    while (text[length] != 0) {
        length++;
    }
    sys_write(1, text, length);
}

static void write_number(u64 value) {
    char buffer[24];
    int index = 0;
    if (value == 0) {
        buffer[index++] = '0';
    } else {
        while (value != 0) {
            buffer[index++] = (char)('0' + (value % 10));
            value /= 10;
        }
    }
    while (index > 0) {
        index--;
        sys_write(1, &buffer[index], 1);
    }
}

int dyn_main(void) {
    int result = angel_dyn_add(angel_dyn_value);
    write_text("dyn-test: angel_dyn_add(angel_dyn_value)=");
    write_number((u64)result);
    write_text(result == 82 ? ": PASS\n" : ": FAIL\n");
    return result == 82 ? 0 : 1;
}

__asm__(
    ".section .text._start,\"ax\"\n"
    ".globl _start\n"
    "_start:\n"
    "    xorl %ebp, %ebp\n"
    "    andq $-16, %rsp\n"
    "    call dyn_main\n"
    "    movl %eax, %edi\n"
    "    movl $2, %eax\n"
    "    syscall\n"
    "1:  hlt\n"
    "    jmp 1b\n"
    ".section .note.GNU-stack,\"\",@progbits\n"
    ".previous\n"
);
