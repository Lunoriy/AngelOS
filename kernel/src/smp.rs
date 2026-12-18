//! ANGEL SMP — MADT CPU table, AP bring-up and per-CPU state.
//!
//! The BSP starts every enabled AP through the architectural INIT/SIPI
//! sequence. The AP enters a 16-bit trampoline at physical 0x8000, switches to
//! long mode with the BSP's PML4, and calls [`angel_ap_entry`] on its own stack.
//! An AP is reported online only after that Rust entry point has run; firmware
//! enumeration alone is never treated as a started CPU.
//!
//! Each online AP gets its own per-CPU block (GS base, GDT, TSS, IST stacks),
//! runs the same per-CPU scheduler and timer preemption path as the BSP, and
//! can execute ring-3 threads pinned to it. The `cpus` shell command reports
//! online CPUs, APIC IDs and the number of ring-3 process dispatches per CPU.

use alloc::alloc::{alloc, dealloc};
use core::alloc::Layout;
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};


use crate::{acpi, apic, arch, cpu, memmap, paging};

pub const MAX_CPUS: usize = acpi::MAX_CPUS;
pub const TRAMPOLINE: u64 = crate::smp_abi::TRAMPOLINE_PAGE;
const SIPI_VECTOR: u8 = crate::smp_abi::SIPI_VECTOR;
const AP_STACK_FRAMES: usize = 4; // 16 KiB per AP

pub const STATE_ABSENT: u8 = 0;
pub const STATE_DISCOVERED: u8 = 1;
pub const STATE_STARTING: u8 = 2;
pub const STATE_ONLINE: u8 = 3;
pub const STATE_FAILED: u8 = 4;
pub const STATE_BSP: u8 = 5;

const BLOB: &[u8] = include_bytes!("ap_tramp.bin");

/// Per-CPU state, addressed through IA32_GS_BASE once a CPU is online.
#[repr(C)]
pub struct PerCpu {
    /// Kernel stack top loaded by the SYSCALL entry stub. Must stay the first
    /// field: the assembly accesses it as `gs:0`.
    pub syscall_rsp: AtomicU64,
    /// User RSP saved by SYSCALL before switching stacks; `gs:8`.
    pub syscall_user_rsp: AtomicU64,
    pub apic_id: AtomicU32,
    pub state: AtomicU8,
    pub work: AtomicU64,
    pub stack_top: AtomicU64,
    pub current: AtomicU64,
    pub idle: AtomicU64,
    pub sched_ready: AtomicBool,
    pub switches: AtomicU64,
    /// Number of ring-3 process dispatches this CPU has run.
    pub proc_runs: AtomicU64,
    /// User page-table root currently loaded on this CPU; zero before use.
    pub active_root: AtomicU64,
    /// Pointer to the current thread's 512-byte FXSAVE area (`gs:88`).
    pub fpu_ptr: AtomicU64,
}

impl PerCpu {
    const fn new() -> Self {
        Self {
            syscall_rsp: AtomicU64::new(0),
            syscall_user_rsp: AtomicU64::new(0),
            apic_id: AtomicU32::new(0),
            state: AtomicU8::new(STATE_ABSENT),
            work: AtomicU64::new(0),
            stack_top: AtomicU64::new(0),
            current: AtomicU64::new(0),
            idle: AtomicU64::new(0),
            sched_ready: AtomicBool::new(false),
            switches: AtomicU64::new(0),
            proc_runs: AtomicU64::new(0),
            active_root: AtomicU64::new(0),
            fpu_ptr: AtomicU64::new(0),
        }
    }
}

static PER_CPU: [PerCpu; MAX_CPUS] = [const { PerCpu::new() }; MAX_CPUS];
static ONLINE_APS: AtomicUsize = AtomicUsize::new(0);
static FAILED_APS: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE_READY: AtomicUsize = AtomicUsize::new(0);
static ALLOC_TEST: AtomicBool = AtomicBool::new(false);
static ALLOC_OK: AtomicU64 = AtomicU64::new(0);
static ALLOC_FAIL: AtomicU64 = AtomicU64::new(0);

