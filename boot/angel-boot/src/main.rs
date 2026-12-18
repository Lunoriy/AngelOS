//! ANGEL BOOT — UEFI loader for the split AngelOS! kernel.
//!
//! The firmware starts this binary. It:
//!   1. opens `\EFI\BOOT\KERNEL.ELF` on the ESP and reads the whole file,
//!   2. parses the fixed-address ELF64 kernel and copies every PT_LOAD segment
//!      into pages allocated at the kernel's link address,
//!   3. captures GOP, RSDP and the firmware memory map,
//!   4. seals `angel_bootinfo::BootInfo` with the ELF entry point,
//!   5. calls `ExitBootServices`, and
//!   6. jumps to the reported kernel entry with a pointer to BootInfo.
//!
//! No kernel code reads a UEFI table or calls a firmware service. The kernel is
//! built separately for `x86_64-unknown-none` and is not embedded in this
//! binary; this binary is only the firmware-facing loader.

#![no_std]
#![no_main]
#![allow(dead_code)]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr;

use angel_bootinfo::{
    medium_name, BootInfo, Screen, MAGIC, MEDIUM_CD, MEDIUM_DISK, MEDIUM_UNKNOWN, MEDIUM_USB,
    VERSION,
};

mod menu;

const KERNEL_LINK_BASE: u64 = 0x0400_0000;
const KERNEL_PATH: &[u16] = &[
    0x5c, 0x45, 0x46, 0x49, 0x5c, 0x42, 0x4f, 0x4f, 0x54, 0x5c, 0x4b, 0x45, 0x52, 0x4e, 0x45,
    0x4c, 0x2e, 0x45, 0x4c, 0x46, 0x00,
];
/// `\EFI\BOOT\KERNEL.NEW`, staged by `update apply` on the ESP.
const KERNEL_NEW_PATH: &[u16] = &[
    0x5c, 0x45, 0x46, 0x49, 0x5c, 0x42, 0x4f, 0x4f, 0x54, 0x5c, 0x4b, 0x45, 0x52, 0x4e, 0x45,
    0x4c, 0x2e, 0x4e, 0x45, 0x57, 0x00,
];
/// `\EFI\BOOT\UPDATE.STA`, the update marker shared with the kernel.
const UPDATE_MARKER_PATH: &[u16] = &[
    0x5c, 0x45, 0x46, 0x49, 0x5c, 0x42, 0x4f, 0x4f, 0x54, 0x5c, 0x55, 0x50, 0x44, 0x41, 0x54,
    0x45, 0x2e, 0x53, 0x54, 0x41, 0x00,
];

const EFI_SUCCESS: usize = 0;
const EFI_BUFFER_TOO_SMALL: usize = 0x8000_0000_0000_0005;
const EFI_INVALID_PARAMETER: usize = 2;
const ALLOCATE_ADDRESS: u32 = 2;
const EFI_LOADER_DATA: u32 = 2;

const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249;
const BOOT_SERVICES_SIGNATURE: u64 = 0x5652_4553_544F_4F42;

const IDX_GET_MEMORY_MAP: usize = 4;
const IDX_ALLOCATE_PAGES: usize = 2; // AllocatePages
const IDX_ALLOCATE_POOL: usize = 5;
const IDX_FREE_POOL: usize = 6;
const IDX_HANDLE_PROTOCOL: usize = 16;
const IDX_EXIT_BOOT_SERVICES: usize = 26;
const IDX_STALL: usize = 28;
const IDX_LOCATE_PROTOCOL: usize = 37;
const EFI_FILE_MODE_READ: u64 = 1;
const EFI_FILE_MODE_WRITE: u64 = 2;
const EFI_FILE_MODE_CREATE: u64 = 0x8000_0000_0000_0000;
const CONFIG_FALLBACK: &[u16] = &[
    0x5c, 0x45, 0x46, 0x49, 0x5c, 0x42, 0x4f, 0x4f, 0x54, 0x5c,
    // ANGELBOOT.CFG
    0x41, 0x4e, 0x47, 0x45, 0x4c, 0x42, 0x4f, 0x4f, 0x54, 0x2e, 0x43, 0x46, 0x47, 0x00,
];

const MM_BUF_BYTES: usize = 128 * 1024;
static mut MM_BUF: [u8; MM_BUF_BYTES] = [0; MM_BUF_BYTES];
static mut BOOT_INFO: BootInfo = BootInfo::EMPTY;

type Handle = *mut c_void;
type Status = usize;

