//! Minimal, hand-written UEFI bindings.
//!
//! AngelOS! deliberately depends on no prebuilt boot path and no UEFI crate:
//! the firmware ABI below is the only contract with UEFI, and it is used for
//! exactly three things — read the memory map, release the firmware, and report
//! who the firmware was. Everything after that is ANGEL-owned.

use core::ffi::c_void;

pub type Handle = *mut c_void;
pub type Status = usize;

pub const EFI_SUCCESS: Status = 0;
pub const EFI_BUFFER_TOO_SMALL: Status = 0x8000_0000_0000_0005;
pub const EFI_INVALID_PARAMETER: Status = 2;

pub const SYSTEM_TABLE_SIGNATURE: u64 = 0x5453_5953_2049_4249; // "IBI SYST"
pub const BOOT_SERVICES_SIGNATURE: u64 = 0x5652_4553_544F_4F42; // "BOOTSERV"

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub ty: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attributes: u64,
}

#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *mut u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut c_void,
    pub std_err_handle: Handle,
    pub std_err: *mut c_void,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut c_void,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

/// EFI_BOOT_SERVICES.
///
/// Every member is a function pointer (8 bytes), so the table is modelled as a
/// header plus a slot array instead of ~40 hand-written fields. Only the slots
/// AngelOS! actually calls are named; the indices follow UEFI 2.10, table 4.
#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    // The firmware table has ~44 function slots. The array is deliberately
    // larger than the slots AngelOS! calls so `LocateProtocol` (index 37) is
    // inside the modelled table.
    pub slots: [usize; 64],
}

/// A UEFI GUID, in the mixed-endian byte order EFI uses.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub bytes: [u8; 16],
}

/// `LocateProtocol` — index 37 in EFI_BOOT_SERVICES.
///
/// # Safety
/// The boot-services table and every protocol pointer are firmware-owned and
/// valid only until `ExitBootServices`. The caller must not retain the returned
/// interface pointer after the handoff.
pub unsafe fn locate_protocol(
    boot_services: &BootServices,
    guid: &Guid,
) -> Option<*mut c_void> {
    const IDX_LOCATE_PROTOCOL: usize = 37;
    // SAFETY: index 37 is LocateProtocol in UEFI 2.10 table 4; the signature is
    // (GUID *, registration, void **) -> EFI_STATUS with EFIAPI.
    let locate: extern "efiapi" fn(
        *const Guid,
        *mut c_void,
        *mut *mut c_void,
    ) -> Status = unsafe { core::mem::transmute(boot_services.function(IDX_LOCATE_PROTOCOL)) };
    let mut interface: *mut c_void = core::ptr::null_mut();
    let status = locate(guid, core::ptr::null_mut(), &mut interface);
    if status == EFI_SUCCESS && !interface.is_null() {
        Some(interface)
    } else {
        None
    }
}

impl BootServices {
    /// Function pointer at a 0-based table index.
    #[inline]
    pub fn function(&self, index: usize) -> usize {
        // Volatile read: the firmware owns this table.
        unsafe { core::ptr::read_volatile(&self.slots[index]) }
    }

    pub fn signature_ok(&self) -> bool {
        self.hdr.signature == BOOT_SERVICES_SIGNATURE
    }
}

/// UEFI configuration-table entry: a vendor GUID plus a firmware-owned pointer.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigurationTable {
    pub guid: [u8; 16],
    pub table: *mut c_void,
}

/// EFI GUIDs for the ACPI 2.0 / 1.0 root system description pointer, in the
/// mixed-endian byte order EFI uses (Data1..Data3 little-endian, Data4 as-is).
const ACPI2_GUID: [u8; 16] = [
    0x71, 0xE8, 0x68, 0x88, 0xF1, 0xE4, 0xD3, 0x11, 0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81,
];
const ACPI1_GUID: [u8; 16] = [
    0x30, 0x2D, 0x9D, 0xEB, 0x88, 0x2D, 0xD3, 0x11, 0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D,
];

/// Find the ACPI RSDP in the firmware configuration table (before handoff).
pub fn acpi_rsdp(system_table: &SystemTable) -> Option<u64> {
    if system_table.configuration_table.is_null() || system_table.number_of_table_entries == 0 {
        return None;
    }
    let entries = system_table.configuration_table as *const ConfigurationTable;
    for index in 0..system_table.number_of_table_entries {
        // SAFETY: the firmware owns this array for the lifetime of boot services;
        // the length comes from the same table header we already validated.
        let entry = unsafe { core::ptr::read_unaligned(entries.add(index)) };
        if entry.guid == ACPI2_GUID || entry.guid == ACPI1_GUID {
            if entry.table.is_null() {
                return None;
            }
            return Some(entry.table as u64);
        }
    }
    None
}

/// `GetMemoryMap` — index 4.
const IDX_GET_MEMORY_MAP: usize = 4;
/// `ExitBootServices` — index 26.
const IDX_EXIT_BOOT_SERVICES: usize = 26;