static RESCHED_PENDING: [AtomicBool; MAX_CPUS] =
    [const { AtomicBool::new(false) }; MAX_CPUS];
static RESCHED_COUNT: [AtomicU64; MAX_CPUS] =
    [const { AtomicU64::new(0) }; MAX_CPUS];
static WAKE_COUNT: [AtomicU64; MAX_CPUS] =
    [const { AtomicU64::new(0) }; MAX_CPUS];
static TLB_SEQ: AtomicU64 = AtomicU64::new(0);
static TLB_ACK: [AtomicU64; MAX_CPUS] =
    [const { AtomicU64::new(0) }; MAX_CPUS];
static TLB_BUSY: AtomicBool = AtomicBool::new(false);

const MSR_GS_BASE: u32 = 0xC000_0101;

fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: ring-0 architectural MSR read.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack)
        );
    }
    ((high as u64) << 32) | low as u64
}

fn write_msr(msr: u32, value: u64) {
    // SAFETY: ring-0 architectural MSR write.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack)
        );
    }
}

fn set_gs_base(base: u64) {
    write_msr(MSR_GS_BASE, base);
}

/// The current CPU's state. Falls back to index 0 before GS is installed.
pub fn current() -> &'static PerCpu {
    let base = read_msr(MSR_GS_BASE);
    if base == 0 {
        &PER_CPU[0]
    } else {
        // SAFETY: the GS base is set only to a `PerCpu` in the static table.
        unsafe { &*(base as *const PerCpu) }
    }
}

pub fn current_index() -> usize {
    let base = read_msr(MSR_GS_BASE);
    if base != 0 {
        for (index, entry) in PER_CPU.iter().enumerate() {
            if core::ptr::addr_of!(*entry) as u64 == base {
                return index;
            }
        }
    }
    0
}

pub fn cpu_state(index: usize) -> &'static PerCpu {
    &PER_CPU[index]
}

/// APIC ID of a discovered CPU, or `None` for an absent slot.
pub fn apic_id(index: usize) -> Option<u32> {
    if index >= MAX_CPUS {
        return None;
    }
    let entry = &PER_CPU[index];
    if entry.state.load(Ordering::Acquire) == STATE_ABSENT {
        return None;
    }
    Some(entry.apic_id.load(Ordering::Relaxed))
}

pub fn state_of(index: usize) -> u8 {
    if index >= MAX_CPUS {
        return STATE_ABSENT;
    }
    PER_CPU[index].state.load(Ordering::Relaxed)
}

pub fn set_gs_base_for_ap(index: usize) {
    set_gs_base(core::ptr::addr_of!(PER_CPU[index]) as u64);
}

/// Drop any firmware GS base before the first kernel interrupt. The loader
/// enters the kernel with the firmware's MSRs; leaving a firmware GS base in
/// place makes `current()` dereference firmware state. Zero selects the
/// documented PER_CPU[0] fallback until `init()` installs the real BSP base.
pub fn reset_gs_base() {
    set_gs_base(0);
}

/// Set the per-CPU kernel stack used by SYSCALL on the current CPU. The value
/// is the top of a live kernel stack and is consumed by the assembly entry.
pub fn set_syscall_rsp(value: u64) {
    current().syscall_rsp.store(value, Ordering::Release);
}

pub fn syscall_user_rsp() -> u64 {
    current().syscall_user_rsp.load(Ordering::Acquire)
}

fn spin_for(cycles: u64) {
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    while unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) < cycles {
        core::hint::spin_loop();
    }
}

fn delay_us(us: u64) {
    let hz = cpu::info().tsc_hz.max(1_000_000);
    spin_for(hz / 1_000_000 * us);
}

fn index_of(apic_id: u32) -> Option<usize> {
    for (index, entry) in PER_CPU.iter().enumerate() {
        if entry.apic_id.load(Ordering::Relaxed) == apic_id && entry.state.load(Ordering::Relaxed) != STATE_ABSENT {
            return Some(index);
        }
    }
    None
}

unsafe fn write_field<T: Copy>(address: u64, value: T) {
    unsafe { core::ptr::write_unaligned(address as *mut T, value) }
}

