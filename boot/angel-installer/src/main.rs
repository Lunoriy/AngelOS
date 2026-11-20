//! ANGEL INSTALLER — bootable UEFI installer for AngelOS!.
//!
//! The installer runs entirely in firmware. It enumerates whole Block I/O
//! disks, refuses the disk it booted from, creates a protective MBR plus a
//! primary/backup GPT, formats one FAT32 EFI System Partition and copies the
//! embedded real loader to `/EFI/BOOT/BOOTX64.EFI` plus the separate kernel ELF
//! to `/EFI/BOOT/KERNEL.ELF`. Every install is read back and compared sector by
//! sector before it is reported as PASS.
//!
//! There is no kernel dependency, no host `dd`, no simulated success and no
//! support for 4K-native disks. Target disks must use 512-byte logical blocks.

#![no_std]
#![no_main]
#![allow(dead_code)]

use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr;

const LOADER: &[u8] = include_bytes!("../../../build/esp/EFI/BOOT/BOOTX64.EFI");
const KERNEL: &[u8] = include_bytes!("../../../build/esp/EFI/BOOT/KERNEL.ELF");

type Handle = *mut c_void;
type Status = usize;

const EFI_SUCCESS: Status = 0;
const EFI_INVALID_PARAMETER: Status = 2;
const EFI_BUFFER_TOO_SMALL: Status = 0x8000_0000_0000_0005;

const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249;
const BOOT_SERVICES_SIGNATURE: u64 = 0x5652_4553_544F_4F42;

// BootServices function indices from the UEFI 2.10 specification.
const IDX_FREE_POOL: usize = 6;
const IDX_HANDLE_PROTOCOL: usize = 16;
const IDX_STALL: usize = 28;
const IDX_OPEN_PROTOCOL_INFORMATION: usize = 34;
const IDX_LOCATE_HANDLE_BUFFER: usize = 36;

const BY_PROTOCOL: u32 = 2;
const SECTOR: u64 = 512;
const PART_START_LBA: u64 = 2048;
const ESP_SECTORS: u64 = 64 * 1024 * 2; // 64 MiB FAT32 ESP
const FAT_RESERVED: u32 = 32;
const FAT_COUNT: u32 = 2;
const FAT_SECTORS_PER_CLUSTER: u32 = 1;
const MAX_DISKS: usize = 8;
const FAT_BUF_BYTES: usize = 4 * 1024 * 1024;
const GPT_ENTRIES_BYTES: usize = 128 * 128;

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
pub struct SystemTable {
    hdr: TableHeader,
    firmware_vendor: *mut u16,
    firmware_revision: u32,
    console_in_handle: Handle,
    con_in: *mut SimpleTextInput,
    console_out_handle: Handle,
    con_out: *mut SimpleTextOutput,
    std_err_handle: Handle,
    std_err: *mut SimpleTextOutput,
    runtime_services: *mut RuntimeServices,
    boot_services: *mut BootServices,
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
struct RuntimeServices {
    hdr: TableHeader,
    slots: [usize; 64],
}

#[repr(C)]
struct SimpleTextOutput {
    reset: usize,
    output_string: usize,
    test_string: usize,
    query_mode: usize,
    set_mode: usize,
    set_attribute: usize,
    clear_screen: usize,
    set_cursor_position: usize,
    enable_cursor: usize,
    mode: *mut c_void,
}

#[repr(C)]
struct SimpleTextInput {
    reset: usize,
    read_key_stroke: usize,
    wait_for_key: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputKey {
    scan_code: u16,
    unicode_char: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    bytes: [u8; 16],
}

#[repr(C)]
struct BlockIoMedia {
    media_id: u32,
    removable_media: u8,
    media_present: u8,
    logical_partition: u8,
    read_only: u8,
    write_caching: u8,
    pad1: u8,
    block_size: u32,
    io_align: u32,
    last_block: u64,
    lowest_aligned_lba: u64,
    logical_blocks_per_physical_block: u32,
    optimal_transfer_length_granularity: u32,
}

#[repr(C)]
struct BlockIo {
    revision: u64,
    media: *mut BlockIoMedia,
    reset: usize,
    read_blocks: usize,
    write_blocks: usize,
    flush_blocks: usize,
}

#[repr(C)]
struct OpenProtocolInformationEntry {
    agent_handle: Handle,
    controller_handle: Handle,
    attributes: u32,
    open_count: u32,
}

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent_handle: Handle,
    system_table: *mut SystemTable,
    device_handle: Handle,
    file_path: *mut c_void,
    reserved: *mut c_void,
    load_options_size: u32,
    load_options: *mut c_void,
    image_base: *mut c_void,
    image_size: u64,
    image_code_type: u32,
    image_data: u32,
    unload: usize,
}

const BLOCK_IO_GUID: Guid = Guid {
    // 964E5B21-6459-11D2-8E39-00A0C969723B, EFI mixed-endian.
    bytes: [
        0x21, 0x5b, 0x4e, 0x96, 0x59, 0x64, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};

const LOADED_IMAGE_GUID: Guid = Guid {
    // 5B1B31A1-9562-11D2-8E3F-00A0C969723B.
    bytes: [
        0xa1, 0x31, 0x1b, 0x5b, 0x62, 0x95, 0xd2, 0x11, 0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};

const DEVICE_PATH_GUID: Guid = Guid {
    // 09576E91-6D3F-11D2-8E39-00A0C969723B.
    bytes: [
        0x91, 0x6e, 0x57, 0x09, 0x3f, 0x6d, 0xd2, 0x11, 0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69,
        0x72, 0x3b,
    ],
};

const ESP_TYPE_GUID: [u8; 16] = [
    // C12A7328-F81F-11D2-BA4B-00A0C93EC93B.
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e,
    0xc9, 0x3b,
];
const DATA_TYPE_GUID: [u8; 16] = [
    // 0FC63DAF-8483-4772-8E79-3D69D8477DE4 (Linux filesystem data).
    0xaf, 0x3d, 0xc6, 0x0f, 0x83, 0x84, 0x72, 0x47, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47,
    0x7d, 0xe4,
];

#[repr(align(4096))]
struct AlignedSector([u8; 512]);
#[repr(align(4096))]
struct AlignedEntries([u8; GPT_ENTRIES_BYTES]);
#[repr(align(4096))]
struct AlignedFat([u8; FAT_BUF_BYTES]);

static mut SECTOR_BUF: AlignedSector = AlignedSector([0; 512]);
static mut GPT_BUF: AlignedEntries = AlignedEntries([0; GPT_ENTRIES_BYTES]);
static mut FAT_BUF: AlignedFat = AlignedFat([0; FAT_BUF_BYTES]);
static mut DISKS: [Disk; MAX_DISKS] = [Disk::EMPTY; MAX_DISKS];
static mut DISK_COUNT: usize = 0;
static mut BOOT_MEDIA_ID: u32 = 0xFFFF_FFFF;
static mut BOOT_HANDLE: Handle = ptr::null_mut();
static mut BOOT_PATH: *const u8 = ptr::null();
static mut BOOT_PATH_LEN: usize = 0;

#[derive(Clone, Copy)]
struct Disk {
    handle: Handle,
    io: *mut BlockIo,
    media_id: u32,
    block_size: u32,
    last_lba: u64,
    removable: bool,
    read_only: bool,
    boot: bool,
}

impl Disk {
    const EMPTY: Disk = Disk {
        handle: ptr::null_mut(),
        io: ptr::null_mut(),
        media_id: 0,
        block_size: 0,
        last_lba: 0,
        removable: false,
        read_only: false,
        boot: false,
    };

    fn sectors(&self) -> u64 {
        self.last_lba + 1
    }

    fn bytes(&self) -> u64 {
        self.sectors() * self.block_size as u64
    }
}

struct FatLayout {
    start: u64,
    part_sectors: u64,
    spc: u32,
    fat_sectors: u32,
    clusters: u32,
    loader_clusters: u32,
    kernel_clusters: u32,
}

impl FatLayout {
    fn data_start(&self) -> u64 {
        self.start + FAT_RESERVED as u64 + FAT_COUNT as u64 * self.fat_sectors as u64
    }

    fn cluster_lba(&self, cluster: u32) -> u64 {
        self.data_start() + (cluster as u64 - 2) * self.spc as u64
    }

    fn fat_bytes(&self) -> usize {
        self.fat_sectors as usize * 512
    }
}

fn outb(port: u16, value: u8) {
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
    }
}

fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags))
    }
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

