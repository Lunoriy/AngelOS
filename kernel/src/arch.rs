//! ANGEL ARCH — x86-64 architecture support (M3.5).
//!
//! Every CPU owns its GDT, 64-bit TSS and five IST stacks: double fault (IST1),
//! NMI (IST2), machine check (IST3), page fault (IST4) and the shared
//! exception stack (IST5). No exception stack is shared between CPUs. The GDT
//! selectors are stable across CPUs:
//!
//!   selector 0x08  ring-0 64-bit code
//!   selector 0x10  ring-0 data
//!   selector 0x18  64-bit TSS of the current CPU
//!   selector 0x2B  ring-3 data
//!   selector 0x33  ring-3 64-bit code
//!
//! `GS_BASE` is independent of the GDT and points at `smp::PerCpu`; the
//! SYSCALL stub and the scheduler use `gs:0`/`gs:8`. The TSS is not used for
//! hardware task switching (x86-64 has none); it supplies RSP0 and IST1 for
//! privilege/interrupt transitions.

use core::arch::asm;

use crate::smp::MAX_CPUS;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const TSS_SELECTOR: u16 = 0x18;
// Standard SYSCALL/SYSRET ordering: STAR[63:48] = 0x23, so SYSRET loads
// CS = 0x33 and SS = 0x2B after adding 16 and 8 respectively.
pub const USER_DATA: u16 = 0x2B;
pub const USER_CODE: u16 = 0x33;

// IST indices. x86-64 gives the TSS seven IST slots; each gate that must run
// on a known-good stack names one of them. Every slot has its own stack on
// every CPU, so a fault on one CPU never touches another CPU's frames.
pub const IST_DOUBLE_FAULT: u8 = 1;
pub const IST_NMI: u8 = 2;
pub const IST_MACHINE_CHECK: u8 = 3;
pub const IST_PAGE_FAULT: u8 = 4;
pub const IST_EXCEPTION: u8 = 5;

/// IST index used by the double-fault gate (IST1). Kept as a named alias.
pub const DOUBLE_FAULT_IST: u8 = IST_DOUBLE_FAULT;

const KERNEL_STACK_BYTES: usize = 32 * 1024;
const DOUBLE_FAULT_STACK_BYTES: usize = 16 * 1024;
const EXCEPTION_STACK_BYTES: usize = 16 * 1024;
const NMI_STACK_BYTES: usize = 4 * 1024;
const MACHINE_CHECK_STACK_BYTES: usize = 4 * 1024;
const PAGE_FAULT_STACK_BYTES: usize = 16 * 1024;

#[repr(align(16))]
struct AlignedStack<const N: usize>([u8; N]);

static mut KERNEL_STACKS: [AlignedStack<KERNEL_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; KERNEL_STACK_BYTES]) }; MAX_CPUS];
/// IST1: double fault. Must stay usable when the interrupted stack is broken.
static mut DOUBLE_FAULT_STACKS: [AlignedStack<DOUBLE_FAULT_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; DOUBLE_FAULT_STACK_BYTES]) }; MAX_CPUS];
/// IST2: non-maskable interrupt.
static mut NMI_STACKS: [AlignedStack<NMI_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; NMI_STACK_BYTES]) }; MAX_CPUS];
/// IST3: machine check.
static mut MACHINE_CHECK_STACKS: [AlignedStack<MACHINE_CHECK_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; MACHINE_CHECK_STACK_BYTES]) }; MAX_CPUS];
/// IST4: page fault. A fault while a kernel stack is unusable still lands here.
static mut PAGE_FAULT_STACKS: [AlignedStack<PAGE_FAULT_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; PAGE_FAULT_STACK_BYTES]) }; MAX_CPUS];
/// IST5: every other exception vector.
static mut EXCEPTION_STACKS: [AlignedStack<EXCEPTION_STACK_BYTES>; MAX_CPUS] =
    [const { AlignedStack([0; EXCEPTION_STACK_BYTES]) }; MAX_CPUS];

/// 64-bit TSS, 104 bytes. `iomap_base` set past the structure means "no bitmap".
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Tss {
    reserved0: u32,
    rsp: [u64; 3],
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    const EMPTY: Tss = Tss {
        reserved0: 0,
        rsp: [0; 3],
        reserved1: 0,
        ist: [0; 7],
        reserved2: 0,
        reserved3: 0,
        iomap_base: 0,
    };
}

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Gdt([u64; 7]);

