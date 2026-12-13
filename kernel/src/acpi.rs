//! ANGEL HW — ACPI table discovery (M1).
//!
//! Firmware hands over one pointer (the RSDP) before `ExitBootServices`. From
//! there ANGEL walks its own XSDT/RSDT and reads MADT (CPU topology, IOAPIC) and
//! MCFG (PCIe ECAM). Every table is checksum-validated before a single field is
//! trusted; a corrupt table is skipped and counted, never parsed.
//!
//! Discovery is separate from use: MADT also carries ISA interrupt-source
//! overrides, which `apic` maps to GSI lines before programming a redirection.
//!
//! The RSDP itself is looked for in three places: the pointer the loader passed,
//! the EBDA and the firmware area below 1 MiB. The FADT additionally supplies
//! the PM1 blocks, the SCI interrupt and the ACPI 2.0 reset register.

use core::arch::x86_64::__cpuid;

use crate::paging;

const RSDP_SIGNATURE: &[u8; 8] = b"RSD PTR ";
const SIG_MADT: u32 = u32::from_le_bytes(*b"APIC");
const SIG_MCFG: u32 = u32::from_le_bytes(*b"MCFG");
const SIG_FADT: u32 = u32::from_le_bytes(*b"FACP");
const SIG_HPET: u32 = u32::from_le_bytes(*b"HPET");

/// Upper bound for the CPU list. Firmware with more enabled CPUs is reported as
/// overflow instead of silently truncating.
pub const MAX_CPUS: usize = 64;
const SDT_HEADER_BYTES: usize = 36;
const MAX_TABLE_BYTES: usize = 1024 * 1024;
const MAX_TABLES: usize = 8;
/// ACPI 6.x, 5.2.5.1: the RSDP is 16-byte aligned inside the first KiB of the
/// EBDA or inside the 0xE0000-0xFFFFF firmware area. Both ranges are inside the
/// kernel identity map, so scanning needs no temporary mapping.
const EBDA_POINTER: u64 = 0x40E;
const EBDA_MIN: u64 = 0x8_0000;
const EBDA_MAX: u64 = 0xA_0000;
const EBDA_SCAN_BYTES: u64 = 1024;
const BIOS_SCAN_START: u64 = 0xE_0000;
const BIOS_SCAN_END: u64 = 0x10_0000;

#[repr(C)]
#[derive(Clone, Copy)]
struct SdtHeader {
    signature: u32,
    length: u32,
    revision: u8,
    checksum: u8,
    oem_id: [u8; 6],
    oem_table_id: u64,
    oem_revision: u32,
    creator_id: u32,
    creator_revision: u32,
}

pub struct Info {
    pub valid: bool,
    pub rsdp: u64,
    pub xsdt: bool,
    pub tables: usize,
    pub cpus: u32,
    pub ioapics: u32,
    pub ioapic_addr: u64,
    pub isa_overrides: u32,
    pub lapic_addr: u64,
    pub ecam_base: u64,
    pub ecam_segment: u16,
    pub ecam_start_bus: u8,
    pub ecam_end_bus: u8,
    pub bsp_apic_id: u32,
    pub fadt: bool,
    pub pm_timer_port: u32,
    pub pm_timer_len: u8,
    pub pm_timer_64bit: bool,
    pub sci_irq: u16,
    pub pm1a_event_port: u32,
    pub pm1a_control_port: u32,
    pub pm1b_control_port: u32,
    pub pm1_control_len: u8,
    pub reset_register: u64,
    pub reset_space: u8,
    pub reset_width: u8,
    pub reset_value: u8,
    pub hpet: bool,
    pub hpet_base: u64,
    pub hpet_period_fs: u32,
    pub hpet_frequency_hz: u64,
    pub hpet_timers: u8,
    pub hpet_revision: u8,
    pub hpet_probed: bool,
    pub revision: u8,
    pub entries: usize,
    pub rejected: usize,
    pub madt_seen: usize,
    pub madt_parsed: usize,
    pub madt_first: (u8, u8, u32),
    pub madt_end: usize,
}