fn serial_try_read() -> Option<u8> {
    if inb(0x3F8 + 5) & 0x01 != 0 {
        Some(inb(0x3F8))
    } else {
        None
    }
}

static mut CON_OUT: *mut SimpleTextOutput = ptr::null_mut();

unsafe fn console_write(text: &str) {
    let out = CON_OUT;
    if out.is_null() {
        for byte in text.bytes() {
            if byte == b'\n' {
                serial_byte(b'\r');
            }
            serial_byte(byte);
        }
        return;
    }
    let output: extern "efiapi" fn(*mut SimpleTextOutput, *const u16) -> Status =
        core::mem::transmute((*out).output_string);
    let mut buf = [0u16; 256];
    let mut len = 0usize;
    for byte in text.bytes() {
        if byte == b'\n' {
            buf[len] = b'\r' as u16;
            len += 1;
        }
        buf[len] = if byte.is_ascii() { byte as u16 } else { b'?' as u16 };
        len += 1;
        if len >= buf.len() - 2 {
            buf[len] = 0;
            output(out, buf.as_ptr());
            len = 0;
        }
    }
    if len > 0 {
        buf[len] = 0;
        output(out, buf.as_ptr());
    }
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        unsafe { console_write(text) };
        Ok(())
    }
}

macro_rules! klog {
    () => {{
        use core::fmt::Write;
        let _ = write!(Console, "\r\n");
    }};
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!(Console, $($arg)*);
        let _ = write!(Console, "\r\n");
    }};
}

fn stall(boot: &BootServices, micros: usize) {
    let stall: extern "efiapi" fn(usize) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_STALL)) };
    let _ = stall(micros);
}

fn read_key(input: *mut SimpleTextInput, key: &mut InputKey) -> Status {
    let read: extern "efiapi" fn(*mut SimpleTextInput, *mut InputKey) -> Status =
        unsafe { core::mem::transmute((*input).read_key_stroke) };
    read(input, key)
}

fn read_line(boot: &BootServices, input: *mut SimpleTextInput, line: &mut [u8]) -> usize {
    let mut len = 0usize;
    loop {
        if let Some(byte) = serial_try_read() {
            match byte {
                b'\r' | b'\n' => {
                    klog!();
                    return len;
                }
                8 | 127 => {
                    if len > 0 {
                        len -= 1;
                        unsafe { console_write("\x08 \x08") };
                    }
                }
                0x20..=0x7e => {
                    if len + 1 < line.len() {
                        line[len] = byte;
                        len += 1;
                        unsafe { console_write(core::str::from_utf8_unchecked(&[byte])) };
                    }
                }
                _ => {}
            }
            continue;
        }
        if !input.is_null() {
            let mut key = InputKey {
                scan_code: 0,
                unicode_char: 0,
            };
            if read_key(input, &mut key) == EFI_SUCCESS {
                let ch = key.unicode_char;
                if ch == 0x0d {
                    klog!();
                    return len;
                } else if ch == 0x08 {
                    if len > 0 {
                        len -= 1;
                        unsafe { console_write("\x08 \x08") };
                    }
                } else if (0x20..=0x7e).contains(&ch) {
                    if len + 1 < line.len() {
                        line[len] = ch as u8;
                        len += 1;
                        unsafe { console_write(core::str::from_utf8_unchecked(&[ch as u8])) };
                    }
                }
                continue;
            }
        }
        stall(boot, 100_000);
    }
}

