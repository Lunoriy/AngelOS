//! Kernel side of the native bochs-display output driver.
//!
//! The policy lives in `gfx::output` and is host-tested; this module only maps
//! the two PCI BARs, provides volatile register access, enables memory decode
//! and scans the bus for bochs-display functions. QEMU's bochs-display has a
//! 16 MiB VRAM BAR0 (x8r8g8b8, little endian) and a 4 KiB register BAR2.

use alloc::vec::Vec;

use super::output::*;
use super::Framebuffer;
use crate::acpi;
use crate::pci::{self, Device};
use crate::paging;

const BAR_MMIO_BYTES: usize = 4096;

/// Volatile MMIO access to one bochs-display register window.
pub struct MmioBochs {
    pub bar0: u64,
    pub bar2: u64,
}

impl BochsBus for MmioBochs {
    fn read8(&mut self, offset: u64) -> u8 {
        // SAFETY: `open` mapped the 4 KiB BAR2 uncached; all callers use
        // offsets inside the EDID/VBE/QEXT register window.
        unsafe { core::ptr::read_volatile((self.bar2 + offset) as *const u8) }
    }

    fn read16(&mut self, offset: u64) -> u16 {
        // SAFETY: 2-byte aligned register access inside the mapped BAR2.
        unsafe { core::ptr::read_volatile((self.bar2 + offset) as *const u16) }
    }

    fn read32(&mut self, offset: u64) -> u32 {
        // SAFETY: 4-byte aligned register access inside the mapped BAR2.
        unsafe { core::ptr::read_volatile((self.bar2 + offset) as *const u32) }
    }

    fn write16(&mut self, offset: u64, value: u16) {
        // SAFETY: 2-byte aligned register access inside the mapped BAR2.
        unsafe { core::ptr::write_volatile((self.bar2 + offset) as *mut u16, value) }
    }

    fn write32(&mut self, offset: u64, value: u32) {
        // SAFETY: 4-byte aligned register access inside the mapped BAR2.
        unsafe { core::ptr::write_volatile((self.bar2 + offset) as *mut u32, value) }
    }
}

/// A probed, mapped bochs-display function.
pub struct BochsDevice {
    pub pci: Device,
    pub bus: MmioBochs,
    pub info: BochsInfo,
    pub vram_base: u64,
    pub mem_base: u64,
    pub assigned_bars: bool,
}

/// True while the function still answers with the bochs-display ID; a removed
/// PCIe function reads as all ones.
pub fn present(device: &Device) -> bool {
    pci::config_read_u16(device, 0) == Some(PCI_VENDOR_QEMU)
        && pci::config_read_u16(device, 2) == Some(PCI_DEVICE_QEMU_VGA)
}

fn enable_memory(device: &Device) -> bool {
    let Some(command) = pci::config_read_u16(device, 0x04) else {
        return false;
    };
    if command & 0x2 == 0 && !pci::config_write_u16(device, 0x04, command | 0x6) {
        return false;
    }
    true
}

fn bar_size(device: &Device, offset: u16) -> Option<u32> {
    let original = pci::config_read_u32(device, offset)?;
    if original & 1 != 0 || original & 0x6 == 0x4 {
        return None;
    }
    if !pci::config_write_u32(device, offset, 0xFFFF_FFFF) {
        return None;
    }
    let mask = pci::config_read_u32(device, offset)?;
    if !pci::config_write_u32(device, offset, original) {
        return None;
    }
    let bits = mask & !0xF;
    if bits == 0 {
        return None;
    }
    Some(bits.wrapping_neg())
}

fn used_mmio() -> Vec<(u64, u64)> {
    let mut used = Vec::new();
    let mut index = 0;
    while let Some(device) = pci::device(index) {
        index += 1;
        for slot in 0..6 {
            if device.bar_io[slot] || device.bars[slot] == 0 {
                continue;
            }
            let base = device.bars[slot] & !0xF_FFFF;
            used.push((base, base.saturating_add(0x20_0000)));
        }
        if device.header & 0x7F == 1 {
            if let (Some(base), Some(limit)) = (pci::config_read_u16(&device, 0x20),
                pci::config_read_u16(&device, 0x22)) {
                let start = ((base & 0xFFF0) as u64) << 16;
                let end = (((limit & 0xFFF0) as u64) << 16) | 0xFFFFF;
                if end >= start {
                    used.push((start, end + 1));
                }
            }
        }
    }
    let info = acpi::info();
    if info.valid && info.ecam_base != 0 {
        let buses = (info.ecam_end_bus as u64).saturating_sub(info.ecam_start_bus as u64) + 1;
        used.push((info.ecam_base, info.ecam_base.saturating_add(buses * 0x10_0000)));
    }
    used
}