static mut RSDP: u64 = 0;
static mut ERROR: &'static str = "not initialised";
static mut VALID: bool = false;
static mut XSDT: bool = false;
static mut CPUS: u32 = 0;
static mut CPU_IDS: [u32; MAX_CPUS] = [0; MAX_CPUS];
static mut CPU_ID_COUNT: usize = 0;
static mut CPU_ID_OVERFLOW: bool = false;
static mut IOAPICS: u32 = 0;
static mut IOAPIC_ADDR: u64 = 0;
static mut ISA_GSI: [u32; 16] = [0; 16];
static mut ISA_FLAGS: [u16; 16] = [0; 16];
static mut ISA_OVERRIDE_MASK: u16 = 0;
static mut ISA_OVERRIDES: u32 = 0;
static mut LAPIC_ADDR: u64 = 0;
static mut ECAM_BASE: u64 = 0;
static mut ECAM_SEGMENT: u16 = 0;
static mut ECAM_START_BUS: u8 = 0;
static mut ECAM_END_BUS: u8 = 0;
static mut FADT_PRESENT: bool = false;
static mut PM_TIMER_PORT: u32 = 0;
static mut PM_TIMER_LEN: u8 = 0;
static mut PM_TIMER_64BIT: bool = false;
static mut SCI_IRQ: u16 = 0;
static mut PM1A_EVENT_PORT: u32 = 0;
static mut PM1A_CONTROL_PORT: u32 = 0;
static mut PM1B_CONTROL_PORT: u32 = 0;
static mut PM1_CONTROL_LEN: u8 = 0;
static mut RESET_REG_ADDRESS: u64 = 0;
static mut RESET_REG_SPACE: u8 = 0;
static mut RESET_REG_WIDTH: u8 = 0;
static mut RESET_REG_OFFSET: u8 = 0;
static mut RESET_VALUE: u8 = 0;
static mut RSDP_SOURCE: &'static str = "not searched";
static mut HPET_PRESENT: bool = false;
static mut HPET_BASE: u64 = 0;
static mut HPET_PERIOD_FS: u32 = 0;
static mut HPET_FREQUENCY_HZ: u64 = 0;
static mut HPET_TIMERS: u8 = 0;
static mut HPET_REVISION: u8 = 0;
static mut HPET_PROBED: bool = false;
static mut TABLE_COUNT: usize = 0;
static mut REVISION: u8 = 0;
static mut ENTRIES: usize = 0;
static mut REJECTED: usize = 0;
static mut MADT_SEEN: usize = 0;
static mut MADT_PARSED: usize = 0;
static mut MADT_FIRST: (u8, u8, u32) = (0, 0, 0);
static mut MADT_END: usize = 0;
static mut TABLE_SIGS: [u32; MAX_TABLES] = [0; MAX_TABLES];
static mut TABLE_ADDRS: [u64; MAX_TABLES] = [0; MAX_TABLES];

pub fn capture(rsdp: Option<u64>) {
    unsafe {
        RSDP = rsdp.unwrap_or(0);
        RSDP_SOURCE = if RSDP == 0 { "no boot handoff pointer" } else { "boot handoff" };
    }
}

/// Where the RSDP came from: `boot handoff`, `EBDA scan`, `BIOS-area scan` or
/// `not found`.
pub fn rsdp_source() -> &'static str {
    unsafe { RSDP_SOURCE }
}

/// 16-byte alignment, signature and the 20-byte checksum, in that order.
unsafe fn valid_rsdp(addr: u64) -> bool {
    if addr == 0 || addr & 0xF != 0 {
        return false;
    }
    for index in 0..RSDP_SIGNATURE.len() {
        if unsafe { read_u8(addr + index as u64) } != RSDP_SIGNATURE[index] {
            return false;
        }
    }
    unsafe { checksum_ok(addr, 20) }
}

/// Scan a range in 16-byte steps for a checksum-valid RSDP.
unsafe fn scan_range(start: u64, end: u64) -> Option<u64> {
    let mut addr = start & !0xF;
    while addr + 20 <= end {
        if unsafe { valid_rsdp(addr) } {
            return Some(addr);
        }
        addr += 16;
    }
    None
}

