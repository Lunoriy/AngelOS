#include "runtime.h"

#define HEAP_PAGE 4096
#define HEAP_PAGES 8

int main(int argc, char **argv, char **envp) {
    (void)envp;
    puts("r3heap argc=");
    put_u64((u64)argc);
    puts("\n");
    if (argc > 1) {
        puts("r3heap arg=");
        puts(argv[1]);
        puts("\n");
    }
    i64 base = user_brk(0);
    if (base <= 0) {
        puts("r3heap brk query: FAIL\n");
        return 1;
    }
    u64 span = (u64)HEAP_PAGES * (u64)HEAP_PAGE;
    i64 grown = user_brk((void *)((u64)base + span));
    if (grown != base + (i64)span) {
        puts("r3heap brk grow: FAIL\n");
        return 1;
    }
    unsigned char *heap = (unsigned char *)(u64)base;
    for (u64 page = 0; page < (u64)HEAP_PAGES; page++) {
        u64 offset = page * (u64)HEAP_PAGE;
        if (heap[offset] != 0 || heap[offset + (u64)HEAP_PAGE - 1] != 0) {
            puts("r3heap lazy zero page: FAIL\n");
            return 1;
        }
        heap[offset] = (unsigned char)(0x40 + page);
        heap[offset + (u64)HEAP_PAGE - 1] = (unsigned char)(0xa0 + page);
    }
    for (u64 page = 0; page < (u64)HEAP_PAGES; page++) {
        u64 offset = page * (u64)HEAP_PAGE;
        if (heap[offset] != (unsigned char)(0x40 + page)
            || heap[offset + (u64)HEAP_PAGE - 1] != (unsigned char)(0xa0 + page)) {
            puts("r3heap page values: FAIL\n");
            return 1;
        }
    }
    puts("r3heap touched 8 lazy pages ok\n");
    i64 old = user_brk(0);
    i64 refused = user_brk((void *)((u64)old + 9 * 1024 * 1024));
    if (refused != old) {
        puts("r3heap limit: FAIL\n");
        return 1;
    }
    puts("r3heap limit refused\n");
    return 0;
}
