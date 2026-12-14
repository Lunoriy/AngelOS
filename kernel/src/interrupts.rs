//! AngelOS! — interrupt and exception core.
//!
//! The kernel installs its own IDT over the firmware's: 32 exception gates plus
//! the timer gate. Each exception stub normalises the stack frame (pushing a
//! dummy error code where the CPU does not provide one), saves every general
//! register on a dedicated exception stack, calls into Rust and can resume the
//! interrupted context unless the handler marks the fault as fatal.
//!
//! The double-fault gate runs on IST1 from the TSS, so it still works when the
//! kernel stack itself is broken.
//!
//! The idle path is `sti; hlt`: an idle machine burns no cycles polling.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::arch;

pub const TIMER_VECTOR: u8 = 0x20;
/// PS/2 keyboard, ISA IRQ1 on the master 8259.
pub const PS2_KEYBOARD_VECTOR: u8 = 0x21;
/// PS/2 mouse, ISA IRQ12 on the slave 8259.
pub const PS2_MOUSE_VECTOR: u8 = 0x2C;
pub const RESCHED_VECTOR: u8 = 0x41;
pub const TLB_VECTOR: u8 = 0x42;
pub const WAKE_VECTOR: u8 = 0x43;
pub const IOAPIC_VECTOR: u8 = 0x50;
pub const ONESHOT_VECTOR: u8 = 0x51;
const PIC1: u16 = 0x20;
const PIC2: u16 = 0xA0;
const PIT_CHANNEL0: u16 = 0x40;
const PIT_COMMAND: u16 = 0x43;
const PIT_BASE_HZ: u32 = 1_193_182;

/// Vectors where the CPU pushes an error code itself.
const ERROR_CODE_VECTORS: [u8; 10] = [8, 10, 11, 12, 13, 14, 17, 21, 29, 30];

pub static TICKS: AtomicU64 = AtomicU64::new(0);
static PIT_HZ: AtomicU32 = AtomicU32::new(0);
static TICK_HZ: AtomicU32 = AtomicU32::new(0);
static CLOCK_SOURCE: AtomicU8 = AtomicU8::new(0);

/// Active clock event source. The PIT is the bootstrap fallback; the LAPIC
/// timer becomes active only after calibration and observed interrupt delivery.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClockSource {
    Pit,
    Lapic,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct IdtEntry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

impl IdtEntry {
    const EMPTY: IdtEntry = IdtEntry {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        reserved: 0,
    };

