//! ANGEL IRQ — Local APIC, I/O APIC and the LAPIC timer.
//!
//! The addresses come from ACPI MADT. Both controllers are accessed through
//! dedicated uncached, non-executable identity mappings created by
//! `paging::map_mmio`; no register is touched before its page is mapped.
//!
//! Bring-up order:
//!
//! 1. map IOAPIC MMIO, read ID/version, mask **every** redirection entry and
//!    read the mask bits back,
//! 2. map LAPIC MMIO, enable it through the spurious-vector register,
//! 3. calibrate the LAPIC timer against the TSC (itself calibrated against the
//!    PIT earlier), program a periodic tick,
//! 4. verify that interrupts actually arrive and that the measured rate is
//!    within ±10 % of the requested rate,
//! 5. only then mask the legacy PIC timer and declare LAPIC the clock source.
//!
//! A separate route test programs ISA IRQ0 (PIT) through its MADT GSI and
//! requires real IOAPIC deliveries before it reports PASS.
//!
//! Every failure leaves the PIT as the active clock source; nothing is
//! reported as working unless the interrupt was observed.

use core::arch::x86_64::{_rdtsc, __cpuid};
use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

use crate::{acpi, cpu, interrupts, paging};

pub const TIMER_VECTOR: u8 = 0x40;
pub const ONESHOT_VECTOR: u8 = 0x51;

const LAPIC_DEFAULT: u64 = 0xFEE0_0000;
const IOAPIC_DEFAULT: u64 = 0xFEC0_0000;
const PAGE: u64 = 4096;

const LAPIC_ID: u32 = 0x20;
const LAPIC_VERSION: u32 = 0x30;
const LAPIC_TPR: u32 = 0x80;
const LAPIC_EOI: u32 = 0xB0;
const LAPIC_SVR: u32 = 0xF0;
const LAPIC_ESR: u32 = 0x280;
const LAPIC_ICR_LOW: u32 = 0x300;
const LAPIC_ICR_HIGH: u32 = 0x310;
const LAPIC_LVT_TIMER: u32 = 0x320;
const LAPIC_TIMER_INIT: u32 = 0x380;
const LAPIC_TIMER_CURRENT: u32 = 0x390;
const LAPIC_TIMER_DIVIDE: u32 = 0x3E0;

const SVR_ENABLE: u32 = 1 << 8;
const SPURIOUS_VECTOR: u32 = 0xFF;
const ICR_DELIVERY_PENDING: u32 = 1 << 12;
const ICR_INIT: u32 = (0b101 << 8) | (1 << 14) | (1 << 15);
const ICR_SIPI: u32 = (0b110 << 8) | (1 << 14);
const ICR_FIXED: u32 = 1 << 14;
const TIMER_PERIODIC: u32 = 1 << 17;
const TIMER_MASKED: u32 = 1 << 16;
const DIVIDE_16: u32 = 0b0011;

const IOAPIC_REGSEL: u32 = 0x00;
const IOAPIC_WINDOW: u32 = 0x10;
const IOAPIC_ID_REG: u32 = 0x00;
const IOAPIC_VER_REG: u32 = 0x01;
const IOAPIC_REDIR_BASE: u32 = 0x10;
const REDIR_MASKED: u32 = 1 << 16;
const REDIR_POLARITY_LOW: u32 = 1 << 13;
const REDIR_LEVEL: u32 = 1 << 15;

const MSR_APIC_BASE: u32 = 0x1B;
const APIC_BASE_ENABLE: u64 = 1 << 11;
const APIC_BASE_X2APIC: u64 = 1 << 10;
const APIC_BASE_MASK: u64 = 0x000F_FFFF_FFFF_F000;

static mut LAPIC_BASE: u64 = 0;
static mut LAPIC_ID_VALUE: u32 = 0;
static mut LAPIC_VERSION_VALUE: u32 = 0;
static mut LAPIC_SVR_VALUE: u32 = 0;
static mut LAPIC_MISMATCH: bool = false;
static mut TICKS_PER_SEC: u64 = 0;