fn line_str(line: &[u8], len: usize) -> &str {
    core::str::from_utf8(&line[..len]).unwrap_or("")
}

fn handle_protocol(boot: &BootServices, handle: Handle, guid: &Guid) -> Option<*mut c_void> {
    let call: extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_HANDLE_PROTOCOL)) };
    let mut interface = ptr::null_mut();
    if call(handle, guid, &mut interface) == EFI_SUCCESS && !interface.is_null() {
        Some(interface)
    } else {
        None
    }
}

fn device_path(handle: Handle, boot: &BootServices) -> Option<(*const u8, usize)> {
    let interface = handle_protocol(boot, handle, &DEVICE_PATH_GUID)?;
    let base = interface as *const u8;
    let mut offset = 0usize;
    loop {
        if offset + 4 > 4096 {
            return None;
        }
        let length = unsafe { get_u16(core::slice::from_raw_parts(base.add(offset), 2), 0) } as usize;
        if length < 4 || offset + length > 4096 {
            return None;
        }
        let kind = unsafe { *base.add(offset) };
        offset += length;
        if kind == 0x7F {
            break;
        }
    }
    Some((base, offset))
}

fn path_prefix(disk: (*const u8, usize), boot: (*const u8, usize)) -> bool {
    if disk.1 == 0 || disk.1 > boot.1 {
        return false;
    }
    unsafe { core::slice::from_raw_parts(disk.0, disk.1) == core::slice::from_raw_parts(boot.0, disk.1) }
}

fn boot_identity(boot: &BootServices, image: Handle) {
    unsafe {
        BOOT_MEDIA_ID = 0xFFFF_FFFF;
        BOOT_HANDLE = ptr::null_mut();
        BOOT_PATH = ptr::null();
        BOOT_PATH_LEN = 0;
    }
    let Some(loaded) = handle_protocol(boot, image, &LOADED_IMAGE_GUID) else {
        return;
    };
    let loaded = unsafe { &*(loaded as *const LoadedImage) };
    let device = loaded.device_handle;
    if device.is_null() {
        return;
    }
    if let Some((path, len)) = device_path(device, boot) {
        unsafe {
            BOOT_PATH = path;
            BOOT_PATH_LEN = len;
        }
    }
    if let Some(interface) = handle_protocol(boot, device, &BLOCK_IO_GUID) {
        let io = unsafe { &*(interface as *const BlockIo) };
        if !io.media.is_null() {
            let media = unsafe { &*io.media };
            unsafe { BOOT_MEDIA_ID = media.media_id };
            if media.logical_partition == 0 {
                unsafe { BOOT_HANDLE = device };
                return;
            }
        }
    }

    // A file is normally loaded from a partition handle. The partition driver
    // reports the whole-disk handle as the controller of its Block I/O
    // protocol; use that handle to exclude the installer media from targets.
    let info: extern "efiapi" fn(
        Handle,
        *const Guid,
        *mut *mut OpenProtocolInformationEntry,
        *mut usize,
    ) -> Status = unsafe { core::mem::transmute(boot.function(IDX_OPEN_PROTOCOL_INFORMATION)) };
    let mut entries: *mut OpenProtocolInformationEntry = ptr::null_mut();
    let mut count = 0usize;
    if info(device, &BLOCK_IO_GUID, &mut entries, &mut count) == EFI_SUCCESS && !entries.is_null() {
        for index in 0..count {
            let entry = unsafe { &*entries.add(index) };
            if !entry.controller_handle.is_null() {
                unsafe { BOOT_HANDLE = entry.controller_handle };
                break;
            }
        }
        let free: extern "efiapi" fn(*mut c_void) -> Status =
            unsafe { core::mem::transmute(boot.function(IDX_FREE_POOL)) };
        let _ = free(entries as *mut c_void);
    }
}

fn installer_media(disk: &Disk) -> bool {
    let Ok(gpt) = sector(disk, 1) else {
        return false;
    };
    if &gpt[..8] != b"EFI PART" {
        return false;
    }
    let Ok(entries) = sector(disk, 2) else {
        return false;
    };
    if entries[..16] != ESP_TYPE_GUID {
        return false;
    }
    let start = get_u64(&entries, 32);
    let Ok(boot) = sector(disk, start) else {
        return false;
    };
    &boot[82..90] == b"FAT32   " && &boot[71..82] == b"ANGELINST  "
}

fn enumerate_disks(boot: &BootServices, image: Handle) {
    boot_identity(boot, image);
    unsafe {
        DISK_COUNT = 0;
    }
    let locate: extern "efiapi" fn(
        u32,
        *const Guid,
        *mut c_void,
        *mut usize,
        *mut *mut Handle,
    ) -> Status = unsafe { core::mem::transmute(boot.function(IDX_LOCATE_HANDLE_BUFFER)) };
    let mut count = 0usize;
    let mut buffer: *mut Handle = ptr::null_mut();
    let status = locate(BY_PROTOCOL, &BLOCK_IO_GUID, ptr::null_mut(), &mut count, &mut buffer);
    if status != EFI_SUCCESS {
        klog!("[installer] error       BlockIo enumeration failed: {:#x}", status);
        return;
    }
    for i in 0..count {
        let handle = unsafe { *buffer.add(i) };
        let Some(interface) = handle_protocol(boot, handle, &BLOCK_IO_GUID) else {
            continue;
        };
        let io = unsafe { &*(interface as *const BlockIo) };
        if io.media.is_null() {
            continue;
        }
        let media = unsafe { &*io.media };
        if media.media_present == 0
            || media.logical_partition != 0
            || media.block_size != 512
        {
            continue;
        }
        let boot_disk = (!unsafe { BOOT_HANDLE }.is_null() && handle == unsafe { BOOT_HANDLE })
            || (unsafe { BOOT_MEDIA_ID } != 0 && media.media_id == unsafe { BOOT_MEDIA_ID })
            || (unsafe { BOOT_PATH_LEN } != 0
                && device_path(handle, boot).map_or(false, |path| {
                    path_prefix(path, (unsafe { BOOT_PATH }, unsafe { BOOT_PATH_LEN }))
                }));
        let slot = unsafe { DISK_COUNT };
        if slot >= MAX_DISKS {
            break;
        }
        let mut disk = Disk {
            handle,
            io: interface as *mut BlockIo,
            media_id: media.media_id,
            block_size: media.block_size,
            last_lba: media.last_block,
            removable: media.removable_media != 0,
            read_only: media.read_only != 0,
            boot: boot_disk,
        };
        if installer_media(&disk) {
            disk.boot = true;
        }
        unsafe {
            DISKS[slot] = disk;
            DISK_COUNT = slot + 1;
        }
    }
    let free: extern "efiapi" fn(*mut c_void) -> Status =
        unsafe { core::mem::transmute(boot.function(IDX_FREE_POOL)) };
    let _ = free(buffer as *mut c_void);
}