#[repr(C)]
#[derive(Clone, Copy)]
struct TableHeader {
    signature: u64,
    revision: u32,
    header_size: u32,
    crc32: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MemoryDescriptor {
    ty: u32,
    physical_start: u64,
    virtual_start: u64,
    number_of_pages: u64,
    attributes: u64,
}

#[repr(C)]
pub struct SystemTable {
    hdr: TableHeader,
    firmware_vendor: *mut u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut c_void,
    console_out_handle: Handle,
    con_out: *mut c_void,
    std_err_handle: Handle,
    std_err: *mut c_void,
    runtime_services: *mut c_void,
    boot_services: *mut c_void,
    number_of_table_entries: usize,
    configuration_table: *mut c_void,
}

#[repr(C)]
struct BootServices {
    hdr: TableHeader,
    slots: [usize; 64],
}

impl BootServices {
    fn function(&self, index: usize) -> usize {
        unsafe { ptr::read_volatile(&self.slots[index]) }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    bytes: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ConfigurationTable {
    guid: [u8; 16],
    table: *mut c_void,
}

#[repr(C)]
struct GraphicsOutput {
    query_mode: usize,
    set_mode: usize,
    blt: usize,
    mode: *mut GopMode,
}

#[repr(C)]
struct GopMode {
    max_mode: u32,
    mode: u32,
    info: *mut GopModeInfo,
    size_of_info: usize,
    frame_buffer_base: u64,
    frame_buffer_size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixelBitmask {
    red: u32,
    green: u32,
    blue: u32,
    reserved: u32,
}

#[repr(C)]
struct GopModeInfo {
    version: u32,
    horizontal_resolution: u32,
    vertical_resolution: u32,
    pixel_format: u32,
    pixel_information: PixelBitmask,
    pixels_per_scanline: u32,
}

const DEVICE_PATH_GUID: Guid = Guid {
    // 09576E91-6D3F-11D2-8E39-00A0C969723B, EFI mixed-endian byte order.
    bytes: [
        0x91, 0x6e, 0x57, 0x09, 0x3f, 0x6d, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};

const GOP_GUID: Guid = Guid {
    // 9042A9DE-23DC-4A38-96FB-7ADED080516A, EFI mixed-endian byte order.
    bytes: [
        0xde, 0xa9, 0x42, 0x90, 0xdc, 0x23, 0x38, 0x4a, 0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80,
        0x51, 0x6a,
    ],
};

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent_handle: Handle,
    system_table: *mut c_void,
    device_handle: Handle,
    file_path: *mut c_void,
    reserved: *mut c_void,
    load_options_size: u32,
    load_options: *mut c_void,
}

#[repr(C)]
struct SimpleFileSystem {
    revision: u64,
    open_volume: usize,
}

#[repr(C)]
struct SimpleTextInput {
    reset: usize,
    read_key_stroke: usize,
    wait_for_key: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputKey {
    scan_code: u16,
    unicode_char: u16,
}

#[repr(C)]
struct FileProtocol {
    revision: u64,
    open: usize,
    close: usize,
    delete: usize,
    read: usize,
    write: usize,
    get_position: usize,
    set_position: usize,
    get_info: usize,
    set_info: usize,
    flush: usize,
}

const LOADED_IMAGE_GUID: Guid = Guid {
    // 5B1B31A1-9562-11D2-8E3F-00A0C969723B
    bytes: [
        0xa1, 0x31, 0x1b, 0x5b, 0x62, 0x95, 0xd2, 0x11, 0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};
const SIMPLE_FS_GUID: Guid = Guid {
    // 964E5B22-6459-11D2-8E39-00A0C969723B
    bytes: [
        0x22, 0x5b, 0x4e, 0x96, 0x59, 0x64, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};
const FILE_INFO_GUID: Guid = Guid {
    // 09576E92-6D3F-11D2-8E39-00A0C969723B
    bytes: [
        0x92, 0x6e, 0x57, 0x09, 0x3f, 0x6d, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};

const ACPI2_GUID: [u8; 16] = [
    0x71, 0xE8, 0x68, 0x88, 0xF1, 0xE4, 0xD3, 0x11, 0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81,
];
const ACPI1_GUID: [u8; 16] = [
    0x30, 0x2D, 0x9D, 0xEB, 0x88, 0x2D, 0xD3, 0x11, 0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D,
];

fn outb(port: u16, value: u8) {
    unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe { core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags)) }
    value
}

fn serial_init() {
    outb(0x3F8 + 1, 0x00);
    outb(0x3F8 + 3, 0x80);
    outb(0x3F8 + 0, 0x01);
    outb(0x3F8 + 1, 0x00);
    outb(0x3F8 + 3, 0x03);
    outb(0x3F8 + 2, 0xC7);
    outb(0x3F8 + 4, 0x0B);
}

fn serial_byte(byte: u8) {
    while inb(0x3F8 + 5) & 0x20 == 0 {}
    outb(0x3F8, byte);
}

fn serial_str(text: &str) {
    angel_splash::log_str(text);
    for byte in text.bytes() {
        if byte == b'\n' {
            serial_byte(b'\r');
        }
        serial_byte(byte);
    }
}

macro_rules! bootln {
    () => { serial_str("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        struct Serial;
        impl Write for Serial {
            fn write_str(&mut self, text: &str) -> core::fmt::Result {
                serial_str(text);
                Ok(())
            }
        }
        let _ = write!(Serial, $($arg)*);
        serial_str("\n");
    }};
}

fn allocate_pages(boot: &BootServices, address: u64, pages: usize) -> Result<(), Status> {
    let allocate: extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_ALLOCATE_PAGES)) };
    let mut target = address;
    let status = allocate(ALLOCATE_ADDRESS, EFI_LOADER_DATA, pages, &mut target);
    if status == EFI_SUCCESS && target == address {
        Ok(())
    } else {
        Err(status)
    }
}

fn memory_map(boot: &BootServices) -> Result<(u64, usize, usize, usize, u32), Status> {
    let get_map: extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_GET_MEMORY_MAP)) };
    let mut size = MM_BUF_BYTES;
    let mut key = 0usize;
    let mut desc_size = 0usize;
    let mut desc_version = 0u32;
    let base = ptr::addr_of_mut!(MM_BUF) as *mut u8;
    let mut status = get_map(&mut size, base, &mut key, &mut desc_size, &mut desc_version);
    if status == EFI_BUFFER_TOO_SMALL && size <= MM_BUF_BYTES {
        status = get_map(&mut size, base, &mut key, &mut desc_size, &mut desc_version);
    }
    if status != EFI_SUCCESS || size == 0 || size > MM_BUF_BYTES || desc_size == 0 {
        return Err(status);
    }
    Ok((base as u64, size, key, desc_size, desc_version))
}

