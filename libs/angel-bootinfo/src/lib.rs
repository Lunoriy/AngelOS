//! ANGEL BOOTINFO — the only ABI between the UEFI loader and the kernel.
//!
//! Both sides compile this crate. The loader fills the structure after it has
//! loaded the kernel ELF and before it calls `ExitBootServices`; the kernel
//! validates the same bytes before it adopts the framebuffer, ACPI root and
//! memory map. No firmware pointer or UEFI type is part of this ABI.

#![no_std]

pub const MAGIC: u64 = 0x414E_4745_4C42_4F4F; // "ANGELBOO"
pub const VERSION: u32 = 3;

/// Media the loader was started from. The kernel uses this to keep reading the
/// boot volume (for example the ISO) instead of the first ATA disk.
pub const MEDIUM_UNKNOWN: u32 = 0;
pub const MEDIUM_DISK: u32 = 1;
pub const MEDIUM_CD: u32 = 2;
pub const MEDIUM_USB: u32 = 3;

pub const fn medium_name(medium: u32) -> &'static str {
    match medium {
        MEDIUM_DISK => "disk",
        MEDIUM_CD => "CD-ROM",
        MEDIUM_USB => "USB",
        _ => "unknown",
    }
}

/// Framebuffer geometry captured from GOP. The surface itself is firmware RAM
/// and remains valid after the handoff; the kernel maps it read/write only.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Screen {
    pub valid: bool,
    pub base: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub mask: [u32; 3],
    pub bytes: u64,
}

impl Screen {
    pub const EMPTY: Screen = Screen {
        valid: false,
        base: 0,
        width: 0,
        height: 0,
        stride: 0,
        format: 0,
        mask: [0; 3],
        bytes: 0,
    };

    pub fn format_name(&self) -> &'static str {
        match self.format {
            0 => "RGB",
            1 => "BGR",
            2 => "bitmask",
            _ => "unsupported",
        }
    }
}

/// Version 3 handoff. Keep this layout append-only: both binaries check `size`
/// and the checksum, so an accidental layout change fails closed.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    pub size: u32,
    pub framebuffer: Screen,
    pub rsdp: u64,
    pub memory_map_addr: u64,
    pub memory_map_bytes: u64,
    pub memory_map_key: u64,
    pub descriptor_size: u64,
    pub regions: u32,
    pub descriptors: u32,
    pub usable_bytes: u64,
    pub kernel_base: u64,
    pub kernel_size: u64,
    pub kernel_entry: u64,
    pub boot_medium: u32,
    pub checksum: u64,
}

impl BootInfo {
    pub const EMPTY: BootInfo = BootInfo {
        magic: 0,
        version: 0,
        size: 0,
        framebuffer: Screen::EMPTY,
        rsdp: 0,
        memory_map_addr: 0,
        memory_map_bytes: 0,
        memory_map_key: 0,
        descriptor_size: 0,
        regions: 0,
        descriptors: 0,
        usable_bytes: 0,
        kernel_base: 0,
        kernel_size: 0,
        kernel_entry: 0,
        boot_medium: MEDIUM_UNKNOWN,
        checksum: 0,
    };

    /// Checksum over the defined scalar fields; padding is not included.
    pub fn calculate_checksum(&self) -> u64 {
        let mut value = self.magic
            ^ ((self.version as u64) << 32)
            ^ self.size as u64
            ^ self.framebuffer.base
            ^ ((self.framebuffer.width as u64) << 32)
            ^ self.framebuffer.height as u64
            ^ ((self.framebuffer.stride as u64) << 32)
            ^ self.framebuffer.format as u64
            ^ self.framebuffer.bytes
            ^ self.rsdp
            ^ self.memory_map_addr
            ^ self.memory_map_bytes
            ^ self.memory_map_key
            ^ self.descriptor_size
            ^ ((self.regions as u64) << 32)
            ^ self.descriptors as u64
            ^ self.usable_bytes
            ^ self.kernel_base
            ^ self.kernel_size
            ^ self.kernel_entry
            ^ ((self.boot_medium as u64) << 32);
        value = value.rotate_left(17) ^ 0xA5A5_5A5A_0123_4567;
        value
    }

    pub fn seal(&mut self) {
        self.checksum = 0;
        self.checksum = self.calculate_checksum();
    }

    pub fn framebuffer_valid(&self) -> bool {
        if !self.framebuffer.valid {
            return true;
        }
        if self.framebuffer.base == 0
            || self.framebuffer.width == 0
            || self.framebuffer.height == 0
            || self.framebuffer.stride < self.framebuffer.width
            || self.framebuffer.bytes == 0
        {
            return false;
        }
        self.framebuffer
            .base
            .checked_add(self.framebuffer.bytes)
            .is_some()
    }
}
