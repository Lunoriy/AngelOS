ENTRY(_start)

SECTIONS
{
    /* Package example programs are tiny single-segment ELFs that fit the
       4096-byte VFS file limit together with their manifest. The link address
       starts at the end of the ELF header and program header table, so the
       single PT_LOAD has p_offset % 4096 == p_vaddr % 4096 as the kernel ELF
       validator requires. */
    . = 0x80000000b0;
    .text : {
        *(.text._start)
        *(.text*)
        *(.rodata*)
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
        *(.symtab)
        *(.strtab)
    }
}