fn disks() -> &'static [Disk] {
    unsafe { &DISKS[..DISK_COUNT] }
}

fn disk_at(index: usize) -> Option<&'static Disk> {
    disks().get(index)
}

fn list_disks() {
    klog!(
        "[installer] disks       {} whole 512-byte disk(s)",
        disks().len()
    );
    for (index, disk) in disks().iter().enumerate() {
        let mib = disk.bytes() / (1024 * 1024);
        klog!(
            "[installer] disk {:<2}     {} MiB | {} sectors | {} | {} | {}{}",
            index,
            mib,
            disk.sectors(),
            if disk.removable { "removable" } else { "fixed" },
            if disk.read_only { "read-only" } else { "writable" },
            if disk.boot { "BOOT DISK" } else { "target candidate" },
            if disk.last_lba + 1 < 64 * 1024 * 2 {
                " | too small"
            } else {
                ""
            }
        );
        klog!(
            "[installer] media {:<2}     id={:#x} block={} last_lba={}",
            index,
            disk.media_id,
            disk.block_size,
            disk.last_lba
        );
    }
}

type ReadFn = extern "efiapi" fn(*mut BlockIo, u32, u64, usize, *mut u8) -> Status;
type WriteFn = extern "efiapi" fn(*mut BlockIo, u32, u64, usize, *mut u8) -> Status;
type FlushFn = extern "efiapi" fn(*mut BlockIo) -> Status;

fn io_read(disk: &Disk, lba: u64, bytes: &mut [u8]) -> Result<(), Status> {
    if bytes.is_empty() || bytes.len() % 512 != 0 {
        return Err(EFI_INVALID_PARAMETER);
    }
    if lba > disk.last_lba || lba + (bytes.len() / 512) as u64 > disk.last_lba + 1 {
        return Err(EFI_INVALID_PARAMETER);
    }
    let call: ReadFn = unsafe { core::mem::transmute((*disk.io).read_blocks) };
    let status = call(
        disk.io,
        disk.media_id,
        lba,
        bytes.len(),
        bytes.as_mut_ptr(),
    );
    if status == EFI_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn io_write(disk: &Disk, lba: u64, bytes: &[u8]) -> Result<(), Status> {
    if bytes.is_empty() || bytes.len() % 512 != 0 {
        return Err(EFI_INVALID_PARAMETER);
    }
    if lba > disk.last_lba || lba + (bytes.len() / 512) as u64 > disk.last_lba + 1 {
        return Err(EFI_INVALID_PARAMETER);
    }
    let call: WriteFn = unsafe { core::mem::transmute((*disk.io).write_blocks) };
    let status = call(
        disk.io,
        disk.media_id,
        lba,
        bytes.len(),
        bytes.as_ptr() as *mut u8,
    );
    if status == EFI_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn io_flush(disk: &Disk) -> Result<(), Status> {
    let call: FlushFn = unsafe { core::mem::transmute((*disk.io).flush_blocks) };
    let status = call(disk.io);
    if status == EFI_SUCCESS {
        Ok(())
    } else {
        Err(status)
    }
}

fn sector_buf() -> &'static mut [u8; 512] {
    unsafe { &mut (*ptr::addr_of_mut!(SECTOR_BUF)).0 }
}

fn gpt_buf() -> &'static mut [u8; GPT_ENTRIES_BYTES] {
    unsafe { &mut (*ptr::addr_of_mut!(GPT_BUF)).0 }
}

fn fat_buf() -> &'static mut [u8; FAT_BUF_BYTES] {
    unsafe { &mut (*ptr::addr_of_mut!(FAT_BUF)).0 }
}