impl Gdt {
    const EMPTY: Gdt = Gdt([0; 7]);
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DescriptorPointer {
    limit: u16,
    base: u64,
}

const CODE64: u64 = 0x0020_9A00_0000_0000; // present, DPL0, code, long mode
const DATA64: u64 = 0x0000_9200_0000_0000; // present, DPL0, data, writable
const USER_DATA64: u64 = 0x0000_F200_0000_0000; // present, DPL3, data, writable
const USER_CODE64: u64 = 0x0020_FA00_0000_0000; // present, DPL3, code, long mode

static mut GDTS: [Gdt; MAX_CPUS] = [Gdt::EMPTY; MAX_CPUS];
static mut TSSES: [Tss; MAX_CPUS] = [Tss::EMPTY; MAX_CPUS];

pub struct ArchInfo {
    pub cs: u16,
    pub ss: u16,
    pub tr: u16,
    pub gdt_base: u64,
    pub gdt_limit: u16,
    pub rsp0: u64,
    pub ist1: u64,
    pub ist_nmi: u64,
    pub ist_machine_check: u64,
    pub ist_page_fault: u64,
    pub ist_exception: u64,
    pub cpu: usize,
}

/// IST slot a vector must run on. Double fault, NMI, machine check and page
/// fault each get a dedicated stack; everything else shares IST5.
pub fn ist_for_vector(vector: u8) -> u8 {
    match vector {
        8 => IST_DOUBLE_FAULT,
        2 => IST_NMI,
        18 => IST_MACHINE_CHECK,
        14 => IST_PAGE_FAULT,
        _ => IST_EXCEPTION,
    }
}

fn stack_top(base: *mut u8, len: usize) -> u64 {
    ((base as usize + len) & !0xF) as u64
}

/// Install the GDT and TSS belonging to `index` and load them on the current
/// CPU. Must run with interrupts disabled. Called by the BSP during early boot
/// and by every AP after it enters long mode.
pub fn install_cpu(index: usize) {
    if index >= MAX_CPUS {
        return;
    }
    unsafe {
        let kernel_stack = stack_top(
            core::ptr::addr_of_mut!(KERNEL_STACKS[index]) as *mut u8,
            KERNEL_STACK_BYTES,
        );
        let double_fault_stack = stack_top(
            core::ptr::addr_of_mut!(DOUBLE_FAULT_STACKS[index]) as *mut u8,
            DOUBLE_FAULT_STACK_BYTES,
        );

        let nmi_stack = stack_top(
            core::ptr::addr_of_mut!(NMI_STACKS[index]) as *mut u8,
            NMI_STACK_BYTES,
        );
        let machine_check_stack = stack_top(
            core::ptr::addr_of_mut!(MACHINE_CHECK_STACKS[index]) as *mut u8,
            MACHINE_CHECK_STACK_BYTES,
        );
        let page_fault_stack = stack_top(
            core::ptr::addr_of_mut!(PAGE_FAULT_STACKS[index]) as *mut u8,
            PAGE_FAULT_STACK_BYTES,
        );
        let exception_stack = stack_top(
            core::ptr::addr_of_mut!(EXCEPTION_STACKS[index]) as *mut u8,
            EXCEPTION_STACK_BYTES,
        );

        let tss = core::ptr::addr_of_mut!(TSSES[index]) as *mut Tss;
        core::ptr::write(tss, Tss::EMPTY);
        (*tss).rsp[0] = kernel_stack;
        // IST index i is stored at TSS offset ist[i]; the hardware uses ISTn+1
        // for a gate whose IST field is n+1.
        (*tss).ist[IST_DOUBLE_FAULT as usize - 1] = double_fault_stack;
        (*tss).ist[IST_NMI as usize - 1] = nmi_stack;
        (*tss).ist[IST_MACHINE_CHECK as usize - 1] = machine_check_stack;
        (*tss).ist[IST_PAGE_FAULT as usize - 1] = page_fault_stack;
        (*tss).ist[IST_EXCEPTION as usize - 1] = exception_stack;
        (*tss).iomap_base = core::mem::size_of::<Tss>() as u16;

        let tss_base = tss as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        let tss_low = (limit & 0xFFFF)
            | ((tss_base & 0xFF_FFFF) << 16)
            | (0x89u64 << 40) // present, type 9: available 64-bit TSS
            | (((limit >> 16) & 0xF) << 48)
            | (((tss_base >> 24) & 0xFF) << 56);

        let gdt = core::ptr::addr_of_mut!(GDTS[index]) as *mut u64;
        core::ptr::write(gdt.add(0), 0);
        core::ptr::write(gdt.add(1), CODE64);
        core::ptr::write(gdt.add(2), DATA64);
        core::ptr::write(gdt.add(3), tss_low);
        core::ptr::write(gdt.add(4), tss_base >> 32);
        core::ptr::write(gdt.add(5), USER_DATA64);
        core::ptr::write(gdt.add(6), USER_CODE64);

        let pointer = DescriptorPointer {
            limit: (7 * core::mem::size_of::<u64>() - 1) as u16,
            base: gdt as u64,
        };
        asm!("lgdt [{}]", in(reg) &pointer, options(nostack, preserves_flags));

        // Reload CS through a far return to the ANGEL code selector.
        asm!(
            "push {selector}",
            "lea {target}, [rip + 2f]",
            "push {target}",
            "retfq",
            "2:",
            selector = in(reg) KERNEL_CODE as u64,
            target = lateout(reg) _,
        );

        // Data segments, then the task register. The GS selector remains flat;
        // IA32_GS_BASE is separate and is installed by smp::set_gs_base().
        asm!(
            "mov ax, {data:x}",
            "mov ss, ax",
            "mov ds, ax",
            "mov es, ax",
            "xor eax, eax",
            "mov fs, ax",
            "mov gs, ax",
            data = in(reg) KERNEL_DATA,
        );
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR, options(nostack));
    }
}