fn exit_boot_services(boot: &BootServices, image: Handle, key: usize) -> Result<(), Status> {
    let exit: extern "efiapi" fn(Handle, usize) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_EXIT_BOOT_SERVICES)) };
    let status = exit(image, key);
    if status == EFI_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn locate_protocol(boot: &BootServices, guid: &Guid) -> Option<*mut c_void> {
    let locate: extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_LOCATE_PROTOCOL)) };
    let mut interface = ptr::null_mut();
    if locate(guid, ptr::null_mut(), &mut interface) == EFI_SUCCESS && !interface.is_null() {
        Some(interface)
    } else {
        None
    }
}

fn handle_protocol(boot: &BootServices, handle: Handle, guid: &Guid) -> Option<*mut c_void> {
    let get: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_HANDLE_PROTOCOL)) };
    let mut interface = ptr::null_mut();
    if get(handle, guid, &mut interface) == EFI_SUCCESS && !interface.is_null() {
        Some(interface)
    } else {
        None
    }
}

/// Classify the media the loaded image came from by walking its device path.
/// USB is checked first because a USB stick also carries a hard-drive node.
fn boot_medium(boot: &BootServices, image: Handle) -> u32 {
    let Some(loaded) = handle_protocol(boot, image, &LOADED_IMAGE_GUID) else {
        return MEDIUM_UNKNOWN;
    };
    let device = unsafe { (*(loaded as *const LoadedImage)).device_handle };
    if device.is_null() {
        return MEDIUM_UNKNOWN;
    }
    let Some(path) = handle_protocol(boot, device, &DEVICE_PATH_GUID) else {
        return MEDIUM_UNKNOWN;
    };
    let mut node = path as *const u8;
    let mut nodes = 0usize;
    let mut usb = false;
    let mut cd = false;
    let mut disk = false;
    while nodes < 64 {
        let ty = unsafe { ptr::read(node) };
        let sub = unsafe { ptr::read(node.add(1)) };
        let len = u16::from_le_bytes(unsafe {
            [ptr::read(node.add(2)), ptr::read(node.add(3))]
        }) as usize;
        if len < 4 {
            break;
        }
        if ty == 0x7f && sub == 0xff {
            break;
        }
        match (ty, sub) {
            (0x03, 0x05) | (0x03, 0x0d) | (0x03, 0x0e) => usb = true,
            (0x04, 0x01) => disk = true,
            (0x04, 0x02) => cd = true,
            _ => {}
        }
        node = unsafe { node.add(len) };
        nodes += 1;
    }
    if usb {
        MEDIUM_USB
    } else if cd {
        MEDIUM_CD
    } else if disk {
        MEDIUM_DISK
    } else {
        MEDIUM_UNKNOWN
    }
}

fn allocate_pool(boot: &BootServices, bytes: usize) -> Result<*mut u8, Status> {
    let allocate: extern "efiapi" fn(u32, usize, *mut *mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_ALLOCATE_POOL)) };
    let mut pointer = ptr::null_mut();
    let status = allocate(EFI_LOADER_DATA, bytes, &mut pointer);
    if status == EFI_SUCCESS && !pointer.is_null() {
        Ok(pointer as *mut u8)
    } else {
        Err(status)
    }
}

fn free_pool(boot: &BootServices, pointer: *mut u8) {
    if pointer.is_null() {
        return;
    }
    let free: extern "efiapi" fn(*mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_FREE_POOL)) };
    let _ = free(pointer as *mut c_void);
}

/// Read `\EFI\BOOT\KERNEL.ELF` from the ESP. This is deliberately a real
/// file-system read: the loader and kernel are separate files at build and
/// boot time, not one embedded payload.
fn read_kernel_file(
    boot: &BootServices,
    image: Handle,
    path: &[u16],
    label: &'static str,
) -> Result<(*mut u8, usize), &'static str> {
    let loaded = handle_protocol(boot, image, &LOADED_IMAGE_GUID)
        .ok_or("loaded-image protocol unavailable")?;
    let device = unsafe { (*(loaded as *const LoadedImage)).device_handle };
    if device.is_null() {
        return Err("loaded image has no device handle");
    }
    let fs = handle_protocol(boot, device, &SIMPLE_FS_GUID)
        .ok_or("simple file system protocol unavailable")?;
    let open_volume: extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*(fs as *const SimpleFileSystem)).open_volume) };
    let mut root = ptr::null_mut();
    if open_volume(fs as *mut SimpleFileSystem, &mut root) != EFI_SUCCESS || root.is_null() {
        return Err("cannot open the ESP root directory");
    }

    let open: extern "efiapi" fn(
        *mut FileProtocol,
        *mut *mut FileProtocol,
        *const u16,
        u64,
        u64,
    ) -> Status = unsafe { core::mem::transmute((*root).open) };
    let close: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).close) };
    let mut file = ptr::null_mut();
    if open(root, &mut file, path.as_ptr(), EFI_FILE_MODE_READ, 0) != EFI_SUCCESS
        || file.is_null()
    {
        let _ = close(root);
        return Err(match label {
            "KERNEL.NEW" => "cannot open /EFI/BOOT/KERNEL.NEW",
            _ => "cannot open /EFI/BOOT/KERNEL.ELF",
        });
    }

    let get_info: extern "efiapi" fn(*mut FileProtocol, *const Guid, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).get_info) };
    let mut info = [0u64; 64];
    let mut info_size = core::mem::size_of_val(&info);
    if get_info(file, &FILE_INFO_GUID, &mut info_size, info.as_mut_ptr() as *mut u8) != EFI_SUCCESS
        || info_size < 16
    {
        let _ = close(file);
        let _ = close(root);
        return Err(match label {
            "KERNEL.NEW" => "cannot read /EFI/BOOT/KERNEL.NEW metadata",
            _ => "cannot read /EFI/BOOT/KERNEL.ELF metadata",
        });
    }
    let info_bytes = unsafe { core::slice::from_raw_parts(info.as_ptr() as *const u8, info_size) };
    let file_size = u64::from_le_bytes(info_bytes[8..16].try_into().unwrap()) as usize;
    if file_size == 0 || file_size > 64 * 1024 * 1024 {
        let _ = close(file);
        let _ = close(root);
        return Err("kernel file has an invalid size");
    }

    let buffer = allocate_pool(boot, file_size).map_err(|_| "AllocatePool for kernel file failed")?;
    let read: extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).read) };
    let mut read_size = file_size;
    let status = read(file, &mut read_size, buffer);
    let _ = close(file);
    let _ = close(root);
    if status != EFI_SUCCESS || read_size != file_size {
        free_pool(boot, buffer);
        return Err(match label {
            "KERNEL.NEW" => "short read from /EFI/BOOT/KERNEL.NEW",
            _ => "short read from /EFI/BOOT/KERNEL.ELF",
        });
    }
    bootln!("[loader] file       {} ({} bytes)", label, file_size);
    Ok((buffer, file_size))
}