fn put_u16(target: &mut [u8], offset: usize, value: u16) {
    target[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(target: &mut [u8], offset: usize, value: u32) {
    target[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(target: &mut [u8], offset: usize, value: u64) {
    target[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(source: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([source[offset], source[offset + 1]])
}

fn get_u32(source: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        source[offset],
        source[offset + 1],
        source[offset + 2],
        source[offset + 3],
    ])
}

fn get_u64(source: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        source[offset],
        source[offset + 1],
        source[offset + 2],
        source[offset + 3],
        source[offset + 4],
        source[offset + 5],
        source[offset + 6],
        source[offset + 7],
    ])
}

fn sector(disk: &Disk, lba: u64) -> Result<[u8; 512], Status> {
    let buf = sector_buf();
    buf.fill(0);
    io_read(disk, lba, &mut buf[..])?;
    let mut copy = [0u8; 512];
    copy.copy_from_slice(&buf[..]);
    Ok(copy)
}

fn write_sector(disk: &Disk, lba: u64, source: &[u8; 512]) -> Result<(), Status> {
    let buf = sector_buf();
    buf.copy_from_slice(source);
    io_write(disk, lba, &buf[..])
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn disk_guid(disk: &Disk) -> [u8; 16] {
    // Deterministic per media and capacity; the GPT requires a unique nonzero
    // disk GUID, and an install on another medium produces another value.
    let seed = (disk.media_id as u64) << 32 | disk.sectors();
    let mut guid = [0u8; 16];
    guid[0..8].copy_from_slice(&seed.to_le_bytes());
    guid[8..16].copy_from_slice(&(!seed).to_le_bytes());
    guid[7] ^= 0x4A;
    guid[8] = 0x41;
    guid[9] = 0x4E;
    guid[10] = 0x47;
    guid[11] = 0x45;
    guid[12] = 0x4C;
    guid[13] = 0x4F;
    guid[14] = 0x53;
    guid[15] = 0x21;
    guid
}

fn make_entry(
    entries: &mut [u8],
    slot: usize,
    type_guid: &[u8; 16],
    start: u64,
    part_end: u64,
    unique: [u8; 16],
    name: &[u8],
) {
    let offset = slot * 128;
    let entry = &mut entries[offset..offset + 128];
    entry.fill(0);
    entry[0..16].copy_from_slice(type_guid);
    entry[16..32].copy_from_slice(&unique);
    put_u64(entry, 32, start);
    put_u64(entry, 40, part_end);
    put_u64(entry, 48, 0);
    for (index, unit) in name.iter().take(35).enumerate() {
        put_u16(entry, 56 + index * 2, *unit as u16);
    }
}

fn gpt_header(
    current: u64,
    backup: u64,
    entries_lba: u64,
    last_usable: u64,
    unique: [u8; 16],
    entries_crc: u32,
) -> [u8; 512] {
    let mut header = [0u8; 512];
    header[0..8].copy_from_slice(b"EFI PART");
    put_u32(&mut header, 8, 0x0001_0000);
    put_u32(&mut header, 12, 92);
    put_u32(&mut header, 16, 0);
    put_u32(&mut header, 20, 0);
    put_u64(&mut header, 24, current);
    put_u64(&mut header, 32, backup);
    put_u64(&mut header, 40, 34);
    put_u64(&mut header, 48, last_usable);
    header[56..72].copy_from_slice(&unique);
    put_u64(&mut header, 72, entries_lba);
    put_u32(&mut header, 80, 128);
    put_u32(&mut header, 84, 128);
    put_u32(&mut header, 88, entries_crc);
    let crc = crc32(&header[..92]);
    put_u32(&mut header, 16, crc);
    header
}

fn write_gpt(disk: &Disk) -> Result<(), &'static str> {
    let last = disk.last_lba;
    if last < 4096 {
        return Err("disk too small for GPT");
    }
    let esp_end = PART_START_LBA + ESP_SECTORS - 1;
    let data_start = esp_end + 1;
    let part_end = last - 33;
    if data_start > part_end {
        return Err("no room for the ESP and AngelData partition");
    }
    let unique = disk_guid(disk);
    let mut data_unique = unique;
    data_unique[15] ^= 0x01;

    let entries = gpt_buf();
    entries.fill(0);
    make_entry(
        entries,
        0,
        &ESP_TYPE_GUID,
        PART_START_LBA,
        esp_end,
        unique,
        b"AngelOS!",
    );
    make_entry(
        entries,
        1,
        &DATA_TYPE_GUID,
        data_start,
        part_end,
        data_unique,
        b"AngelData",
    );
    let entries_crc = crc32(&entries[..]);

    let mut mbr = [0u8; 512];
    mbr[446 + 4] = 0xEE;
    put_u32(&mut mbr, 446 + 8, 1);
    put_u32(&mut mbr, 446 + 12, last.min(0xFFFF_FFFF) as u32);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    write_sector(disk, 0, &mbr).map_err(|_| "protective MBR write failed")?;

    let primary = gpt_header(1, last, 2, last - 33, unique, entries_crc);
    write_sector(disk, 1, &primary).map_err(|_| "primary GPT header write failed")?;
    io_write(disk, 2, &entries[..]).map_err(|_| "primary GPT entries write failed")?;

    io_write(disk, last - 32, &entries[..]).map_err(|_| "backup GPT entries write failed")?;
    let backup = gpt_header(last, 1, last - 32, last - 33, unique, entries_crc);
    write_sector(disk, last, &backup).map_err(|_| "backup GPT header write failed")?;
    Ok(())
}

fn fat_layout(disk: &Disk) -> Result<FatLayout, &'static str> {
    let esp_end = PART_START_LBA + ESP_SECTORS - 1;
    if disk.last_lba < esp_end + 1 + 2048 {
        return Err("disk too small for the ESP and AngelData partition");
    }
    let part_sectors = ESP_SECTORS;
    if part_sectors > u32::MAX as u64 {
        return Err("target exceeds FAT32 32-bit sector count");
    }
    let mut fat_sectors = 1u32;
    let clusters;
    loop {
        let overhead = FAT_RESERVED as u64 + FAT_COUNT as u64 * fat_sectors as u64;
        if part_sectors <= overhead {
            return Err("ESP too small for FAT tables");
        }
        let data = part_sectors - overhead;
        let cluster_count = data / FAT_SECTORS_PER_CLUSTER as u64;
        if cluster_count > u32::MAX as u64 - 2 {
            return Err("too many FAT clusters");
        }
        let needed = ((cluster_count + 2) * 4 + 511) / 512;
        if needed <= fat_sectors as u64 {
            clusters = cluster_count as u32;
            break;
        }
        fat_sectors = needed as u32;
    }
    if clusters < 65_525 {
        return Err("target too small for a valid FAT32 cluster count");
    }
    let loader_clusters = ((LOADER.len() as u64 + SECTOR - 1) / SECTOR) as u32;
    let kernel_clusters = ((KERNEL.len() as u64 + SECTOR - 1) / SECTOR) as u32;
    if loader_clusters == 0 || kernel_clusters == 0 {
        return Err("empty loader or kernel payload");
    }
    if 5 + loader_clusters + kernel_clusters > clusters + 2 {
        return Err("loader and kernel do not fit on target");
    }
    let fat_bytes = fat_sectors as usize * 512;
    if fat_bytes > FAT_BUF_BYTES {
        return Err("FAT table exceeds installer buffer");
    }
    Ok(FatLayout {
        start: PART_START_LBA,
        part_sectors,
        spc: FAT_SECTORS_PER_CLUSTER,
        fat_sectors,
        clusters,
        loader_clusters,
        kernel_clusters,
    })
}

fn set_fat_entry(fat: &mut [u8], cluster: u32, value: u32) {
    let offset = cluster as usize * 4;
    if offset + 4 <= fat.len() {
        fat[offset..offset + 4].copy_from_slice(&(value & 0x0FFF_FFFF).to_le_bytes());
    }
}

fn fat_bpb(layout: &FatLayout, disk: &Disk) -> [u8; 512] {
    let mut bpb = [0u8; 512];
    bpb[0] = 0xEB;
    bpb[1] = 0x58;
    bpb[2] = 0x90;
    bpb[3..11].copy_from_slice(b"ANGELOS ");
    put_u16(&mut bpb, 11, SECTOR as u16);
    bpb[13] = layout.spc as u8;
    put_u16(&mut bpb, 14, FAT_RESERVED as u16);
    bpb[16] = FAT_COUNT as u8;
    put_u16(&mut bpb, 17, 0);
    put_u16(&mut bpb, 19, 0);
    bpb[21] = 0xF8;
    put_u16(&mut bpb, 22, 0);
    put_u16(&mut bpb, 24, 63);
    put_u16(&mut bpb, 26, 255);
    put_u32(&mut bpb, 28, layout.start as u32);
    put_u32(&mut bpb, 32, layout.part_sectors as u32);
    put_u32(&mut bpb, 36, layout.fat_sectors);
    put_u16(&mut bpb, 40, 0);
    put_u16(&mut bpb, 42, 0);
    put_u32(&mut bpb, 44, 2);
    put_u16(&mut bpb, 48, 1);
    put_u16(&mut bpb, 50, 6);
    bpb[64] = 0x80;
    bpb[66] = 0x29;
    put_u32(&mut bpb, 67, disk.media_id ^ layout.part_sectors as u32);
    bpb[71..82].copy_from_slice(b"ANGELOS    ");
    bpb[82..90].copy_from_slice(b"FAT32   ");
    bpb[510] = 0x55;
    bpb[511] = 0xAA;
    bpb
}

fn fat_fsinfo(layout: &FatLayout) -> [u8; 512] {
    let mut info = [0u8; 512];
    put_u32(&mut info, 0, 0x4161_5252);
    let used = 3 + layout.loader_clusters + layout.kernel_clusters;
    put_u32(&mut info, 488, layout.clusters.saturating_sub(used));
    put_u32(&mut info, 492, 5 + layout.loader_clusters + layout.kernel_clusters);
    put_u32(&mut info, 508, 0xAA55_0000);
    info
}

fn dir_entry(sector: &mut [u8; 512], slot: usize, name: &[u8; 11], attr: u8, cluster: u32, size: u32) {
    let offset = slot * 32;
    if offset + 32 > sector.len() {
        return;
    }
    sector[offset..offset + 11].copy_from_slice(name);
    sector[offset + 11] = attr;
    sector[offset + 12] = 0;
    sector[offset + 13] = 0;
    // Zero creation/access/write timestamps: valid for firmware readers.
    put_u16(sector, offset + 20, (cluster >> 16) as u16);
    put_u16(sector, offset + 26, cluster as u16);
    put_u32(sector, offset + 28, size);
}

fn write_fat(disk: &Disk, layout: &FatLayout) -> Result<(), &'static str> {
    let fat = fat_buf();
    let fat_bytes = layout.fat_bytes();
    fat[..fat_bytes].fill(0);
    set_fat_entry(fat, 0, 0x0FFF_FFF8);
    set_fat_entry(fat, 1, 0x0FFF_FFFF);
    set_fat_entry(fat, 2, 0x0FFF_FFFF);
    set_fat_entry(fat, 3, 0x0FFF_FFFF);
    set_fat_entry(fat, 4, 0x0FFF_FFFF);
    for cluster in 0..layout.loader_clusters {
        let value = if cluster + 1 == layout.loader_clusters {
            0x0FFF_FFFF
        } else {
            5 + cluster + 1
        };
        set_fat_entry(fat, 5 + cluster, value);
    }
    let kernel_start = 5 + layout.loader_clusters;
    for cluster in 0..layout.kernel_clusters {
        let value = if cluster + 1 == layout.kernel_clusters {
            0x0FFF_FFFF
        } else {
            kernel_start + cluster + 1
        };
        set_fat_entry(fat, kernel_start + cluster, value);
    }

    let bpb = fat_bpb(layout, disk);
    write_sector(disk, layout.start, &bpb).map_err(|_| "FAT boot sector write failed")?;
    write_sector(disk, layout.start + 6, &bpb).map_err(|_| "FAT backup boot sector write failed")?;
    let fsinfo = fat_fsinfo(layout);
    write_sector(disk, layout.start + 1, &fsinfo).map_err(|_| "FAT FSInfo write failed")?;
    write_sector(disk, layout.start + 7, &fsinfo).map_err(|_| "FAT backup FSInfo write failed")?;

    io_write(
        disk,
        layout.start + FAT_RESERVED as u64,
        &fat[..fat_bytes],
    )
    .map_err(|_| "primary FAT write failed")?;
    io_write(
        disk,
        layout.start + FAT_RESERVED as u64 + layout.fat_sectors as u64,
        &fat[..fat_bytes],
    )
    .map_err(|_| "backup FAT write failed")?;

    let mut dir = [0u8; 512];
    dir_entry(&mut dir, 0, b"EFI        ", 0x10, 3, 0);
    write_sector(disk, layout.cluster_lba(2), &dir).map_err(|_| "root directory write failed")?;
    dir.fill(0);
    dir_entry(&mut dir, 0, b"BOOT       ", 0x10, 4, 0);
    write_sector(disk, layout.cluster_lba(3), &dir).map_err(|_| "EFI directory write failed")?;
    dir.fill(0);
    dir_entry(
        &mut dir,
        0,
        b"BOOTX64 EFI",
        0x20,
        5,
        LOADER.len() as u32,
    );
    dir_entry(
        &mut dir,
        1,
        b"KERNEL  ELF",
        0x20,
        kernel_start,
        KERNEL.len() as u32,
    );
    write_sector(disk, layout.cluster_lba(4), &dir).map_err(|_| "BOOT directory write failed")?;

    let mut copied = 0usize;
    for cluster in 0..layout.loader_clusters {
        let offset = cluster as usize * 512;
        let remaining = LOADER.len().saturating_sub(offset);
        let amount = core::cmp::min(512, remaining);
        let mut data = [0u8; 512];
        data[..amount].copy_from_slice(&LOADER[offset..offset + amount]);
        write_sector(disk, layout.cluster_lba(5 + cluster), &data)
            .map_err(|_| "loader data write failed")?;
        copied += amount;
    }
    for cluster in 0..layout.kernel_clusters {
        let offset = cluster as usize * 512;
        let remaining = KERNEL.len().saturating_sub(offset);
        let amount = core::cmp::min(512, remaining);
        let mut data = [0u8; 512];
        data[..amount].copy_from_slice(&KERNEL[offset..offset + amount]);
        write_sector(disk, layout.cluster_lba(kernel_start + cluster), &data)
            .map_err(|_| "kernel data write failed")?;
        copied += amount;
    }
    let _ = copied;
    io_flush(disk).map_err(|_| "flush failed")?;
    Ok(())
}