    fn new(handler: usize, selector: u16, ist: u8) -> IdtEntry {
        IdtEntry {
            offset_low: handler as u16,
            selector,
            ist: ist & 0x7,
            type_attr: 0x8E, // present, DPL0, 64-bit interrupt gate
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

#[repr(C, packed)]
struct IdtPointer {
    limit: u16,
    base: u64,
}

static mut IDT: [IdtEntry; 256] = [IdtEntry::EMPTY; 256];

// Exception stubs. Every stub produces the same frame layout on the stack:
//
//   [rsp +  0] vector
//   [rsp +  8] error code (CPU-provided, or 0 for vectors that have none)
//   [rsp + 16] RIP
//   [rsp + 24] CS
//   [rsp + 32] RFLAGS
//   [rsp + 40] RSP
//   [rsp + 48] SS
//
// which lets one Rust handler inspect every fault uniformly.
macro_rules! exc_stub_plain {
    ($n:literal) => {
        core::arch::global_asm!(concat!(
            ".globl angel_exc_", stringify!($n), "\n",
            "angel_exc_", stringify!($n), ":\n",
            "push 0\n",
            "push ", stringify!($n), "\n",
            "jmp angel_exc_common\n"
        ));
    };
}

macro_rules! exc_stub_error_code {
    ($n:literal) => {
        core::arch::global_asm!(concat!(
            ".globl angel_exc_", stringify!($n), "\n",
            "angel_exc_", stringify!($n), ":\n",
            "push ", stringify!($n), "\n",
            "jmp angel_exc_common\n"
        ));
    };
}

exc_stub_plain!(0);
exc_stub_plain!(1);
exc_stub_plain!(2);
exc_stub_plain!(3);
exc_stub_plain!(4);
exc_stub_plain!(5);
exc_stub_plain!(6);
exc_stub_plain!(7);
exc_stub_error_code!(8);
exc_stub_plain!(9);
exc_stub_error_code!(10);
exc_stub_error_code!(11);
exc_stub_error_code!(12);
exc_stub_error_code!(13);
exc_stub_error_code!(14);
exc_stub_plain!(15);
exc_stub_plain!(16);
exc_stub_error_code!(17);
exc_stub_plain!(18);
exc_stub_plain!(19);
exc_stub_plain!(20);
exc_stub_error_code!(21);
exc_stub_plain!(22);
exc_stub_plain!(23);
exc_stub_plain!(24);
exc_stub_plain!(25);
exc_stub_plain!(26);
exc_stub_plain!(27);
exc_stub_plain!(28);
exc_stub_error_code!(29);
exc_stub_error_code!(30);
exc_stub_plain!(31);

#[repr(align(16))]
struct Stack<const N: usize>([u8; N]);

// Exception entry does not switch stacks in software. Every exception gate
// names an IST slot, and each CPU installs its own stack top for that slot in
// its TSS (arch::install_cpu). The CPU therefore lands on a private, valid
// stack even when the interrupted stack is the broken one.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_exc_common
angel_exc_common:
    # Stack at entry: [vector] [error] [rip] [cs] [rflags] [rsp] [ss].
    # 15 saved registers make the frame pointer rsp + 120.
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    add rdi, 120
    sub rsp, 40
    and rsp, -16
    call angel_exception

    # Stage 2 has no fault recovery: the handler reports and the CPU stops
    # here. Registers stay saved on this CPU's IST stack for inspection.
.Langel_exception_halt:
    cli
    hlt
    jmp .Langel_exception_halt
"#
);

// Address table of the 32 exception stubs, used to build IDT gates.
core::arch::global_asm!(
    r#"
    .section .rodata
    .align 8
    .globl angel_exc_table
angel_exc_table:
    .quad angel_exc_0
    .quad angel_exc_1
    .quad angel_exc_2
    .quad angel_exc_3
    .quad angel_exc_4
    .quad angel_exc_5
    .quad angel_exc_6
    .quad angel_exc_7
    .quad angel_exc_8
    .quad angel_exc_9
    .quad angel_exc_10
    .quad angel_exc_11
    .quad angel_exc_12
    .quad angel_exc_13
    .quad angel_exc_14
    .quad angel_exc_15
    .quad angel_exc_16
    .quad angel_exc_17
    .quad angel_exc_18
    .quad angel_exc_19
    .quad angel_exc_20
    .quad angel_exc_21
    .quad angel_exc_22
    .quad angel_exc_23
    .quad angel_exc_24
    .quad angel_exc_25
    .quad angel_exc_26
    .quad angel_exc_27
    .quad angel_exc_28
    .quad angel_exc_29
    .quad angel_exc_30
    .quad angel_exc_31
"#
);

/// Dedicated stack for the timer ISR (32 KiB).
static mut TIMER_STACK: Stack<32768> = Stack([0; 32768]);
static mut TIMER_RSP_SAVE: u64 = 0;

core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_timer_stub
angel_timer_stub:
    mov qword ptr [rip + {save}], rsp
    lea rsp, [rip + {stack}]
    add rsp, {stack_size}
    push rax
    push rcx
    push rdx
    push rbx
    push rbp
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    sub rsp, 40
    call angel_timer_tick
    add rsp, 40
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rbp
    pop rbx
    pop rdx
    pop rcx
    pop rax
    mov rsp, [rip + {save}]
    iretq
"#,
    save = sym TIMER_RSP_SAVE,
    stack = sym TIMER_STACK,
    stack_size = const 32768,
);

// The scheduler timer gate saves the interrupted thread's frame directly on
// that thread's stack. `angel_sched_tick` returns the frame pointer to restore:
// the same one for a normal tick, or another thread's frame after a switch.
// The interrupt gate clears IF, so a timer tick cannot nest on one CPU.
//
// The PIT fallback uses the same frame/scheduler path but sends a PIC EOI.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_pit_sched_stub
angel_pit_sched_stub:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rdi, rsp
    sub rsp, 40
    and rsp, -16
    call angel_pit_sched_tick
    mov rsp, rax
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq
"#
);

