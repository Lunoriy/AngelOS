//! ANGEL PM — power off and restart through the firmware's own tables.
//!
//! A halted CPU is not a machine that is off: the fans keep running, the power
//! LED stays lit and the user reaches for the power button. Firmware already
//! says how to leave. The FADT carries the PM1 control blocks, the PM timer and
//! the ACPI 2.0 reset register; the DSDT `_S5` package carries the two `SLP_TYP`
//! values that select soft off.
//!
//! `acpi` discovers and checksums the RSDP, XSDT/RSDT and FADT once at boot.
//! `decode_fadt` below is the single FADT decoder: the kernel ACPI parser calls
//! it, and `tests/power.rs` compiles the same pure functions on the host. The
//! DSDT parser reads the constant `_S5` package and nothing else.
//!
//! The `machine` module at the bottom is the only part that touches ports,
//! interrupts, CPUs or pointers. A missing or broken table never reaches a
//! register write: shutdown falls back to a controlled halt and reboot skips to
//! the keyboard controller.

/// ACPI 6.x, 4.8.3.2.1: `SLP_TYP` sits in bits 10..12 of PM1_CNT, `SLP_EN` in
/// bit 13. Every other bit belongs to firmware and is preserved.
pub const SLP_TYP_SHIFT: u16 = 10;
pub const SLP_ENABLE: u16 = 1 << 13;
/// ACPI 6.x, table 5.9: an SDT header is 36 bytes; nothing shorter is a table.
pub const SDT_HEADER_BYTES: usize = 36;
/// ACPI 6.x: the FADT fields this module needs end at byte 116, the reset
/// register ends at 129 and the extended DSDT pointer ends at 148.
pub const FADT_BASE_BYTES: usize = 116;
pub const FADT_RESET_BYTES: usize = 129;
pub const FADT_X_DSDT_BYTES: usize = 148;
pub const RSDP_V1_BYTES: usize = 20;
pub const RSDP_V2_BYTES: usize = 36;
/// Upper bound for one bounded wait, in pause loops. Used only when neither the
/// PM timer nor the TSC is available.
pub const WAIT_BUDGET: u32 = 1 << 20;
/// Hard cap on a table length, the same 1 MiB `acpi` uses.
pub const MAX_TABLE_BYTES: usize = 1024 * 1024;
/// ACPI 6.x, 4.8.3.3: the PM timer runs at 3,579,545 Hz.
pub const PM_TIMER_HZ: u32 = 3_579_545;
/// How long S5 gets before shutdown falls back to a controlled halt.
pub const SHUTDOWN_WAIT_MS: u64 = 2_000;
/// How long one reset attempt gets before the next method is tried.
pub const RESET_WAIT_MS: u64 = 200;

const RSDP_SIGNATURE: [u8; 8] = *b"RSD PTR ";
const FADT_SIGNATURE: [u8; 4] = *b"FACP";
const DSDT_SIGNATURE: [u8; 4] = *b"DSDT";
const SLP_TYP_MASK: u16 = 0b111 << SLP_TYP_SHIFT;
const AML_NAME_OP: u8 = 0x08;
const AML_PACKAGE_OP: u8 = 0x12;

/// Why a structure was refused. Every variant is reachable from bytes alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The buffer is shorter than the header it must contain.
    TooShort,
    /// The signature does not belong to the structure the caller expects.
    BadSignature,
    /// The length field is shorter than its header or longer than the buffer.
    BadLength,
    /// The bytes do not sum to zero.
    BadChecksum,
}

impl DecodeError {
    pub fn text(self) -> &'static str {
        match self {
            DecodeError::TooShort => "structure shorter than its header",
            DecodeError::BadSignature => "signature mismatch",
            DecodeError::BadLength => "length field outside the table",
            DecodeError::BadChecksum => "checksum mismatch",
        }
    }
}

/// Why the DSDT `_S5` object could not be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum S5Error {
    /// No `Name (_S5, Package (...))` object was found in the AML.
    Missing,
    /// The object exists but its package is truncated or not two constants.
    BadPackage,
}

impl S5Error {
    pub fn text(self) -> &'static str {
        match self {
            S5Error::Missing => "DSDT has no _S5 package",
            S5Error::BadPackage => "DSDT _S5 package is malformed",
        }
    }
}

