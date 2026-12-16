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

/* raw_clone(fn, stack_top, parent_tid, flags)
   rdi=fn, rsi=stack_top, rdx=parent_tid, rcx=flags.
   The parent returns the child tid; the child resumes on the new stack at
   the instruction after SYSCALL with RAX=0 and calls fn (kept in r9, which
   the kernel copies into the child register frame). When fn returns, the
   child exits through SYS_exit (60) without touching its siblings. */
.section .text.raw_clone,"ax",@progbits
.global raw_clone
.type raw_clone,@function
raw_clone:
    movq %rdi, %r9
    movq %rcx, %rdi
    xorq %r10, %r10
    xorq %r8, %r8
    movl $56, %eax
    syscall
    testq %rax, %rax
    jnz 1f
    call *%r9
    movl %eax, %edi
    movl $60, %eax
    syscall
2:
    hlt
    jmp 2b
1:
    ret

.section .note.GNU-stack,"",@progbits