/// Locate the RSDP and remember where it came from.
///
/// Order: the pointer the loader passed, the EBDA, then the firmware area. A
/// candidate that fails signature or checksum is skipped, never trusted. The
/// whole search stays below 1 MiB and therefore needs no mapping.
pub fn discover(handoff: Option<u64>) -> Option<u64> {
    if let Some(addr) = handoff {
        if unsafe { valid_rsdp(addr) } {
            unsafe {
                RSDP = addr;
                RSDP_SOURCE = "boot handoff";
            }
            return Some(addr);
        }
    }
    let ebda = (unsafe { read_u16(EBDA_POINTER) } as u64) << 4;
    if (EBDA_MIN..EBDA_MAX).contains(&ebda) {
        if let Some(addr) = unsafe { scan_range(ebda, ebda + EBDA_SCAN_BYTES) } {
            unsafe {
                RSDP = addr;
                RSDP_SOURCE = "EBDA scan";
            }
            return Some(addr);
        }
    }
    if let Some(addr) = unsafe { scan_range(BIOS_SCAN_START, BIOS_SCAN_END) } {
        unsafe {
            RSDP = addr;
            RSDP_SOURCE = "BIOS-area scan";
        }
        return Some(addr);
    }
    unsafe { RSDP_SOURCE = "not found" };
    None
}

pub fn last_error() -> &'static str {
    unsafe { ERROR }
}

pub fn info() -> Info {
    unsafe {
        Info {
            valid: VALID,
            rsdp: RSDP,
            xsdt: XSDT,
            tables: TABLE_COUNT,
            cpus: CPUS,
            ioapics: IOAPICS,
            ioapic_addr: IOAPIC_ADDR,
            isa_overrides: ISA_OVERRIDES,
            lapic_addr: LAPIC_ADDR,
            ecam_base: ECAM_BASE,
            ecam_segment: ECAM_SEGMENT,
            ecam_start_bus: ECAM_START_BUS,
            ecam_end_bus: ECAM_END_BUS,
            bsp_apic_id: (__cpuid(1).ebx >> 24) & 0xFF,
            fadt: FADT_PRESENT,
            pm_timer_port: PM_TIMER_PORT,
            pm_timer_len: PM_TIMER_LEN,
            pm_timer_64bit: PM_TIMER_64BIT,
            sci_irq: SCI_IRQ,
            pm1a_event_port: PM1A_EVENT_PORT,
            pm1a_control_port: PM1A_CONTROL_PORT,
            pm1b_control_port: PM1B_CONTROL_PORT,
            pm1_control_len: PM1_CONTROL_LEN,
            reset_register: RESET_REG_ADDRESS,
            reset_space: RESET_REG_SPACE,
            reset_width: RESET_REG_WIDTH,
            reset_value: RESET_VALUE,
            hpet: HPET_PRESENT,
            hpet_base: HPET_BASE,
            hpet_period_fs: HPET_PERIOD_FS,
            hpet_frequency_hz: HPET_FREQUENCY_HZ,
            hpet_timers: HPET_TIMERS,
            hpet_revision: HPET_REVISION,
            hpet_probed: HPET_PROBED,
            revision: REVISION,
            entries: ENTRIES,
            rejected: REJECTED,
            madt_seen: MADT_SEEN,
            madt_parsed: MADT_PARSED,
            madt_first: MADT_FIRST,
            madt_end: MADT_END,
        }
    }
}

pub fn table_signatures() -> [(u32, u64); MAX_TABLES] {
    let mut out = [(0u32, 0u64); MAX_TABLES];
    for (index, slot) in out.iter_mut().enumerate() {
        unsafe {
            *slot = (TABLE_SIGS[index], TABLE_ADDRS[index]);
        }
    }
    out
}

unsafe fn read_u8(addr: u64) -> u8 {
    unsafe { core::ptr::read_unaligned(addr as *const u8) }
}

unsafe fn read_u16(addr: u64) -> u16 {
    unsafe { core::ptr::read_unaligned(addr as *const u16) }
}