static mut IOAPIC_BASE: u64 = 0;
static mut IOAPIC_ID_VALUE: u32 = 0;
static mut IOAPIC_VERSION_VALUE: u32 = 0;
static mut IOAPIC_ENTRIES: u32 = 0;
static mut IOAPIC_MASKED: u32 = 0;
static mut IOAPIC_FAILED: u32 = 0;
static mut IOAPIC_READY: bool = false;

static TIMER_HZ: AtomicU32 = AtomicU32::new(0);
static MEASURED_HZ: AtomicU64 = AtomicU64::new(0);
static IOAPIC_IRQ_COUNT: AtomicU64 = AtomicU64::new(0);
static ONESHOT_COUNT: AtomicU64 = AtomicU64::new(0);

pub struct Report {
    pub lapic_ok: bool,
    pub error: &'static str,
    pub lapic_base: u64,
    pub lapic_id: u32,
    pub lapic_version: u32,
    pub lapic_mismatch: bool,
    pub timer_hz: u32,
    pub measured_hz: u64,
    pub ioapic_ready: bool,
    pub ioapic_error: &'static str,
    pub ioapic_base: u64,
    pub ioapic_id: u32,
    pub ioapic_version: u32,
    pub ioapic_entries: u32,
    pub ioapic_masked: u32,
    pub ioapic_failed: u32,
}

pub struct IrqReport {
    pub ok: bool,
    pub gsi: u32,
    pub vector: u8,
    pub destination: u8,
    pub delivered: u64,
    pub elapsed_us: u64,
    pub error: &'static str,
}

pub struct OneshotReport {
    pub ok: bool,
    pub vector: u8,
    pub requested_us: u64,
    pub delivered: u64,
    pub elapsed_us: u64,
    pub hpet_us: u64,
    pub error: &'static str,
}

pub struct Info {
    pub lapic_base: u64,
    pub lapic_id: u32,
    pub lapic_version: u32,
    pub lapic_svr: u32,
    pub lapic_ok: bool,
    pub lapic_mismatch: bool,
    pub timer_hz: u32,
    pub measured_hz: u64,
    pub timebase_hz: u64,
    pub ioapic_ready: bool,
    pub ioapic_base: u64,
    pub ioapic_id: u32,
    pub ioapic_version: u32,
    pub ioapic_entries: u32,
    pub ioapic_masked: u32,
    pub ioapic_failed: u32,
    pub mmio_ok: bool,
    pub clock: &'static str,
}

/// Interrupt guard: preserve the caller's IF state across calibration.
struct IrqGuard {
    flags: u64,
}

impl IrqGuard {
    fn new() -> Self {
        let flags: u64;
        // SAFETY: pushfq/pop only move RFLAGS through the stack; the compiler is
        // told the block may touch memory, so the stack stays consistent.
        unsafe {
            core::arch::asm!("pushfq", "pop {}", out(reg) flags);
            core::arch::asm!("cli");
        }
        IrqGuard { flags }
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        if self.flags & (1 << 9) != 0 {
            // SAFETY: restores the interrupt-enable state captured by new().
            unsafe { core::arch::asm!("sti") }
        }
    }
}

fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: rdmsr is ring-0 only and the kernel runs in ring 0; `msr` is a
    // fixed architectural index.
    unsafe {
        core::arch::asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack));
    }
    ((high as u64) << 32) | low as u64
}