fn free_mmio(size: u32, used: &[(u64, u64)], low: u64, high: u64) -> Option<u64> {
    let size = (size as u64).max(0x1000);
    let align = size.next_power_of_two();
    let mut base = low.saturating_add(align - 1) & !(align - 1);
    while base.saturating_add(size) <= high {
        let end = base + size;
        if !used.iter().any(|(start, finish)| base < *finish && *start < end) {
            return Some(base);
        }
        base = base.saturating_add(align);
    }
    None
}

/// Memory window a PCI/PCIe bridge forwards for its secondary bus. A function
/// hot-plugged behind a root port can only use addresses inside this window.
fn bridge_for(bus: u8) -> Option<(Device, u64, u64)> {
    let mut index = 0;
    while let Some(bridge) = pci::device(index) {
        index += 1;
        if bridge.header & 0x7F != 1 {
            continue;
        }
        if pci::config_read_u8(&bridge, 0x19) != Some(bus) {
            continue;
        }
        let base = pci::config_read_u16(&bridge, 0x20)? as u64;
        let limit = pci::config_read_u16(&bridge, 0x22)? as u64;
        let start = (base & 0xFFF0) << 16;
        let end = ((limit & 0xFFF0) << 16) | 0xFFFFF;
        if end > start && end - start >= 0xFFFF {
            return Some((bridge, start, end + 1));
        }
    }
    None
}

fn overlaps(used: &[(u64, u64)], start: u64, end: u64) -> bool {
    used.iter().any(|(used_start, used_end)| start < *used_end && *used_start < end)
}

/// Grow the bridge window so it covers `start..end` (1 MiB granularity) and
/// returns the final exclusive window end.
fn grow_bridge_window(bridge: &Device, start: u64, end: u64) -> Option<u64> {
    let base_reg = (((start >> 16) & 0xFFF0) as u16);
    let end_aligned = (end.saturating_add(0xF_FFFF)) & !0xF_FFFF;
    if end_aligned == 0 || end_aligned > 0x1_0000_0000 {
        return None;
    }
    let limit_reg = ((((end_aligned - 1) >> 16) & 0xFFF0) as u16);
    if !pci::config_write_u16(bridge, 0x20, base_reg)
        || !pci::config_write_u16(bridge, 0x22, limit_reg)
    {
        return None;
    }
    let command = pci::config_read_u16(bridge, 0x04)?;
    if command & 0x2 == 0 && !pci::config_write_u16(bridge, 0x04, command | 0x2) {
        return None;
    }
    let read_base = (pci::config_read_u16(bridge, 0x20)? & 0xFFF0) as u64;
    let read_limit = (pci::config_read_u16(bridge, 0x22)? & 0xFFF0) as u64;
    if (read_base << 16) != (((base_reg & 0xFFF0) as u64) << 16)
        || (read_limit << 16) != (((limit_reg & 0xFFF0) as u64) << 16)
    {
        return None;
    }
    Some(end_aligned)
}

/// A PCIe function hot-plugged after firmware boot has no BAR assignment. Size
/// its two bochs-display BARs and place them in a free 32-bit MMIO gap.
fn assign_bars(device: &mut Device) -> bool {
    if device.bar_io[0] || device.bar_io[2] {
        return false;
    }
    let Some(vram_size) = bar_size(device, 0x10) else { return false; };
    let Some(mmio_size) = bar_size(device, 0x18) else { return false; };
    if vram_size > 64 * 1024 * 1024 || mmio_size > 64 * 1024 * 1024 {
        return false;
    }
    let Some((bridge, window_start, _window_end)) = bridge_for(device.bus) else {
        return false;
    };
    let mut used = used_mmio();
    let span = vram_size as u64 + mmio_size as u64;
    let align = (vram_size as u64).max(0x10_0000);
    let mut vram_base = 0u64;
    let mut mmio_base = 0u64;
    let mut found = false;
    let mut base = (window_start.saturating_add(align - 1)) & !(align - 1);
    while base.saturating_add(span) <= 0xFE00_0000 {
        let end = base + span;
        let new_end = (end.saturating_add(0xF_FFFF)) & !0xF_FFFF;
        if !overlaps(&used, base, new_end) {
            let Some(window_end) = grow_bridge_window(&bridge, base, end) else {
                return false;
            };
            if let Some(v) = free_mmio(vram_size, &used, base, window_end) {
                used.push((v, v + vram_size as u64));
                if let Some(m) = free_mmio(mmio_size, &used, base, window_end) {
                    vram_base = v;
                    mmio_base = m;
                    found = true;
                    break;
                }
            }
        }
        base += align.max(0x10_0000);
    }
    if !found {
        return false;
    }
    if !pci::config_write_u32(device, 0x10, vram_base as u32 | 0x8)
        || !pci::config_write_u32(device, 0x18, mmio_base as u32)
    {
        return false;
    }
    let read_vram = pci::config_read_u32(device, 0x10).unwrap_or(0) & !0xF;
    let read_mmio = pci::config_read_u32(device, 0x18).unwrap_or(0) & !0xF;
    if read_vram as u64 != vram_base || read_mmio as u64 != mmio_base {
        return false;
    }
    device.bars[0] = vram_base;
    device.bars[2] = mmio_base;
    device.bar_io[0] = false;
    device.bar_io[2] = false;
    true
}