fn prepare_trampoline() -> Result<(), &'static str> {
    if TRAMPOLINE_READY.load(Ordering::Acquire) == 1 {
        return Ok(());
    }
    if let Err(error) = crate::smp_abi::validate(BLOB) {
        return Err(error);
    }
    if !memmap::is_frame_used(TRAMPOLINE) {
        return Err("AP trampoline page 0x8000 was not reserved at boot");
    }
    // SAFETY: the page is reserved and identity-mapped; BLOB is a static byte
    // slice of our own assembler output.
    unsafe {
        core::ptr::copy_nonoverlapping(BLOB.as_ptr(), TRAMPOLINE as *mut u8, BLOB.len());
    }
    TRAMPOLINE_READY.store(1, Ordering::Release);
    Ok(())
}

fn program_trampoline(stack_top: u64) -> bool {
    // Copy/code page: writable while patching, RX while an AP executes it. APs
    // are started one at a time, so no AP is running the trampoline here.
    if !paging::set_page_permissions(TRAMPOLINE, true, false) {
        return false;
    }
    let root = paging::root();
    let gdt = arch::info();
    // The real-mode/32-bit bootstrap can only carry 32-bit physical bases.
    // Refuse an AP start instead of silently truncating the PML4 or GDT.
    if root > u32::MAX as u64 || gdt.gdt_base > u32::MAX as u64 {
        return false;
    }
    // SAFETY: the page is reserved for the trampoline and mapped writable.
    unsafe {
        write_field::<u32>(TRAMPOLINE + crate::smp_abi::PML4_OFFSET as u64, root as u32);
        write_field::<u64>(
            TRAMPOLINE + crate::smp_abi::ENTRY_OFFSET as u64,
            angel_ap_entry as *const () as usize as u64,
        );
        write_field::<u64>(TRAMPOLINE + crate::smp_abi::STACK_OFFSET as u64, stack_top);
        write_field::<u16>(TRAMPOLINE + crate::smp_abi::BSP_GDT_OFFSET as u64, gdt.gdt_limit);
        write_field::<u32>(
            TRAMPOLINE + crate::smp_abi::BSP_GDT_OFFSET as u64 + 2,
            gdt.gdt_base as u32,
        );
    }
    fence(Ordering::SeqCst);
    if !paging::set_page_permissions(TRAMPOLINE, false, true) {
        return false;
    }
    fence(Ordering::SeqCst);
    true
}

fn start_ap(index: usize) -> Result<(), &'static str> {
    let apic_id = PER_CPU[index].apic_id.load(Ordering::Relaxed);
    if apic_id > 0xFF {
        return Err("APIC ID above 255 is not addressable in xAPIC mode");
    }
    if !program_trampoline(PER_CPU[index].stack_top.load(Ordering::Relaxed)) {
        return Err("AP trampoline permissions could not be programmed");
    }
    if !apic::send_init(apic_id) {
        return Err("INIT IPI was not accepted");
    }
    delay_us(10_000);
    if !apic::send_sipi(apic_id, SIPI_VECTOR) {
        return Err("first SIPI was not accepted");
    }
    delay_us(200);
    if !apic::send_sipi(apic_id, SIPI_VECTOR) {
        return Err("second SIPI was not accepted");
    }

    let timeout = cpu::info().tsc_hz.max(1) / 5; // 200 ms
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    while PER_CPU[index].state.load(Ordering::Acquire) != STATE_ONLINE {
        if unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) > timeout {
            return Err("AP did not reach the Rust entry point");
        }
        core::hint::spin_loop();
    }
    Ok(())
}

pub struct Report {
    pub discovered: usize,
    pub aps: usize,
    pub online: usize,
    pub failed: usize,
    pub error: &'static str,
    pub bsp_apic_id: u32,
}