fn write_msr(msr: u32, value: u64) {
    // SAFETY: wrmsr is ring-0 only; the caller passes a preserved value with
    // only documented bits changed.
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

unsafe fn read32(base: u64, register: u32) -> u32 {
    unsafe { core::ptr::read_volatile((base + register as u64) as *const u32) }
}

unsafe fn write32(base: u64, register: u32, value: u32) {
    unsafe { core::ptr::write_volatile((base + register as u64) as *mut u32, value) }
}

fn lapic_read(register: u32) -> u32 {
    // SAFETY: only called after the LAPIC page was mapped and enabled.
    unsafe { read32(LAPIC_BASE, register) }
}

fn lapic_write(register: u32, value: u32) {
    // SAFETY: only called after the LAPIC page was mapped.
    unsafe { write32(LAPIC_BASE, register, value) }
}

fn ioapic_read(register: u32) -> u32 {
    // SAFETY: only called after the IOAPIC page was mapped.
    unsafe {
        fence(Ordering::SeqCst);
        write32(IOAPIC_BASE, IOAPIC_REGSEL, register);
        fence(Ordering::SeqCst);
        read32(IOAPIC_BASE, IOAPIC_WINDOW)
    }
}

fn ioapic_write(register: u32, value: u32) {
    // SAFETY: only called after the IOAPIC page was mapped.
    unsafe {
        fence(Ordering::SeqCst);
        write32(IOAPIC_BASE, IOAPIC_REGSEL, register);
        fence(Ordering::SeqCst);
        write32(IOAPIC_BASE, IOAPIC_WINDOW, value);
    }
}

/// Program a redirection entry. Delivery is fixed (000), physical destination
/// and the caller supplies the MADT polarity/trigger bits. Every entry stays
/// masked until a caller deliberately unmasks one.
pub fn set_redirection_flags(
    gsi: u32,
    vector: u8,
    destination: u8,
    masked: bool,
    polarity_low: bool,
    level: bool,
) -> bool {
    let entries = unsafe { IOAPIC_ENTRIES };
    if !unsafe { IOAPIC_READY } || gsi >= entries {
        return false;
    }
    let register = IOAPIC_REDIR_BASE + gsi * 2;
    let mut low = ioapic_read(register) & !0xFFFF;
    low |= vector as u32;
    low &= !(REDIR_MASKED | REDIR_POLARITY_LOW | REDIR_LEVEL);
    if polarity_low {
        low |= REDIR_POLARITY_LOW;
    }
    if level {
        low |= REDIR_LEVEL;
    }
    if masked {
        low |= REDIR_MASKED;
    }
    ioapic_write(register, low);
    let high = (destination as u32) << 24;
    ioapic_write(register + 1, high);
    let readback = ioapic_read(register);
    let readback_high = ioapic_read(register + 1);
    readback & 0xFF == vector as u32
        && (readback & REDIR_MASKED != 0) == masked
        && (readback & REDIR_POLARITY_LOW != 0) == polarity_low
        && (readback & REDIR_LEVEL != 0) == level
        && readback_high & 0xFF00_0000 == high
}

pub fn set_redirection(gsi: u32, vector: u8, destination: u8, masked: bool) -> bool {
    set_redirection_flags(gsi, vector, destination, masked, false, false)
}

/// IRQ0/PIT through the IOAPIC. MADT supplies the ISA->GSI mapping and the
/// polarity/trigger bits; the PIC timer must already be masked. The route is
/// removed again before returning, so this is a bounded observation, not a
/// second permanent clock source.
pub fn ioapic_irq_test() -> IrqReport {
    let mut report = IrqReport {
        ok: false,
        gsi: 0,
        vector: interrupts::IOAPIC_VECTOR,
        destination: 0,
        delivered: 0,
        elapsed_us: 0,
        error: "not attempted",
    };
    if interrupts::clock_source() != interrupts::ClockSource::Lapic {
        report.error = "LAPIC timer is not the active clock source";
        return report;
    }
    let Some((gsi, flags)) = acpi::isa_irq_gsi(0) else {
        report.error = "no ISA IRQ0 mapping";
        return report;
    };
    report.gsi = gsi;
    let destination = cpuid_apic_id() as u8;
    report.destination = destination;
    let polarity_low = flags & 0b11 == 0b11;
    let level = (flags >> 2) & 0b11 == 0b11;

    let saved = interrupts::irq_save();
    interrupts::enable();
    IOAPIC_IRQ_COUNT.store(0, Ordering::Release);
    let programmed = set_redirection_flags(
        gsi,
        report.vector,
        destination,
        false,
        polarity_low,
        level,
    );
    if !programmed {
        report.error = "IOAPIC redirection readback failed";
        let _ = set_redirection_flags(gsi, report.vector, destination, true, polarity_low, level);
        interrupts::irq_restore(saved);
        return report;
    }

    let tsc_hz = cpu::info().tsc_hz.max(1);
    let start = unsafe { _rdtsc() };
    let timeout = tsc_hz / 5; // 200 ms
    while IOAPIC_IRQ_COUNT.load(Ordering::Acquire) < 8
        && unsafe { _rdtsc() }.saturating_sub(start) < timeout
    {
        core::hint::spin_loop();
    }
    let elapsed = unsafe { _rdtsc() }.saturating_sub(start);
    report.delivered = IOAPIC_IRQ_COUNT.load(Ordering::Acquire);
    report.elapsed_us = elapsed.saturating_mul(1_000_000) / tsc_hz;
    let _ = set_redirection_flags(gsi, report.vector, destination, true, polarity_low, level);
    interrupts::irq_restore(saved);
    if report.delivered >= 8 && elapsed != 0 {
        report.ok = true;
        report.error = "ok";
    } else {
        report.error = "no IOAPIC interrupts observed";
    }
    report
}

#[no_mangle]
pub extern "C" fn angel_ioapic_irq() {
    IOAPIC_IRQ_COUNT.fetch_add(1, Ordering::Relaxed);
    eoi();
}

/// Program a single LAPIC one-shot at ~10 ms, wait for its vector, then put
/// the periodic scheduler timer back. The kernel still needs periodic ticks;
/// this only proves the clockevent primitive, it is not a tickless claim.
pub fn oneshot_test() -> OneshotReport {
    let mut report = OneshotReport {
        ok: false,
        vector: ONESHOT_VECTOR,
        requested_us: 10_000,
        delivered: 0,
        elapsed_us: 0,
        hpet_us: 0,
        error: "not attempted",
    };
    if interrupts::clock_source() != interrupts::ClockSource::Lapic {
        report.error = "LAPIC timer is not the active clock source";
        return report;
    }
    let ticks_per_sec = unsafe { TICKS_PER_SEC };
    if ticks_per_sec == 0 {
        report.error = "LAPIC timer is not calibrated";
        return report;
    }
    let tsc_hz = cpu::info().tsc_hz.max(1);
    let requested_ticks = (ticks_per_sec / 100).max(1) as u32; // 10 ms

    let saved = interrupts::irq_save();
    // Stop the periodic scheduler tick before changing the LVT mode.
    lapic_write(LAPIC_TIMER_INIT, 0);
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | TIMER_MASKED);
    ONESHOT_COUNT.store(0, Ordering::Release);
    let hpet_start = acpi::hpet_counter();
    let start = unsafe { _rdtsc() };
    lapic_write(LAPIC_TIMER_DIVIDE, DIVIDE_16);
    lapic_write(LAPIC_LVT_TIMER, ONESHOT_VECTOR as u32); // one-shot, unmasked
    let programmed = lapic_read(LAPIC_LVT_TIMER) & 0xFF == ONESHOT_VECTOR as u32;
    if !programmed {
        report.error = "LAPIC one-shot LVT readback failed";
        let _ = set_timer_hz(interrupts::tick_hz().max(1));
        interrupts::irq_restore(saved);
        return report;
    }
    lapic_write(LAPIC_TIMER_INIT, requested_ticks);
    interrupts::enable();

    let timeout = tsc_hz / 10; // 100 ms bound
    while ONESHOT_COUNT.load(Ordering::Acquire) == 0
        && unsafe { _rdtsc() }.saturating_sub(start) < timeout
    {
        core::hint::spin_loop();
    }
    let elapsed = unsafe { _rdtsc() }.saturating_sub(start);
    report.delivered = ONESHOT_COUNT.load(Ordering::Acquire);
    report.elapsed_us = elapsed.saturating_mul(1_000_000) / tsc_hz;
    if let Some(hpet_end) = acpi::hpet_counter() {
        if let Some(hpet_begin) = hpet_start {
            report.hpet_us = acpi::hpet_delta_us(hpet_end.wrapping_sub(hpet_begin));
        }
    }

    // Mask the one-shot and restore the periodic scheduler clock.
    lapic_write(LAPIC_TIMER_INIT, 0);
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | TIMER_MASKED);
    let restored = set_timer_hz(interrupts::tick_hz().max(1));
    interrupts::irq_restore(saved);
    if report.delivered != 0 && elapsed != 0 && restored {
        report.ok = true;
        report.error = "ok";
    } else if !restored {
        report.error = "periodic timer restore failed";
    } else {
        report.error = "one-shot interrupt not observed";
    }
    report
}