/// Enable the function, map BAR2 and BAR0 and probe the bochs registers.
pub fn open(mut device: Device) -> Result<BochsDevice, BochsError> {
    if device.bar_io[0] || device.bar_io[2] {
        return Err(BochsError::Unmapped);
    }
    let mut assigned_bars = false;
    let mut bar0 = device.bars[0] & !0xF;
    let mut bar2 = device.bars[2] & !0xF;
    if bar0 == 0 || bar2 == 0 {
        if !assign_bars(&mut device) {
            return Err(BochsError::Unmapped);
        }
        assigned_bars = true;
        bar0 = device.bars[0] & !0xF;
        bar2 = device.bars[2] & !0xF;
    }
    if bar0 == 0 || bar2 == 0 {
        return Err(BochsError::Unmapped);
    }
    if !enable_memory(&device) {
        return Err(BochsError::Unmapped);
    }
    if !paging::map_mmio(bar2, BAR_MMIO_BYTES) {
        return Err(BochsError::Unmapped);
    }
    let mut bus = MmioBochs { bar0, bar2 };
    let info = probe_bochs(&mut bus)?;
    let bytes = usize::try_from(info.vram_bytes).map_err(|_| BochsError::Unmapped)?;
    if !paging::map_mmio(bar0, bytes) {
        return Err(BochsError::Unmapped);
    }
    // Keep the device fields fresh after the command write.
    if let (Some(vendor), Some(id)) = (pci::config_read_u16(&device, 0), pci::config_read_u16(&device, 2)) {
        device.vendor = vendor;
        device.device_id = id;
    }
    Ok(BochsDevice { pci: device, bus, info, vram_base: bar0, mem_base: bar2, assigned_bars })
}

impl BochsDevice {
    /// Framebuffer geometry for the 32-bit little-endian bochs scanout.
    pub fn framebuffer(&self, mode: Mode) -> Option<Framebuffer> {
        if !mode.valid() || mode.bytes_32()? > self.info.vram_bytes {
            return None;
        }
        Some(Framebuffer {
            base: self.vram_base,
            stride: mode.width,
            format: 1,
            mask: [0; 3],
        })
    }
}

/// Enumerate bochs-display functions from the boot-time PCI table and open
/// every one of them. A device that does not probe is skipped.
pub fn open_all() -> Vec<BochsDevice> {
    let mut found: Vec<BochsDevice> = Vec::new();
    let mut index = 0;
    while let Some(device) = pci::device(index) {
        index += 1;
        if !is_bochs_display(device.vendor, device.device_id, device.class, device.subclass) {
            continue;
        }
        let mut duplicate = false;
        for entry in &found {
            if entry.pci.bus == device.bus && entry.pci.device == device.device
                && entry.pci.function == device.function {
                duplicate = true;
                break;
            }
        }
        if duplicate {
            continue;
        }
        if let Ok(opened) = open(device) {
            found.push(opened);
        }
    }
    found
}