unsafe fn read_u32(addr: u64) -> u32 {
    unsafe { core::ptr::read_unaligned(addr as *const u32) }
}

unsafe fn read_u64(addr: u64) -> u64 {
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}

/// ACPI checksum: the bytes of the structure must sum to zero (mod 256).
unsafe fn checksum_ok(addr: u64, length: usize) -> bool {
    let mut sum = 0u8;
    for offset in 0..length {
        sum = sum.wrapping_add(unsafe { read_u8(addr + offset as u64) });
    }
    sum == 0
}

/// Validate an SDT header before trusting its length or contents.
unsafe fn valid_table(addr: u64) -> Option<SdtHeader> {
    if addr == 0 {
        return None;
    }
    let header = unsafe { core::ptr::read_unaligned(addr as *const SdtHeader) };
    let length = header.length as usize;
    if length < SDT_HEADER_BYTES || length > MAX_TABLE_BYTES {
        return None;
    }
    if !unsafe { checksum_ok(addr, length) } {
        return None;
    }
    Some(header)
}

fn record(signature: u32, addr: u64) {
    unsafe {
        if TABLE_COUNT < MAX_TABLES {
            TABLE_SIGS[TABLE_COUNT] = signature;
            TABLE_ADDRS[TABLE_COUNT] = addr;
            TABLE_COUNT += 1;
        }
    }
}

/// Walk the root table and parse the tables ANGEL currently understands.
pub fn init() -> bool {
    if unsafe { RSDP } == 0 {
        let _ = discover(None);
    }
    let rsdp = unsafe { RSDP };
    if rsdp == 0 {
        unsafe { ERROR = "no RSDP in the handoff, the EBDA or the firmware area" };
        return false;
    }
    if !unsafe { checksum_ok(rsdp, 20) } {
        unsafe { ERROR = "RSDP checksum (first 20 bytes)" };
        return false;
    }
    for index in 0..RSDP_SIGNATURE.len() {
        if unsafe { read_u8(rsdp + index as u64) } != RSDP_SIGNATURE[index] {
            unsafe { ERROR = "RSDP signature" };
            return false;
        }
    }

    let revision = unsafe { read_u8(rsdp + 15) };
    unsafe { REVISION = revision };
    let mut xsdt = revision >= 2;
    if xsdt {
        let length = unsafe { read_u32(rsdp + 20) } as usize;
        if length < SDT_HEADER_BYTES || !unsafe { checksum_ok(rsdp, length) } {
            unsafe { ERROR = "RSDP v2 checksum/length" };
            return false;
        }
    }

    let mut root = if xsdt {
        unsafe { read_u64(rsdp + 24) }
    } else {
        (unsafe { read_u32(rsdp + 16) }) as u64
    };
    // ACPI 2.0 RSDPs may omit the XSDT (or expose zero); fall back to the RSDT.
    if root == 0 && xsdt {
        xsdt = false;
        root = (unsafe { read_u32(rsdp + 16) }) as u64;
    }
    let root_len = match unsafe { valid_table(root) } {
        Some(header) => header.length as usize,
        None => {
            unsafe { ERROR = "root table (XSDT/RSDT) invalid" };
            return false;
        }
    };
    unsafe { ERROR = "ok" };
    let entry_size = if xsdt { 8 } else { 4 };
    let entries = (root_len - SDT_HEADER_BYTES) / entry_size;
    unsafe { ENTRIES = entries };

    unsafe {
        VALID = true;
        XSDT = xsdt;
        TABLE_COUNT = 0;
        CPUS = 0;
        CPU_ID_COUNT = 0;
        CPU_ID_OVERFLOW = false;
        IOAPICS = 0;
        IOAPIC_ADDR = 0;
        ISA_OVERRIDE_MASK = 0;
        ISA_OVERRIDES = 0;
        LAPIC_ADDR = 0;
        FADT_PRESENT = false;
        PM_TIMER_PORT = 0;
        PM_TIMER_LEN = 0;
        PM_TIMER_64BIT = false;
        SCI_IRQ = 0;
        PM1A_EVENT_PORT = 0;
        PM1A_CONTROL_PORT = 0;
        PM1B_CONTROL_PORT = 0;
        PM1_CONTROL_LEN = 0;
        RESET_REG_ADDRESS = 0;
        RESET_REG_SPACE = 0;
        RESET_REG_WIDTH = 0;
        RESET_REG_OFFSET = 0;
        RESET_VALUE = 0;
        HPET_PRESENT = false;
        HPET_BASE = 0;
        HPET_PERIOD_FS = 0;
        HPET_FREQUENCY_HZ = 0;
        HPET_TIMERS = 0;
        HPET_REVISION = 0;
        HPET_PROBED = false;
        ECAM_BASE = 0;
    }

    for index in 0..entries {
        let offset = SDT_HEADER_BYTES + index * entry_size;
        let addr = if xsdt {
            unsafe { read_u64(root + offset as u64) }
        } else {
            (unsafe { read_u32(root + offset as u64) }) as u64
        };
        if addr == 0 {
            continue;
        }
        if unsafe { read_u32(addr) } == SIG_MADT {
            unsafe { MADT_SEEN += 1 };
        }
        let Some(header) = (unsafe { valid_table(addr) }) else {
            unsafe { REJECTED += 1 };
            continue;
        };
        record(header.signature, addr);
        match header.signature {
            SIG_MADT => unsafe { parse_madt(addr, header.length as usize) },
            SIG_MCFG => unsafe { parse_mcfg(addr, header.length as usize) },
            SIG_FADT => unsafe { parse_fadt(addr, header.length as usize) },
            SIG_HPET => unsafe { parse_hpet(addr, header.length as usize) },
            _ => {}
        }
    }
    true
}