#[no_mangle]
pub extern "C" fn angel_oneshot_irq() {
    ONESHOT_COUNT.fetch_add(1, Ordering::Relaxed);
    eoi();
}

fn init_ioapic(report: &mut Report) {
    let acpi = acpi::info();
    let base = if acpi.ioapic_addr != 0 {
        acpi.ioapic_addr
    } else {
        IOAPIC_DEFAULT
    };
    if base % PAGE != 0 {
        report.ioapic_error = "IOAPIC address is not page aligned";
        return;
    }
    if !paging::map_mmio(base, PAGE as usize) {
        report.ioapic_error = "IOAPIC MMIO mapping failed";
        return;
    }
    unsafe { IOAPIC_BASE = base };

    let version = ioapic_read(IOAPIC_VER_REG);
    let id = ioapic_read(IOAPIC_ID_REG) >> 24;
    let entries = ((version >> 16) & 0xFF) + 1;
    if entries == 0 || entries > 240 {
        report.ioapic_error = "IOAPIC reports an implausible redirection count";
        return;
    }

    // Mask everything: no legacy IRQ reaches the CPU through the IOAPIC until a
    // routing entry is deliberately programmed. The PIC stays the fallback.
    let mut masked = 0u32;
    let mut failed = 0u32;
    for index in 0..entries {
        let register = IOAPIC_REDIR_BASE + index * 2;
        ioapic_write(register, ioapic_read(register) | REDIR_MASKED);
        if ioapic_read(register) & REDIR_MASKED != 0 {
            masked += 1;
        } else {
            failed += 1;
        }
    }

    unsafe {
        IOAPIC_ID_VALUE = id;
        IOAPIC_VERSION_VALUE = version;
        IOAPIC_ENTRIES = entries;
        IOAPIC_MASKED = masked;
        IOAPIC_FAILED = failed;
        IOAPIC_READY = failed == 0;
    }
    report.ioapic_ready = failed == 0;
    report.ioapic_base = base;
    report.ioapic_id = id;
    report.ioapic_version = version;
    report.ioapic_entries = entries;
    report.ioapic_masked = masked;
    report.ioapic_failed = failed;
    if failed != 0 {
        report.ioapic_error = "IOAPIC mask readback failed";
    }
}

