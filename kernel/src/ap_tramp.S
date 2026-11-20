# AngelOS! — AP trampoline (16-bit real mode -> 32-bit -> 64-bit long mode)
#
# Assembled to a flat binary linked at 0x8000 (SIPI vector 0x08):
#   as --64 -o ap_tramp.o ap_tramp.S
#   ld -Ttext=0x8000 -e _start --oformat=binary -o ap_tramp.bin ap_tramp.o
#
# The BSP patches these fields before starting an AP:
#   0x8010  PML4 physical address (32-bit)
#   0x8018  AP entry point (64-bit)
#   0x8020  AP stack top (64-bit)
#   0x8060  kernel GDT pointer (limit 16, base 32) for the long-mode switch
#
# The first GDT in this page only supplies the 32-bit code descriptor used to
# set up paging. Long mode then switches to the BSP's verified kernel GDT, so
# the AP and BSP share exactly one set of 64-bit code/data descriptors.
#
# The trampoline page is copied writable, patched, then made RX. No AP executes
# it while it is writable; APs are started one at a time.

.code16
.section .text
.globl _start
_start:
    # SIPI enters with CS base 0x8000 and IP 0. A relative jump would target
    # linear 0x10080; a far jump to CS=0 makes our linked 0x80xx addresses real.
    ljmp $0x0000, $real_start

.org 0x10
pml4:
    .long 0
.org 0x18
entry:
    .quad 0
.org 0x20
stack:
    .quad 0

.org 0x30
gdt:
    .quad 0
    .quad 0x00cf9a000000ffff   # 0x08: 32-bit code, base 0, limit 4 GiB
    .quad 0x00cf92000000ffff   # 0x10: 32-bit data
    .quad 0x00af9a000000ffff   # 0x18: 64-bit code (unused, see BSP GDT)
    .quad 0x00cf92000000ffff   # 0x20: 64-bit data (unused)
gdt_end:
gdt_desc:
    .word gdt_end - gdt - 1
    .long gdt

# Patched by the BSP: limit/base of the verified kernel GDT.
.org 0x60
bsp_gdt_desc:
    .word 0
    .long 0

.org 0x80
real_start:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7c00, %sp
    lgdt gdt_desc

    # PAE must be on before LME/PG, and CR3 must point at the BSP PML4.
    # Enable OSFXSR/OSXMMEXCPT here: user code on an AP may use SSE2 for
    # struct initialization, and without these bits that raises #UD.
    movl %cr4, %eax
    orl $0x620, %eax        # PAE + OSFXSR + OSXMMEXCPT
    movl %eax, %cr4
    movl pml4, %eax
    movl %eax, %cr3

    movl $0xc0000080, %ecx
    rdmsr
    orl $0x900, %eax        # LME (0x100) + NXE (0x800): AP page tables use NX
    wrmsr

    movl %cr0, %eax
    andl $0xfffffff3, %eax  # clear EM + TS so SSE is usable in ring 3
    orl $0x80010003, %eax   # PG + PE + MP + WP
    movl %eax, %cr0
    ljmp $0x08, $pm32

.code32
pm32:
    # Local GDT only provided the 32-bit code selector. Switch to the BSP GDT
    # before loading the 64-bit code segment; its descriptors are already in use.
    lgdt bsp_gdt_desc
    ljmp $0x08, $long_mode

.code64
long_mode:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movq stack, %rsp
    movq entry, %rax
    callq *%rax
1:
    hlt
    jmp 1b