// Early LAPIC measurement gate: account the tick and EOI without touching the
// scheduler. The scheduler gate is installed only once the BSP scheduler owns
// a current thread; using it during APIC calibration would enter PerCpu state
// that has not been initialized yet.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_lapic_measure_stub
angel_lapic_measure_stub:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rcx, rsp
    sub rsp, 40
    and rsp, -16
    call angel_lapic_timer_tick
    mov rsp, rcx
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq
"#
);

core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_lapic_timer_stub
angel_lapic_timer_stub:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rdi, rsp
    sub rsp, 40
    and rsp, -16
    call angel_sched_tick
    mov rsp, rax
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq
"#
);

// Fixed-delivery IPIs. The handlers only touch per-CPU flags; they never take
// a sleeping lock or allocate. RBP holds the exact post-push RSP while the
// call itself gets a 16-byte-aligned stack (the handler is Rust code).
macro_rules! ipi_stub {
    ($stub:ident, $handler:ident) => {
        core::arch::global_asm!(concat!(
            ".section .text\n",
            ".globl ", stringify!($stub), "\n",
            stringify!($stub), ":\n",
            "push r15\n",
            "push r14\n",
            "push r13\n",
            "push r12\n",
            "push r11\n",
            "push r10\n",
            "push r9\n",
            "push r8\n",
            "push rdi\n",
            "push rsi\n",
            "push rbp\n",
            "push rbx\n",
            "push rdx\n",
            "push rcx\n",
            "push rax\n",
            "mov rbp, rsp\n",
            "sub rsp, 40\n",
            "and rsp, -16\n",
            "call ", stringify!($handler), "\n",
            "mov rsp, rbp\n",
            "pop rax\n",
            "pop rcx\n",
            "pop rdx\n",
            "pop rbx\n",
            "pop rbp\n",
            "pop rsi\n",
            "pop rdi\n",
            "pop r8\n",
            "pop r9\n",
            "pop r10\n",
            "pop r11\n",
            "pop r12\n",
            "pop r13\n",
            "pop r14\n",
            "pop r15\n",
            "iretq\n"
        ));
    };
}

ipi_stub!(angel_resched_stub, angel_resched_ipi);
ipi_stub!(angel_tlb_stub, angel_tlb_ipi);
ipi_stub!(angel_wake_stub, angel_wake_ipi);

// Bounded IOAPIC route test. Three saved registers keep the call-site stack
// 16-byte aligned; the handler only increments a counter and EOIs the LAPIC.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_ioapic_irq_stub
angel_ioapic_irq_stub:
    push rax
    push rcx
    push rdx
    call angel_ioapic_irq
    pop rdx
    pop rcx
    pop rax
    iretq

    .globl angel_oneshot_stub
angel_oneshot_stub:
    push rax
    push rcx
    push rdx
    call angel_oneshot_irq
    pop rdx
    pop rcx
    pop rax
    iretq
"#
);

#[no_mangle]
pub extern "C" fn angel_resched_ipi() {
    crate::apic::eoi();
    crate::smp::handle_resched_ipi();
}

#[no_mangle]
pub extern "C" fn angel_tlb_ipi() {
    crate::apic::eoi();
    crate::paging::flush_local_tlb();
    crate::smp::handle_tlb_ipi();
}

#[no_mangle]
pub extern "C" fn angel_wake_ipi() {
    crate::apic::eoi();
    crate::smp::handle_wake_ipi();
}

// Spurious LAPIC interrupts carry no error code and need no work; without a
// gate they would raise #GP and halt the machine.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_spurious_stub
angel_spurious_stub:
    iretq
"#
);