fn read_lapic_base(report: &mut Report) -> Option<u64> {
    let acpi = acpi::info();
    let msr = read_msr(MSR_APIC_BASE);
    if msr & APIC_BASE_X2APIC != 0 {
        report.error = "x2APIC mode is enabled; xAPIC register path not used";
        return None;
    }
    let msr_base = msr & APIC_BASE_MASK;
    let mut base = if acpi.lapic_addr != 0 {
        acpi.lapic_addr
    } else if msr_base != 0 {
        msr_base
    } else {
        LAPIC_DEFAULT
    };
    // IA32_APIC_BASE is where the hardware actually answers. If MADT disagrees,
    // trust the MSR and report the mismatch instead of writing to a stale page.
    if msr_base != 0 && base != msr_base {
        unsafe { LAPIC_MISMATCH = true };
        report.lapic_mismatch = true;
        base = msr_base;
    }
    if base % PAGE != 0 {
        report.error = "LAPIC address is not page aligned";
        return None;
    }
    if !paging::map_mmio(base, PAGE as usize) {
        report.error = "LAPIC MMIO mapping failed";
        return None;
    }
    // If firmware left the base field at zero but MADT supplies an address,
    // program that base together with the enable bit. Otherwise preserve the
    // existing base (it is the address the hardware actually answers on).
    let mut msr_value = msr;
    if msr_base == 0 {
        msr_value = (msr & !APIC_BASE_MASK) | base;
    }
    msr_value |= APIC_BASE_ENABLE;
    if msr_value != msr {
        write_msr(MSR_APIC_BASE, msr_value);
    }
    unsafe { LAPIC_BASE = base };
    report.lapic_base = base;
    Some(base)
}