/// MADT: count enabled LAPIC/x2APIC entries and remember the first IOAPIC.
unsafe fn parse_madt(addr: u64, length: usize) {
    unsafe { MADT_PARSED += 1 };
    // SDT header (36) + Local APIC address (4) + flags (4); entries start at 44.
    let lapic = unsafe { read_u32(addr + 36) } as u64;
    if lapic != 0 {
        unsafe { LAPIC_ADDR = lapic };
    }
    let mut offset = SDT_HEADER_BYTES + 8;
    if offset + 2 <= length {
        let kind = unsafe { read_u8(addr + offset as u64) };
        let entry_len = unsafe { read_u8(addr + offset as u64 + 1) };
        let flags = if entry_len >= 8 {
            unsafe { read_u32(addr + offset as u64 + 4) }
        } else {
            0
        };
        unsafe { MADT_FIRST = (kind, entry_len, flags) };
    }
    while offset + 2 <= length {
        let kind = unsafe { read_u8(addr + offset as u64) };
        let entry_len = unsafe { read_u8(addr + offset as u64 + 1) } as usize;
        if entry_len < 2 || offset + entry_len > length {
            break;
        }
        match kind {
            // Processor Local APIC: ID at +3, flags bit 0 = enabled.
            0 if entry_len >= 8 => {
                if unsafe { read_u32(addr + offset as u64 + 4) } & 1 != 0 {
                    unsafe {
                        CPUS += 1;
                        push_cpu_id(read_u8(addr + offset as u64 + 3) as u32);
                    }
                }
            }
            // Local APIC address override (64-bit) supersedes the 32-bit field.
            5 if entry_len >= 12 => {
                let address = unsafe { read_u64(addr + offset as u64 + 4) };
                if address != 0 {
                    unsafe { LAPIC_ADDR = address };
                }
            }
            // Interrupt Source Override: ISA IRQ -> GSI, with MPS INTI flags.
            2 if entry_len >= 10 => {
                let bus = unsafe { read_u8(addr + offset as u64 + 2) };
                let source = unsafe { read_u8(addr + offset as u64 + 3) };
                let gsi = unsafe { read_u32(addr + offset as u64 + 4) };
                let flags = unsafe { read_u16(addr + offset as u64 + 8) };
                if bus == 0 && (source as usize) < 16 {
                    unsafe {
                        ISA_GSI[source as usize] = gsi;
                        ISA_FLAGS[source as usize] = flags;
                        ISA_OVERRIDE_MASK |= 1 << source;
                        ISA_OVERRIDES += 1;
                    }
                }
            }
            // I/O APIC: MMIO address at offset 4.
            1 if entry_len >= 12 => {
                let address = unsafe { read_u32(addr + offset as u64 + 4) } as u64;
                unsafe {
                    IOAPICS += 1;
                    if IOAPIC_ADDR == 0 {
                        IOAPIC_ADDR = address;
                    }
                }
            }
            // Processor Local x2APIC: 32-bit ID at +4, flags bit 0 = enabled.
            9 if entry_len >= 16 => {
                if unsafe { read_u32(addr + offset as u64 + 8) } & 1 != 0 {
                    unsafe {
                        CPUS += 1;
                        push_cpu_id(read_u32(addr + offset as u64 + 4));
                    }
                }
            }
            _ => {}
        }
        offset += entry_len;
    }
    unsafe { MADT_END = offset };
}

