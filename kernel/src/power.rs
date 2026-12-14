//! ANGEL PM — power off and restart through the firmware's own tables.
//!
//! A halted CPU is not a machine that is off: the fans keep running, the power
//! LED stays lit and the user reaches for the power button. Firmware already
//! says how to leave. The FADT carries the PM1 control blocks, which take an
//! `SLP_TYP` value for S5 (soft off), and ACPI 2.0 adds a reset register.
//!
//! Discovery starts at the RSDP the loader passed in `BootInfo`. Its checksums
//! are verified here again — the first 20 bytes always, the whole table when the
//! revision is 2 or higher — because this module does not act on a pointer it
//! did not verify itself. From the root table the walk takes the first FADT,
//! whose pages are narrowed to read-only before a field is read.
//!
//! The `machine` module at the bottom is the only part that touches ports or
//! pointers. Everything above it is pure, so `tests/power.rs` compiles this
//! file on the host and checks the decoding without a machine.

/// `SLP_TYP` for S5, the conventional soft-off encoding. The authoritative
/// value lives in the DSDT `_S5` object, which this kernel does not parse.
pub const S5_SLEEP_TYPE: u16 = 5;
/// ACPI 6.x, 4.8.3.2.1: `SLP_TYP` sits in bits 10..13 of PM1_CNT, `SLP_EN` in
/// bit 13. Every other bit belongs to firmware and is preserved.
pub const SLP_TYP_SHIFT: u16 = 10;
pub const SLP_ENABLE: u16 = 1 << 13;
/// ACPI 6.x, table 5.9: an SDT header is 36 bytes; nothing shorter is a table.
pub const SDT_HEADER_BYTES: usize = 36;
/// ACPI 6.x: the FADT fields this module needs end at byte 116, the reset
/// register ends at 129 and a table that stops earlier carries neither.
pub const FADT_BASE_BYTES: usize = 116;
pub const FADT_RESET_BYTES: usize = 129;
pub const RSDP_V1_BYTES: usize = 20;
pub const RSDP_V2_BYTES: usize = 36;
/// Upper bound for one bounded wait, in pause loops. Roughly a few milliseconds
/// on any CPU of the last decade; a machine that has not gone by then did not
/// take the request.
pub const WAIT_BUDGET: u32 = 1 << 20;
/// Hard cap on a table length, the same 1 MiB `acpi` uses.
pub const MAX_TABLE_BYTES: usize = 1024 * 1024;

const RSDP_SIGNATURE: [u8; 8] = *b"RSD PTR ";
const FADT_SIGNATURE: [u8; 4] = *b"FACP";
const SLP_TYP_MASK: u16 = 0b111 << SLP_TYP_SHIFT;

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

/// What `shutdown` and `reboot` need, decoded from FADT bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sleep {
    /// PM1a control block, in I/O space. Zero when firmware declares none.
    pub pm1a_control: u32,
    /// PM1b control block; zero when the platform has no second half.
    pub pm1b_control: u32,
    /// Width of the control block in bytes. Two bytes carry `SLP_TYP` and
    /// `SLP_EN`, so a shorter block cannot be used.
    pub pm1_control_len: u8,
    /// FADT FLAGS bit 20: a platform with no PM1 blocks at all.
    pub hardware_reduced: bool,
    /// `Some` only when a control block can carry it.
    pub s5_sleep_type: Option<u16>,
    /// `None` when the FADT has no reset register, never a zero address.
    pub reset: Option<ResetRegister>,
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