fn enable_lapic(report: &mut Report) -> bool {
    let id = lapic_read(LAPIC_ID) >> 24;
    let version = lapic_read(LAPIC_VERSION);
    let svr = lapic_read(LAPIC_SVR) | SVR_ENABLE | SPURIOUS_VECTOR;
    lapic_write(LAPIC_SVR, svr);
    lapic_write(LAPIC_TPR, 0);
    lapic_write(LAPIC_ESR, 0);

    let readback = lapic_read(LAPIC_SVR);
    unsafe {
        LAPIC_ID_VALUE = id;
        LAPIC_VERSION_VALUE = version;
        LAPIC_SVR_VALUE = readback;
    }
    report.lapic_id = id;
    report.lapic_version = version;
    if readback & SVR_ENABLE == 0 {
        report.error = "LAPIC software-enable bit did not stick";
        return false;
    }
    true
}

/// Calibrate the LAPIC timer against the TSC and return timer ticks per second
/// at the programmed divide value (16).
fn calibrate() -> Option<u64> {
    let tsc_hz = cpu::info().tsc_hz;
    if tsc_hz < 1_000_000 {
        return None;
    }

    let guard = IrqGuard::new();
    lapic_write(LAPIC_TIMER_INIT, 0);
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | TIMER_MASKED);
    lapic_write(LAPIC_TIMER_DIVIDE, DIVIDE_16);
    lapic_write(LAPIC_TIMER_INIT, u32::MAX);

    let start = unsafe { _rdtsc() };
    let budget = tsc_hz / 100; // 10 ms
    while unsafe { _rdtsc() }.saturating_sub(start) < budget {
        core::hint::spin_loop();
    }
    let elapsed_tsc = unsafe { _rdtsc() }.saturating_sub(start);
    let remaining = lapic_read(LAPIC_TIMER_CURRENT);
    lapic_write(LAPIC_TIMER_INIT, 0);
    drop(guard);

    if elapsed_tsc == 0 {
        return None;
    }
    let elapsed = u32::MAX as u64 - remaining as u64;
    if elapsed < 1000 {
        return None;
    }
    Some(elapsed.saturating_mul(tsc_hz) / elapsed_tsc)
}

fn measure_delivery(ticks_per_sec: u64, hz: u32) -> Option<u64> {
    let tsc_hz = cpu::info().tsc_hz.max(1);
    let initial = (ticks_per_sec / hz as u64).clamp(1, u32::MAX as u64) as u32;
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | TIMER_PERIODIC);
    lapic_write(LAPIC_TIMER_INIT, initial);

    // The PIC timer is masked before this point, so every tick in the window
    // comes from the LAPIC.
    interrupts::mask_pic_timer();

    let first_tick = interrupts::ticks();
    let start = unsafe { _rdtsc() };
    let timeout = tsc_hz; // one second
    while interrupts::ticks() == first_tick && unsafe { _rdtsc() }.saturating_sub(start) < timeout {
        core::hint::spin_loop();
    }
    if interrupts::ticks() == first_tick {
        return None;
    }

    let base_tick = interrupts::ticks();
    let base_tsc = unsafe { _rdtsc() };
    let wanted = 20u64;
    while interrupts::ticks().saturating_sub(base_tick) < wanted
        && unsafe { _rdtsc() }.saturating_sub(base_tsc) < timeout
    {
        core::hint::spin_loop();
    }
    let ticks = interrupts::ticks().saturating_sub(base_tick);
    let elapsed = unsafe { _rdtsc() }.saturating_sub(base_tsc);
    if ticks < wanted || elapsed == 0 {
        return None;
    }
    Some(ticks.saturating_mul(tsc_hz) / elapsed)
}