pub fn init() -> Report {
    let mut report = Report {
        discovered: acpi::cpu_count(),
        aps: 0,
        online: 0,
        failed: 0,
        error: "ok",
        bsp_apic_id: acpi::info().bsp_apic_id,
    };
    if report.discovered == 0 {
        // No MADT CPU list: keep slot 0 as the boot CPU and continue single-CPU.
        PER_CPU[0].apic_id.store(report.bsp_apic_id, Ordering::Relaxed);
        PER_CPU[0].state.store(STATE_BSP, Ordering::Relaxed);
        set_gs_base(core::ptr::addr_of!(PER_CPU[0]) as u64);
        report.error = "MADT exposed no enabled CPU IDs";
        return report;
    }

    let mut bsp_index = None;
    for index in 0..report.discovered.min(MAX_CPUS) {
        let Some(apic_id) = acpi::cpu_apic_id(index) else {
            break;
        };
        PER_CPU[index].apic_id.store(apic_id, Ordering::Relaxed);
        if apic_id == report.bsp_apic_id {
            PER_CPU[index].state.store(STATE_BSP, Ordering::Relaxed);
            bsp_index = Some(index);
        } else {
            PER_CPU[index].state.store(STATE_DISCOVERED, Ordering::Relaxed);
            report.aps += 1;
        }
    }
    let bsp_index = bsp_index.unwrap_or(0);
    PER_CPU[bsp_index].state.store(STATE_BSP, Ordering::Relaxed);
    // `arch::install()` ran before MADT discovery and used the bootstrap
    // assumption index 0. If firmware enumerates a different BSP entry, move
    // the BSP's GDT/TSS/IST to its real per-CPU slot before installing GS.
    // APs do the same in `angel_ap_entry`.
    if bsp_index != 0 {
        let flags = crate::interrupts::irq_save();
        arch::install_cpu(bsp_index);
        crate::interrupts::irq_restore(flags);
    }
    set_gs_base(core::ptr::addr_of!(PER_CPU[bsp_index]) as u64);

    if acpi::cpu_overflow() {
        report.failed = report.aps;
        FAILED_APS.store(report.failed, Ordering::Relaxed);
        report.error = "MADT CPU list exceeded MAX_CPUS";
        return report;
    }
    if !apic::info().lapic_ok {
        for index in 0..report.discovered.min(MAX_CPUS) {
            if PER_CPU[index].state.load(Ordering::Relaxed) == STATE_DISCOVERED {
                PER_CPU[index].state.store(STATE_FAILED, Ordering::Relaxed);
            }
        }
        report.failed = report.aps;
        FAILED_APS.store(report.failed, Ordering::Relaxed);
        report.error = "LAPIC is not active; cannot send INIT/SIPI";
        return report;
    }

    if report.aps == 0 {
        report.error = "no APs reported by MADT";
        return report;
    }
    if let Err(error) = prepare_trampoline() {
        for index in 0..report.discovered.min(MAX_CPUS) {
            if PER_CPU[index].state.load(Ordering::Relaxed) == STATE_DISCOVERED {
                PER_CPU[index].state.store(STATE_FAILED, Ordering::Relaxed);
            }
        }
        report.error = error;
        report.failed = report.aps;
        FAILED_APS.store(report.failed, Ordering::Relaxed);
        return report;
    }

    for index in 0..report.discovered.min(MAX_CPUS) {
        if PER_CPU[index].state.load(Ordering::Relaxed) != STATE_DISCOVERED {
            continue;
        }
        PER_CPU[index].state.store(STATE_STARTING, Ordering::Relaxed);
        let stack = match memmap::alloc_frames(AP_STACK_FRAMES) {
            Some(base) => base + (AP_STACK_FRAMES as u64 * memmap::PAGE_SIZE),
            None => {
                PER_CPU[index].state.store(STATE_FAILED, Ordering::Relaxed);
                report.failed += 1;
                continue;
            }
        };
        PER_CPU[index].stack_top.store(stack, Ordering::Relaxed);
        if let Err(error) = start_ap(index) {
            PER_CPU[index].state.store(STATE_FAILED, Ordering::Relaxed);
            report.failed += 1;
            if report.error == "ok" {
                report.error = error;
            }
            continue;
        }
        report.online += 1;
    }
    if report.failed != 0 && report.error == "ok" {
        report.error = "one or more APs failed";
    }
    FAILED_APS.store(report.failed, Ordering::Relaxed);
    report
}