/// Append an enabled CPU APIC ID, recording overflow explicitly.
unsafe fn push_cpu_id(id: u32) {
    unsafe {
        if CPU_ID_COUNT < MAX_CPUS {
            CPU_IDS[CPU_ID_COUNT] = id;
            CPU_ID_COUNT += 1;
        } else {
            CPU_ID_OVERFLOW = true;
        }
    }
}

pub fn cpu_count() -> usize {
    unsafe { CPU_ID_COUNT }
}

pub fn cpu_apic_id(index: usize) -> Option<u32> {
    if index >= unsafe { CPU_ID_COUNT } {
        return None;
    }
    Some(unsafe { CPU_IDS[index] })
}

pub fn cpu_overflow() -> bool {
    unsafe { CPU_ID_OVERFLOW }
}

/// Map a legacy ISA IRQ to its IOAPIC GSI. An explicit MADT override wins;
/// otherwise the ISA identity mapping is returned with MPS flags 0. Returns
/// `None` outside the 16 ISA lines.
pub fn isa_irq_gsi(irq: u8) -> Option<(u32, u16)> {
    let index = irq as usize;
    if index >= 16 {
        return None;
    }
    unsafe {
        if ISA_OVERRIDE_MASK & (1 << irq) != 0 {
            Some((ISA_GSI[index], ISA_FLAGS[index]))
        } else {
            Some((irq as u32, 0))
        }
    }
}

/// MCFG: first memory-mapped PCIe configuration window.
unsafe fn parse_mcfg(addr: u64, length: usize) {
    // 36-byte header + 8 reserved bytes, then 16-byte allocation entries:
    // base u64, segment u16, start_bus u8, end_bus u8, reserved u32.
    if length < 44 + 16 {
        return;
    }
    let base = unsafe { read_u64(addr + 44) };
    let segment = unsafe { read_u16(addr + 52) };
    let start_bus = unsafe { read_u8(addr + 54) };
    let end_bus = unsafe { read_u8(addr + 55) };
    if base != 0 && end_bus >= start_bus {
        unsafe {
            ECAM_BASE = base;
            ECAM_SEGMENT = segment;
            ECAM_START_BUS = start_bus;
            ECAM_END_BUS = end_bus;
        }
    }
}