/// Discover and program LAPIC and IOAPIC, then switch the clock source if the
/// LAPIC timer demonstrably delivers interrupts at the requested rate.
pub fn init(default_hz: u32) -> Report {
    let mut report = Report {
        lapic_ok: false,
        error: "not attempted",
        lapic_base: 0,
        lapic_id: 0,
        lapic_version: 0,
        lapic_mismatch: false,
        timer_hz: 0,
        measured_hz: 0,
        ioapic_ready: false,
        ioapic_error: "not attempted",
        ioapic_base: 0,
        ioapic_id: 0,
        ioapic_version: 0,
        ioapic_entries: 0,
        ioapic_masked: 0,
        ioapic_failed: 0,
    };
    init_ioapic(&mut report);

    let Some(_base) = read_lapic_base(&mut report) else {
        return report;
    };
    if !enable_lapic(&mut report) {
        return report;
    }
    // QEMU/TCG occasionally produces one noisy calibration window, especially
    // with four vCPUs. Retry before falling back; a fallback is still a real,
    // scheduler-capable PIT mode, but it should not win because of one sample.
    let tolerance = (default_hz as u64 / 10).max(1);
    for _attempt in 0..3 {
        let Some(ticks_per_sec) = calibrate() else {
            stop_timer();
            continue;
        };
        unsafe { TICKS_PER_SEC = ticks_per_sec };
        let Some(measured) = measure_delivery(ticks_per_sec, default_hz) else {
            stop_timer();
            report.error = "LAPIC timer delivered no interrupts";
            continue;
        };
        report.measured_hz = measured;
        if measured + tolerance < default_hz as u64 || measured > default_hz as u64 + tolerance {
            stop_timer();
            report.error = "LAPIC timer rate outside +/-10%";
            continue;
        }
        MEASURED_HZ.store(measured, Ordering::Relaxed);
        TIMER_HZ.store(default_hz, Ordering::Relaxed);
        interrupts::activate_lapic(default_hz);
        report.lapic_ok = true;
        report.error = "ok";
        report.timer_hz = default_hz;
        return report;
    }

    stop_timer();
    interrupts::fallback_to_pit(default_hz);
    report
}

/// Reprogram the periodic rate; used when the active profile changes.
pub fn set_timer_hz(hz: u32) -> bool {
    let base = unsafe { LAPIC_BASE };
    let ticks_per_sec = unsafe { TICKS_PER_SEC };
    if base == 0 || ticks_per_sec == 0 || hz == 0 {
        return false;
    }
    let initial = (ticks_per_sec / hz as u64).clamp(1, u32::MAX as u64) as u32;
    lapic_write(LAPIC_TIMER_DIVIDE, DIVIDE_16);
    lapic_write(LAPIC_LVT_TIMER, TIMER_VECTOR as u32 | TIMER_PERIODIC);
    lapic_write(LAPIC_TIMER_INIT, initial);
    let lvt = lapic_read(LAPIC_LVT_TIMER);
    let ok = lvt & 0xFF == TIMER_VECTOR as u32
        && lvt & TIMER_PERIODIC != 0
        && lvt & TIMER_MASKED == 0;
    if ok {
        TIMER_HZ.store(hz, Ordering::Relaxed);
    }
    ok
}

/// Enable this CPU's local APIC (used by APs after the trampoline entered long
/// mode) and return whether the software-enable bit stuck.
pub fn enable_ap() -> bool {
    if unsafe { LAPIC_BASE } == 0 {
        return false;
    }
    let svr = lapic_read(LAPIC_SVR) | SVR_ENABLE | SPURIOUS_VECTOR;
    lapic_write(LAPIC_SVR, svr);
    lapic_write(LAPIC_TPR, 0);
    lapic_read(LAPIC_SVR) & SVR_ENABLE != 0
}