fn open_esp_root(boot: &BootServices, image: Handle) -> Option<*mut FileProtocol> {
    let loaded = handle_protocol(boot, image, &LOADED_IMAGE_GUID)?;
    let device = unsafe { (*(loaded as *const LoadedImage)).device_handle };
    if device.is_null() {
        return None;
    }
    let fs = handle_protocol(boot, device, &SIMPLE_FS_GUID)?;
    let open_volume: extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*(fs as *const SimpleFileSystem)).open_volume) };
    let mut root = ptr::null_mut();
    if open_volume(fs as *mut SimpleFileSystem, &mut root) != EFI_SUCCESS || root.is_null() {
        None
    } else {
        Some(root)
    }
}

/// Build the config path in the loader's own directory from the Loaded Image
/// file path. Falls back to `\EFI\BOOT\ANGELBOOT.CFG` when the device path is
/// absent or unusual.
fn fill_config_path(boot: &BootServices, image: Handle, out: &mut [u16; 128]) {
    const NAME: &[u8] = b"ANGELBOOT.CFG";
    if let Some(loaded) = handle_protocol(boot, image, &LOADED_IMAGE_GUID) {
        let path_pointer = unsafe { (*(loaded as *const LoadedImage)).file_path } as *const u8;
        if !path_pointer.is_null() {
            let mut path = [0u16; 96];
            let mut path_len = 0usize;
            let mut node = path_pointer;
            let mut nodes = 0usize;
            while nodes < 32 {
                let ty = unsafe { ptr::read(node) };
                let sub = unsafe { ptr::read(node.add(1)) };
                let len = u16::from_le_bytes(unsafe { [ptr::read(node.add(2)), ptr::read(node.add(3))] }) as usize;
                if len < 4 {
                    break;
                }
                if ty == 0x7f && sub == 0xff {
                    break;
                }
                if ty == 0x04 && sub == 0x04 {
                    let data = len - 4;
                    let mut offset = 0usize;
                    while offset + 1 < data && path_len < path.len() {
                        let ch = u16::from_le_bytes(unsafe {
                            [ptr::read(node.add(4 + offset)), ptr::read(node.add(4 + offset + 1))]
                        });
                        if ch == 0 {
                            break;
                        }
                        path[path_len] = ch;
                        path_len += 1;
                        offset += 2;
                    }
                    break;
                }
                node = unsafe { node.add(len) };
                nodes += 1;
            }
            let mut dir_len = 0usize;
            let mut index = 0usize;
            while index < path_len {
                if path[index] == b'\\' as u16 {
                    dir_len = index + 1;
                }
                index += 1;
            }
            if dir_len > 0 && dir_len + NAME.len() + 1 <= out.len() {
                let mut index = 0usize;
                while index < dir_len {
                    out[index] = path[index];
                    index += 1;
                }
                let mut name_index = 0usize;
                while name_index < NAME.len() {
                    out[dir_len + name_index] = NAME[name_index] as u16;
                    name_index += 1;
                }
                out[dir_len + NAME.len()] = 0;
                return;
            }
        }
    }
    let mut index = 0usize;
    while index < CONFIG_FALLBACK.len() && index < out.len() {
        out[index] = CONFIG_FALLBACK[index];
        index += 1;
    }
    if index == out.len() {
        out[out.len() - 1] = 0;
    }
}

fn read_config_mode(
    boot: &BootServices,
    image: Handle,
    path: &[u16; 128],
) -> Option<menu::BootMode> {
    let root = open_esp_root(boot, image)?;
    let open: extern "efiapi" fn(*mut FileProtocol, *mut *mut FileProtocol, *const u16, u64, u64) -> Status =
        unsafe { core::mem::transmute((*root).open) };
    let close: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).close) };
    let mut file = ptr::null_mut();
    if open(root, &mut file, path.as_ptr(), EFI_FILE_MODE_READ, 0) != EFI_SUCCESS || file.is_null() {
        let _ = close(root);
        return None;
    }
    let read: extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).read) };
    let mut buffer = [0u8; 64];
    let mut size = buffer.len();
    let status = read(file, &mut size, buffer.as_mut_ptr());
    let _ = close(file);
    let _ = close(root);
    if status != EFI_SUCCESS {
        return None;
    }
    menu::parse_config(&buffer[..size.min(buffer.len())])
}

