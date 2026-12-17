//! ANGEL NET REGISTERS — the register bus trait behind the NIC drivers.
//!
//! The e1000/e1000e and r8169 register logic is written against [`RegisterBus`]
//! so the same code runs on the kernel's uncached MMIO mapping and on a fake
//! register file in the host test (`tests/net_drivers.rs`). No driver module
//! touches a raw pointer directly except [`MmioBus`].

/// Byte, word and dword access to one controller's register window. Offsets are
/// inside the BAR0 mapping the driver owns.
pub trait RegisterBus {
    fn read8(&self, offset: u32) -> u8;
    fn write8(&self, offset: u32, value: u8);
    fn read16(&self, offset: u32) -> u16;
    fn write16(&self, offset: u32, value: u16);
    fn read32(&self, offset: u32) -> u32;
    fn write32(&self, offset: u32, value: u32);
}

/// Mapping of BAR0 for a NIC whose bus mastering and memory space are enabled.
/// Every access is a volatile MMIO read or write; the caller keeps `bar` mapped
/// and uncached through `paging::map_mmio`.
#[derive(Clone, Copy)]
pub struct MmioBus {
    pub bar: u64,
}

impl MmioBus {
    pub const fn new(bar: u64) -> Self {
        MmioBus { bar }
    }
}

impl RegisterBus for MmioBus {
    fn read8(&self, offset: u32) -> u8 {
        // SAFETY: `bar` was mapped writable, uncached and identity-mapped by the
        // driver; `offset` is a documented register inside the mapped window.
        unsafe { core::ptr::read_volatile((self.bar + offset as u64) as *const u8) }
    }

    fn write8(&self, offset: u32, value: u8) {
        // SAFETY: as in `read8`; the register is owned by this driver.
        unsafe { core::ptr::write_volatile((self.bar + offset as u64) as *mut u8, value) }
    }

    fn read16(&self, offset: u32) -> u16 {
        // SAFETY: as in `read8`; every 16-bit offset used is 2-byte aligned.
        unsafe { core::ptr::read_volatile((self.bar + offset as u64) as *const u16) }
    }

    fn write16(&self, offset: u32, value: u16) {
        // SAFETY: as in `read16`.
        unsafe { core::ptr::write_volatile((self.bar + offset as u64) as *mut u16, value) }
    }

    fn read32(&self, offset: u32) -> u32 {
        // SAFETY: as in `read8`; every 32-bit offset used is 4-byte aligned.
        unsafe { core::ptr::read_volatile((self.bar + offset as u64) as *const u32) }
    }

    fn write32(&self, offset: u32, value: u32) {
        // SAFETY: as in `read32`.
        unsafe { core::ptr::write_volatile((self.bar + offset as u64) as *mut u32, value) }
    }
}