// PS/2 device gates. The legacy PIC is the delivery path for these two lines -
// IRQ1 on the master, IRQ12 on the slave - so the IOAPIC device window stays
// free for PCI and the vectors stay at 0x21 and 0x2C.
core::arch::global_asm!(
    r#"
    .section .text
    .globl angel_ps2_keyboard_stub
angel_ps2_keyboard_stub:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rbp, rsp
    sub rsp, 40
    and rsp, -16
    call angel_ps2_keyboard_irq
    mov rsp, rbp
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq

    .globl angel_ps2_mouse_stub
angel_ps2_mouse_stub:
    push r15
    push r14
    push r13
    push r12
    push r11
    push r10
    push r9
    push r8
    push rdi
    push rsi
    push rbp
    push rbx
    push rdx
    push rcx
    push rax
    mov rbp, rsp
    sub rsp, 40
    and rsp, -16
    call angel_ps2_mouse_irq
    mov rsp, rbp
    pop rax
    pop rcx
    pop rdx
    pop rbx
    pop rbp
    pop rsi
    pop rdi
    pop r8
    pop r9
    pop r10
    pop r11
    pop r12
    pop r13
    pop r14
    pop r15
    iretq
"#
);

/// IRQ1: drain the keyboard bytes, then acknowledge the master PIC. The lines
/// are edge triggered, so the acknowledge can follow the handler safely.
#[no_mangle]
pub extern "C" fn angel_ps2_keyboard_irq() {
    crate::input::keyboard::irq_handler();
    // SAFETY: CPL0 port I/O; EOI for the in-service IRQ1.
    unsafe { crate::serial::outb(PIC1, 0x20) };
}

/// IRQ12: drain the auxiliary bytes, then acknowledge the slave and the master
/// cascade line.
#[no_mangle]
pub extern "C" fn angel_ps2_mouse_irq() {
    crate::input::mouse::irq_handler();
    // SAFETY: CPL0 port I/O; IRQ12 is in service on the slave 8259.
    unsafe {
        crate::serial::outb(PIC2, 0x20);
        crate::serial::outb(PIC1, 0x20);
    }
}

extern "C" {
    fn angel_ioapic_irq_stub();
    fn angel_oneshot_stub();
    fn angel_ps2_keyboard_stub();
    fn angel_ps2_mouse_stub();
    fn angel_timer_stub();
    fn angel_lapic_timer_stub();
    fn angel_lapic_measure_stub();
    fn angel_pit_sched_stub();
    fn angel_resched_stub();
    fn angel_tlb_stub();
    fn angel_wake_stub();
    fn angel_spurious_stub();
    static angel_exc_table: [usize; 32];
}

/// Layout diagnostics for the interrupt stacks (used by `arch`).
pub struct StackLayout {
    pub exception_stack_top: usize,
    pub timer_stack_top: usize,
    pub cpu: usize,
    pub current_rsp: u64,
    /// Address of this CPU's saved-RSP slot and the value last stored there.
    pub rsp_save: usize,
    pub rsp_save_value: u64,
}

/// Last interrupted stack pointer per CPU. This replaces the single global
/// `EXC_RSP_SAVE` of the old design: a diagnostic slot per CPU cannot be
/// overwritten by a fault on another CPU.
static EXC_RSP_SAVE: [AtomicU64; crate::smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; crate::smp::MAX_CPUS];

pub fn stack_layout() -> StackLayout {
    let rsp: u64;
    let info = crate::arch::info();
    // SAFETY: reads the stack pointer and the current CPU's TSS-backed IST
    // tops; both are kernel-owned and valid on every CPU that calls this.
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
        let cpu = info.cpu;
        let (slot, saved) = if cpu < crate::smp::MAX_CPUS {
            (
                core::ptr::addr_of!(EXC_RSP_SAVE[cpu]) as usize,
                EXC_RSP_SAVE[cpu].load(Ordering::Acquire),
            )
        } else {
            (0, 0)
        };
        StackLayout {
            exception_stack_top: info.ist_exception as usize,
            timer_stack_top: core::ptr::addr_of!(TIMER_STACK) as usize + 32768,
            cpu,
            current_rsp: rsp,
            rsp_save: slot,
            rsp_save_value: saved,
        }
    }
}

#[no_mangle]
pub extern "C" fn angel_timer_tick() {
    TICKS.fetch_add(1, Ordering::Relaxed);
    unsafe {
        crate::serial::outb(PIC1, 0x20); // EOI
    }
}