fn write_config_mode(
    boot: &BootServices,
    image: Handle,
    path: &[u16; 128],
    mode: menu::BootMode,
) -> Result<(), Status> {
    let root = open_esp_root(boot, image).ok_or(1usize)?;
    let open: extern "efiapi" fn(*mut FileProtocol, *mut *mut FileProtocol, *const u16, u64, u64) -> Status =
        unsafe { core::mem::transmute((*root).open) };
    let close: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).close) };
    let delete: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).delete) };
    let mut old = ptr::null_mut();
    if open(
        root,
        &mut old,
        path.as_ptr(),
        EFI_FILE_MODE_READ | EFI_FILE_MODE_WRITE,
        0,
    ) == EFI_SUCCESS
        && !old.is_null()
    {
        let _ = delete(old);
    }
    let mut file = ptr::null_mut();
    let status = open(
        root,
        &mut file,
        path.as_ptr(),
        EFI_FILE_MODE_READ | EFI_FILE_MODE_WRITE | EFI_FILE_MODE_CREATE,
        0,
    );
    if status != EFI_SUCCESS || file.is_null() {
        let _ = close(root);
        return Err(status);
    }
    let write: extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).write) };
    let flush: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*file).flush) };
    let bytes = mode.config_bytes();
    let mut size = bytes.len();
    let status = write(file, &mut size, bytes.as_ptr() as *mut u8);
    let flush_status = flush(file);
    let _ = close(file);
    let _ = close(root);
    if status != EFI_SUCCESS || size != bytes.len() {
        return Err(status);
    }
    if flush_status != EFI_SUCCESS {
        return Err(flush_status);
    }
    Ok(())
}

fn stall(boot: &BootServices, micros: usize) -> bool {
    let stall_fn: extern "efiapi" fn(usize) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_STALL)) };
    stall_fn(micros) == EFI_SUCCESS
}

fn poll_key(table: &SystemTable) -> Option<InputKey> {
    if table.con_in.is_null() {
        return None;
    }
    let input = table.con_in as *mut SimpleTextInput;
    if unsafe { (*input).read_key_stroke } == 0 {
        return None;
    }
    let read: extern "efiapi" fn(*mut SimpleTextInput, *mut InputKey) -> Status =
        unsafe { core::mem::transmute((*input).read_key_stroke) };
    let mut key = InputKey {
        scan_code: 0,
        unicode_char: 0,
    };
    if read(input, &mut key) == EFI_SUCCESS && (key.scan_code != 0 || key.unicode_char != 0) {
        Some(key)
    } else {
        None
    }
}

/// Show the boot menu. Any failure returns the normal mode immediately; a
/// failed config write only logs and never stops the start.
fn boot_menu(
    boot: &BootServices,
    table: &SystemTable,
    image: Handle,
    screen: Screen,
) -> (Screen, menu::BootMode) {
    let mut path = [0u16; 128];
    fill_config_path(boot, image, &mut path);
    let saved = read_config_mode(boot, image, &path);
    let preset = saved.unwrap_or(menu::BootMode::Normal);
    if saved.is_some() {
        bootln!(
            "[loader] bootmenu   preset  {} (remembered in ANGELBOOT.CFG)",
            preset.log_name()
        );
    } else {
        bootln!("[loader] bootmenu   preset  normal (no saved choice)");
    }
    if !menu::available(&screen) {
        bootln!("[loader] bootmenu   unavailable (no usable framebuffer); normal start, no delay");
        return (screen, menu::BootMode::Normal);
    }
    let mut selected = preset.index();
    let mut remaining = menu::COUNTDOWN_SECONDS * 100;
    let mut elapsed = 0u32;
    let mut stopped = false;
    let mut confirmed = false;
    bootln!("[loader] bootmenu   entries 1=\"AngelOS\" 2=\"AngelOS, no splash\" 3=\"Serial console\"");
    bootln!(
        "[loader] bootmenu   keys    arrows+Enter or 1-3 | {} s countdown",
        menu::COUNTDOWN_SECONDS
    );
    if !menu::draw(&screen, selected, menu::COUNTDOWN_SECONDS, false) {
        bootln!("[loader] bootmenu   unavailable (font); normal start, no delay");
        return (screen, menu::BootMode::Normal);
    }
    bootln!(
        "[loader] bootmenu   shown   countdown {} s",
        menu::COUNTDOWN_SECONDS
    );
    let mut last_secs = menu::COUNTDOWN_SECONDS;
    loop {
        if let Some(key) = poll_key(table) {
            if !stopped {
                stopped = true;
                bootln!(
                    "[loader] bootmenu   stop    key pressed at {} ms",
                    elapsed * 10
                );
            }
            match menu::decode_key(key.scan_code, key.unicode_char) {
                menu::MenuKey::Up => {
                    selected = (selected + menu::MODE_COUNT - 1) % menu::MODE_COUNT;
                }
                menu::MenuKey::Down => {
                    selected = (selected + 1) % menu::MODE_COUNT;
                }
                menu::MenuKey::Pick(index) => {
                    selected = index;
                    confirmed = true;
                }
                menu::MenuKey::Confirm => {
                    confirmed = true;
                }
                menu::MenuKey::Other => {}
            }
            if confirmed {
                break;
            }
            let _ = menu::draw(&screen, selected, (remaining + 99) / 100, true);
        }
        if remaining == 0 {
            break;
        }
        if !stall(boot, 10_000) {
            bootln!(
                "[loader] bootmenu   stall   unavailable at {} ms; choosing highlighted entry",
                elapsed * 10
            );
            break;
        }
        remaining -= 1;
        elapsed += 1;
        if !stopped {
            let secs = (remaining + 99) / 100;
            if secs != last_secs && secs > 0 {
                let _ = menu::draw_countdown(&screen, secs, false);
                last_secs = secs;
            }
        }
    }
    let chosen = menu::BootMode::from_index(selected).unwrap_or(menu::BootMode::Normal);
    let why = if confirmed {
        "confirmed"
    } else if stopped {
        "timeout after key"
    } else if chosen == preset && saved.is_some() {
        "remembered preset"
    } else {
        "countdown expired"
    };
    bootln!(
        "[loader] bootmenu   choice  {} \"{}\" | {} | {} ms",
        chosen.log_name(),
        chosen.title(),
        why,
        elapsed * 10
    );
    if confirmed || chosen != preset {
        match write_config_mode(boot, image, &path, chosen) {
            Ok(()) => bootln!(
                "[loader] bootmenu   saved   {} to ANGELBOOT.CFG",
                chosen.log_name()
            ),
            Err(status) => bootln!(
                "[loader] bootmenu   save failed ({:#x}); menu continues, next start uses the default",
                status
            ),
        }
    }
    bootln!(
        "[loader] boot mode  {} ({} ms in menu)",
        chosen.log_name(),
        elapsed * 10
    );
    if chosen == menu::BootMode::Serial {
        bootln!("[loader] framebuffer unused for serial console mode");
        (Screen::EMPTY, chosen)
    } else {
        if chosen == menu::BootMode::NoSplash {
            bootln!("[loader] splash off for this start");
        }
        (screen, chosen)
    }
}