/// The ACPI 2.0 reset register: a GAS plus the value to write into it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ResetRegister {
    /// 0 = memory space, 1 = I/O space (ACPI 6.x, 5.2.3.1).
    pub address_space: u8,
    pub address: u64,
    pub bit_width: u8,
    pub bit_offset: u8,
    pub value: u8,
}

/// The parts of an RSDP this module acts on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rsdp {
    pub revision: u8,
    /// 32-bit RSDT address, present in revision 0 as well.
    pub rsdt: u32,
    pub xsdt: u64,
    /// Bytes covered by the checksum that was verified.
    pub length: usize,
}

/// The FADT fields `shutdown` and `reboot` need, decoded from table bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sleep {
    /// PM1a event block, in I/O space. Zero when firmware declares none.
    pub pm1a_event: u32,
    /// PM1a control block, in I/O space. Zero when firmware declares none.
    pub pm1a_control: u32,
    /// PM1b control block; zero when the platform has no second half.
    pub pm1b_control: u32,
    /// Width of the control block in bytes. Two bytes carry `SLP_TYP` and
    /// `SLP_EN`, so a shorter block cannot be used.
    pub pm1_control_len: u8,
    /// PM timer block, in I/O space, and its width.
    pub pm_timer_port: u32,
    pub pm_timer_len: u8,
    /// FADT FLAGS bit 8: the PM timer counter is 32 bits wide.
    pub pm_timer_64bit: bool,
    pub sci_irq: u16,
    /// FADT FLAGS bit 20: a platform with no PM1 blocks at all.
    pub hardware_reduced: bool,
    /// `None` when the FADT has no reset register, never a zero address.
    pub reset: Option<ResetRegister>,
    /// DSDT physical address from X_DSDT or DSDT; `None` when both are zero.
    pub dsdt: Option<u64>,
}

/// The two `SLP_TYP` values from the DSDT `_S5` package.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct S5 {
    pub pm1a_sleep_type: u16,
    pub pm1b_sleep_type: u16,
}

/// The selected S5 values that match the blocks the FADT actually declares.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct S5Selection {
    pub pm1a_sleep_type: u16,
    /// `None` when PM1b_CNT is absent.
    pub pm1b_sleep_type: Option<u16>,
}

/// Result of a bounded wait. A machine that honoured the request never returns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WaitOutcome {
    Off,
    BudgetSpent,
}