pub fn trampoline_ready() -> bool {
    TRAMPOLINE_READY.load(Ordering::Acquire) == 1
}

pub fn online_aps() -> usize {
    ONLINE_APS.load(Ordering::Relaxed)
}

/// BSP plus every AP that reached its Rust entry point.
pub fn online_cpus() -> usize {
    PER_CPU
        .iter()
        .filter(|entry| {
            let state = entry.state.load(Ordering::Acquire);
            state == STATE_BSP || state == STATE_ONLINE
        })
        .count()
}

pub struct StopReport {
    pub aps: usize,
    pub stopped: usize,
    pub failed: usize,
}

/// Put every other CPU into the wait-for-SIPI state with an INIT IPI.
///
/// Shutdown calls this before it flushes storage and touches PM1 so no AP keeps
/// running while the BSP leaves. Delivery is asynchronous; the short wait after
/// the last INIT gives the APIC time to reach every target.
pub fn stop_others() -> StopReport {
    let bsp = apic::cpuid_apic_id();
    let mut report = StopReport {
        aps: 0,
        stopped: 0,
        failed: 0,
    };
    for index in 0..MAX_CPUS {
        let state = PER_CPU[index].state.load(Ordering::Acquire);
        if state == STATE_ABSENT || state == STATE_BSP {
            continue;
        }
        let id = PER_CPU[index].apic_id.load(Ordering::Relaxed);
        if id == bsp {
            continue;
        }
        report.aps += 1;
        if id > 0xFF || !apic::send_init(id) {
            report.failed += 1;
        } else {
            report.stopped += 1;
        }
    }
    if report.stopped != 0 {
        delay_us(10_000);
    }
    report
}

/// Send a fixed-delivery IPI to one scheduler CPU. Only online APs have a
/// remote destination; the BSP cannot IPI itself.
pub fn send_ipi(index: usize, vector: u8) -> bool {
    if index >= MAX_CPUS || PER_CPU[index].state.load(Ordering::Acquire) != STATE_ONLINE {
        return false;
    }
    let destination = PER_CPU[index].apic_id.load(Ordering::Relaxed);
    crate::apic::send_fixed(destination, vector)
}

pub fn request_reschedule(index: usize) -> bool {
    send_ipi(index, crate::interrupts::RESCHED_VECTOR)
}

pub fn wake(index: usize) -> bool {
    send_ipi(index, crate::interrupts::WAKE_VECTOR)
}

/// Consume a reschedule request delivered by IPI. Called from the timer path.
pub fn take_resched() -> bool {
    let cpu = current_index();
    RESCHED_PENDING[cpu].swap(false, Ordering::AcqRel)
}

pub fn handle_resched_ipi() {
    let cpu = current_index();
    RESCHED_PENDING[cpu].store(true, Ordering::Release);
    RESCHED_COUNT[cpu].fetch_add(1, Ordering::Relaxed);
}

pub fn handle_wake_ipi() {
    let cpu = current_index();
    WAKE_COUNT[cpu].fetch_add(1, Ordering::Relaxed);
}

pub fn handle_tlb_ipi() {
    let cpu = current_index();
    // paging::flush_local_tlb() already ran in the IPI stub.
    let seq = TLB_SEQ.load(Ordering::Acquire);
    TLB_ACK[cpu].store(seq, Ordering::Release);
}

pub struct IpiReport {
    pub aps: usize,
    pub resched: usize,
    pub wake: usize,
    pub tlb_sent: usize,
    pub tlb_acked: usize,
    pub elapsed_us: u64,
}

impl IpiReport {
    pub fn passed(&self) -> bool {
        self.aps > 0
            && self.resched == self.aps
            && self.wake == self.aps
            && self.tlb_sent == self.aps
            && self.tlb_acked == self.tlb_sent
    }
}