fn acpi_rsdp(table: &SystemTable) -> u64 {
    if table.configuration_table.is_null() || table.number_of_table_entries == 0 {
        return 0;
    }
    let entries = table.configuration_table as *const ConfigurationTable;
    for index in 0..table.number_of_table_entries {
        let entry = unsafe { ptr::read_unaligned(entries.add(index)) };
        if (entry.guid == ACPI2_GUID || entry.guid == ACPI1_GUID) && !entry.table.is_null() {
            return entry.table as u64;
        }
    }
    0
}

fn framebuffer(boot: &BootServices) -> Screen {
    let Some(interface) = locate_protocol(boot, &GOP_GUID) else {
        return Screen::EMPTY;
    };
    let gop = interface as *const GraphicsOutput;
    let mode = unsafe { (*gop).mode };
    if mode.is_null() {
        return Screen::EMPTY;
    }
    let mode = unsafe { &*mode };
    if mode.info.is_null() || mode.frame_buffer_base == 0 || mode.frame_buffer_size == 0 {
        return Screen::EMPTY;
    }
    let info = unsafe { &*mode.info };
    if info.horizontal_resolution == 0
        || info.vertical_resolution == 0
        || info.pixels_per_scanline < info.horizontal_resolution
        || info.pixel_format > 2
    {
        return Screen::EMPTY;
    }
    let mask = if info.pixel_format == 2 {
        [
            info.pixel_information.red,
            info.pixel_information.green,
            info.pixel_information.blue,
        ]
    } else {
        [0; 3]
    };
    Screen {
        valid: true,
        base: mode.frame_buffer_base,
        width: info.horizontal_resolution,
        height: info.vertical_resolution,
        stride: info.pixels_per_scanline,
        format: info.pixel_format,
        mask,
        bytes: mode.frame_buffer_size as u64,
    }
}

fn map_stats(address: u64, bytes: usize, descriptor_size: usize) -> (u32, u32, u64) {
    let count = bytes / descriptor_size;
    let mut regions = 0u32;
    let mut usable = 0u64;
    for index in 0..count {
        let descriptor = unsafe {
            ptr::read_unaligned((address as *const u8).add(index * descriptor_size) as *const MemoryDescriptor)
        };
        if descriptor.number_of_pages == 0 {
            continue;
        }
        regions = regions.saturating_add(1);
        if descriptor.ty == 7 {
            usable = usable.saturating_add(descriptor.number_of_pages.saturating_mul(4096));
        }
    }
    (regions, count as u32, usable)
}

struct LoadedKernel {
    entry: u64,
    base: u64,
    size: u64,
}

fn load_kernel(
    boot: &BootServices,
    image: Handle,
    path: &[u16],
    label: &'static str,
) -> Result<LoadedKernel, &'static str> {
    let (buffer, size) = read_kernel_file(boot, image, path, label)?;
    let elf = unsafe { core::slice::from_raw_parts(buffer, size) };
    let result = load_kernel_elf(boot, elf);
    free_pool(boot, buffer);
    result
}

/// Read the update marker (at most 256 bytes) from the ESP.
fn read_marker_file(boot: &BootServices, image: Handle) -> Option<([u8; 256], usize)> {
    let root = open_esp_root(boot, image)?;
    let open: extern "efiapi" fn(*mut FileProtocol, *mut *mut FileProtocol, *const u16, u64, u64) -> Status =
        unsafe { core::mem::transmute((*root).open) };
    let close: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).close) };
    let mut file = ptr::null_mut();
    if open(root, &mut file, UPDATE_MARKER_PATH.as_ptr(), EFI_FILE_MODE_READ, 0) != EFI_SUCCESS
        || file.is_null()
    {
        let _ = close(root);
        return None;
    }
    let read: extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).read) };
    let mut buffer = [0u8; 256];
    let mut size = buffer.len();
    let status = read(file, &mut size, buffer.as_mut_ptr());
    let _ = close(file);
    let _ = close(root);
    if status != EFI_SUCCESS || size == 0 || size > buffer.len() {
        None
    } else {
        Some((buffer, size))
    }
}