fn vector_name(vector: u64) -> &'static str {
    match vector {
        0 => "divide error",
        1 => "debug",
        2 => "non-maskable interrupt",
        3 => "breakpoint",
        4 => "overflow",
        5 => "bound range exceeded",
        6 => "invalid opcode",
        7 => "device not available",
        8 => "double fault",
        9 => "coprocessor segment overrun",
        10 => "invalid TSS",
        11 => "segment not present",
        12 => "stack-segment fault",
        13 => "general protection",
        14 => "page fault",
        15 => "reserved",
        16 => "x87 floating point",
        17 => "alignment check",
        18 => "machine check",
        19 => "SIMD floating point",
        20 => "virtualization",
        21 => "control protection",
        _ => "reserved",
    }
}

fn read_cr2() -> u64 {
    let value: u64;
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Common exception entry point. Stage 2 reports the frame and halts: a
/// corrupt context is never resumed. Fault recovery (page-in, user signals)
/// lands with the virtual memory subsystem, which can validate the frame.
///
/// The report always names the CPU (its index in the MADT order), the vector,
/// the error code, RIP and the interrupted RSP. A page fault also reports CR2,
/// the faulting linear address. A fault on one CPU therefore names the CPU it
/// happened on and never mixes its frame with another CPU's stack.
#[no_mangle]
pub extern "C" fn angel_exception(frame: *const u64) -> ! {
    let vector = unsafe { core::ptr::read_volatile(frame) } & 0xFF;
    let error = unsafe { core::ptr::read_volatile(frame.add(1)) };
    let rip = unsafe { core::ptr::read_volatile(frame.add(2)) };
    let cs = unsafe { core::ptr::read_volatile(frame.add(3)) };
    let rflags = unsafe { core::ptr::read_volatile(frame.add(4)) };
    let rsp = unsafe { core::ptr::read_volatile(frame.add(5)) };
    let cr2 = if vector == 14 { read_cr2() } else { 0 };
    let cpu = crate::smp::current_index();
    // SAFETY: cpu comes from the per-CPU recall area and is bounds-checked
    // against the array length; the slot is only ever written by this CPU.
    if cpu < EXC_RSP_SAVE.len() {
        EXC_RSP_SAVE[cpu].store(rsp, Ordering::Release);
    }

    // A ring-3 fault belongs to one process, not to the kernel. Terminate only
    // that process and let the scheduler continue with the shell/other work.
    if cs & 3 == 3 {
        crate::user::handle_user_fault(vector, error, rip, cr2);
    }

    crate::kprintln!("");
    crate::kprintln!(
        "\x1b[38;5;203m[fault] exception {} ({})\x1b[0m  error={:#x}",
        vector,
        vector_name(vector),
        error
    );
    crate::kprintln!(
        "[fault] cpu={} vector={} error={:#x} ist={}",
        cpu,
        vector,
        error,
        arch::ist_for_vector(vector as u8)
    );
    crate::kprintln!(
        "[fault] rip={:#018x}  rsp={:#018x}  cs={:#06x}  rflags={:#018x}",
        rip,
        rsp,
        cs,
        rflags
    );
    if vector == 14 {
        crate::kprintln!("[fault] cr2={:#018x}  (page fault linear address)", cr2);
    }
    // Name the stack the CPU actually used: IST1..4 have their own tops, all
    // other vectors run on IST5.
    let info = arch::info();
    let stack_top = match vector {
        8 => info.ist1,
        2 => info.ist_nmi,
        18 => info.ist_machine_check,
        14 => info.ist_page_fault,
        _ => info.ist_exception,
    };
    crate::kprintln!(
        "[fault] stack={:#018x} frame={:#018x}  (cpu {} IST{} stack)",
        stack_top,
        frame as u64,
        cpu,
        arch::ist_for_vector(vector as u8)
    );

    crate::kprintln!("[fault] fatal: stage 2 has no fault recovery - halting, context preserved on the IST stack");
    halt()
}

/// Handler address installed in an IDT gate (diagnostics).
pub fn gate_handler(vector: usize) -> usize {
    let base = core::ptr::addr_of!(IDT) as *const IdtEntry;
    if vector > 255 {
        return 0;
    }
    let entry = unsafe { core::ptr::read(base.add(vector)) };
    (entry.offset_low as usize)
        | ((entry.offset_mid as usize) << 16)
        | ((entry.offset_high as usize) << 32)
}

/// Address of the stub the exception table requests for a vector (diagnostics).
pub fn stub_address(vector: usize) -> usize {
    if vector >= 32 {
        return 0;
    }
    let table = core::ptr::addr_of!(angel_exc_table) as *const usize;
    unsafe { core::ptr::read(table.add(vector)) }
}

fn current_cs() -> u16 {
    let selector: u16;
    unsafe {
        core::arch::asm!("mov {0:x}, cs", out(reg) selector, options(nomem, nostack, preserves_flags));
    }
    selector
}

/// Install the ANGEL IDT over the firmware's.
pub fn install_idt() {
    let selector = current_cs();
    let base = core::ptr::addr_of_mut!(IDT) as *mut IdtEntry;
    let exceptions = core::ptr::addr_of!(angel_exc_table) as *const usize;

    unsafe {
        for vector in 0..32usize {
            let handler = core::ptr::read(exceptions.add(vector));
            // Each vector names its own IST slot: double fault, NMI, machine
            // check and page fault get dedicated per-CPU stacks, the rest use
            // the per-CPU exception stack. No gate runs on an unknown stack.
            core::ptr::write(
                base.add(vector),
                IdtEntry::new(handler, selector, arch::ist_for_vector(vector as u8)),
            );
        }
        let timer = angel_timer_stub as *const () as usize;
        core::ptr::write(base.add(TIMER_VECTOR as usize), IdtEntry::new(timer, selector, 0));
        let lapic_timer = angel_lapic_measure_stub as *const () as usize;
        core::ptr::write(
            base.add(crate::apic::TIMER_VECTOR as usize),
            IdtEntry::new(lapic_timer, selector, 0),
        );
        let ioapic = angel_ioapic_irq_stub as *const () as usize;
        core::ptr::write(
            base.add(IOAPIC_VECTOR as usize),
            IdtEntry::new(ioapic, selector, 0),
        );
        let keyboard = angel_ps2_keyboard_stub as *const () as usize;
        core::ptr::write(
            base.add(PS2_KEYBOARD_VECTOR as usize),
            IdtEntry::new(keyboard, selector, 0),
        );
        let mouse = angel_ps2_mouse_stub as *const () as usize;
        core::ptr::write(
            base.add(PS2_MOUSE_VECTOR as usize),
            IdtEntry::new(mouse, selector, 0),
        );
        let oneshot = angel_oneshot_stub as *const () as usize;
        core::ptr::write(
            base.add(ONESHOT_VECTOR as usize),
            IdtEntry::new(oneshot, selector, 0),
        );
        for (vector, handler) in [
            (RESCHED_VECTOR, angel_resched_stub as *const () as usize),
            (TLB_VECTOR, angel_tlb_stub as *const () as usize),
            (WAKE_VECTOR, angel_wake_stub as *const () as usize),
        ] {
            core::ptr::write(base.add(vector as usize), IdtEntry::new(handler, selector, 0));
        }
        let spurious = angel_spurious_stub as *const () as usize;
        core::ptr::write(base.add(0xFF), IdtEntry::new(spurious, selector, 0));
    }
    load_idt();
}

/// Install the scheduler-backed LAPIC gate once the BSP scheduler has a current
/// thread. Until then the LAPIC gate uses `angel_lapic_measure_stub`, which
/// only accounts and EOIs the tick.
pub fn install_lapic_scheduler() {
    let base = core::ptr::addr_of!(IDT) as *mut IdtEntry;
    let handler = angel_lapic_timer_stub as *const () as usize;
    // SAFETY: called after the own IDT is loaded and with interrupts disabled;
    // the target stub is a kernel text address.
    unsafe {
        core::ptr::write(
            base.add(crate::apic::TIMER_VECTOR as usize),
            IdtEntry::new(handler, arch::KERNEL_CODE, 0),
        );
    }
}

/// Switch the legacy PIT gate to the scheduler entry once the BSP scheduler is
/// ready. Early boot keeps the old diagnostic stub, which never touches the
/// PerCpu/scheduler state.
pub fn install_pit_scheduler() {
    let base = core::ptr::addr_of!(IDT) as *mut IdtEntry;
    let handler = angel_pit_sched_stub as *const () as usize;
    // SAFETY: called on the BSP after `smp::init_bsp` and with interrupts
    // disabled; the IDT is a static writable table owned by the kernel.
    unsafe {
        core::ptr::write(
            base.add(TIMER_VECTOR as usize),
            IdtEntry::new(handler, arch::KERNEL_CODE, 0),
        );
    }
}

/// Install one device IRQ gate after the shared IDT is live. The caller owns
/// the vector allocation; `irq::init` installs the device window 0x60..0xFE.
pub fn install_irq_gate(vector: u8, handler: usize) {
    if handler == 0 || vector < 0x60 || vector > 0xFE {
        return;
    }
    let base = core::ptr::addr_of!(IDT) as *mut IdtEntry;
    // SAFETY: the IDT is a static table owned by the kernel and the handler is
    // a kernel-text stub. Writing a single gate is atomic with respect to this
    // CPU; `irq::init` runs before any device route is unmasked.
    unsafe {
        core::ptr::write(
            base.add(vector as usize),
            IdtEntry::new(handler, arch::KERNEL_CODE, 0),
        );
    }
}

/// Return the installed handler address for a gate, for routing diagnostics.
pub fn irq_gate_handler(vector: u8) -> Option<usize> {
    let base = core::ptr::addr_of!(IDT) as *const IdtEntry;
    // SAFETY: read-only access to a valid IDT entry.
    let entry = unsafe { core::ptr::read(base.add(vector as usize)) };
    let handler = entry.offset_low as usize
        | ((entry.offset_mid as usize) << 16)
        | ((entry.offset_high as usize) << 32);
    if entry.type_attr & 0x80 != 0 && handler != 0 {
        Some(handler)
    } else {
        None
    }
}

/// Load the shared IDT on the current CPU. APs use this after entering long
/// mode; the gates and handler addresses are the BSP-built table.
pub fn load_idt() {
    let base = core::ptr::addr_of!(IDT) as u64;
    let pointer = IdtPointer {
        limit: (core::mem::size_of::<IdtEntry>() * 256 - 1) as u16,
        base,
    };
    // SAFETY: `pointer` is a valid 10-byte IDT descriptor for this CPU.
    unsafe {
        core::arch::asm!("lidt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));
    }
}

fn io_wait() {
    unsafe { crate::serial::outb(0x80, 0) }
}

/// Remap the legacy PIC to vectors 0x20..0x2F and unmask only the timer.
pub fn remap_pic() {
    unsafe {
        crate::serial::outb(PIC1, 0x11);
        io_wait();
        crate::serial::outb(PIC2, 0x11);
        io_wait();
        crate::serial::outb(PIC1 + 1, 0x20); // master offset 32
        io_wait();
        crate::serial::outb(PIC2 + 1, 0x28); // slave offset 40
        io_wait();
        crate::serial::outb(PIC1 + 1, 0x04); // slave on IRQ2
        io_wait();
        crate::serial::outb(PIC2 + 1, 0x02);
        io_wait();
        crate::serial::outb(PIC1 + 1, 0x01); // 8086 mode
        io_wait();
        crate::serial::outb(PIC2 + 1, 0x01);
        io_wait();
        crate::serial::outb(PIC1 + 1, 0xFE); // only IRQ0
        crate::serial::outb(PIC2 + 1, 0xFF);
    }
}

/// Program PIT channel 0 to `hz` ticks per second.
pub fn set_pit_hz(hz: u32) {
    let hz = hz.clamp(19, 10_000);
    let divisor = (PIT_BASE_HZ / hz).max(1).min(u16::MAX as u32) as u16;
    unsafe {
        crate::serial::outb(PIT_COMMAND, 0x36); // channel 0, lobyte/hibyte, mode 3
        crate::serial::outb(PIT_CHANNEL0, divisor as u8);
        crate::serial::outb(PIT_CHANNEL0, (divisor >> 8) as u8);
    }
    PIT_HZ.store(hz, Ordering::Relaxed);
    TICK_HZ.store(hz, Ordering::Relaxed);
}

pub fn tick_hz() -> u32 {
    TICK_HZ.load(Ordering::Relaxed)
}

pub fn clock_source() -> ClockSource {
    if CLOCK_SOURCE.load(Ordering::Relaxed) == 1 {
        ClockSource::Lapic
    } else {
        ClockSource::Pit
    }
}

pub fn clock_source_name() -> &'static str {
    match clock_source() {
        ClockSource::Lapic => "LAPIC timer",
        ClockSource::Pit => "PIT",
    }
}

/// Switch the tick source to the LAPIC timer. Called only after `apic::init`
/// observed real timer interrupts at the requested rate.
pub fn activate_lapic(hz: u32) {
    CLOCK_SOURCE.store(1, Ordering::Relaxed);
    TICK_HZ.store(hz, Ordering::Relaxed);
    mask_pic_timer();
}

/// Stop the LAPIC timer and make the PIT the active source again.
pub fn fallback_to_pit(hz: u32) {
    crate::apic::stop_timer();
    CLOCK_SOURCE.store(0, Ordering::Relaxed);
    set_pit_hz(hz);
    unmask_pic_timer();
}

/// Change the tick rate through the active clock source. Returns false when the
/// request had to fall back to the PIT.
pub fn set_tick_hz(hz: u32) -> bool {
    if clock_source() == ClockSource::Lapic {
        if crate::apic::set_timer_hz(hz) {
            TICK_HZ.store(hz, Ordering::Relaxed);
            return true;
        }
        fallback_to_pit(hz);
        return false;
    }
    set_pit_hz(hz);
    true
}

pub fn mask_pic_timer() {
    // SAFETY: CPL0 port I/O; read-modify-write of the master IMR, IRQ0 only.
    unsafe {
        let imr = crate::serial::inb(PIC1 + 1);
        crate::serial::outb(PIC1 + 1, imr | 1);
    }
}

/// Enable the two PS/2 lines and the cascade line the mouse needs. The timer
/// line is left as it is: the active clock source owns it.
pub fn unmask_ps2_irqs() {
    // SAFETY: CPL0 port I/O; read-modify-write of both interrupt mask registers
    // with interrupts disabled by the caller.
    unsafe {
        let master = crate::serial::inb(PIC1 + 1);
        // IRQ1 keyboard, IRQ2 cascade to the slave.
        crate::serial::outb(PIC1 + 1, master & !0b0110);
        let slave = crate::serial::inb(PIC2 + 1);
        // IRQ12 mouse is slave input 4.
        crate::serial::outb(PIC2 + 1, slave & !(1 << 4));
    }
}

pub fn unmask_pic_timer() {
    // SAFETY: CPL0 port I/O; clears only IMR bit 0, other lines stay as they are.
    unsafe {
        let imr = crate::serial::inb(PIC1 + 1);
        crate::serial::outb(PIC1 + 1, imr & !1);
    }
}

pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn enable() {
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) }
}