/// Invalidate this CPU's TLB and wait until every online AP acknowledged the
/// shootdown. The caller must not hold a lock that an IPI handler needs; the
/// handlers only touch per-CPU atomics and never allocate.
pub fn tlb_shootdown() -> (usize, usize) {
    if TLB_BUSY.swap(true, Ordering::AcqRel) {
        return (0, 0);
    }
    let flags = crate::interrupts::irq_save();
    let seq = TLB_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let mut targets = [0usize; MAX_CPUS];
    let mut count = 0usize;
    for index in 0..MAX_CPUS {
        if PER_CPU[index].state.load(Ordering::Acquire) == STATE_ONLINE {
            TLB_ACK[index].store(0, Ordering::Release);
            targets[count] = index;
            count += 1;
        }
    }
    fence(Ordering::SeqCst);
    let mut sent = 0usize;
    for slot in 0..count {
        if send_ipi(targets[slot], crate::interrupts::TLB_VECTOR) {
            sent += 1;
        }
    }
    // The local CPU invalidates immediately; the remote CPUs do so in the IPI
    // handler before acknowledging. A full CR3 reload is deliberately used:
    // later per-process address spaces need this after page-table changes.
    crate::paging::flush_local_tlb();

    let deadline = unsafe { core::arch::x86_64::_rdtsc() }
        + cpu::info().tsc_hz.max(1) / 10; // 100 ms
    let mut acked = 0usize;
    for slot in 0..count {
        loop {
            if TLB_ACK[targets[slot]].load(Ordering::Acquire) == seq {
                acked += 1;
                break;
            }
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                break;
            }
            core::hint::spin_loop();
        }
    }
    crate::interrupts::irq_restore(flags);
    TLB_BUSY.store(false, Ordering::Release);
    (sent, acked)
}

/// Reload CR3 on every online AP that currently has `root` loaded, then wait
/// for the acknowledgements. Current user threads are CPU-affine, so a page
/// table change normally finds no remote CPU with the root; the path is here
/// for shared address spaces and future migration. Only CPUs whose
/// `active_root` matches are interrupted, and the handler only reloads CR3.
pub fn tlb_shootdown_root(root: u64) -> (usize, usize) {
    if root == 0 || ONLINE_APS.load(Ordering::Relaxed) == 0 {
        return (0, 0);
    }
    if TLB_BUSY.swap(true, Ordering::AcqRel) {
        return (0, 0);
    }
    let flags = crate::interrupts::irq_save();
    let seq = TLB_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let mut targets = [0usize; MAX_CPUS];
    let mut count = 0usize;
    for index in 0..MAX_CPUS {
        if PER_CPU[index].state.load(Ordering::Acquire) == STATE_ONLINE
            && PER_CPU[index].active_root.load(Ordering::Acquire) == root
        {
            TLB_ACK[index].store(0, Ordering::Release);
            targets[count] = index;
            count += 1;
        }
    }
    if count == 0 {
        crate::interrupts::irq_restore(flags);
        TLB_BUSY.store(false, Ordering::Release);
        return (0, 0);
    }
    fence(Ordering::SeqCst);
    let mut sent = 0usize;
    for slot in 0..count {
        if send_ipi(targets[slot], crate::interrupts::TLB_VECTOR) {
            sent += 1;
        }
    }
    crate::paging::flush_local_tlb();
    let deadline = unsafe { core::arch::x86_64::_rdtsc() }
        + cpu::info().tsc_hz.max(1) / 10; // 100 ms
    let mut acked = 0usize;
    for slot in 0..count {
        loop {
            if TLB_ACK[targets[slot]].load(Ordering::Acquire) == seq {
                acked += 1;
                break;
            }
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                break;
            }
            core::hint::spin_loop();
        }
    }
    crate::interrupts::irq_restore(flags);
    TLB_BUSY.store(false, Ordering::Release);
    (sent, acked)
}