/// Rewrite the marker on the ESP through the firmware file protocol.
fn write_marker_file(
    boot: &BootServices,
    image: Handle,
    marker: &angel_update::Marker,
) -> Result<(), Status> {
    let mut buffer = [0u8; 256];
    let text = marker.encode_text(&mut buffer).ok_or(1usize)?;
    let root = open_esp_root(boot, image).ok_or(1usize)?;
    let open: extern "efiapi" fn(*mut FileProtocol, *mut *mut FileProtocol, *const u16, u64, u64) -> Status =
        unsafe { core::mem::transmute((*root).open) };
    let close: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).close) };
    let delete: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*root).delete) };
    let mut old = ptr::null_mut();
    if open(
        root,
        &mut old,
        UPDATE_MARKER_PATH.as_ptr(),
        EFI_FILE_MODE_READ | EFI_FILE_MODE_WRITE,
        0,
    ) == EFI_SUCCESS
        && !old.is_null()
    {
        let _ = delete(old);
    }
    let mut file = ptr::null_mut();
    let status = open(
        root,
        &mut file,
        UPDATE_MARKER_PATH.as_ptr(),
        EFI_FILE_MODE_READ | EFI_FILE_MODE_WRITE | EFI_FILE_MODE_CREATE,
        0,
    );
    if status != EFI_SUCCESS || file.is_null() {
        let _ = close(root);
        return Err(status);
    }
    let write: extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> Status =
        unsafe { core::mem::transmute((*file).write) };
    let flush: extern "efiapi" fn(*mut FileProtocol) -> Status =
        unsafe { core::mem::transmute((*file).flush) };
    let mut size = text.len();
    let status = write(file, &mut size, text.as_ptr() as *mut u8);
    let flush_status = flush(file);
    let _ = close(file);
    let _ = close(root);
    if status != EFI_SUCCESS || size != text.len() {
        return Err(status);
    }
    if flush_status != EFI_SUCCESS {
        return Err(flush_status);
    }
    Ok(())
}

fn load_kernel_elf(boot: &BootServices, elf: &[u8]) -> Result<LoadedKernel, &'static str> {
    if elf.len() < 64 || &elf[0..4] != b"\x7fELF" {
        return Err("kernel payload is not ELF");
    }
    if elf[4] != 2 || elf[5] != 1 {
        return Err("kernel ELF is not 64-bit little-endian");
    }
    let e_type = u16::from_le_bytes([elf[16], elf[17]]);
    let e_machine = u16::from_le_bytes([elf[18], elf[19]]);
    if e_type != 2 || e_machine != 62 {
        return Err("kernel ELF is not ET_EXEC x86-64");
    }
    let entry = u64::from_le_bytes(elf[24..32].try_into().unwrap());
    let phoff = u64::from_le_bytes(elf[32..40].try_into().unwrap()) as usize;
    let phentsize = u16::from_le_bytes([elf[54], elf[55]]) as usize;
    let phnum = u16::from_le_bytes([elf[56], elf[57]]) as usize;
    if phentsize < 56 || phnum == 0 || phoff + phentsize * phnum > elf.len() {
        return Err("kernel program headers invalid");
    }

    let mut min_addr = u64::MAX;
    let mut max_addr = 0u64;
    for index in 0..phnum {
        let ph = phoff + index * phentsize;
        let p_type = u32::from_le_bytes(elf[ph..ph + 4].try_into().unwrap());
        if p_type != 1 {
            continue; // PT_LOAD
        }
        let p_offset = u64::from_le_bytes(elf[ph + 8..ph + 16].try_into().unwrap()) as usize;
        let p_paddr = u64::from_le_bytes(elf[ph + 24..ph + 32].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(elf[ph + 32..ph + 40].try_into().unwrap());
        let p_memsz = u64::from_le_bytes(elf[ph + 40..ph + 48].try_into().unwrap());
        if p_memsz == 0 || p_filesz > p_memsz {
            return Err("kernel segment size invalid");
        }
        if p_offset as u64 + p_filesz > elf.len() as u64 {
            return Err("kernel segment exceeds payload");
        }
        if p_paddr < KERNEL_LINK_BASE {
            return Err("kernel segment below link base");
        }
        min_addr = min_addr.min(p_paddr);
        max_addr = max_addr.max(p_paddr.saturating_add(p_memsz));
    }
    if min_addr != KERNEL_LINK_BASE || max_addr <= min_addr {
        return Err("kernel link address does not match loader");
    }
    let pages = ((max_addr - min_addr + 4095) / 4096) as usize;
    allocate_pages(boot, KERNEL_LINK_BASE, pages).map_err(|_| "AllocateAddress for kernel failed")?;

    for index in 0..phnum {
        let ph = phoff + index * phentsize;
        let p_type = u32::from_le_bytes(elf[ph..ph + 4].try_into().unwrap());
        if p_type != 1 {
            continue;
        }
        let p_offset = u64::from_le_bytes(elf[ph + 8..ph + 16].try_into().unwrap()) as usize;
        let p_paddr = u64::from_le_bytes(elf[ph + 24..ph + 32].try_into().unwrap());
        let p_filesz = u64::from_le_bytes(elf[ph + 32..ph + 40].try_into().unwrap()) as usize;
        let p_memsz = u64::from_le_bytes(elf[ph + 40..ph + 48].try_into().unwrap()) as usize;
        unsafe {
            ptr::copy_nonoverlapping(elf.as_ptr().add(p_offset), p_paddr as *mut u8, p_filesz);
            if p_memsz > p_filesz {
                ptr::write_bytes((p_paddr as *mut u8).add(p_filesz), 0, p_memsz - p_filesz);
            }
        }
    }

    Ok(LoadedKernel {
        entry,
        base: KERNEL_LINK_BASE,
        size: max_addr - KERNEL_LINK_BASE,
    })
}

