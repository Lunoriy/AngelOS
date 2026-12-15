/* Freestanding Linux x86-64 entry point. The kernel starts us with the
   standard initial stack: argc, argv pointers, NULL, envp pointers, NULL. */
.section .text._start,"ax",@progbits
.global _start
_start:
    movq (%rsp), %rdi
    leaq 8(%rsp), %rsi
    leaq 16(%rsp,%rdi,8), %rdx
    andq $-16, %rsp
    call probe_main
    movl %eax, %edi
    movl $60, %eax
    syscall
1:
    hlt
    jmp 1b

.section .note.GNU-stack,"",@progbits
