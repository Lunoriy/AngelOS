//! ANGEL PCI — PCI/PCIe configuration-space discovery.
//!
//! The ACPI MCFG table gives the ECAM window. AngelOS maps exactly one 4 KiB
//! configuration page per function as uncached MMIO, reads the standard header,
//! and records BARs and MSI/MSI-X/PCIe capabilities. Without MCFG (or without
//! ACPI at all) the same enumeration runs through the legacy 0xCF8/0xCFC
//! mechanism, so an older board still gets a device list.
//!
//! Enumeration is read-only: it never writes a BAR, never enables a device and
//! never programs an interrupt. That makes it safe on firmware that is still
//! the only owner of the bus, and it is the prerequisite for NVMe, AHCI,
//! Ethernet and GPU work.

use core::ptr;

use crate::{acpi, interrupts, paging, sync::SpinLock};

pub const MAX_DEVICES: usize = 128;
const CONFIG_BYTES: u64 = 4096;
const INVALID_VENDOR: u16 = 0xFFFF;
const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;
static CONFIG_PORTS: SpinLock<()> = SpinLock::new(());

#[derive(Clone, Copy)]
pub struct Device {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub header: u8,
    pub subsystem_vendor: u16,
    pub subsystem_id: u16,
    pub bars: [u64; 6],
    pub bar_io: [bool; 6],
    pub msi: bool,
    pub msix: bool,
    pub pcie: bool,
    pub interrupt_line: u8,
    pub interrupt_pin: u8,
}

impl Device {
    const EMPTY: Device = Device {
        bus: 0,
        device: 0,
        function: 0,
        vendor: 0,
        device_id: 0,
        class: 0,
        subclass: 0,
        prog_if: 0,
        header: 0,
        subsystem_vendor: 0,
        subsystem_id: 0,
        bars: [0; 6],
        bar_io: [false; 6],
        msi: false,
        msix: false,
        pcie: false,
        interrupt_line: 0,
        interrupt_pin: 0,
    };
}

#[derive(Clone, Copy)]
pub struct Report {
    pub ecam: bool,
    pub legacy: bool,
    pub segment: u16,
    pub start_bus: u8,
    pub end_bus: u8,
    pub buses_scanned: u32,
    pub functions: u32,
    pub devices: usize,
    pub mapped_pages: u32,
    pub config_failures: u32,
    pub truncated: bool,
    pub error: &'static str,
}

impl Report {
    const EMPTY: Report = Report {
        ecam: false,
        legacy: false,
        segment: 0,
        start_bus: 0,
        end_bus: 0,
        buses_scanned: 0,
        functions: 0,
        devices: 0,
        mapped_pages: 0,
        config_failures: 0,
        truncated: false,
        error: "not initialised",
    };
}

static mut DEVICES: [Device; MAX_DEVICES] = [Device::EMPTY; MAX_DEVICES];
static mut COUNT: usize = 0;
static mut REPORT: Report = Report::EMPTY;

pub fn info() -> Report {
    // SAFETY: written once during boot; afterwards copied out for diagnostics.
    unsafe { REPORT }
}

pub fn device(index: usize) -> Option<Device> {
    if index >= unsafe { COUNT } {
        return None;
    }
    Some(unsafe { DEVICES[index] })
}

/// One function's configuration access: either the mapped ECAM page or the
/// legacy configuration ports. `ecam == 0` selects the legacy path.
#[derive(Clone, Copy)]
struct Access {
    ecam: u64,
    bus: u8,
    device: u8,
    function: u8,
}

impl Access {
    const fn ecam(ecam: u64, bus: u8, device: u8, function: u8) -> Self {
        Access { ecam, bus, device, function }
    }

    const fn legacy(bus: u8, device: u8, function: u8) -> Self {
        Access { ecam: 0, bus, device, function }
    }

    fn address(self) -> u64 {
        config_address(self.ecam, self.bus, self.device, self.function)
    }

    fn read_u8(self, offset: u16) -> u8 {
        if self.ecam != 0 {
            return unsafe { read_u8(self.address(), offset) };
        }
        let aligned = offset & !3;
        let shift = (offset & 3) * 8;
        (legacy_read_u32(self.bus, self.device, self.function, aligned) >> shift) as u8
    }

    fn read_u16(self, offset: u16) -> u16 {
        if self.ecam != 0 {
            return unsafe { read_u16(self.address(), offset) };
        }
        if offset & 1 == 0 {
            let aligned = offset & !3;
            let value = legacy_read_u32(self.bus, self.device, self.function, aligned);
            return if offset & 3 == 0 {
                value as u16
            } else {
                (value >> 16) as u16
            };
        }
        (self.read_u8(offset) as u16) | ((self.read_u8(offset + 1) as u16) << 8)
    }