#[no_mangle]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> usize {
    serial_init();
    bootln!();
    bootln!("AngelOS! UEFI loader");
    bootln!("[loader] image      {:p}", image);
    if system_table.is_null() {
        bootln!("[loader] fatal      null system table");
        return 1;
    }
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
        bootln!("[loader] fatal      invalid system table");
        return 1;
    }
    let boot = unsafe { &*(table.boot_services as *const BootServices) };
    if boot.hdr.signature != BOOT_SERVICES_SIGNATURE {
        bootln!("[loader] fatal      invalid boot services");
        return 1;
    }

    let screen = framebuffer(boot);
    // Best effort first frame as soon as the loader owns the display geometry.
    // A failed paint never changes the boot path or its result.
    let _ = angel_splash::paint(&screen, angel_splash::SplashStep::None);
    bootln!(
        "[loader] framebuffer {}x{} stride {} base {:#x}",
        screen.width,
        screen.height,
        screen.stride,
        screen.base
    );
    let medium = boot_medium(boot, image);
    bootln!("[loader] medium     {}", medium_name(medium));
    let (screen, _mode) = boot_menu(boot, table, image, screen);
    let rsdp = acpi_rsdp(table);
    bootln!("[loader] rsdp       {:#x}", rsdp);

    let marker = read_marker_file(boot, image);
    let marker_slice = marker.as_ref().map(|(buffer, size)| &buffer[..*size]);
    let action = angel_update::decide_boot(marker_slice);
    bootln!("[loader] update     {}", action.event.text());
    let mut active_marker = marker;
    let mut boot_new = action.choice == angel_update::BootChoice::New;
    if let Some(updated) = action.marker_write {
        match write_marker_file(boot, image, &updated) {
            Ok(()) => {
                bootln!(
                    "[loader] update     marker {} | attempts {}/{}",
                    updated.state.text(),
                    updated.attempts,
                    angel_update::MAX_ATTEMPTS
                );
                let mut bytes = [0u8; 256];
                if let Some(text) = updated.encode_text(&mut bytes) {
                    let mut buffer = [0u8; 256];
                    buffer[..text.len()].copy_from_slice(text.as_bytes());
                    active_marker = Some((buffer, text.len()));
                }
            }
            Err(status) => {
                bootln!(
                    "[loader] update     marker write failed ({:#x}); keeping KERNEL.ELF",
                    status
                );
                if boot_new {
                    boot_new = false;
                }
            }
        }
    }
    let kernel = if boot_new {
        match load_kernel(boot, image, KERNEL_NEW_PATH, "KERNEL.NEW") {
            Ok(kernel) => kernel,
            Err(error) => {
                bootln!(
                    "[loader] update     KERNEL.NEW rejected: {}; falling back to KERNEL.ELF",
                    error
                );
                let active = active_marker
                    .as_ref()
                    .map(|(buffer, size)| &buffer[..*size]);
                if let Some(failed) = angel_update::mark_load_failed(active) {
                    match write_marker_file(boot, image, &failed) {
                        Ok(()) => bootln!("[loader] update     marker failed; next start uses KERNEL.ELF"),
                        Err(status) => bootln!(
                            "[loader] update     failed-marker write failed ({:#x})",
                            status
                        ),
                    }
                }
                match load_kernel(boot, image, KERNEL_PATH, "KERNEL.ELF") {
                    Ok(kernel) => kernel,
                    Err(error) => {
                        bootln!("[loader] fatal      {}", error);
                        return 1;
                    }
                }
            }
        }
    } else {
        match load_kernel(boot, image, KERNEL_PATH, "KERNEL.ELF") {
            Ok(kernel) => kernel,
            Err(error) => {
                bootln!("[loader] fatal      {}", error);
                return 1;
            }
        }
    };
    bootln!(
        "[loader] kernel     {} KiB at {:#x}, entry {:#x}",
        kernel.size / 1024,
        kernel.base,
        kernel.entry
    );

    let (map_addr, map_bytes, map_key, desc_size, _desc_version) = match memory_map(boot) {
        Ok(map) => map,
        Err(status) => {
            bootln!("[loader] fatal      GetMemoryMap {:#x}", status);
            return 1;
        }
    };
    let (regions, descriptors, usable) = map_stats(map_addr, map_bytes, desc_size);

    let mut info = BootInfo {
        magic: MAGIC,
        version: VERSION,
        size: core::mem::size_of::<BootInfo>() as u32,
        framebuffer: screen,
        rsdp,
        memory_map_addr: map_addr,
        memory_map_bytes: map_bytes as u64,
        memory_map_key: map_key as u64,
        descriptor_size: desc_size as u64,
        regions,
        descriptors,
        usable_bytes: usable,
        kernel_base: kernel.base,
        kernel_size: kernel.size,
        kernel_entry: kernel.entry,
        boot_medium: medium,
        checksum: 0,
    };
    info.seal();
    unsafe {
        BOOT_INFO = info;
    }
    bootln!(
        "[loader] bootinfo   v{} {} bytes, {} regions, {} descriptors, {} MiB usable",
        VERSION,
        info.size,
        regions,
        descriptors,
        usable / (1024 * 1024)
    );

    // Repaint the full splash frame after the menu closes so no menu pixels
    // stay behind the artwork, and light the loader milestone. Best effort only.
    let _ = angel_splash::paint(&screen, angel_splash::SplashStep::LoaderDone);
    bootln!("[loader] handoff    ExitBootServices");
    if let Err(status) = exit_boot_services(boot, image, map_key) {
        bootln!("[loader] fatal      ExitBootServices {:#x}", status);
        return 1;
    }

    bootln!(
        "[loader] jump       bootinfo {:p}, magic {:#x}, size {}",
        ptr::addr_of!(BOOT_INFO),
        info.magic,
        info.size
    );
    // Explicit RDI handoff: a direct indirect call through a Rust function
    // pointer is not the ABI we want to leave to compiler lowering here.
    unsafe {
        core::arch::asm!(
            "mov rdi, {info}",
            "jmp {entry}",
            info = in(reg) ptr::addr_of!(BOOT_INFO),
            entry = in(reg) kernel.entry,
            options(noreturn)
        )
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial_str("\n[loader] panic; halting\n");
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack, preserves_flags)) }
    }
}