fn wait_icr_idle() -> bool {
    let tsc_hz = cpu::info().tsc_hz.max(1);
    let start = unsafe { _rdtsc() };
    while lapic_read(LAPIC_ICR_LOW) & ICR_DELIVERY_PENDING != 0 {
        if unsafe { _rdtsc() }.saturating_sub(start) > tsc_hz / 100 {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

fn send_ipi(destination: u32, command: u32) -> bool {
    if unsafe { LAPIC_BASE } == 0 || !wait_icr_idle() {
        return false;
    }
    lapic_write(LAPIC_ICR_HIGH, destination << 24);
    lapic_write(LAPIC_ICR_LOW, command);
    wait_icr_idle()
}

/// INIT IPI to one physical APIC destination.
pub fn send_init(destination: u32) -> bool {
    send_ipi(destination, ICR_INIT)
}

/// SIPI to one physical APIC destination; `vector` is the real-mode start page.
pub fn send_sipi(destination: u32, vector: u8) -> bool {
    send_ipi(destination, ICR_SIPI | vector as u32)
}

/// Fixed-delivery IPI to one physical APIC destination. The vector must have a
/// present IDT gate on the target CPU.
pub fn send_fixed(destination: u32, vector: u8) -> bool {
    send_ipi(destination, ICR_FIXED | vector as u32)
}

pub fn stop_timer() {
    if unsafe { LAPIC_BASE } == 0 {
        return;
    }
    // SAFETY: the LAPIC page was mapped before the timer was programmed.
    unsafe {
        write32(LAPIC_BASE, LAPIC_TIMER_INIT, 0);
        write32(
            LAPIC_BASE,
            LAPIC_LVT_TIMER,
            TIMER_VECTOR as u32 | TIMER_MASKED,
        );
    }
}

/// Measure ticks over a short window while the shell is running. Returns
/// (delivered, measured Hz). Only meaningful when the LAPIC is the clock source.
pub fn delivery_test() -> (bool, u64) {
    if interrupts::clock_source() != interrupts::ClockSource::Lapic {
        return (false, 0);
    }
    let tsc_hz = cpu::info().tsc_hz.max(1);
    let start_tick = interrupts::ticks();
    let start = unsafe { _rdtsc() };
    let timeout = tsc_hz;
    while interrupts::ticks().saturating_sub(start_tick) < 5
        && unsafe { _rdtsc() }.saturating_sub(start) < timeout
    {
        core::hint::spin_loop();
    }
    let ticks = interrupts::ticks().saturating_sub(start_tick);
    let elapsed = unsafe { _rdtsc() }.saturating_sub(start);
    if ticks < 5 || elapsed == 0 {
        return (false, 0);
    }
    (true, ticks.saturating_mul(tsc_hz) / elapsed)
}

pub fn timer_hz() -> u32 {
    TIMER_HZ.load(Ordering::Relaxed)
}

pub fn info() -> Info {
    let lapic_base = unsafe { LAPIC_BASE };
    let ioapic_base = unsafe { IOAPIC_BASE };
    let mmio_ok = paging::permissions(lapic_base)
        .map(|entry| entry.writable && !entry.executable && entry.uncached)
        .unwrap_or(false)
        && paging::permissions(ioapic_base)
            .map(|entry| entry.writable && !entry.executable && entry.uncached)
            .unwrap_or(false);
    Info {
        lapic_base,
        lapic_id: unsafe { LAPIC_ID_VALUE },
        lapic_version: unsafe { LAPIC_VERSION_VALUE },
        lapic_svr: unsafe { LAPIC_SVR_VALUE },
        lapic_ok: lapic_base != 0
            && unsafe { LAPIC_SVR_VALUE } & SVR_ENABLE != 0,
        lapic_mismatch: unsafe { LAPIC_MISMATCH },
        timer_hz: TIMER_HZ.load(Ordering::Relaxed),
        measured_hz: MEASURED_HZ.load(Ordering::Relaxed),
        timebase_hz: unsafe { TICKS_PER_SEC },
        ioapic_ready: unsafe { IOAPIC_READY },
        ioapic_base,
        ioapic_id: unsafe { IOAPIC_ID_VALUE },
        ioapic_version: unsafe { IOAPIC_VERSION_VALUE },
        ioapic_entries: unsafe { IOAPIC_ENTRIES },
        ioapic_masked: unsafe { IOAPIC_MASKED },
        ioapic_failed: unsafe { IOAPIC_FAILED },
        mmio_ok,
        clock: interrupts::clock_source_name(),
    }
}

/// EOI the current CPU's LAPIC timer. Called by the scheduler gate before any
/// context switch, so the next tick can be delivered.
pub fn eoi() {
    let base = unsafe { LAPIC_BASE };
    if base != 0 {
        // SAFETY: the LAPIC page is mapped for the lifetime of the kernel.
        unsafe { write32(base, LAPIC_EOI, 0) };
    }
}

/// Legacy accounting entry retained for diagnostics; the scheduler gate now
/// performs EOI and tick accounting itself.
#[allow(dead_code)]
#[no_mangle]
pub extern "C" fn angel_lapic_timer_tick() {
    interrupts::TICKS.fetch_add(1, Ordering::Relaxed);
    eoi();
}

/// Diagnostic: APIC ID from CPUID, used to cross-check the LAPIC ID register.
pub fn cpuid_apic_id() -> u32 {
    (__cpuid(1).ebx >> 24) & 0xFF
}