/// FADT: PM timer, PM1 event/control blocks, SCI interrupt and the ACPI 2.0
/// reset register. Every field is bounds checked against the table length
/// before it is read; a short table yields fewer fields, never a wild read.
unsafe fn parse_fadt(addr: u64, length: usize) {
    if length < 116 {
        return;
    }
    // ACPI 6.x FADT: SCI_INT 46, PM1a_EVT_BLK 56, PM1a_CNT_BLK 64,
    // PM1b_CNT_BLK 68, PM_TMR_BLK 76, PM1_CNT_LEN 89, PM_TMR_LEN 91,
    // FLAGS 112.
    let port = unsafe { read_u32(addr + 76) };
    let timer_len = unsafe { read_u8(addr + 91) };
    let flags = unsafe { read_u32(addr + 112) };
    unsafe {
        FADT_PRESENT = true;
        PM_TIMER_PORT = port;
        PM_TIMER_LEN = timer_len;
        PM_TIMER_64BIT = flags & (1 << 8) != 0;
        SCI_IRQ = read_u16(addr + 46);
        PM1A_EVENT_PORT = read_u32(addr + 56);
        PM1A_CONTROL_PORT = read_u32(addr + 64);
        PM1B_CONTROL_PORT = read_u32(addr + 68);
        PM1_CONTROL_LEN = read_u8(addr + 89);
    }
    // RESET_REG (12-byte GAS) sits at 116, RESET_VALUE at 128 (ACPI 2.0+).
    if length >= 129 {
        let space = unsafe { read_u8(addr + 116) };
        let width = unsafe { read_u8(addr + 117) };
        let bit_offset = unsafe { read_u8(addr + 118) };
        let reset_address = unsafe { read_u64(addr + 120) };
        let value = unsafe { read_u8(addr + 128) };
        unsafe {
            RESET_REG_SPACE = space;
            RESET_REG_WIDTH = width;
            RESET_REG_OFFSET = bit_offset;
            RESET_REG_ADDRESS = reset_address;
            RESET_VALUE = value;
        }
    }
}

/// Write the FADT reset value at the requested width.
unsafe fn write_reset_value(port: u16, value: u8, width: u8) {
    unsafe {
        match width {
            0..=8 => crate::serial::outb(port, value),
            9..=16 => crate::serial::outw(port, value as u16),
            _ => crate::serial::outl(port, value as u32),
        }
    }
}

/// Ask the platform to reset through the FADT reset register.
///
/// Returns a short status only when the request could not be issued or the
/// machine did not reset. A working reset register never returns. The caller
/// must have a fallback (chipset reset, keyboard controller) because firmware
/// that advertises a reset register may still ignore it.
pub fn reset() -> &'static str {
    let address = unsafe { RESET_REG_ADDRESS };
    if address == 0 {
        return "no FADT reset register";
    }
    let value = unsafe { RESET_VALUE };
    let width = unsafe { RESET_REG_WIDTH };
    if unsafe { RESET_REG_OFFSET } != 0 {
        return "reset register uses a bit offset other than 0";
    }
    match unsafe { RESET_REG_SPACE } {
        // 0 = memory space, 1 = I/O space (ACPI 6.x, 5.2.3.1).
        1 => {
            if address > u16::MAX as u64 {
                return "reset register I/O port out of range";
            }
            unsafe { write_reset_value(address as u16, value, width) };
            "ACPI reset register (I/O) did not reset the machine"
        }
        0 => {
            if !paging::map_mmio(address & !0xFFF, 4096) {
                return "reset register MMIO page could not be mapped";
            }
            unsafe { core::ptr::write_volatile(address as *mut u8, value) };
            "ACPI reset register (MMIO) did not reset the machine"
        }
        _ => "reset register uses an unsupported address space",
    }
}

/// Request S5 (soft off) through the PM1 control registers.
///
/// The SLP_TYP value belongs in the DSDT `_S5` object, which this kernel does
/// not parse yet, so two standard candidates are tried in order: 5 (ACPI's usual
/// S5 encoding) and 0 (QEMU and some older chipsets). The request is a best
/// effort: a platform that returns from here has ignored both, and a platform
/// that maps an unknown SLP_TYP to suspend may suspend instead of powering off.
pub fn power_off() -> &'static str {
    let control = unsafe { PM1A_CONTROL_PORT };
    if control == 0 || control > u16::MAX as u32 {
        return "no FADT PM1a control register";
    }
    if unsafe { PM1_CONTROL_LEN } < 2 {
        return "FADT PM1 control block is shorter than 2 bytes";
    }
    let backup = unsafe { PM1B_CONTROL_PORT };
    let backup = if backup != 0 && backup <= u16::MAX as u32 {
        Some(backup as u16)
    } else {
        None
    };
    // First the conventional ACPI S5 encoding. Every other bit of PM1_CNT is
    // preserved, so SCI_EN and the other control bits keep their state.
    write_sleep_type(control as u16, backup, 5);
    // QEMU and several older chipsets encode soft off as type 0. This second
    // write only runs when the first one did not take the machine down.
    write_sleep_type(control as u16, backup, 0);
    "S5 was not honoured by the platform"
}

