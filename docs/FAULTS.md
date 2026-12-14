# Fault log

One entry per fault that was observed in a boot and traced to a cause in the
kernel. Each entry records what the guest printed, what the CPU rejected, the
mechanism behind it, the fix, and how to recognise the same fault again.

`feat/smp-balance` carries this file because the branch is the first that
produced a ring-0 fault under load; `main` keeps its fault-safety description in
the same path. Merge the two sections, do not drop either.

## 2026-12-14 - general protection, vector 13, timer return path

Symptom. `scripts/test.sh` and a plain boot with `sched test` occasionally lost
a CPU: the serial log showed a fault report in the middle of userland output,
and the scheduler tests then reported `min 0 iterations: FAIL` or `starved 4`.
Two of three boots reproduced it; one boot was clean.

Report as measured (QEMU 8.2.2, TCG, `-cpu max -smp 4`, 512 MiB, OVMF):

```
[fault] exception 13 (general protection)  error=0x0
[fault] frame=0x00000000046a1038 interrupted_rsp=0x000000001e310018
[fault] rip=0x0000000004004a00  cs=0x0008  rflags=0x0000000000000006
[fault] cr0=0x0000000080010033 cr2=0x0000000000000000 cr3=0x000000001fe46000 cr4=0x0000000000300668
[fault] r15=0x0000000000000000 r14=0x0000000000000000
[fault] r13=0x0000000000000000 r12=0x0000000000000000
[fault] r11=0x0000000000000000 r10=0x0000000004023e77
[fault] r9 =0x0000000000000000 r8 =0x0000000000000000
[fault] rdi=0x0000000000000000 rsi=0x0000000000000000
[fault] rbp=0x0000000000000000 rbx=0x0000000000000000
[fault] rdx=0x0000000000000000 rcx=0x000000000402602d
[fault] rax=0x0000000000000001
[fault] iretq rip   =0x000000000002e780
[fault] iretq cs    =0x0000000000000000
[fault] iretq rflags=0x0000000000000000
[fault] iretq rsp   =0x0000000004024f1b
[fault] iretq ss    =0x000000000002e780
```

Instruction. `0x04004a00` lies in `angel_lapic_timer_stub`, whose `iretq` is at
`0x040049fd` (`nm` on the kernel of that build). An earlier sample reported the
`iretq` itself with error `0x0`, and an interrupt frame is not word aligned in
that later sample, so the CPU was already returning into a corrupted frame.

Cause. The frame the stub tried to restore belonged to the CPU's idle thread
(id 8, name `idle`), and its kernel stack was live on another CPU. `Thread::new`
created that thread with `migratable = true`, so `Queue::may_migrate` let a
thief or the balancer move it. The idle thread is also the CPU's fallback in
`PerCpu::idle`, which the tick selects without a queue check. Two CPUs therefore
ran one idle thread on one 64 KiB stack, the second CPU overwrote the saved
context, and `iretq` restored zeros for `cs` and `rflags`.

Fix. `Thread::new` leaves `migratable` false; `spawn` opts pool threads in.

Recognition. A ring-0 general protection fault with error `0` whose RIP is an
`iretq` in an interrupt stub, plus a return frame with `cs = 0` or an odd
`rflags`, means the restored context was never a real interrupt frame. Compare
the restored frame address with the owner's kernel stack. If the frame is
outside `[kernel_stack - STACK_BYTES, kernel_stack]`, or the owner is running on
another CPU, the scheduler handed out a live or stale stack.