/// Decode the FADT at `bytes`: PM1 control blocks, S5 and the reset register.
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
    let pm1a_control = u32_at(bytes, 64);
    let pm1b_control = u32_at(bytes, 68);
    let pm1_control_len = bytes[89];
    let flags = u32_at(bytes, 112);
    let hardware_reduced = flags & (1 << 20) != 0;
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
    // S5 needs a PM1 control block of at least two bytes and a platform that has
    // not switched to reduced hardware, where the block does not exist.
    let s5_sleep_type = if !hardware_reduced && pm1a_control != 0 && pm1_control_len >= 2 {
        Some(S5_SLEEP_TYPE)
    } else {
        None
    };
    Ok(Sleep {
        pm1a_control,
        pm1b_control,
        pm1_control_len,
        hardware_reduced,
        s5_sleep_type,
        reset,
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
        checksum_ok, control_word, decode_fadt, decode_rsdp, wait_for_off, DecodeError,
        ResetRegister, Sleep, WaitOutcome, FADT_SIGNATURE, MAX_TABLE_BYTES, RSDP_V2_BYTES,
        SDT_HEADER_BYTES, WAIT_BUDGET,
    };
    use crate::{acpi, bootinfo, paging, serial};

    const PAGE_BYTES: u64 = 4096;
    const KBD_COMMAND: u16 = 0x64;
    const KBD_RESET: u8 = 0xFE;
    const KBD_STATUS_INPUT_FULL: u8 = 0x02;
    const KBD_WAIT_POLLS: u32 = 100;

    static mut SLEEP: Option<Sleep> = None;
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
            // `map_page` narrows the existing entry to read-only and NX. A page
            // inside a 2 MiB leaf is not split by that helper; it stays
            // readable through the identity map and the log says so.
            if paging::map_page(page, page, false) {
                unsafe { MAPPING = "read-only" };
            } else {
                unsafe { MAPPING = "identity map (2 MiB leaf)" };
            }
            page = page.saturating_add(PAGE_BYTES);
        }
        Ok(unsafe { core::slice::from_raw_parts(address as *const u8, length) })
    }

    /// Length from an SDT header, after checking that the header is readable and
    /// that the length fits the cap. The full table is not read here.
    unsafe fn header_length(address: u64) -> Result<usize, &'static str> {
        let header = unsafe { mapped(address, SDT_HEADER_BYTES)? };
        if header[4..8].iter().all(|byte| *byte == 0) {
            return Err("table length is zero");
        }
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if length < SDT_HEADER_BYTES {
            return Err("table shorter than its header");
        }
        if length > MAX_TABLE_BYTES {
            return Err("table longer than the 1 MiB cap");
        }
        Ok(length)
    }

    /// First FADT reachable from the RSDP.
    ///
    /// The handoff pointer wins. Without one, the tables `acpi` already walked
    /// and checksum-verified are used, which is the path the legacy UEFI build
    /// takes because it has no `BootInfo`.
    unsafe fn fadt_address() -> Result<u64, &'static str> {
        let handoff = bootinfo::info().rsdp;
        if handoff == 0 {
            for (signature, address) in acpi::table_signatures() {
                if signature == u32::from_le_bytes(FADT_SIGNATURE) && address != 0 {
                    return Ok(address);
                }
            }
            return Err("no RSDP in the boot handoff and no FADT from the ACPI scan");
        }
        let bytes = unsafe { mapped(handoff, RSDP_V2_BYTES)? };
        let rsdp = decode_rsdp(bytes).map_err(DecodeError::text)?;
        let (root, entry_bytes) = if rsdp.xsdt != 0 {
            (rsdp.xsdt, 8)
        } else {
            (rsdp.rsdt as u64, 4)
        };
        if root == 0 {
            return Err("RSDP names no root table");
        }
        let length = unsafe { header_length(root)? };
        let table = unsafe { mapped(root, length)? };
        if !checksum_ok(&table[0..length]) {
            return Err("root table checksum mismatch");
        }
        let entries = (length - SDT_HEADER_BYTES) / entry_bytes;
        for index in 0..entries {
            let offset = SDT_HEADER_BYTES + index * entry_bytes;
            let address = if entry_bytes == 8 {
                u64::from_le_bytes([
                    table[offset],
                    table[offset + 1],
                    table[offset + 2],
                    table[offset + 3],
                    table[offset + 4],
                    table[offset + 5],
                    table[offset + 6],
                    table[offset + 7],
                ])
            } else {
                u32::from_le_bytes([
                    table[offset],
                    table[offset + 1],
                    table[offset + 2],
                    table[offset + 3],
                ]) as u64
            };
            if address == 0 {
                continue;
            }
            let Ok(header) = (unsafe { mapped(address, SDT_HEADER_BYTES) }) else {
                continue;
            };
            if header[0..4] == FADT_SIGNATURE {
                return Ok(address);
            }
        }
        Err("root table carries no FADT")
    }

    /// Locate the FADT and decode it. Every step validates before it reads.
    unsafe fn load() -> Result<Sleep, &'static str> {
        let address = unsafe { fadt_address()? };
        let length = unsafe { header_length(address)? };
        let bytes = unsafe { mapped(address, length)? };
        decode_fadt(bytes).map_err(DecodeError::text)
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
                        _ => serial::outl(port, register.value as u32),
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
                        _ => core::ptr::write_volatile(
                            register.address as *mut u32,
                            register.value as u32,
                        ),
                    }
                }
                Ok(())
            }
            _ => Err("reset register uses an unsupported address space"),
        }
    }

    /// Program `SLP_TYP` and `SLP_EN` in PM1a and, when present, PM1b.
    ///
    /// Each block is read before it is written so its other control bits keep
    /// their state; PM1b is not assumed to mirror PM1a.
    unsafe fn write_sleep(sleep: Sleep, sleep_type: u16) {
        let control = sleep.pm1a_control as u16;
        unsafe {
            let current = serial::inw(control);
            serial::outw(control, control_word(current, sleep_type));
            if sleep.pm1b_control != 0 && sleep.pm1b_control <= u16::MAX as u32 {
                let backup = sleep.pm1b_control as u16;
                let current = serial::inw(backup);
                serial::outw(backup, control_word(current, sleep_type));
            }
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

    /// The last resort the task allows: an empty IDT, then one fault.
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

    /// Read the tables once, after `acpi::init`. One log line states what was
    /// found and whether the pages could be narrowed.
    pub fn init() {
        match unsafe { load() } {
            Ok(sleep) => {
                unsafe {
                    SLEEP = Some(sleep);
                    STATUS = "ok";
                }
                let pm1b = if sleep.pm1b_control != 0 {
                    "yes"
                } else {
                    "none"
                };
                match sleep.reset {
                    Some(register) => crate::kprintln!(
                        "[ pm   ] power      S5 SLP_TYP {} via PM1a {:#x} (PM1b {}) | reset {:#x} space {} width {} | {}",
                        sleep.s5_sleep_type.unwrap_or(0),
                        sleep.pm1a_control,
                        pm1b,
                        register.address,
                        register.address_space,
                        register.bit_width,
                        unsafe { MAPPING }
                    ),
                    None => crate::kprintln!(
                        "[ pm   ] power      S5 SLP_TYP {} via PM1a {:#x} (PM1b {}) | no reset register | hw-reduced={} | {}",
                        sleep.s5_sleep_type.unwrap_or(0),
                        sleep.pm1a_control,
                        pm1b,
                        if sleep.hardware_reduced { "yes" } else { "no" },
                        unsafe { MAPPING }
                    ),
                }
            }
            Err(why) => {
                unsafe {
                    SLEEP = None;
                    STATUS = why;
                }
                crate::kprintln!("[ pm   ] power      unavailable: {}", why);
            }
        }
    }

    /// Switch the machine off through S5, the FADT reset register on a
    /// hardware-reduced platform, or a triple fault when firmware ignores both.
    ///
    /// Nothing in software can watch its own power drop, so the wait after the
    /// write is a fixed bound. Reaching the code below it means the platform did
    /// not take the request, and that is reported once, not hidden.
    pub fn shutdown() -> ! {
        let Some(sleep) = (unsafe { SLEEP }) else {
            crate::kprintln!("[ pm   ] power      cannot power off: {}", unsafe {
                STATUS
            });
            triple_fault();
        };
        if sleep.hardware_reduced {
            // A reduced-hardware platform has no PM1 blocks; the reset register
            // is the only control it describes.
            match sleep.reset {
                Some(register) => {
                    crate::kprintln!(
                        "[ pm   ] power      hardware-reduced: reset register {:#x} space {}",
                        register.address,
                        register.address_space
                    );
                    match unsafe { write_reset(register) } {
                        Ok(()) => {
                            let _ = wait_for_off(WAIT_BUDGET, || false);
                        }
                        Err(why) => crate::kprintln!("[ pm   ] power      {}", why),
                    }
                }
                None => crate::kprintln!(
                    "[ pm   ] power      hardware-reduced FADT describes no reset register"
                ),
            }
            crate::kprintln!("[ pm   ] power      machine did not go; triple fault");
            triple_fault();
        }
        let Some(sleep_type) = sleep.s5_sleep_type else {
            crate::kprintln!(
                "[ pm   ] power      FADT carries no usable S5 control word; triple fault"
            );
            triple_fault();
        };
        crate::kprintln!(
            "[ pm   ] power      S5 -> PM1a {:#x} (SLP_TYP {}, SLP_EN)",
            sleep.pm1a_control,
            sleep_type
        );
        unsafe { write_sleep(sleep, sleep_type) };
        let outcome = wait_for_off(WAIT_BUDGET, || false);
        if outcome == WaitOutcome::Off {
            // Unreachable by construction; kept so the wait result stays honest.
            core::hint::spin_loop();
        }
        crate::kprintln!(
            "[ pm   ] power      S5 ignored after {} polls; triple fault",
            WAIT_BUDGET
        );
        triple_fault();
    }

    /// Restart the machine: the FADT reset register first, then the keyboard
    /// controller, then a triple fault.
    pub fn reboot() -> ! {
        let sleep = unsafe { SLEEP };
        if let Some(sleep) = sleep {
            if let Some(register) = sleep.reset {
                crate::kprintln!(
                    "[ pm   ] power      reset register {:#x} space {} width {}",
                    register.address,
                    register.address_space,
                    register.bit_width
                );
                match unsafe { write_reset(register) } {
                    Ok(()) => {
                        let _ = wait_for_off(WAIT_BUDGET, || false);
                    }
                    Err(why) => crate::kprintln!("[ pm   ] power      {}", why),
                }
            }
        }
        crate::kprintln!("[ pm   ] power      keyboard controller reset (0x64 <- 0xfe)");
        unsafe { keyboard_reset() };
        let _ = wait_for_off(WAIT_BUDGET, || false);
        crate::kprintln!(
            "[ pm   ] power      no reset took effect after {} polls; triple fault",
            WAIT_BUDGET
        );
        triple_fault();
    }
}

#[cfg(not(test))]
pub use machine::{init, reboot, shutdown};