    fn read_u32(self, offset: u16) -> u32 {
        if self.ecam != 0 {
            return unsafe { read_u32(self.address(), offset) };
        }
        legacy_read_u32(self.bus, self.device, self.function, offset & !3)
    }
}

/// Read one byte from a function's configuration space. Uses ECAM when MCFG is
/// present and the page was mapped by `init`, legacy ports otherwise.
pub fn config_read_u8(device: &Device, offset: u16) -> Option<u8> {
    if offset >= CONFIG_BYTES as u16 {
        return None;
    }
    Some(config_access(device, offset)?.read_u8(offset))
}

/// Read one 16-bit word from a function's standard header. `offset` must be
/// 2-byte aligned and inside the configuration space (256 bytes on legacy PCI).
pub fn config_read_u16(device: &Device, offset: u16) -> Option<u16> {
    if offset % 2 != 0 || offset >= CONFIG_BYTES as u16 {
        return None;
    }
    Some(config_access(device, offset)?.read_u16(offset))
}

/// Read one 32-bit dword from a function's standard header.
pub fn config_read_u32(device: &Device, offset: u16) -> Option<u32> {
    if offset % 4 != 0 || offset >= CONFIG_BYTES as u16 {
        return None;
    }
    Some(config_access(device, offset)?.read_u32(offset))
}

/// Write one 32-bit dword to a function's standard header. Used by the native
/// display driver to size and assign unassigned BARs on a hot-plugged device.
pub fn config_write_u32(device: &Device, offset: u16, value: u32) -> bool {
    let acpi = acpi::info();
    if !acpi.valid || acpi.ecam_base == 0 || offset % 4 != 0 || offset >= CONFIG_BYTES as u16 - 3 {
        return false;
    }
    let address = config_address(acpi.ecam_base, device.bus, device.device, device.function);
    // SAFETY: `init` or `probe_function` mapped this function's ECAM page
    // writable and uncached, and the offset is 4-byte aligned inside it.
    unsafe { ptr::write_volatile((address + offset as u64) as *mut u32, value) }
    true
}

/// Write one 16-bit word without touching adjacent registers such as PCI
/// status, whose bits may be cleared by a write.
pub fn config_write_u16(device: &Device, offset: u16, value: u16) -> bool {
    if offset % 2 != 0 || offset >= CONFIG_BYTES as u16 {
        return false;
    }
    if info().legacy {
        return false;
    }
    write_config_word(device, offset, value)
}

/// Enable MMIO and DMA on a polled device before drivers start using PCI.
pub fn enable_polled_mmio(device: &Device) -> Option<u16> {
    let command = config_read_u16(device, 4)?;
    write_config_word(device, 4, command | 0x406).then_some(command)
}

pub fn restore_command(device: &Device, command: u16) {
    write_config_word(device, 4, command);
}

fn write_config_word(device: &Device, offset: u16, value: u16) -> bool {
    let Some(access) = config_access(device, offset) else {
        return false;
    };
    // SAFETY: the function was mapped by enumeration or a direct probe.
    unsafe {
        if access.ecam != 0 {
            ptr::write_volatile((access.address() + offset as u64) as *mut u16, value);
        } else {
            let flags = interrupts::irq_save();
            let ports = CONFIG_PORTS.lock();
            let address = legacy_address(device.bus, device.device, device.function, offset);
            crate::serial::outl(CONFIG_ADDRESS, address);
            crate::serial::outw(CONFIG_DATA + (offset & 2), value);
            drop(ports);
            interrupts::irq_restore(flags);
        }
    }
    true
}

fn config_access(device: &Device, offset: u16) -> Option<Access> {
    let acpi = acpi::info();
    if acpi.valid && acpi.ecam_base != 0 {
        Some(Access::ecam(acpi.ecam_base, device.bus, device.device, device.function))
    } else if offset < 256 {
        Some(Access::legacy(device.bus, device.device, device.function))
    } else {
        None
    }
}

fn config_address(ecam: u64, bus: u8, device: u8, function: u8) -> u64 {
    ecam
        + (bus as u64) * 1024 * 1024
        + (device as u64) * 32 * 1024
        + (function as u64) * CONFIG_BYTES
}

fn map_function(ecam: u64, bus: u8, device: u8, function: u8) -> bool {
    let address = config_address(ecam, bus, device, function);
    paging::map_mmio(address, CONFIG_BYTES as usize)
}