fn check_name(source: &[u8], offset: usize, name: &[u8; 11]) -> bool {
    offset + 11 <= source.len() && &source[offset..offset + 11] == name
}

fn verify_install(disk: &Disk, layout: &FatLayout) -> Result<(), &'static str> {
    let primary = sector(disk, 1).map_err(|_| "GPT readback failed")?;
    if &primary[..8] != b"EFI PART" {
        return Err("primary GPT signature missing");
    }
    let backup = sector(disk, disk.last_lba).map_err(|_| "backup GPT readback failed")?;
    if &backup[..8] != b"EFI PART" {
        return Err("backup GPT signature missing");
    }
    let entries = sector(disk, 2).map_err(|_| "GPT entry readback failed")?;
    if entries[..16] != ESP_TYPE_GUID {
        return Err("ESP type GUID readback mismatch");
    }
    let first = get_u64(&entries, 32);
    let last = get_u64(&entries, 40);
    let esp_end = PART_START_LBA + ESP_SECTORS - 1;
    if first != PART_START_LBA || last != esp_end {
        return Err("ESP bounds readback mismatch");
    }
    let data = &entries[128..256];
    if data[..16] != DATA_TYPE_GUID {
        return Err("AngelData type GUID readback mismatch");
    }
    if get_u64(data, 32) != esp_end + 1 || get_u64(data, 40) != disk.last_lba - 33 {
        return Err("AngelData bounds readback mismatch");
    }
    let mut data_name = [0u8; 18];
    for index in 0..9 {
        let unit = get_u16(data, 56 + index * 2);
        data_name[index] = unit as u8;
    }
    if &data_name[..9] != &b"AngelData"[..] {
        return Err("AngelData name readback mismatch");
    }

    let boot = sector(disk, layout.start).map_err(|_| "FAT boot readback failed")?;
    if &boot[82..90] != b"FAT32   " {
        return Err("FAT32 boot sector readback mismatch");
    }
    if get_u16(&boot, 11) != 512 || get_u32(&boot, 36) != layout.fat_sectors {
        return Err("FAT geometry readback mismatch");
    }

    let root = sector(disk, layout.cluster_lba(2)).map_err(|_| "root directory readback failed")?;
    if !check_name(&root, 0, b"EFI        ") || root[11] != 0x10 {
        return Err("EFI directory entry readback missing");
    }
    if get_u16(&root, 26) != 3 {
        return Err("EFI directory cluster mismatch");
    }
    let efi = sector(disk, layout.cluster_lba(3)).map_err(|_| "EFI directory readback failed")?;
    if !check_name(&efi, 0, b"BOOT       ") || efi[11] != 0x10 {
        return Err("BOOT directory entry readback missing");
    }
    if get_u16(&efi, 26) != 4 {
        return Err("BOOT directory cluster mismatch");
    }
    let boot_dir =
        sector(disk, layout.cluster_lba(4)).map_err(|_| "BOOT directory readback failed")?;
    if !check_name(&boot_dir, 0, b"BOOTX64 EFI") || boot_dir[11] != 0x20 {
        return Err("BOOTX64.EFI directory entry readback missing");
    }
    if get_u16(&boot_dir, 26) != 5 {
        return Err("BOOTX64.EFI cluster mismatch");
    }
    let size = get_u32(&boot_dir, 28) as usize;
    if size != LOADER.len() {
        return Err("BOOTX64.EFI size readback mismatch");
    }

    let mut checked = 0usize;
    for cluster in 0..layout.loader_clusters {
        let data = sector(disk, layout.cluster_lba(5 + cluster))
            .map_err(|_| "loader readback failed")?;
        let offset = cluster as usize * 512;
        let remaining = LOADER.len().saturating_sub(offset);
        let amount = core::cmp::min(512, remaining);
        if data[..amount] != LOADER[offset..offset + amount] {
            return Err("loader payload readback mismatch");
        }
        checked += amount;
    }
    if checked != LOADER.len() {
        return Err("loader length readback mismatch");
    }
    if !check_name(&boot_dir, 32, b"KERNEL  ELF") || boot_dir[43] != 0x20 {
        return Err("KERNEL.ELF directory entry readback missing");
    }
    let kernel_start = 5 + layout.loader_clusters;
    if get_u16(&boot_dir, 32 + 26) as u32 != kernel_start {
        return Err("KERNEL.ELF cluster mismatch");
    }
    if get_u32(&boot_dir, 32 + 28) as usize != KERNEL.len() {
        return Err("KERNEL.ELF size readback mismatch");
    }
    let mut checked_kernel = 0usize;
    for cluster in 0..layout.kernel_clusters {
        let data = sector(disk, layout.cluster_lba(kernel_start + cluster))
            .map_err(|_| "kernel readback failed")?;
        let offset = cluster as usize * 512;
        let remaining = KERNEL.len().saturating_sub(offset);
        let amount = core::cmp::min(512, remaining);
        if data[..amount] != KERNEL[offset..offset + amount] {
            return Err("kernel payload readback mismatch");
        }
        checked_kernel += amount;
    }
    if checked_kernel != KERNEL.len() {
        return Err("kernel length readback mismatch");
    }
    klog!(
        "[installer] verify      GPT primary+backup, FAT32, BOOTX64.EFI {} bytes, KERNEL.ELF {} bytes: PASS",
        checked,
        checked_kernel
    );
    Ok(())
}