const MM_BUF_BYTES: usize = 128 * 1024;
static mut MM_BUF: [u8; MM_BUF_BYTES] = [0; MM_BUF_BYTES];
static mut LAST_MM_ADDR: u64 = 0;
static mut LAST_MM_BYTES: usize = 0;
static mut LAST_MM_KEY: usize = 0;
static mut LAST_MM_DESC_SIZE: usize = 0;

/// Snapshot of the most recent firmware memory map, for BootInfo capture.
/// The buffer is kernel-owned and remains valid after `ExitBootServices`.
pub fn last_memory_map() -> Option<(u64, usize, usize, usize)> {
    unsafe {
        if LAST_MM_ADDR != 0 && LAST_MM_BYTES != 0 {
            Some((LAST_MM_ADDR, LAST_MM_BYTES, LAST_MM_KEY, LAST_MM_DESC_SIZE))
        } else {
            None
        }
    }
}

pub struct MemoryMap {
    pub bytes: &'static [u8],
    pub key: usize,
    pub desc_size: usize,
    #[allow(dead_code)]
    pub desc_version: u32,
}

/// Fetch the firmware memory map into the kernel's static buffer.
pub fn memory_map(boot_services: &BootServices) -> Result<MemoryMap, Status> {
    let get_memory_map: extern "efiapi" fn(
        *mut usize,
        *mut u8,
        *mut usize,
        *mut usize,
        *mut u32,
    ) -> Status = {
        // SAFETY: index 4 is GetMemoryMap in the UEFI Boot Services table (fixed by
        // the specification), and the signature matches EFI_BOOT_SERVICES.GetMemoryMap
        // exactly: six arguments, EFIAPI calling convention, EFI_STATUS return.
        // The table and the function pointer are valid until ExitBootServices, which
        // happens after the last call to this function.
        unsafe { core::mem::transmute(boot_services.function(IDX_GET_MEMORY_MAP)) }
    };

    let base = core::ptr::addr_of_mut!(MM_BUF) as *mut u8;
    let mut size = MM_BUF_BYTES;
    let mut key = 0usize;
    let mut desc_size = 0usize;
    let mut desc_version = 0u32;

    let status = get_memory_map(
        &mut size,
        base,
        &mut key,
        &mut desc_size,
        &mut desc_version,
    );

    if status != EFI_SUCCESS {
        return Err(status);
    }
    if desc_size == 0 || size == 0 || size > MM_BUF_BYTES {
        return Err(EFI_INVALID_PARAMETER);
    }

    unsafe {
        LAST_MM_ADDR = base as u64;
        LAST_MM_BYTES = size;
        LAST_MM_KEY = key;
        LAST_MM_DESC_SIZE = desc_size;
    }

    Ok(MemoryMap {
        bytes: unsafe { core::slice::from_raw_parts(base, size) },
        key,
        desc_size,
        desc_version,
    })
}

/// Release firmware control. Retries with a fresh map key, which is required
/// because the firmware may allocate between `GetMemoryMap` and the call.
///
/// # Safety
/// After this returns `Ok`, every firmware service is invalid. No allocation is
/// allowed in between, which is why the map lives in a static buffer.
pub unsafe fn exit_boot_services(
    boot_services: &BootServices,
    image: Handle,
) -> Result<(), Status> {
    // SAFETY: index 26 is ExitBootServices (fixed by the UEFI specification); the
    // signature is EFI_BOOT_SERVICES.ExitBootServices (image handle, map key),
    // EFIAPI. After a successful call the table must no longer be used, and this
    // function neither calls it again nor returns a pointer into it.
    let exit: extern "efiapi" fn(Handle, usize) -> Status =
        unsafe { core::mem::transmute(boot_services.function(IDX_EXIT_BOOT_SERVICES)) };

    let mut last = EFI_INVALID_PARAMETER;
    for _ in 0..8 {
        let map = memory_map(boot_services)?;
        last = exit(image, map.key);
        if last == EFI_SUCCESS {
            return Ok(());
        }
        if last != EFI_INVALID_PARAMETER {
            return Err(last);
        }
    }
    Err(last)
}

/// Copy the firmware vendor string into kernel memory as ASCII.
pub fn firmware_vendor(system_table: &SystemTable) -> &'static str {
    static mut BUF: [u8; 64] = [0; 64];
    let source = system_table.firmware_vendor;
    if source.is_null() {
        return "unknown";
    }

    let buf = core::ptr::addr_of_mut!(BUF) as *mut u8;
    let mut len = 0usize;
    unsafe {
        while len < 63 {
            let unit = core::ptr::read_volatile(source.add(len));
            if unit == 0 {
                break;
            }
            let byte = if unit < 0x80 { unit as u8 } else { b'?' };
            core::ptr::write(buf.add(len), byte);
            len += 1;
        }
        core::str::from_utf8_unchecked(core::slice::from_raw_parts(buf, len))
    }
}