/// Exercise real fixed-delivery IPIs on every online AP: reschedule, wake and
/// a TLB shootdown. Counters are advanced by the interrupt handlers, not by the
/// sender, so a missing vector or IDT gate fails the test.
pub fn ipi_test() -> IpiReport {
    let mut targets = [0usize; MAX_CPUS];
    let mut count = 0usize;
    for index in 0..MAX_CPUS {
        if PER_CPU[index].state.load(Ordering::Acquire) == STATE_ONLINE {
            targets[count] = index;
            count += 1;
        }
    }
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    for slot in 0..count {
        RESCHED_PENDING[targets[slot]].store(false, Ordering::Release);
        RESCHED_COUNT[targets[slot]].store(0, Ordering::Release);
        WAKE_COUNT[targets[slot]].store(0, Ordering::Release);
    }
    fence(Ordering::SeqCst);

    for slot in 0..count {
        let _ = request_reschedule(targets[slot]);
    }
    let deadline = start + cpu::info().tsc_hz.max(1) / 10;
    let mut resched = 0usize;
    for slot in 0..count {
        while RESCHED_COUNT[targets[slot]].load(Ordering::Acquire) == 0 {
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                break;
            }
            core::hint::spin_loop();
        }
        if RESCHED_COUNT[targets[slot]].load(Ordering::Acquire) != 0 {
            resched += 1;
        }
    }

    for slot in 0..count {
        let _ = wake(targets[slot]);
    }
    let deadline = unsafe { core::arch::x86_64::_rdtsc() } + cpu::info().tsc_hz.max(1) / 10;
    let mut woke = 0usize;
    for slot in 0..count {
        while WAKE_COUNT[targets[slot]].load(Ordering::Acquire) == 0 {
            if unsafe { core::arch::x86_64::_rdtsc() } > deadline {
                break;
            }
            core::hint::spin_loop();
        }
        if WAKE_COUNT[targets[slot]].load(Ordering::Acquire) != 0 {
            woke += 1;
        }
    }

    let (tlb_sent, tlb_acked) = tlb_shootdown();
    let elapsed = unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start);
    IpiReport {
        aps: count,
        resched,
        wake: woke,
        tlb_sent,
        tlb_acked,
        elapsed_us: elapsed.saturating_mul(1_000_000) / cpu::info().tsc_hz.max(1),
    }
}

pub fn failed_aps() -> usize {
    FAILED_APS.load(Ordering::Relaxed)
}

pub fn state_name(state: u8) -> &'static str {
    match state {
        STATE_DISCOVERED => "discovered",
        STATE_STARTING => "starting",
        STATE_ONLINE => "online",
        STATE_FAILED => "failed",
        STATE_BSP => "bsp",
        _ => "absent",
    }
}

pub struct CpuRow {
    pub index: usize,
    pub apic_id: u32,
    pub state: u8,
    pub work: u64,
    pub proc_runs: u64,
    pub switches: u64,
}

pub fn rows() -> impl Iterator<Item = CpuRow> + 'static {
    (0..MAX_CPUS).filter_map(|index| {
        let entry = &PER_CPU[index];
        let state = entry.state.load(Ordering::Relaxed);
        if state == STATE_ABSENT {
            return None;
        }
        Some(CpuRow {
            index,
            apic_id: entry.apic_id.load(Ordering::Relaxed),
            state,
            work: entry.work.load(Ordering::Relaxed),
            proc_runs: entry.proc_runs.load(Ordering::Relaxed),
            switches: entry.switches.load(Ordering::Relaxed),
        })
    })
}

/// Observable parallel execution: every online AP must advance its own worker
/// counter while the BSP waits. This is a bring-up test, not a scheduler test.
pub fn parallel_test() -> (bool, usize, u64) {
    let mut indices = [0usize; MAX_CPUS];
    let mut count = 0usize;
    for index in 0..MAX_CPUS {
        if PER_CPU[index].state.load(Ordering::Relaxed) == STATE_ONLINE {
            indices[count] = index;
            count += 1;
        }
    }
    if count == 0 {
        return (false, 0, 0);
    }
    // An online AP is not yet a running worker: wait for its scheduler to be
    // installed and its worker thread to be queued.
    let timeout = cpu::info().tsc_hz.max(1) / 5; // 200 ms
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    for slot in 0..count {
        while !PER_CPU[indices[slot]].sched_ready.load(Ordering::Acquire) {
            if unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) > timeout {
                return (false, count, 0);
            }
            core::hint::spin_loop();
        }
    }
    let mut before = [0u64; MAX_CPUS];
    for slot in 0..count {
        before[slot] = PER_CPU[indices[slot]].work.load(Ordering::Relaxed);
    }
    delay_us(50_000);
    let mut ok = true;
    let mut delta = 0u64;
    for slot in 0..count {
        let after = PER_CPU[indices[slot]].work.load(Ordering::Relaxed);
        let advanced = after.saturating_sub(before[slot]);
        delta = delta.saturating_add(advanced);
        if advanced == 0 {
            ok = false;
        }
    }
    (ok, count, delta)
}

