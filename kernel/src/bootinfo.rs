//! ANGEL BOOT — validated kernel handoff.
//!
//! The UEFI loader owns the firmware phase: it reads this kernel ELF from the
//! ESP, captures the memory map/GOP/RSDP, seals a [`angel_bootinfo::BootInfo`]
//! with the ELF entry point and jumps there with a pointer to it after
//! `ExitBootServices`.
//!
//! The kernel copies the structure into its own static storage before the
//! frame allocator exists, then validates magic, version, size, checksum and
//! the non-zero ranges. No UEFI service is touched on this path.

pub use angel_bootinfo::{
    medium_name, BootInfo, MAGIC, MEDIUM_CD, MEDIUM_UNKNOWN, MEDIUM_USB, VERSION,
};
use crate::acpi;
#[cfg(target_os = "uefi")]
use crate::memmap;

static mut INFO: BootInfo = BootInfo::EMPTY;
static mut CAPTURED: bool = false;
static mut ERROR: &'static str = "not captured";

/// Copy the loader-owned structure into kernel storage. The source is valid
/// until at least the first kernel page-table switch; copying it immediately
/// means the kernel never depends on loader memory after this call.
///
/// # Safety
/// `pointer` must point to a readable `BootInfo` of at least `size` bytes.
pub unsafe fn adopt(pointer: *const BootInfo) -> bool {
    if pointer.is_null() {
        unsafe { ERROR = "null BootInfo pointer" };
        return false;
    }
    let candidate = unsafe { core::ptr::read_unaligned(pointer) };
    if candidate.magic != MAGIC {
        unsafe { ERROR = "bad magic" };
        return false;
    }
    if candidate.version != VERSION {
        unsafe { ERROR = "unsupported version" };
        return false;
    }
    if candidate.size != core::mem::size_of::<BootInfo>() as u32 {
        unsafe { ERROR = "bad structure size" };
        return false;
    }
    if candidate.checksum != candidate.calculate_checksum() {
        unsafe { ERROR = "checksum mismatch" };
        return false;
    }
    unsafe {
        INFO = candidate;
        CAPTURED = true;
        ERROR = "ok";
    }
    true
}

pub fn info() -> BootInfo {
    unsafe { INFO }
}

/// Legacy UEFI build: capture the handoff while firmware services are still
/// available. The split loader uses `adopt` instead.
#[cfg(target_os = "uefi")]
pub fn capture(framebuffer: crate::splash::Screen, rsdp: u64) -> bool {
    let (map_addr, map_bytes, map_key, descriptor_size) = crate::uefi::last_memory_map()
        .map(|(addr, bytes, key, desc)| (addr as u64, bytes as u64, key as u64, desc as u64))
        .unwrap_or((0, 0, 0, 0));
    let stats = memmap::stats();
    let image = crate::image::discover(crate::efi_main as *const () as u64);
    let (kernel_base, kernel_size) = image
        .map(|image| (image.base, image.size))
        .unwrap_or((0, 0));

    let mut info = BootInfo {
        magic: MAGIC,
        version: VERSION,
        size: core::mem::size_of::<BootInfo>() as u32,
        framebuffer,
        rsdp,
        memory_map_addr: map_addr,
        memory_map_bytes: map_bytes,
        memory_map_key: map_key,
        descriptor_size,
        regions: stats.regions as u32,
        descriptors: stats.descriptors as u32,
        usable_bytes: stats.usable_bytes,
        kernel_base,
        kernel_size,
        kernel_entry: kernel_base,
        boot_medium: MEDIUM_UNKNOWN,
        checksum: 0,
    };
    info.seal();
    unsafe {
        INFO = info;
        CAPTURED = true;
        ERROR = "ok";
    }
    true
}

/// Legacy UEFI build: refresh the map metadata after `ExitBootServices`.
#[cfg(target_os = "uefi")]
pub fn refresh_memory_map() -> bool {
    let Some((address, bytes, key, descriptor_size)) = crate::uefi::last_memory_map() else {
        unsafe { ERROR = "no post-handoff memory map" };
        return false;
    };
    let mut info = info();
    info.memory_map_addr = address;
    info.memory_map_bytes = bytes as u64;
    info.memory_map_key = key as u64;
    info.descriptor_size = descriptor_size as u64;
    info.seal();
    unsafe {
        INFO = info;
    }
    true
}

pub fn validate() -> bool {
    let info = info();
    if unsafe { !CAPTURED } {
        unsafe { ERROR = "not captured" };
        return false;
    }
    if info.magic != MAGIC {
        unsafe { ERROR = "bad magic" };
        return false;
    }
    if info.version != VERSION {
        unsafe { ERROR = "unsupported version" };
        return false;
    }
    if info.size != core::mem::size_of::<BootInfo>() as u32 {
        unsafe { ERROR = "bad structure size" };
        return false;
    }
    if info.checksum != info.calculate_checksum() {
        unsafe { ERROR = "checksum mismatch" };
        return false;
    }
    if info.kernel_size != 0
        && (info.kernel_entry < info.kernel_base
            || info.kernel_entry >= info.kernel_base.saturating_add(info.kernel_size))
    {
        unsafe { ERROR = "kernel entry outside kernel range" };
        return false;
    }
    if !info.framebuffer_valid() {
        unsafe { ERROR = "framebuffer range invalid" };
        return false;
    }
    if info.rsdp != 0 && info.rsdp & 0xF != 0 {
        unsafe { ERROR = "RSDP is not 16-byte aligned" };
        return false;
    }
    if info.memory_map_addr != 0
        && (info.memory_map_bytes == 0 || info.descriptor_size == 0)
    {
        unsafe { ERROR = "memory-map metadata incomplete" };
        return false;
    }
    if info.kernel_base != 0 && info.kernel_size == 0 {
        unsafe { ERROR = "kernel range incomplete" };
        return false;
    }
    unsafe { ERROR = "ok" };
    true
}

pub fn last_error() -> &'static str {
    unsafe { ERROR }
}

/// Adopt the post-handoff ACPI root from BootInfo. No firmware table is read
/// here; the pointer is the value captured in the boot phase.
pub fn adopt_acpi_root() -> bool {
    let info = info();
    if info.rsdp == 0 {
        acpi::capture(None);
        return false;
    }
    acpi::capture(Some(info.rsdp));
    true
}