/// BSP compatibility entry point.
pub fn install() {
    install_cpu(0);
}

/// Set the ring-0 entry stack of the current CPU's TSS. Called on every switch
/// to a user thread; a kernel thread must not overwrite another CPU's RSP0.
pub fn set_rsp0(value: u64) {
    let index = crate::smp::current_index().min(MAX_CPUS - 1);
    unsafe {
        let tss = core::ptr::addr_of_mut!(TSSES[index]) as *mut Tss;
        (*tss).rsp[0] = value;
    }
}

/// IST stack tops of one CPU in IST1..IST5 order, or `None` for a bad index.
/// A CPU that has not run `install_cpu` yet reports zeros. Two CPUs must never
/// return the same address for the same slot.
pub fn ist_tops(index: usize) -> Option<[u64; 5]> {
    if index >= MAX_CPUS {
        return None;
    }
    // SAFETY: only reading the TSS of a CPU index below MAX_CPUS.
    let tss = unsafe { core::ptr::addr_of!(TSSES[index]) } as *const Tss;
    let mut tops = [0u64; 5];
    let mut slot = 0usize;
    while slot < tops.len() {
        // SAFETY: index is bounds-checked and the TSS is a kernel-owned static.
        // read_unaligned is required because Tss is a packed struct.
        let field = unsafe { core::ptr::addr_of!((*tss).ist[slot]) };
        tops[slot] = unsafe { core::ptr::read_unaligned(field) };
        slot += 1;
    }
    Some(tops)
}

pub fn info() -> ArchInfo {
    let mut pointer = DescriptorPointer { limit: 0, base: 0 };
    let cs: u16;
    let ss: u16;
    let tr: u16;
    let index = crate::smp::current_index().min(MAX_CPUS - 1);
    unsafe {
        asm!("sgdt [{}]", in(reg) &mut pointer, options(nostack));
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        asm!("mov {0:x}, ss", out(reg) ss, options(nomem, nostack, preserves_flags));
        asm!("str {0:x}", out(reg) tr, options(nomem, nostack));
        let tss = core::ptr::addr_of!(TSSES[index]);
        ArchInfo {
            cs,
            ss,
            tr,
            gdt_base: pointer.base,
            gdt_limit: pointer.limit,
            rsp0: (*tss).rsp[0],
            ist1: (*tss).ist[IST_DOUBLE_FAULT as usize - 1],
            ist_nmi: (*tss).ist[IST_NMI as usize - 1],
            ist_machine_check: (*tss).ist[IST_MACHINE_CHECK as usize - 1],
            ist_page_fault: (*tss).ist[IST_PAGE_FAULT as usize - 1],
            ist_exception: (*tss).ist[IST_EXCEPTION as usize - 1],
            cpu: index,
        }
    }
}
