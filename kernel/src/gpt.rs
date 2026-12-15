//! ANGEL GPT — read-only GUID Partition Table parser (M4.3).
//!
//! The parser consumes sectors through the boot block device, validates the
//! protective MBR, the GPT header CRC32 and the partition-entry CRC32 before it
//! exposes a single partition. It never writes to the disk. It deliberately does
//! not understand filesystems: a partition is only a type GUID and an LBA range.

use crate::block;

const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const MBR_SIGNATURE: u16 = 0xAA55;
const MBR_PARTITION_TABLE: usize = 446;
const ENTRY_BYTES: usize = 128;
const MAX_ENTRIES: usize = 256;
const TABLE_BYTES: usize = ENTRY_BYTES * MAX_ENTRIES;
const MAX_PARTITIONS: usize = 16;

#[derive(Clone, Copy)]
pub struct Partition {
    pub index: u32,
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    pub name: [u8; 36],
    pub name_len: usize,
}

impl Partition {
    const EMPTY: Partition = Partition {
        index: 0,
        type_guid: [0; 16],
        unique_guid: [0; 16],
        first_lba: 0,
        last_lba: 0,
        attributes: 0,
        name: [0; 36],
        name_len: 0,
    };
}

#[derive(Clone, Copy)]
pub struct Info {
    pub valid: bool,
    pub protective_mbr: bool,
    pub revision: u32,
    pub header_size: u32,
    pub header_crc_ok: bool,
    pub entries_crc_ok: bool,
    pub current_lba: u64,
    pub backup_lba: u64,
    pub first_usable: u64,
    pub last_usable: u64,
    pub entries_lba: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub partitions: usize,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        valid: false,
        protective_mbr: false,
        revision: 0,
        header_size: 0,
        header_crc_ok: false,
        entries_crc_ok: false,
        current_lba: 0,
        backup_lba: 0,
        first_usable: 0,
        last_usable: 0,
        entries_lba: 0,
        entry_count: 0,
        entry_size: 0,
        partitions: 0,
        error: "not initialised",
    };
}

static mut TABLE: [u8; TABLE_BYTES] = [0; TABLE_BYTES];
static mut PARTITIONS: [Partition; MAX_PARTITIONS] = [Partition::EMPTY; MAX_PARTITIONS];
static mut INFO: Info = Info::EMPTY;

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn le64(bytes: &[u8], offset: usize) -> u64 {
    let mut value = 0u64;
    let mut index = 0usize;
    while index < 8 {
        value |= (bytes[offset + index] as u64) << (index * 8);
        index += 1;
    }
    value
}

/// CRC-32/ISO-HDLC (the polynomial used by GPT), bitwise and dependency-free.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc ^= *byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
    }
    !crc
}

fn zero_guid(guid: &[u8]) -> bool {
    guid.iter().all(|byte| *byte == 0)
}

fn same_guid(guid: &[u8], expected: [u8; 16]) -> bool {
    guid.len() == 16 && guid == expected
}

/// Recognise the common partition types without claiming filesystem support.
pub fn type_name(guid: &[u8; 16]) -> &'static str {
    const EFI_SYSTEM: [u8; 16] = [
        0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E,
        0xC9, 0x3B,
    ];
    const MICROSOFT_BASIC: [u8; 16] = [
        0xEB, 0xD0, 0xA0, 0x4A, 0x98, 0xE5, 0x2C, 0x44, 0x9A, 0x8F, 0xF0, 0x9A, 0x4A, 0x5B,
        0x1E, 0x9C,
    ];
    const LINUX_FS: [u8; 16] = [
        0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47,
        0x7D, 0xE4,
    ];
    if same_guid(guid, EFI_SYSTEM) {
        "EFI system"
    } else if same_guid(guid, MICROSOFT_BASIC) {
        "Microsoft basic data"
    } else if same_guid(guid, LINUX_FS) {
        "Linux filesystem"
    } else {
        "other"
    }
}

pub fn info() -> Info {
    unsafe { INFO }
}

pub fn partition(index: usize) -> Option<Partition> {
    if index >= unsafe { INFO.partitions } || index >= MAX_PARTITIONS {
        return None;
    }
    Some(unsafe { PARTITIONS[index] })
}

/// Find a partition by its UTF-16 GPT name. The installer and image builder use
/// the fixed name `AngelData` for the persistent directory store.
pub fn find_name(name: &str) -> Option<Partition> {
    let count = unsafe { INFO.partitions };
    for index in 0..count.min(MAX_PARTITIONS) {
        let partition = unsafe { PARTITIONS[index] };
        let length = partition.name_len.min(partition.name.len());
        if &partition.name[..length] == name.as_bytes() {
            return Some(partition);
        }
    }
    None
}