/// Legacy configuration cycle: bit 31 enables the cycle, bits 16-23 select the
/// bus, 11-15 the device, 8-10 the function and 2-7 the dword offset.
fn legacy_address(bus: u8, device: u8, function: u8, offset: u16) -> u32 {
    0x8000_0000u32
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | (offset as u32 & 0xFC)
}

fn legacy_read_u32(bus: u8, device: u8, function: u8, offset: u16) -> u32 {
    let address = legacy_address(bus, device, function, offset);
    // SAFETY: CPL0 port I/O to the architectural PCI configuration ports.
    let flags = interrupts::irq_save();
    let ports = CONFIG_PORTS.lock();
    let value = unsafe {
        crate::serial::outl(CONFIG_ADDRESS, address);
        crate::serial::inl(CONFIG_DATA)
    };
    drop(ports);
    interrupts::irq_restore(flags);
    value
}

unsafe fn read_u8(address: u64, offset: u16) -> u8 {
    unsafe { ptr::read_volatile((address + offset as u64) as *const u8) }
}

unsafe fn read_u16(address: u64, offset: u16) -> u16 {
    let low = unsafe { read_u8(address, offset) } as u16;
    let high = unsafe { read_u8(address, offset + 1) } as u16;
    low | high << 8
}

unsafe fn read_u32(address: u64, offset: u16) -> u32 {
    let mut value = 0u32;
    let mut index = 0u16;
    while index < 4 {
        value |= (unsafe { read_u8(address, offset + index) } as u32) << (index * 8);
        index += 1;
    }
    value
}

fn read_bars(access: &Access) -> ([u64; 6], [bool; 6]) {
    let mut bars = [0u64; 6];
    let mut io = [false; 6];
    let mut index = 0usize;
    while index < 6 {
        let offset = 0x10 + (index as u16) * 4;
        let raw = access.read_u32(offset);
        let is_io = raw & 1 != 0;
        io[index] = is_io;
        if !is_io && (raw >> 1) & 3 == 2 && index < 5 {
            // 64-bit MMIO BAR: the next slot holds the upper half.
            let high = access.read_u32(offset + 4);
            bars[index] = ((raw as u64) & !0xF) | ((high as u64) << 32);
            index += 1;
            bars[index] = 0;
            io[index] = false;
        } else {
            bars[index] = if is_io {
                (raw as u64) & !0x3
            } else {
                (raw as u64) & !0xF
            };
        }
        index += 1;
    }
    (bars, io)
}

fn read_capabilities(access: &Access) -> (bool, bool, bool) {
    let status = access.read_u16(0x06);
    if status & 0x10 == 0 {
        return (false, false, false);
    }
    let mut pointer = access.read_u8(0x34) & 0xFC;
    let mut msi = false;
    let mut msix = false;
    let mut pcie = false;
    for _ in 0..48 {
        if pointer < 0x40 || pointer > 0xFC {
            break;
        }
        let id = access.read_u8(pointer as u16);
        let next = access.read_u8(pointer as u16 + 1) & 0xFC;
        match id {
            0x05 => msi = true,
            0x10 => pcie = true,
            0x11 => msix = true,
            _ => {}
        }
        if next == 0 || next == pointer || next <= pointer {
            break;
        }
        pointer = next;
    }
    (msi, msix, pcie)
}

fn read_function(access: &Access) -> Option<Device> {
    let vendor = access.read_u16(0x00);
    if vendor == INVALID_VENDOR {
        return None;
    }
    let header = access.read_u8(0x0E);
    let class = access.read_u8(0x0B);
    let subclass = access.read_u8(0x0A);
    let prog_if = access.read_u8(0x09);
    let subsystem_vendor = access.read_u16(0x2C);
    let subsystem_id = access.read_u16(0x2E);
    let (bars, bar_io) = read_bars(access);
    let (msi, msix, pcie) = read_capabilities(access);
    Some(Device {
        bus: access.bus,
        device: access.device,
        function: access.function,
        vendor,
        device_id: access.read_u16(0x02),
        class,
        subclass,
        prog_if,
        header,
        subsystem_vendor,
        subsystem_id,
        bars,
        bar_io,
        msi,
        msix,
        pcie,
        interrupt_line: access.read_u8(0x3C),
        interrupt_pin: access.read_u8(0x3D),
    })
}

fn record_function(access: &Access, count: &mut usize, truncated: &mut bool) {
    if let Some(found) = read_function(access) {
        if *count < MAX_DEVICES {
            // SAFETY: single-threaded boot path; `count` stays in bounds.
            unsafe { DEVICES[*count] = found };
            *count += 1;
        } else {
            *truncated = true;
        }
    }
}

