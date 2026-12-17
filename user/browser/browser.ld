ENTRY(_start)
SECTIONS {
    . = 0x8000000000;
    .text : { *(.text*) *(.ltext*) }
    . = ALIGN(4096);
    .rodata : { *(.rodata*) *(.lrodata*) }
    . = ALIGN(4096);
    .data : { *(.data*) *(.ldata*) *(.got*) }
    .bss : { *(.bss*) *(.lbss*) }
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}
