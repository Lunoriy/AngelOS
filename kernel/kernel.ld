OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

SECTIONS
{
    . = 0x04000000;
    __kernel_start = .;

    .text : ALIGN(4096)
    {
        KEEP(*(.text._start))
        *(.text .text.*)
    }
    . = ALIGN(4096);
    __text_end = .;

    .rodata : ALIGN(4096)
    {
        *(.rodata .rodata.*)
    }
    . = ALIGN(4096);
    __rodata_end = .;

    .data : ALIGN(4096)
    {
        *(.data .data.*)
        *(.got .got.*)
    }
    . = ALIGN(4096);
    __data_end = .;

    .bss : ALIGN(4096)
    {
        *(COMMON)
        *(.bss .bss.*)
    }
    . = ALIGN(4096);
    __kernel_end = .;

    /DISCARD/ :
    {
        *(.eh_frame)
        *(.eh_frame_hdr)
        *(.comment)
        *(.note .note.*)
    }
}