/// Enumerate through the MCFG ECAM window: map one page per function, then read
/// the standard header.
fn init_ecam(ecam: u64, start_bus: u8, end_bus: u8, report: &mut Report) -> usize {
    let mut count = 0usize;
    for bus in start_bus..=end_bus {
        report.buses_scanned += 1;
        for device in 0..32u8 {
            if !map_function(ecam, bus, device, 0) {
                report.config_failures += 1;
                continue;
            }
            report.mapped_pages += 1;
            let first = Access::ecam(ecam, bus, device, 0);
            if first.read_u16(0x00) == INVALID_VENDOR {
                continue;
            }
            let header = first.read_u8(0x0E);
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                if function != 0 {
                    if !map_function(ecam, bus, device, function) {
                        report.config_failures += 1;
                        continue;
                    }
                    report.mapped_pages += 1;
                }
                report.functions += 1;
                let access = Access::ecam(ecam, bus, device, function);
                record_function(&access, &mut count, &mut report.truncated);
            }
        }
    }
    count
}

/// Enumerate through 0xCF8/0xCFC. Bus 0 is always scanned; higher buses are
/// scanned too because a bridge can hide the only interesting device there.
fn init_legacy(report: &mut Report) -> usize {
    let mut count = 0usize;
    for bus in 0..=255u8 {
        report.buses_scanned += 1;
        for device in 0..32u8 {
            let first = Access::legacy(bus, device, 0);
            if first.read_u16(0x00) == INVALID_VENDOR {
                continue;
            }
            let header = first.read_u8(0x0E);
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                report.functions += 1;
                let access = Access::legacy(bus, device, function);
                record_function(&access, &mut count, &mut report.truncated);
            }
        }
    }
    count
}

/// Enumerate PCI/PCIe functions. ECAM is preferred; without MCFG the legacy
/// configuration ports are used. Returns a report for the boot log; failures
/// are recorded, not fatal.
pub fn init() -> Report {
    let acpi = acpi::info();
    let mut report = Report {
        ecam: acpi.valid && acpi.ecam_base != 0,
        segment: acpi.ecam_segment,
        start_bus: acpi.ecam_start_bus,
        end_bus: acpi.ecam_end_bus,
        error: "",
        ..Report::EMPTY
    };

    let count = if report.ecam && acpi.ecam_end_bus >= acpi.ecam_start_bus {
        init_ecam(acpi.ecam_base, acpi.ecam_start_bus, acpi.ecam_end_bus, &mut report)
    } else {
        report.ecam = false;
        report.legacy = true;
        report.segment = 0;
        report.start_bus = 0;
        report.end_bus = 255;
        init_legacy(&mut report)
    };

    report.devices = count;
    if count == 0 {
        report.error = if report.legacy {
            "no PCI functions on the legacy configuration ports"
        } else {
            "ECAM window contains no PCI functions"
        };
    }
    unsafe {
        COUNT = count;
        REPORT = report;
    }
    report
}

/// Probe one function by address, mapping its ECAM page when ECAM is
/// available. Used by native output discovery to notice a function that was
/// hot-plugged after the boot-time enumeration.
pub fn probe_function(bus: u8, device: u8, function: u8) -> Option<Device> {
    let acpi = acpi::info();
    if acpi.valid && acpi.ecam_base != 0 {
        if !map_function(acpi.ecam_base, bus, device, function) {
            return None;
        }
        read_function(&Access::ecam(acpi.ecam_base, bus, device, function))
    } else {
        read_function(&Access::legacy(bus, device, function))
    }
}

pub fn pin_name(pin: u8) -> &'static str {
    match pin {
        1 => "A",
        2 => "B",
        3 => "C",
        4 => "D",
        _ => "none",
    }
}

pub fn class_name(class: u8, subclass: u8) -> &'static str {
    match class {
        0x01 => match subclass {
            0x06 => "mass-storage/SATA",
            0x08 => "mass-storage/NVMe",
            _ => "mass-storage",
        },
        0x02 => "network",
        0x03 => "display",
        0x04 => "multimedia",
        0x06 => "bridge",
        0x0C => "serial-bus",
        _ => "other",
    }
}

pub fn bar_text(device: &Device, index: usize) -> &'static str {
    if index >= 6 || device.bars[index] == 0 {
        "none"
    } else if device.bar_io[index] {
        "io"
    } else {
        "mmio"
    }
}