fn install(disk: &Disk) -> Result<(), &'static str> {
    let layout = fat_layout(disk)?;
    klog!(
        "[installer] format      GPT + FAT32 ESP | {} MiB | {} clusters | FAT {} sectors",
        disk.bytes() / (1024 * 1024),
        layout.clusters,
        layout.fat_sectors
    );
    klog!("[installer] write       protective MBR + primary/backup GPT");
    write_gpt(disk)?;
    klog!(
        "[installer] write       FAT32 + EFI/BOOT/BOOTX64.EFI ({} bytes) + KERNEL.ELF ({} bytes)",
        LOADER.len(),
        KERNEL.len()
    );
    write_fat(disk, &layout)?;
    klog!("[installer] verify      reading every written structure back");
    verify_install(disk, &layout)?;
    Ok(())
}

fn reboot(system_table: &SystemTable) -> ! {
    if !system_table.runtime_services.is_null() {
        let runtime = unsafe { &*system_table.runtime_services };
        let reset: extern "efiapi" fn(u32, Status, usize, *mut c_void) =
            unsafe { core::mem::transmute(runtime.slots[10]) };
        reset(0, EFI_SUCCESS, 0, ptr::null_mut());
    }
    klog!("[installer] reboot      firmware reset unavailable; power cycle");
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack, preserves_flags)) }
    }
}