fn fail(mut report: Info, error: &'static str) -> Info {
    report.error = error;
    unsafe { INFO = report };
    report
}

/// Read and validate the GPT. A missing or non-GPT disk is a normal result, not
/// a panic; the caller reports it in the boot log.
pub fn init() -> Info {
    let mut report = Info {
        error: "",
        ..Info::EMPTY
    };
    let mut mbr = [0u8; 512];
    if !block::read_sector(block::boot_device(), 0, &mut mbr) {
        return fail(report, "sector 0 unreadable on boot device");
    }
    if u16::from_le_bytes([mbr[510], mbr[511]]) != MBR_SIGNATURE {
        return fail(report, "no MBR signature 0xAA55");
    }
    let mut protective = false;
    let mut index = 0;
    while index < 4 {
        let offset = MBR_PARTITION_TABLE + index * 16;
        if mbr[offset + 4] == 0xEE {
            protective = true;
            break;
        }
        index += 1;
    }
    report.protective_mbr = protective;
    if !protective {
        return fail(report, "no protective MBR entry (type 0xEE)");
    }

    let mut header = [0u8; 512];
    if !block::read_sector(block::boot_device(), 1, &mut header) {
        return fail(report, "GPT header sector unreadable");
    }
    if &header[0..8] != GPT_SIGNATURE {
        return fail(report, "GPT signature missing at LBA 1");
    }
    report.revision = le32(&header, 8);
    report.header_size = le32(&header, 12);
    if report.header_size < 92 || report.header_size > 512 {
        return fail(report, "invalid GPT header size");
    }
    let expected_crc = le32(&header, 16);
    let mut copy = header;
    copy[16..20].fill(0);
    report.header_crc_ok = crc32(&copy[..report.header_size as usize]) == expected_crc;
    if !report.header_crc_ok {
        return fail(report, "GPT header CRC32 mismatch");
    }
    report.current_lba = le64(&header, 24);
    report.backup_lba = le64(&header, 32);
    report.first_usable = le64(&header, 40);
    report.last_usable = le64(&header, 48);
    report.entries_lba = le64(&header, 72);
    report.entry_count = le32(&header, 80);
    report.entry_size = le32(&header, 84);
    if report.entry_size < ENTRY_BYTES as u32 || report.entry_count == 0 {
        return fail(report, "invalid partition-entry geometry");
    }
    let total = report.entry_count as usize * report.entry_size as usize;
    if total > TABLE_BYTES {
        return fail(report, "partition table exceeds 256 x 128 bytes");
    }
    let expected_entries_crc = le32(&header, 88);
    let mut loaded = 0usize;
    while loaded < total {
        let mut sector = [0u8; 512];
        if !block::read_sector(block::boot_device(), report.entries_lba + (loaded / 512) as u64, &mut sector) {
            return fail(report, "partition-entry sector unreadable");
        }
        let copy_bytes = (total - loaded).min(512);
        unsafe {
            let table_ptr = core::ptr::addr_of_mut!(TABLE) as *mut u8;
            core::ptr::copy_nonoverlapping(sector.as_ptr(), table_ptr.add(loaded), copy_bytes);
        }
        loaded += copy_bytes;
    }
    let table = unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(TABLE) as *const u8, total) };
    report.entries_crc_ok = crc32(table) == expected_entries_crc;
    if !report.entries_crc_ok {
        return fail(report, "partition-entry CRC32 mismatch");
    }

    let mut count = 0usize;
    let mut entry = 0u32;
    while entry < report.entry_count {
        let offset = entry as usize * report.entry_size as usize;
        let slice = &table[offset..offset + report.entry_size as usize];
        let mut type_guid = [0u8; 16];
        type_guid.copy_from_slice(&slice[0..16]);
        if !zero_guid(&type_guid) {
            let mut unique_guid = [0u8; 16];
            unique_guid.copy_from_slice(&slice[16..32]);
            let mut name = [0u8; 36];
            let mut name_len = 0usize;
            let mut char_index = 0usize;
            while char_index < 36 {
                let unit = le16(slice, 56 + char_index * 2);
                if unit == 0 {
                    break;
                }
                name[char_index] = if (0x20..0x7F).contains(&unit) {
                    unit as u8
                } else {
                    b'.'
                };
                name_len += 1;
                char_index += 1;
            }
            if count < MAX_PARTITIONS {
                unsafe {
                    PARTITIONS[count] = Partition {
                        index: entry,
                        type_guid,
                        unique_guid,
                        first_lba: le64(slice, 32),
                        last_lba: le64(slice, 40),
                        attributes: le64(slice, 48),
                        name,
                        name_len,
                    };
                }
                count += 1;
            }
        }
        entry += 1;
    }
    report.valid = true;
    report.partitions = count;
    unsafe { INFO = report };
    report
}