pub fn disable() {
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) }
}

/// Save RFLAGS and disable interrupts. The returned value must be passed to
/// `irq_restore`; this preserves contexts that deliberately run with IF=0.
pub fn irq_save() -> u64 {
    let flags: u64;
    // SAFETY: pushfq/pop move only RFLAGS through the stack; cli is ring-0.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", out(reg) flags);
        core::arch::asm!("cli", options(nomem, nostack));
    }
    flags
}

pub fn irq_restore(flags: u64) {
    // Restore the exact IF state. A caller that saved IF=0 must not leave
    // interrupts enabled merely because an inner path enabled them briefly.
    if flags & (1 << 9) != 0 {
        // SAFETY: restores the caller's interrupt-enable state.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) }
    } else {
        // SAFETY: cli is ring-0 and restores the captured IF=0 state.
        unsafe { core::arch::asm!("cli", options(nomem, nostack)) }
    }
}

/// Wait for the next interrupt without spinning.
pub fn idle() {
    unsafe { core::arch::asm!("sti; hlt", options(nomem, nostack)) }
}

pub fn halt() -> ! {
    disable();
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack)) };
    }
}

/// Cold-reset the machine through the keyboard controller.
pub fn reboot() -> ! {
    disable();
    unsafe {
        for _ in 0..100 {
            if crate::serial::inb(0x64) & 0x02 == 0 {
                break;
            }
        }
        crate::serial::outb(0x64, 0xFE);
    }
    halt()
}

/// Bring up the interrupt core with a default tick rate.
pub fn init(default_hz: u32) {
    install_idt();
    remap_pic();
    CLOCK_SOURCE.store(0, Ordering::Relaxed);
    set_pit_hz(default_hz);
    enable();
}
