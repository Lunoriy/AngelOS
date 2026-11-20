#include "runtime.h"

static u64 recurse(u64 depth) {
    volatile char frame[256];
    frame[0] = (char)depth;
    frame[255] = (char)(depth >> 8);
    /* The volatile pointer prevents the compiler from assuming this is a
       normal infinite recursion; the guard page is the real terminator. */
    static u64 (*volatile next)(u64) = recurse;
    return next(depth + 1) + frame[0] + frame[255];
}

int main(void) {
    u64 value = recurse(0);
    puts("stack: recursion unexpectedly returned\n");
    return (int)value;
}