/// PCIe capability offset of a root or downstream port, when it implements a
/// slot. The capability list lives in the first 256 bytes of config space.
fn pcie_slot_cap(device: &Device) -> Option<u16> {
    if device.header & 0x7F != 1 {
        return None;
    }
    let mut offset = pci::config_read_u8(device, 0x34)? & 0xFC;
    let mut guard = 0;
    while offset >= 0x40 && guard < 48 {
        guard += 1;
        let id = pci::config_read_u8(device, offset as u16)?;
        if id == 0x10 {
            let flags = pci::config_read_u16(device, offset as u16 + 0x2)?;
            let port_type = (flags >> 4) & 0xF;
            // Root ports (4) and downstream ports (6) can own a hot-plug slot.
            if flags & 0x0100 == 0 || (port_type != 4 && port_type != 6) {
                return None;
            }
            return Some(offset as u16);
        }
        offset = pci::config_read_u8(device, offset as u16 + 1)? & 0xFC;
    }
    None
}

/// Service PCIe native hot-plug slots for the secondary buses in `occupied`.
/// A plug is powered on and its presence/attention events cleared; an unplug
/// request (attention button from the host) completes by switching the slot
/// power and indicator off, which lets QEMU detach the function, then powers
/// the slot back on for the next plug.
pub fn service_slots(occupied: &[u8]) -> bool {
    const SLTCTL: u16 = 0x18;
    const SLTSTA: u16 = 0x1A;
    const STATUS_EVENTS: u16 = 0x0001 | 0x0008; // ABP | PDC
    const CTL_PIC: u16 = 0x0300;
    const CTL_PIC_ON: u16 = 0x0100;
    const CTL_PIC_OFF: u16 = 0x0300;
    const CTL_PCC: u16 = 0x0400;
    const STA_PDS: u16 = 0x0040;
    let mut acted = false;
    let mut index = 0;
    while let Some(bridge) = pci::device(index) {
        index += 1;
        let Some(cap) = pcie_slot_cap(&bridge) else { continue; };
        let Some(secondary) = pci::config_read_u8(&bridge, 0x19) else { continue; };
        let Some(status) = pci::config_read_u16(&bridge, cap + SLTSTA) else { continue; };
        let Some(control) = pci::config_read_u16(&bridge, cap + SLTCTL) else { continue; };
        let present = status & STA_PDS != 0;
        let has_device = occupied.contains(&secondary);
        let want_on = (control & (CTL_PCC | CTL_PIC)) != CTL_PIC_ON;
        if present && has_device && status & 0x0001 != 0 {
            // Host requested unplug: power off the slot while PDS is set.
            let off = (control & !(CTL_PCC | CTL_PIC)) | CTL_PCC | CTL_PIC_OFF;
            pci::config_write_u16(&bridge, cap + SLTCTL, off);
            if let Some(after) = pci::config_read_u16(&bridge, cap + SLTSTA) {
                let clear = after & STATUS_EVENTS;
                if clear != 0 {
                    pci::config_write_u16(&bridge, cap + SLTSTA, clear);
                }
            }
            // Power the slot back on so the next hot-plugged function works.
            let on = (control & !(CTL_PCC | CTL_PIC)) | CTL_PIC_ON;
            pci::config_write_u16(&bridge, cap + SLTCTL, on);
            if let Some(after) = pci::config_read_u16(&bridge, cap + SLTSTA) {
                let clear = after & STATUS_EVENTS;
                if clear != 0 {
                    pci::config_write_u16(&bridge, cap + SLTSTA, clear);
                }
            }
            acted = true;
            continue;
        }
        if present && !has_device {
            // New function: make sure slot power is on before probing it.
            if want_on {
                let on = (control & !(CTL_PCC | CTL_PIC)) | CTL_PIC_ON;
                pci::config_write_u16(&bridge, cap + SLTCTL, on);
                acted = true;
            }
        } else if !present && want_on {
            // Keep an empty slot powered on so the next plug is immediately
            // configurable, and clear events from the detach.
            let on = (control & !(CTL_PCC | CTL_PIC)) | CTL_PIC_ON;
            pci::config_write_u16(&bridge, cap + SLTCTL, on);
            acted = true;
        }
        if status & STATUS_EVENTS != 0 {
            let clear = status & STATUS_EVENTS;
            pci::config_write_u16(&bridge, cap + SLTSTA, clear);
            acted = true;
        }
    }
    acted
}

/// Secondary buses behind PCI/PCIe bridges, where a hot-plugged function can
/// appear after boot.
pub fn bridge_buses() -> Vec<u8> {
    let mut buses = Vec::new();
    let mut index = 0;
    while let Some(device) = pci::device(index) {
        index += 1;
        if device.header & 0x7F != 1 {
            continue;
        }
        if let Some(secondary) = pci::config_read_u8(&device, 0x19) {
            if !buses.contains(&secondary) {
                buses.push(secondary);
            }
        }
    }
    buses
}