/// Program SLP_TYP and SLP_EN in PM1a/PM1b control, then wait a bounded time.
/// A machine that powers off never returns from the wait.
fn write_sleep_type(control: u16, backup: Option<u16>, sleep_type: u16) {
    unsafe {
        let current = crate::serial::inw(control);
        let value = (current & !(0b111 << 10)) | ((sleep_type & 0b111) << 10) | (1 << 13);
        crate::serial::outw(control, value);
        if let Some(port) = backup {
            crate::serial::outw(port, value);
        }
    }
    for _ in 0..500_000 {
        core::hint::spin_loop();
    }
}

/// Read the PM1a status register and report the power-button latch.
///
/// PWRBTN_STS is bit 8. Reading has no side effect; the bit stays set until it
/// is written back as 1, which a driver must only do after handling the event.
pub fn power_button_pending() -> Option<bool> {
    let port = unsafe { PM1A_EVENT_PORT };
    if port == 0 || port > u16::MAX as u32 {
        return None;
    }
    Some(unsafe { crate::serial::inw(port as u16) } & (1 << 8) != 0)
}

/// HPET: base address from the table's GAS, then read the general-capabilities
/// register through an uncached MMIO mapping. The MMIO value is authoritative
/// for period and timer count; the table value is only a fallback.
unsafe fn parse_hpet(addr: u64, length: usize) {
    if length < 56 {
        return;
    }
    let address_space = unsafe { read_u8(addr + 40) };
    let base = unsafe { read_u64(addr + 44) };
    let table_period = unsafe { read_u16(addr + 53) } as u32;
    if address_space != 0 || base == 0 {
        return;
    }
    unsafe {
        HPET_PRESENT = true;
        HPET_BASE = base;
        HPET_PERIOD_FS = table_period;
    }
    if !paging::map_mmio(base, 4096) {
        return;
    }
    let capabilities = unsafe { read_mmio_u64(base) };
    // General Configuration bit 0 enables the main counter. Firmware may leave
    // it disabled; without this, reads at 0xF0 stay constant.
    unsafe {
        let config = read_mmio_u64(base + 0x10);
        if config & 1 == 0 {
            core::ptr::write_volatile((base + 0x10) as *mut u64, config | 1);
        }
    }
    let period = ((capabilities >> 32) & 0xFFFF_FFFF) as u32;
    let timers = (((capabilities >> 8) & 0x1F) + 1) as u8;
    let revision = (capabilities & 0xFF) as u8;
    unsafe {
        if period != 0 {
            HPET_PERIOD_FS = period;
        }
        HPET_TIMERS = timers;
        HPET_REVISION = revision;
        HPET_PROBED = true;
        if HPET_PERIOD_FS != 0 {
            HPET_FREQUENCY_HZ = 1_000_000_000_000_000u64 / HPET_PERIOD_FS as u64;
        }
    }
}

/// Volatile 64-bit MMIO read for device registers.
unsafe fn read_mmio_u64(address: u64) -> u64 {
    unsafe { core::ptr::read_volatile(address as *const u64) }
}

/// HPET main counter, used as an independent timebase for one-shot timing.
/// Returns `None` when the table is absent or its MMIO page could not be mapped.
pub fn hpet_counter() -> Option<u64> {
    unsafe {
        if HPET_PRESENT && HPET_PROBED && HPET_BASE != 0 {
            Some(read_mmio_u64(HPET_BASE + 0xF0))
        } else {
            None
        }
    }
}

/// Convert a HPET counter delta to microseconds without floating point.
pub fn hpet_delta_us(delta: u64) -> u64 {
    let period = unsafe { HPET_PERIOD_FS };
    if period == 0 {
        return 0;
    }
    delta.saturating_mul(period as u64) / 1_000_000_000
}

/// Human-readable four-character signature.
pub fn signature_text(signature: u32) -> [u8; 4] {
    signature.to_le_bytes()
}
