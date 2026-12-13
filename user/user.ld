ENTRY(_start)

SECTIONS
{
    /* User window base: paging::USER_BASE (512 GiB, PML4[1]). It must stay
       outside the kernel identity map, which owns PML4[0] for all of RAM. */
    . = 0x8000000000;
    .text : {
        *(.text._start)
        *(.text*)
    }
    . = ALIGN(4096);
    .rodata : {
        *(.rodata*)
    }
    . = ALIGN(4096);
    .data : {
        *(.data*)
    }
    .bss : {
        *(.bss*)
        *(COMMON)
    }
    /DISCARD/ : {
        *(.comment)
        *(.note*)
        *(.eh_frame*)
    }
}