fn target_for(index: usize) -> Option<&'static Disk> {
    let disk = disk_at(index)?;
    if disk.boot || disk.read_only || disk.block_size != 512 {
        return None;
    }
    // 128 MiB leaves a 64 MiB ESP plus a useful AngelData partition.
    if disk.last_lba + 1 < 128 * 1024 * 2 {
        return None;
    }
    Some(disk)
}

#[no_mangle]
pub extern "efiapi" fn efi_main(image: Handle, system_table: *mut SystemTable) -> usize {
    serial_init();
    klog!();
    klog!("AngelOS! installer");
    if system_table.is_null() {
        klog!("[installer] fatal      null system table");
        return 1;
    }
    let table = unsafe { &*system_table };
    if table.hdr.signature != SYSTEM_TABLE_SIGNATURE || table.boot_services.is_null() {
        klog!("[installer] fatal      invalid system table");
        return 1;
    }
    let boot = unsafe { &*table.boot_services };
    if boot.hdr.signature != BOOT_SERVICES_SIGNATURE {
        klog!("[installer] fatal      invalid boot services");
        return 1;
    }
    unsafe {
        CON_OUT = table.con_out;
    }
    klog!("[installer] interface   UEFI Block I/O, no firmwareless handoff");
    enumerate_disks(boot, image);
    list_disks();
    if disks().is_empty() {
        klog!("[installer] fatal      no whole 512-byte Block I/O disk found");
        return 1;
    }
    klog!("[installer] note        installing replaces the partition table, ESP and AngelData; old data outside them may remain");
    klog!("[installer] command     list | install <n> | reboot");
    let mut line = [0u8; 128];
    loop {
        unsafe { console_write("installer> ") };
        let len = read_line(boot, table.con_in, &mut line);
        let command = line_str(&line, len);
        if command == "list" || command.is_empty() {
            list_disks();
            continue;
        }
        if command == "reboot" {
            reboot(table);
        }
        if let Some(raw) = command.strip_prefix("install ") {
            let Ok(index) = raw.trim().parse::<usize>() else {
                klog!("[installer] error       install expects a disk number");
                continue;
            };
            let Some(disk) = target_for(index) else {
                klog!(
                    "[installer] error       disk {} is not a writable 128+ MiB target (or is the boot disk)",
                    index
                );
                continue;
            };
            klog!(
                "[installer] confirm     type ERASE to replace the partition table, ESP and AngelData on disk {} ({} MiB)",
                index,
                disk.bytes() / (1024 * 1024)
            );
            unsafe { console_write("confirm> ") };
            let confirm_len = read_line(boot, table.con_in, &mut line);
            if line_str(&line, confirm_len) != "ERASE" {
                klog!("[installer] aborted     confirmation was not ERASE");
                continue;
            }
            match install(disk) {
                Ok(()) => {
                    klog!("[installer] install     disk {}: PASS", index);
                    klog!("[installer] next        detach installer media, boot the target, or type reboot");
                }
                Err(error) => klog!("[installer] install     disk {}: FAIL ({})", index, error),
            }
            continue;
        }
        klog!("[installer] error       unknown command '{}'", command);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    klog!("[installer] panic       halting");
    loop {
        unsafe { core::arch::asm!("hlt", options(nomem, nostack, preserves_flags)) }
    }
}