/// Concurrent heap exercise: every online AP allocates, writes, verifies and
/// frees a small block while the BSP observes. The heap and frame allocator
/// serialize on their own locks; any corruption or deadlock fails this test.
pub fn alloc_test() -> (bool, usize, u64, u64) {
    let mut count = 0usize;
    for index in 0..MAX_CPUS {
        if PER_CPU[index].state.load(Ordering::Relaxed) == STATE_ONLINE {
            count += 1;
        }
    }
    if count == 0 {
        return (false, 0, 0, 0);
    }
    ALLOC_TEST.store(false, Ordering::SeqCst);
    ALLOC_OK.store(0, Ordering::SeqCst);
    ALLOC_FAIL.store(0, Ordering::SeqCst);
    fence(Ordering::SeqCst);
    ALLOC_TEST.store(true, Ordering::SeqCst);
    delay_us(100_000);
    ALLOC_TEST.store(false, Ordering::SeqCst);
    fence(Ordering::SeqCst);
    let ok = ALLOC_OK.load(Ordering::SeqCst);
    let fail = ALLOC_FAIL.load(Ordering::SeqCst);
    (ok > 0 && fail == 0, count, ok, fail)
}

/// One step of the AP worker thread: concurrent heap exercise when the test
/// flag is set, otherwise an observable progress counter.
pub fn ap_step(index: usize) {
    if ALLOC_TEST.load(Ordering::Relaxed) {
        let layout = match Layout::from_size_align(64, 8) {
            Ok(layout) => layout,
            Err(_) => return,
        };
        // SAFETY: the layout is valid; the pointer is checked before use and
        // returned to the same allocator exactly once.
        unsafe {
            let pointer = alloc(layout);
            if pointer.is_null() {
                ALLOC_FAIL.fetch_add(1, Ordering::Relaxed);
            } else {
                core::ptr::write_volatile(pointer, 0x5A);
                if core::ptr::read_volatile(pointer) == 0x5A {
                    ALLOC_OK.fetch_add(1, Ordering::Relaxed);
                } else {
                    ALLOC_FAIL.fetch_add(1, Ordering::Relaxed);
                }
                dealloc(pointer, layout);
            }
        }
    } else {
        PER_CPU[index].work.fetch_add(1, Ordering::Relaxed);
    }
}

/// Rust entry point called by the 64-bit trampoline on an AP. The AP owns its
/// stack and GS base; it registers online, then enters the per-CPU scheduler.
#[no_mangle]
pub extern "C" fn angel_ap_entry() -> ! {
    let apic_id = apic::cpuid_apic_id();
    // An AP whose APIC ID is not a started MADT slot must never fall back to
    // slot 0 and overwrite the BSP's per-CPU state. Park it instead.
    let Some(index) = index_of(apic_id) else {
        crate::interrupts::halt();
    };
    if PER_CPU[index].state.load(Ordering::Acquire) != STATE_STARTING {
        crate::interrupts::halt();
    }
    // The AP still runs on the BSP's GDT from the trampoline. Install this
    // CPU's own GDT/TSS/IST before enabling interrupts or scheduling.
    arch::install_cpu(index);
    set_gs_base_for_ap(index);
    crate::paging::enable_smep_smap_this_cpu();
    apic::enable_ap();
    PER_CPU[index].state.store(STATE_ONLINE, Ordering::Release);
    ONLINE_APS.fetch_add(1, Ordering::Relaxed);
    crate::sched::ap_main(index)
}