/// Sum of all bytes must be zero (mod 256), which is how ACPI checksums work.
fn checksum_ok(bytes: &[u8]) -> bool {
    let mut sum = 0u8;
    for byte in bytes {
        sum = sum.wrapping_add(*byte);
    }
    sum == 0
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

/// Validate an SDT header and return the length it claims.
///
/// The length is checked against the header size and against the buffer before
/// it is used as a bound, so a corrupt field can never widen a read.
fn sdt_length(bytes: &[u8], signature: [u8; 4]) -> Result<usize, DecodeError> {
    if bytes.len() < SDT_HEADER_BYTES {
        return Err(DecodeError::TooShort);
    }
    if bytes[0..4] != signature {
        return Err(DecodeError::BadSignature);
    }
    let length = u32_at(bytes, 4) as usize;
    if length < SDT_HEADER_BYTES {
        return Err(DecodeError::BadLength);
    }
    if length > bytes.len() {
        return Err(DecodeError::BadLength);
    }
    Ok(length)
}

/// Decode the RSDP at `bytes`.
///
/// The 20-byte checksum is always verified. A revision of 2 or higher must also
/// carry the 36-byte table and pass the checksum over the whole length, which is
/// the only way the XSDT pointer can be trusted.
pub fn decode_rsdp(bytes: &[u8]) -> Result<Rsdp, DecodeError> {
    if bytes.len() < RSDP_V1_BYTES {
        return Err(DecodeError::TooShort);
    }
    if bytes[0..8] != RSDP_SIGNATURE {
        return Err(DecodeError::BadSignature);
    }
    if !checksum_ok(&bytes[0..RSDP_V1_BYTES]) {
        return Err(DecodeError::BadChecksum);
    }
    let revision = bytes[15];
    let rsdt = u32_at(bytes, 16);
    if revision < 2 {
        return Ok(Rsdp {
            revision,
            rsdt,
            xsdt: 0,
            length: RSDP_V1_BYTES,
        });
    }
    if bytes.len() < RSDP_V2_BYTES {
        return Err(DecodeError::TooShort);
    }
    let length = u32_at(bytes, 20) as usize;
    if length < RSDP_V2_BYTES || length > bytes.len() {
        return Err(DecodeError::BadLength);
    }
    if !checksum_ok(&bytes[0..length]) {
        return Err(DecodeError::BadChecksum);
    }
    Ok(Rsdp {
        revision,
        rsdt,
        xsdt: u64_at(bytes, 24),
        length,
    })
}

/// Decode the FADT at `bytes`: PM1 blocks, PM timer, reset register and DSDT.
///
/// The FADT is `FACP`. A table whose length field is shorter than its own header
/// is refused before any field is read. Fields past the declared length are not
/// read at all, so an ACPI 1.0 table without the reset register decodes to
/// `reset: None`.
pub fn decode_fadt(bytes: &[u8]) -> Result<Sleep, DecodeError> {
    let length = sdt_length(bytes, FADT_SIGNATURE)?;
    if length < FADT_BASE_BYTES {
        return Err(DecodeError::TooShort);
    }
    if !checksum_ok(&bytes[0..length]) {
        return Err(DecodeError::BadChecksum);
    }
    let dsdt32 = u32_at(bytes, 40) as u64;
    let sci_irq = u16_at(bytes, 46);
    let pm1a_event = u32_at(bytes, 56);
    let pm1a_control = u32_at(bytes, 64);
    let pm1b_control = u32_at(bytes, 68);
    let pm_timer_port = u32_at(bytes, 76);
    let pm1_control_len = bytes[89];
    let pm_timer_len = bytes[91];
    let flags = u32_at(bytes, 112);
    let hardware_reduced = flags & (1 << 20) != 0;
    let pm_timer_64bit = flags & (1 << 8) != 0;
    let reset = if length >= FADT_RESET_BYTES {
        let register = ResetRegister {
            address_space: bytes[116],
            bit_width: bytes[117],
            bit_offset: bytes[118],
            address: u64_at(bytes, 120),
            value: bytes[128],
        };
        if register.address == 0 {
            None
        } else {
            Some(register)
        }
    } else {
        None
    };
    let x_dsdt = if length >= FADT_X_DSDT_BYTES {
        u64_at(bytes, 140)
    } else {
        0
    };
    let dsdt = if x_dsdt != 0 {
        Some(x_dsdt)
    } else if dsdt32 != 0 {
        Some(dsdt32)
    } else {
        None
    };
    Ok(Sleep {
        pm1a_event,
        pm1a_control,
        pm1b_control,
        pm1_control_len,
        pm_timer_port,
        pm_timer_len,
        pm_timer_64bit,
        sci_irq,
        hardware_reduced,
        reset,
        dsdt,
    })
}

/// Decode an AML PkgLength starting at `*pos`; advances past its bytes.
fn pkg_length(aml: &[u8], pos: &mut usize) -> Option<usize> {
    let first = *aml.get(*pos)?;
    let extra = (first >> 6) as usize;
    if *pos + 1 + extra > aml.len() {
        return None;
    }
    let mut length = if extra == 0 {
        (first & 0x3F) as usize
    } else {
        (first & 0x0F) as usize
    };
    let mut index = 0;
    while index < extra {
        length |= (*aml.get(*pos + 1 + index)? as usize) << (4 + 8 * index);
        index += 1;
    }
    *pos += 1 + extra;
    Some(length)
}

/// Read one AML integer constant from a package, bounded by `end`.
fn package_integer(aml: &[u8], pos: &mut usize, end: usize) -> Option<u64> {
    if *pos >= end {
        return None;
    }
    let opcode = aml[*pos];
    *pos += 1;
    let read = |pos: &mut usize, count: usize| -> Option<u64> {
        let next = pos.checked_add(count)?;
        if next > end || next > aml.len() {
            return None;
        }
        let mut value = 0u64;
        let mut index = 0;
        while index < count {
            value |= (*aml.get(*pos + index)? as u64) << (8 * index);
            index += 1;
        }
        *pos = next;
        Some(value)
    };
    match opcode {
        0x00 => Some(0),
        0x01 => Some(1),
        0xFF => Some(u32::MAX as u64),
        0x0A => read(pos, 1),
        0x0B => read(pos, 2),
        0x0C => read(pos, 4),
        0x0E => read(pos, 8),
        _ => None,
    }
}

/// Parse `Package (N) { <integer>, <integer>, ... }` after the PackageOp byte.
fn parse_s5_package(aml: &[u8], package_start: usize) -> Option<S5> {
    let mut pos = package_start;
    let length = pkg_length(aml, &mut pos)?;
    let end = package_start.checked_add(length)?;
    if end > aml.len() || pos >= end {
        return None;
    }
    let count = aml[pos];
    pos += 1;
    if count < 2 {
        return None;
    }
    let pm1a = package_integer(aml, &mut pos, end)?;
    let pm1b = package_integer(aml, &mut pos, end)?;
    if pm1a > u16::MAX as u64 || pm1b > u16::MAX as u64 {
        return None;
    }
    Some(S5 {
        pm1a_sleep_type: pm1a as u16,
        pm1b_sleep_type: pm1b as u16,
    })
}

/// Read the two `SLP_TYP` values from the DSDT `_S5` object in `aml`.
///
/// The scanner accepts `Name (_S5, Package (...))` and `Name (\_S5, ...)`, which
/// is how firmware defines the object. It does not execute AML.
pub fn decode_s5_aml(aml: &[u8]) -> Result<S5, S5Error> {
    let mut index = 0usize;
    while index + 5 <= aml.len() {
        if aml[index] == AML_NAME_OP {
            let mut pos = index + 1;
            if aml.get(pos) == Some(&b'\\') {
                pos += 1;
            }
            if pos + 4 <= aml.len() && &aml[pos..pos + 4] == b"_S5_" {
                pos += 4;
                if aml.get(pos) == Some(&AML_PACKAGE_OP) {
                    return parse_s5_package(aml, pos + 1).ok_or(S5Error::BadPackage);
                }
                return Err(S5Error::BadPackage);
            }
        }
        index += 1;
    }
    Err(S5Error::Missing)
}

/// Select the S5 sleep types that fit the PM1 blocks the FADT declares.
///
/// Returns `None` when there is no usable PM1a control block, on hardware
/// reduced ACPI, or when a value does not fit the three-bit `SLP_TYP` field.
/// PM1b is optional; its value is ignored when its control block is absent.
pub fn select_s5(fadt: &Sleep, s5: S5) -> Option<S5Selection> {
    if fadt.hardware_reduced || fadt.pm1_control_len < 2 {
        return None;
    }
    if fadt.pm1a_control == 0 || fadt.pm1a_control > u16::MAX as u32 {
        return None;
    }
    if s5.pm1a_sleep_type > 0b111 {
        return None;
    }
    let pm1b_sleep_type = if fadt.pm1b_control == 0 {
        None
    } else {
        if fadt.pm1b_control > u16::MAX as u32 || s5.pm1b_sleep_type > 0b111 {
            return None;
        }
        Some(s5.pm1b_sleep_type)
    };
    Some(S5Selection {
        pm1a_sleep_type: s5.pm1a_sleep_type,
        pm1b_sleep_type,
    })
}

/// Build the value written to a PM1 control block: `sleep_type` in bits 10..13,
/// `SLP_EN` set, every other bit of `current` preserved.
pub fn control_word(current: u16, sleep_type: u16) -> u16 {
    (current & !(SLP_TYP_MASK | SLP_ENABLE)) | ((sleep_type & 0b111) << SLP_TYP_SHIFT) | SLP_ENABLE
}

/// Give the platform at most `budget` chances to take the machine down.
///
/// `gone` reports whether the effect happened. The loop is bounded so a machine
/// that ignores the request reaches the caller again; nothing here spins for
/// ever.
pub fn wait_for_off(budget: u32, mut gone: impl FnMut() -> bool) -> WaitOutcome {
    let mut left = budget;
    while left > 0 {
        if gone() {
            return WaitOutcome::Off;
        }
        left -= 1;
        core::hint::spin_loop();
    }
    WaitOutcome::BudgetSpent
}

/// Everything that reads firmware memory or writes a register.
///
/// Compiled out of the host test: `rustc --test` sets `cfg(test)`.
#[cfg(not(test))]
mod machine {
    use super::{
        checksum_ok, control_word, decode_s5_aml, select_s5, sdt_length, DecodeError, ResetRegister,
        S5Error, S5Selection, Sleep, DSDT_SIGNATURE, MAX_TABLE_BYTES, PM_TIMER_HZ, RESET_WAIT_MS,
        SDT_HEADER_BYTES, SHUTDOWN_WAIT_MS, WAIT_BUDGET,
    };
    use crate::{acpi, cpu, fs_mount, interrupts, paging, serial, smp};

    const PAGE_BYTES: u64 = 4096;
    const KBD_COMMAND: u16 = 0x64;
    const KBD_RESET: u8 = 0xFE;
    const KBD_STATUS_INPUT_FULL: u8 = 0x02;
    const KBD_WAIT_POLLS: u32 = 100;

    static mut FADT: Option<Sleep> = None;
    static mut S5: Option<S5Selection> = None;
    static mut STATUS: &'static str = "not initialised";
    static mut MAPPING: &'static str = "not mapped";

    /// Map a firmware structure and return its bytes.
    ///
    /// The pages are narrowed to read-only through the paging helper first, so a
    /// parser bug cannot write firmware memory. The identity map may use 2 MiB
    /// leaves that the walk does not split; such a page stays readable through
    /// the existing mapping and `MAPPING` records that once.
    unsafe fn mapped(address: u64, length: usize) -> Result<&'static [u8], &'static str> {
        if address == 0 || length == 0 {
            return Err("empty firmware structure");
        }
        if length > MAX_TABLE_BYTES {
            return Err("structure longer than the 1 MiB cap");
        }
        let first = address & !(PAGE_BYTES - 1);
        let last = (address + length as u64 - 1) & !(PAGE_BYTES - 1);
        let mut page = first;
        while page <= last {
            if paging::map_page(page, page, false) {
                unsafe { MAPPING = "read-only" }
            } else {
                unsafe { MAPPING = "identity map (2 MiB leaf)" }
            }
            page = page.saturating_add(PAGE_BYTES);
        }
        Ok(unsafe { core::slice::from_raw_parts(address as *const u8, length) })
    }

    /// Length from an SDT header, after checking that the header is readable and
    /// that the length fits the cap. The full table is not read here.
    unsafe fn header_length(address: u64) -> Result<usize, &'static str> {
        let header = unsafe { mapped(address, SDT_HEADER_BYTES)? };
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if length < SDT_HEADER_BYTES {
            return Err("table shorter than its header");
        }
        if length > MAX_TABLE_BYTES {
            return Err("table longer than the 1 MiB cap");
        }
        Ok(length)
    }

    /// Build the FADT view from what `acpi::init` already validated and decoded.
    fn fadt_from_acpi() -> Option<Sleep> {
        let info = acpi::info();
        if !info.valid || !info.fadt {
            return None;
        }
        let reset = if info.reset_register != 0 {
            Some(ResetRegister {
                address_space: info.reset_space,
                address: info.reset_register,
                bit_width: info.reset_width,
                bit_offset: info.reset_offset,
                value: info.reset_value,
            })
        } else {
            None
        };
        Some(Sleep {
            pm1a_event: info.pm1a_event_port,
            pm1a_control: info.pm1a_control_port,
            pm1b_control: info.pm1b_control_port,
            pm1_control_len: info.pm1_control_len,
            pm_timer_port: info.pm_timer_port,
            pm_timer_len: info.pm_timer_len,
            pm_timer_64bit: info.pm_timer_64bit,
            sci_irq: info.sci_irq,
            hardware_reduced: info.hardware_reduced,
            reset,
            dsdt: if info.dsdt != 0 { Some(info.dsdt) } else { None },
        })
    }

    /// Locate and decode the DSDT `_S5` object. Every step validates before it
    /// reads, and the selected values must fit the FADT's PM1 blocks.
    unsafe fn load_s5(fadt: &Sleep) -> Result<S5Selection, &'static str> {
        let address = fadt.dsdt.ok_or("FADT carries no DSDT address")?;
        let length = unsafe { header_length(address)? };
        let bytes = unsafe { mapped(address, length)? };
        let length = sdt_length(bytes, DSDT_SIGNATURE).map_err(DecodeError::text)?;
        if !checksum_ok(&bytes[..length]) {
            return Err("DSDT checksum mismatch");
        }
        let s5 = decode_s5_aml(&bytes[SDT_HEADER_BYTES..length]).map_err(S5Error::text)?;
        select_s5(fadt, s5).ok_or("FADT has no usable PM1 control block for S5")
    }

    /// Write the FADT reset value at the width the GAS asks for.
    unsafe fn write_reset(register: ResetRegister) -> Result<(), &'static str> {
        if register.bit_offset != 0 {
            return Err("reset register uses a bit offset other than 0");
        }
        match register.address_space {
            // 1 = I/O space, 0 = memory space (ACPI 6.x, 5.2.3.1).
            1 => {
                if register.address > u16::MAX as u64 {
                    return Err("reset register port outside 16 bits");
                }
                let port = register.address as u16;
                unsafe {
                    match register.bit_width {
                        0..=8 => serial::outb(port, register.value),
                        9..=16 => serial::outw(port, register.value as u16),
                        17..=32 => serial::outl(port, register.value as u32),
                        _ => return Err("reset register is wider than 32 bits"),
                    }
                }
                Ok(())
            }
            0 => {
                let page = register.address & !(PAGE_BYTES - 1);
                if !paging::map_mmio(page, PAGE_BYTES as usize) {
                    return Err("reset register page could not be mapped");
                }
                unsafe {
                    match register.bit_width {
                        0..=8 => {
                            core::ptr::write_volatile(register.address as *mut u8, register.value)
                        }
                        9..=16 => core::ptr::write_volatile(
                            register.address as *mut u16,
                            register.value as u16,
                        ),
                        17..=32 => core::ptr::write_volatile(
                            register.address as *mut u32,
                            register.value as u32,
                        ),
                        _ => return Err("reset register is wider than 32 bits"),
                    }
                }
                Ok(())
            }
            _ => Err("reset register uses an unsupported address space"),
        }
    }

    /// Program `SLP_TYP` and `SLP_EN` in PM1b, when present, then PM1a.
    ///
    /// Each block is read before it is written so its other control bits keep
    /// their state; PM1b is not assumed to mirror PM1a. PM1b goes first so the
    /// PM1a write is the last step that enables the transition.
    unsafe fn write_sleep(fadt: Sleep, selection: S5Selection) {
        unsafe {
            if let Some(sleep_type) = selection.pm1b_sleep_type {
                let port = fadt.pm1b_control as u16;
                let current = serial::inw(port);
                serial::outw(port, control_word(current, sleep_type));
            }
            let port = fadt.pm1a_control as u16;
            let current = serial::inw(port);
            serial::outw(port, control_word(current, selection.pm1a_sleep_type));
        }
    }

    /// Keyboard controller reset through port 0x64, the fallback every PC
    /// chipset has kept since the AT. The input-buffer wait is bounded.
    unsafe fn keyboard_reset() {
        let mut polls = 0;
        while polls < KBD_WAIT_POLLS {
            if unsafe { serial::inb(KBD_COMMAND) } & KBD_STATUS_INPUT_FULL == 0 {
                break;
            }
            polls += 1;
            core::hint::spin_loop();
        }
        unsafe { serial::outb(KBD_COMMAND, KBD_RESET) };
    }

    /// Wait for a PM timer delta, falling back to the TSC when the block is
    /// missing or too narrow.
    fn wait_ms(fadt: Option<&Sleep>, ms: u64) -> &'static str {
        if let Some(fadt) = fadt {
            if fadt.pm_timer_port != 0
                && fadt.pm_timer_port <= u16::MAX as u32
                && fadt.pm_timer_len >= 4
            {
                let port = fadt.pm_timer_port as u16;
                let mask = if fadt.pm_timer_64bit {
                    u32::MAX
                } else {
                    0x00FF_FFFF
                };
                let target = ((PM_TIMER_HZ as u64 * ms) / 1000) as u32;
                let start = unsafe { serial::inl(port) } & mask;
                loop {
                    let now = unsafe { serial::inl(port) } & mask;
                    if (now.wrapping_sub(start) & mask) >= target {
                        return "PM timer";
                    }
                    core::hint::spin_loop();
                }
            }
        }
        let hz = cpu::info().tsc_hz;
        if hz >= 1_000_000 {
            let start = unsafe { core::arch::x86_64::_rdtsc() };
            let deadline = start.saturating_add(hz.saturating_mul(ms) / 1000);
            while unsafe { core::arch::x86_64::_rdtsc() } < deadline {
                core::hint::spin_loop();
            }
            return "TSC";
        }
        let mut left = WAIT_BUDGET.saturating_mul(8);
        while left > 0 {
            left -= 1;
            core::hint::spin_loop();
        }
        "pause loop"
    }

    /// The last resort for a reset: an empty IDT, then one fault.
    ///
    /// With an IDTR limit of zero no descriptor can be delivered, so the fault
    /// escalates to a double fault and then to a triple fault, which resets the
    /// CPU. Nothing here can hang, and nothing after it runs.
    fn triple_fault() -> ! {
        let empty_idt: [u8; 10] = [0; 10];
        unsafe {
            core::arch::asm!(
                "lidt [{}]",
                in(reg) empty_idt.as_ptr(),
                options(readonly, nostack, preserves_flags)
            );
            core::arch::asm!("int3", options(noreturn));
        }
    }

    fn stop_other_cpus() {
        let report = smp::stop_others();
        if report.failed == 0 {
            if report.stopped == 0 {
                crate::kprintln!("[ pm   ] power      CPUs stopped: no other CPU to stop");
            } else {
                crate::kprintln!(
                    "[ pm   ] power      CPUs stopped: {} AP(s) in INIT state",
                    report.stopped
                );
            }
        } else {
            crate::kprintln!(
                "[ pm   ] power      CPUs stopped: {} AP(s), {} failed INIT",
                report.stopped,
                report.failed
            );
        }
    }

    fn flush_filesystem() {
        if !fs_mount::mounted() {
            crate::kprintln!(
                "[ pm   ] power      filesystem flush skipped: no AngelFS volume mounted"
            );
            return;
        }
        match fs_mount::flush() {
            Ok(()) => crate::kprintln!("[ pm   ] power      filesystem flushed"),
            Err(why) => crate::kprintln!("[ pm   ] power      filesystem flush failed: {}", why),
        }
    }

    /// Read the tables once, after `acpi::init`. Each step is logged so a
    /// failure on hardware names the table or object that refused.
    pub fn init() {
        unsafe { MAPPING = "not mapped" };
        let Some(fadt) = fadt_from_acpi() else {
            unsafe {
                FADT = None;
                S5 = None;
                STATUS = "no valid ACPI FADT";
            }
            crate::kprintln!("[ pm   ] power      unavailable: no valid ACPI FADT");
            return;
        };
        unsafe { FADT = Some(fadt) };
        if fadt.pm1b_control == 0 {
            crate::kprintln!(
                "[ pm   ] power      FADT PM1a {:#x} PM1b none | PM timer {:#x} len {} ({} bit)",
                fadt.pm1a_control,
                fadt.pm_timer_port,
                fadt.pm_timer_len,
                if fadt.pm_timer_64bit { 32 } else { 24 }
            );
        } else {
            crate::kprintln!(
                "[ pm   ] power      FADT PM1a {:#x} PM1b {:#x} | PM timer {:#x} len {} ({} bit)",
                fadt.pm1a_control,
                fadt.pm1b_control,
                fadt.pm_timer_port,
                fadt.pm_timer_len,
                if fadt.pm_timer_64bit { 32 } else { 24 }
            );
        }
        match fadt.reset {
            Some(register) => crate::kprintln!(
                "[ pm   ] power      reset {:#x} space {} width {} value {:#x}",
                register.address,
                register.address_space,
                register.bit_width,
                register.value
            ),
            None => crate::kprintln!("[ pm   ] power      reset none"),
        }
        match unsafe { load_s5(&fadt) } {
            Ok(selection) => {
                unsafe {
                    S5 = Some(selection);
                    STATUS = "ok";
                }
                if let Some(pm1b_sleep_type) = selection.pm1b_sleep_type {
                    crate::kprintln!(
                        "[ pm   ] power      S5 PM1a SLP_TYP {} PM1b SLP_TYP {} | {}",
                        selection.pm1a_sleep_type,
                        pm1b_sleep_type,
                        unsafe { MAPPING }
                    );
                } else {
                    crate::kprintln!(
                        "[ pm   ] power      S5 PM1a SLP_TYP {} PM1b none | {}",
                        selection.pm1a_sleep_type,
                        unsafe { MAPPING }
                    );
                }
            }
            Err(why) => {
                unsafe {
                    S5 = None;
                    STATUS = why;
                }
                crate::kprintln!("[ pm   ] power      S5 unavailable: {}", why);
            }
        }
    }

    /// Switch the machine off through S5. The step order is deliberate:
    /// stop the other CPUs, flush AngelFS, disable interrupts, then program the
    /// PM1 blocks. A platform that ignores S5 after two seconds gets a
    /// controlled halt with the reason on the serial log, never a triple fault.
    pub fn shutdown() -> ! {
        crate::kprintln!("[ pm   ] power      shutdown requested");
        stop_other_cpus();
        flush_filesystem();
        interrupts::disable();
        crate::kprintln!("[ pm   ] power      interrupts disabled");
        let fadt = unsafe { FADT };
        let selection = unsafe { S5 };
        let (Some(fadt), Some(selection)) = (fadt, selection) else {
            crate::kprintln!(
                "[ pm   ] power      cannot power off: {}; controlled halt (press power button to turn off)",
                unsafe { STATUS }
            );
            interrupts::halt();
        };
        if let Some(sleep_type) = selection.pm1b_sleep_type {
            crate::kprintln!(
                "[ pm   ] power      S5 -> PM1b {:#x} (SLP_TYP {}, SLP_EN)",
                fadt.pm1b_control,
                sleep_type
            );
        }
        crate::kprintln!(
            "[ pm   ] power      S5 -> PM1a {:#x} (SLP_TYP {}, SLP_EN)",
            fadt.pm1a_control,
            selection.pm1a_sleep_type
        );
        unsafe { write_sleep(fadt, selection) };
        crate::kprintln!(
            "[ pm   ] power      waiting up to {} ms for S5",
            SHUTDOWN_WAIT_MS
        );
        let source = wait_ms(Some(&fadt), SHUTDOWN_WAIT_MS);
        crate::kprintln!(
            "[ pm   ] power      S5 ignored after {} ms ({}); controlled halt (press power button to turn off)",
            SHUTDOWN_WAIT_MS,
            source
        );
        interrupts::halt();
    }

    /// Restart the machine: the FADT reset register first, then the keyboard
    /// controller, then a triple fault.
    pub fn reboot() -> ! {
        crate::kprintln!("[ pm   ] power      reboot requested");
        interrupts::disable();
        crate::kprintln!("[ pm   ] power      interrupts disabled");
        let fadt = unsafe { FADT };
        if let Some(fadt) = fadt {
            if let Some(register) = fadt.reset {
                crate::kprintln!(
                    "[ pm   ] power      reset register {:#x} space {} width {} value {:#x}",
                    register.address,
                    register.address_space,
                    register.bit_width,
                    register.value
                );
                match unsafe { write_reset(register) } {
                    Ok(()) => {
                        let source = wait_ms(Some(&fadt), RESET_WAIT_MS);
                        crate::kprintln!(
                            "[ pm   ] power      reset register ignored after {} ms ({})",
                            RESET_WAIT_MS,
                            source
                        );
                    }
                    Err(why) => crate::kprintln!("[ pm   ] power      reset register refused: {}", why),
                }
            } else {
                crate::kprintln!("[ pm   ] power      FADT has no reset register");
            }
        } else {
            crate::kprintln!("[ pm   ] power      no valid FADT; skipping reset register");
        }
        crate::kprintln!("[ pm   ] power      keyboard controller reset (0x64 <- 0xfe)");
        unsafe { keyboard_reset() };
        if let Some(fadt) = fadt {
            let source = wait_ms(Some(&fadt), RESET_WAIT_MS);
            crate::kprintln!(
                "[ pm   ] power      keyboard reset ignored after {} ms ({}); triple fault",
                RESET_WAIT_MS,
                source
            );
        } else {
            let source = wait_ms(None, RESET_WAIT_MS);
            crate::kprintln!(
                "[ pm   ] power      keyboard reset ignored after {} ms ({}); triple fault",
                RESET_WAIT_MS,
                source
            );
        }
        triple_fault();
    }
}

#[cfg(not(test))]
pub use machine::{init, reboot, shutdown};
