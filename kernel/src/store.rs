//! ANGEL DIRECTORY STORE — persistent directory records on the AngelData GPT
//! partition.
//!
//! This is deliberately a small, explicit on-disk format rather than a partial
//! FAT implementation. The data partition is found by GPT name `AngelData`; its
//! first 25 sectors hold one superblock and up to 64 directory records; sectors
//! 26..29 hold the independent persistent account table; sectors 30..165 hold
//! an independent `ANGELFIL` table with up to 16 file records and their
//! contents (4 KiB per file). Those `ANGELFIL` limits are the legacy fallback
//! for VFS paths outside an AngelFS mount; the VFS itself accepts up to 620
//! files of 256 KiB on a mounted AngelFS version 2 volume (`docs/ANGELFS.md`),
//! and reports a warning here when an unmounted file does not fit.
//!
//! Write order is records first, superblock last, and the superblock carries a
//! CRC32. A torn record write therefore fails validation and the VFS falls back
//! to a fresh tree instead of mounting half-written records. The format has no
//! journal or A/B record banks yet; this is a persistent directory store, not a
//! general crash-consistent filesystem.

use alloc::string::String;
use alloc::vec::Vec;

use crate::block;
use crate::gpt;
use crate::sync::SpinLock;

pub const PATH_MAX: usize = 160;
pub const MAX_RECORDS: usize = 64;
const RECORD_SIZE: usize = 192;
const RECORD_BYTES: usize = MAX_RECORDS * RECORD_SIZE;
const RECORD_SECTORS: usize = RECORD_BYTES / 512;
const MAGIC: &[u8; 8] = b"ANGELDIR";
const VERSION: u32 = 1;
pub const DIR_FORMAT_VERSION: u32 = VERSION;
const SUPER_SECTOR: u64 = 0;
const SUPER_BACKUP_SECTOR: u64 = 1;

const ACCOUNT_MAGIC: &[u8; 8] = b"ANGELUSR";
/// Version 2 stores a per-account salt and a PBKDF2-HMAC-SHA256 hash. Version 1
/// held the prototype salted tag; it is refused, and the system falls back to the
/// built-in accounts with the first-boot password screen instead of reading a
/// credential it cannot verify.
const ACCOUNT_VERSION: u32 = 2;
pub const ACCOUNT_FORMAT_VERSION: u32 = ACCOUNT_VERSION;
const ACCOUNT_SECTOR: u64 = 26;
const ACCOUNT_BACKUP_SECTOR: u64 = 27;
const ACCOUNT_RECORD_START: u64 = 28;
const ACCOUNT_MAX: usize = 8;
const ACCOUNT_RECORD_SIZE: usize = 128;
const ACCOUNT_BYTES: usize = ACCOUNT_MAX * ACCOUNT_RECORD_SIZE;
const ACCOUNT_RECORD_SECTORS: usize = ACCOUNT_BYTES / 512;
const ACCOUNT_LAST_SECTOR: u64 = ACCOUNT_RECORD_START + ACCOUNT_RECORD_SECTORS as u64 - 1;

pub const MAX_FILES: usize = 16;
pub const FILE_MAX: usize = 4096;
const FILE_RECORD_SIZE: usize = 192;
const FILE_RECORD_BYTES: usize = MAX_FILES * FILE_RECORD_SIZE;
const FILE_RECORD_SECTORS: usize = FILE_RECORD_BYTES / 512;
const FILE_MAGIC: &[u8; 8] = b"ANGELFIL";
const FILE_VERSION: u32 = 1;
pub const FILE_FORMAT_VERSION: u32 = FILE_VERSION;
const FILE_SUPER_SECTOR: u64 = 30;
const FILE_BACKUP_SECTOR: u64 = 31;
const FILE_RECORD_START: u64 = 32;
const FILE_CONTENT_START: u64 = 38;
const FILE_CONTENT_SECTORS: usize = FILE_MAX / 512;
const FILE_LAST_SECTOR: u64 = FILE_CONTENT_START
    + (MAX_FILES * FILE_CONTENT_SECTORS) as u64
    - 1;

#[repr(align(4096))]
struct RecordBuffer([u8; RECORD_BYTES]);
#[repr(align(4096))]
struct SuperBuffer([u8; 512]);
#[repr(align(4096))]
struct AccountBuffer([u8; ACCOUNT_BYTES]);
#[repr(align(4096))]
struct FileRecordBuffer([u8; FILE_RECORD_BYTES]);
#[repr(align(4096))]
struct FileContentBuffer([u8; FILE_MAX]);
static mut RECORDS: RecordBuffer = RecordBuffer([0; RECORD_BYTES]);
static mut SUPER: SuperBuffer = SuperBuffer([0; 512]);
static mut ACCOUNT_RECORDS: AccountBuffer = AccountBuffer([0; ACCOUNT_BYTES]);
static mut FILE_RECORDS: FileRecordBuffer = FileRecordBuffer([0; FILE_RECORD_BYTES]);
static mut FILE_CONTENT: FileContentBuffer = FileContentBuffer([0; FILE_MAX]);

struct StoreState {
    ready: bool,
    base_lba: u64,
    generation: u32,
    error: &'static str,
}

static STORE: SpinLock<StoreState> = SpinLock::new(StoreState {
    ready: false,
    base_lba: 0,
    generation: 0,
    error: "not initialised",
});

struct FileState {
    ready: bool,
    generation: u32,
    error: &'static str,
}

static FILE_STORE: SpinLock<FileState> = SpinLock::new(FileState {
    ready: false,
    generation: 0,
    error: "not initialised",
});

#[derive(Clone)]
pub struct Record {
    pub path: String,
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
}

/// Serialized account data. The users module owns validation and converts
/// between this fixed-width form and its live `Account` structure. The salt and
/// the hash are the only credential bytes that reach the disk; there is no plain
/// text field and no password to recover from this record.
#[derive(Clone)]
pub struct AccountRecord {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String,
    pub shell: String,
    pub salt: [u8; crate::login::SALT_LEN],
    pub hash: [u8; crate::login::HASH_LEN],
    pub locked: bool,
    pub password_set: bool,
}

/// Serialized file data for the legacy fallback. Paths are absolute VFS paths;
/// content is limited to one 4 KiB slot per file. This is a persistent file
/// store, not AngelFS: there are no extents, allocation bitmap, journal or
/// directory-index blocks. Normal persistent files belong on a mounted AngelFS
/// volume, which stores up to 256 KiB per file and 620 inodes.
#[derive(Clone)]
pub struct FileRecord {
    pub path: String,
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
    pub content: Vec<u8>,
}

fn records_buffer() -> &'static mut [u8; RECORD_BYTES] {
    unsafe { &mut (*core::ptr::addr_of_mut!(RECORDS)).0 }
}

fn super_buffer() -> &'static mut [u8; 512] {
    unsafe { &mut (*core::ptr::addr_of_mut!(SUPER)).0 }
}

fn account_buffer() -> &'static mut [u8; ACCOUNT_BYTES] {
    unsafe { &mut (*core::ptr::addr_of_mut!(ACCOUNT_RECORDS)).0 }
}

fn file_record_buffer() -> &'static mut [u8; FILE_RECORD_BYTES] {
    unsafe { &mut (*core::ptr::addr_of_mut!(FILE_RECORDS)).0 }
}

fn file_content_buffer() -> &'static mut [u8; FILE_MAX] {
    unsafe { &mut (*core::ptr::addr_of_mut!(FILE_CONTENT)).0 }
}

/// Locate the AngelData partition. This does not format or write anything; a
/// missing partition leaves the VFS volatile and is reported honestly.
pub fn init() -> bool {
    let Some(partition) = gpt::find_name("AngelData") else {
        let mut state = STORE.lock();
        state.ready = false;
        state.error = "no GPT partition named AngelData";
        return false;
    };
    if partition.last_lba < partition.first_lba
        || partition.last_lba - partition.first_lba + 1 < FILE_LAST_SECTOR + 1
    {
        let mut state = STORE.lock();
        state.ready = false;
        state.error = "AngelData partition is smaller than the directory/account/file store";
        return false;
    }
    let mut state = STORE.lock();
    state.ready = true;
    state.base_lba = partition.first_lba;
    state.generation = 0;
    state.error = "ok";
    drop(state);
    let mut files = FILE_STORE.lock();
    files.ready = true;
    files.generation = 0;
    files.error = "ok";
    true
}

pub fn available() -> bool {
    STORE.lock().ready
}

pub fn status() -> (bool, u64, u32, &'static str) {
    let state = STORE.lock();
    (state.ready, state.base_lba, state.generation, state.error)
}

/// File-store status is separate from the directory generation because files
/// commit independently of directory metadata.
pub fn file_status() -> (bool, u32, &'static str) {
    let state = FILE_STORE.lock();
    (state.ready, state.generation, state.error)
}

/// On-disk format versions. The tables are versioned independently because a
/// future migration may upgrade only one of them. There is no automatic
/// migration in this slice: a reader accepts exactly its own version.
pub fn format_versions() -> (u32, u32, u32) {
    (DIR_FORMAT_VERSION, FILE_FORMAT_VERSION, ACCOUNT_FORMAT_VERSION)
}

fn read_records(base: u64, buffer: &mut [u8; RECORD_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..RECORD_SECTORS {
        if !block::read_sector(block::boot_device(), base + 2 + index as u64, &mut sector) {
            return false;
        }
        buffer[index * 512..(index + 1) * 512].copy_from_slice(&sector);
    }
    true
}

fn parse_super(sector: &[u8; 512]) -> Option<(u32, usize, u32)> {
    if &sector[0..8] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([sector[8], sector[9], sector[10], sector[11]]);
    if version != VERSION {
        return None;
    }
    let generation = u32::from_le_bytes([sector[12], sector[13], sector[14], sector[15]]);
    let count = u32::from_le_bytes([sector[16], sector[17], sector[18], sector[19]]);
    let crc = u32::from_le_bytes([sector[20], sector[21], sector[22], sector[23]]);
    if count as usize > MAX_RECORDS {
        return None;
    }
    Some((generation, count as usize, crc))
}

fn records_crc(records: &[u8; RECORD_BYTES]) -> u32 {
    gpt::crc32(records)
}

/// Load and validate the record set. The backup superblock is tried when the
/// primary is damaged; the records themselves are shared and CRC-checked.
pub fn load() -> Option<Vec<Record>> {
    let (ready, base, _, _) = status();
    if !ready {
        return None;
    }
    let mut super_sector = [0u8; 512];
    if !block::read_sector(block::boot_device(), base + SUPER_SECTOR, &mut super_sector) {
        return None;
    }
    let mut parsed = parse_super(&super_sector);
    if parsed.is_none() {
        if !block::read_sector(block::boot_device(), base + SUPER_BACKUP_SECTOR, &mut super_sector) {
            return None;
        }
        parsed = parse_super(&super_sector);
    }
    let (generation, count, expected_crc) = parsed?;
    let records = records_buffer();
    if !read_records(base, records) {
        return None;
    }
    if records_crc(records) != expected_crc {
        return None;
    }
    let mut result = Vec::new();
    for index in 0..count {
        let offset = index * RECORD_SIZE;
        let amount = records[offset + 1] as usize;
        if amount == 0 || amount >= PATH_MAX {
            return None;
        }
        let path = match core::str::from_utf8(&records[offset + 16..offset + 16 + amount]) {
            Ok(path) if path.starts_with('/') => path,
            _ => return None,
        };
        let uid = u32::from_le_bytes([
            records[offset + 4],
            records[offset + 5],
            records[offset + 6],
            records[offset + 7],
        ]);
        let gid = u32::from_le_bytes([
            records[offset + 8],
            records[offset + 9],
            records[offset + 10],
            records[offset + 11],
        ]);
        let mode = u16::from_le_bytes([records[offset + 12], records[offset + 13]]);
        if path == "/" {
            continue;
        }
        result.push(Record {
            path: String::from(path),
            uid,
            gid,
            mode,
        });
    }
    let mut state = STORE.lock();
    state.generation = generation;
    state.error = "ok";
    Some(result)
}

fn write_records(base: u64, records: &[u8; RECORD_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..RECORD_SECTORS {
        sector.copy_from_slice(&records[index * 512..(index + 1) * 512]);
        if !block::write_sector(block::boot_device(), base + 2 + index as u64, &sector) {
            return false;
        }
    }
    true
}

/// Persist a complete snapshot. Records are written before the superblock, and
/// the drive cache is flushed before returning success.
pub fn save(records: &[Record]) -> bool {
    let mut state = STORE.lock();
    if !state.ready {
        return false;
    }
    if block::boot_read_only() {
        state.error = "read-only media (CD-ROM)";
        return false;
    }
    if records.len() > MAX_RECORDS {
        state.error = "directory store is full";
        return false;
    }
    if records.iter().any(|record| record.path.len() >= PATH_MAX) {
        state.error = "directory path is longer than the on-disk record";
        return false;
    }
    let buffer = records_buffer();
    buffer.fill(0);
    for (index, record) in records.iter().enumerate() {
        let offset = index * RECORD_SIZE;
        let path = record.path.as_bytes();
        let amount = path.len().min(PATH_MAX - 1);
        buffer[offset] = 1;
        buffer[offset + 1] = amount as u8;
        buffer[offset + 4..offset + 8].copy_from_slice(&record.uid.to_le_bytes());
        buffer[offset + 8..offset + 12].copy_from_slice(&record.gid.to_le_bytes());
        buffer[offset + 12..offset + 14].copy_from_slice(&record.mode.to_le_bytes());
        buffer[offset + 16..offset + 16 + amount].copy_from_slice(&path[..amount]);
    }
    let base = state.base_lba;
    if !write_records(base, buffer) {
        state.error = "record write failed";
        return false;
    }
    let crc = records_crc(buffer);
    let superblock = super_buffer();
    superblock.fill(0);
    superblock[0..8].copy_from_slice(MAGIC);
    superblock[8..12].copy_from_slice(&VERSION.to_le_bytes());
    let generation = state.generation.wrapping_add(1);
    superblock[12..16].copy_from_slice(&generation.to_le_bytes());
    superblock[16..20].copy_from_slice(&(records.len() as u32).to_le_bytes());
    superblock[20..24].copy_from_slice(&crc.to_le_bytes());
    if !block::write_sector(block::boot_device(), base + SUPER_SECTOR, superblock) {
        state.error = "superblock write failed";
        return false;
    }
    if !block::write_sector(block::boot_device(), base + SUPER_BACKUP_SECTOR, superblock) {
        state.error = "backup superblock write failed";
        return false;
    }
    if block::flush(block::boot_device()).is_err() {
        state.error = "flush after commit failed";
        return false;
    }
    state.generation = generation;
    state.error = "ok";
    true
}

fn parse_file_super(sector: &[u8; 512]) -> Option<(u32, usize, u32)> {
    if &sector[0..8] != FILE_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([sector[8], sector[9], sector[10], sector[11]]);
    if version != FILE_VERSION {
        return None;
    }
    let generation = u32::from_le_bytes([sector[12], sector[13], sector[14], sector[15]]);
    let count = u32::from_le_bytes([sector[16], sector[17], sector[18], sector[19]]) as usize;
    let crc = u32::from_le_bytes([sector[20], sector[21], sector[22], sector[23]]);
    if count > MAX_FILES {
        return None;
    }
    Some((generation, count, crc))
}

fn read_file_record_sectors(base: u64, buffer: &mut [u8; FILE_RECORD_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..FILE_RECORD_SECTORS {
        if !block::read_sector(block::boot_device(), base + FILE_RECORD_START + index as u64, &mut sector) {
            return false;
        }
        buffer[index * 512..(index + 1) * 512].copy_from_slice(&sector);
    }
    true
}

fn read_file_content(base: u64, slot: usize, buffer: &mut [u8; FILE_MAX]) -> bool {
    let mut sector = [0u8; 512];
    let start = base + FILE_CONTENT_START + (slot * FILE_CONTENT_SECTORS) as u64;
    for index in 0..FILE_CONTENT_SECTORS {
        if !block::read_sector(block::boot_device(), start + index as u64, &mut sector) {
            return false;
        }
        buffer[index * 512..(index + 1) * 512].copy_from_slice(&sector);
    }
    true
}

/// Load the persistent file table. The directory tree is loaded first and
/// restored from `ANGELDIR`; this table only carries file metadata and content.
pub fn load_files() -> Option<Vec<FileRecord>> {
    let (ready, base, _, _) = status();
    if !ready {
        return None;
    }
    let (files_ready, _, _) = file_status();
    if !files_ready {
        return None;
    }
    let mut header = [0u8; 512];
    if !block::read_sector(block::boot_device(), base + FILE_SUPER_SECTOR, &mut header) {
        return None;
    }
    let mut parsed = parse_file_super(&header);
    if parsed.is_none() {
        if !block::read_sector(block::boot_device(), base + FILE_BACKUP_SECTOR, &mut header) {
            return None;
        }
        parsed = parse_file_super(&header);
    }
    let (generation, count, expected_crc) = parsed?;
    let records = file_record_buffer();
    if !read_file_record_sectors(base, records) {
        return None;
    }
    if gpt::crc32(records) != expected_crc {
        return None;
    }
    let mut result = Vec::new();
    for index in 0..count {
        let offset = index * FILE_RECORD_SIZE;
        let path_len = u16::from_le_bytes([records[offset], records[offset + 1]]) as usize;
        if path_len == 0 || path_len >= PATH_MAX {
            return None;
        }
        let path = core::str::from_utf8(&records[offset + 32..offset + 32 + path_len]).ok()?;
        if !path.starts_with('/') {
            return None;
        }
        let size = u32::from_le_bytes([
            records[offset + 12],
            records[offset + 13],
            records[offset + 14],
            records[offset + 15],
        ]) as usize;
        if size > FILE_MAX {
            return None;
        }
        let content = file_content_buffer();
        if !read_file_content(base, index, content) {
            return None;
        }
        result.push(FileRecord {
            path: String::from(path),
            uid: u32::from_le_bytes([
                records[offset + 4],
                records[offset + 5],
                records[offset + 6],
                records[offset + 7],
            ]),
            gid: u32::from_le_bytes([
                records[offset + 8],
                records[offset + 9],
                records[offset + 10],
                records[offset + 11],
            ]),
            mode: u16::from_le_bytes([records[offset + 2], records[offset + 3]]),
            content: content[..size].to_vec(),
        });
    }
    let mut state = FILE_STORE.lock();
    state.generation = generation;
    state.error = "ok";
    Some(result)
}

fn write_file_content(base: u64, slot: usize, content: &[u8]) -> bool {
    let buffer = file_content_buffer();
    buffer.fill(0);
    buffer[..content.len()].copy_from_slice(content);
    let start = base + FILE_CONTENT_START + (slot * FILE_CONTENT_SECTORS) as u64;
    let mut sector = [0u8; 512];
    for index in 0..FILE_CONTENT_SECTORS {
        sector.copy_from_slice(&buffer[index * 512..(index + 1) * 512]);
        if !block::write_sector(block::boot_device(), start + index as u64, &sector) {
            return false;
        }
    }
    true
}

fn write_file_record_sectors(base: u64, records: &[u8; FILE_RECORD_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..FILE_RECORD_SECTORS {
        sector.copy_from_slice(&records[index * 512..(index + 1) * 512]);
        if !block::write_sector(block::boot_device(), base + FILE_RECORD_START + index as u64, &sector) {
            return false;
        }
    }
    true
}

/// Persist file metadata and content. Content is written before records and the
/// superblock; this is a bounded file store without a journal, so a torn write
/// can lose the last commit but cannot make a CRC-valid half-record.
pub fn save_files(files: &[FileRecord]) -> bool {
    let (ready, base, _, _) = status();
    if !ready {
        return false;
    }
    let mut state = FILE_STORE.lock();
    if !state.ready {
        return false;
    }
    if block::boot_read_only() {
        state.error = "read-only media (CD-ROM)";
        return false;
    }
    if files.len() > MAX_FILES {
        state.error = "file table full";
        return false;
    }
    if files.iter().any(|file| {
        file.path.len() >= PATH_MAX || file.content.len() > FILE_MAX
    }) {
        state.error = "file path/content exceeds the on-disk record";
        return false;
    }
    for (index, file) in files.iter().enumerate() {
        if !write_file_content(base, index, &file.content) {
            state.error = "file content write failed";
            return false;
        }
    }
    let buffer = file_record_buffer();
    buffer.fill(0);
    for (index, file) in files.iter().enumerate() {
        let offset = index * FILE_RECORD_SIZE;
        let path = file.path.as_bytes();
        buffer[offset..offset + 2].copy_from_slice(&(path.len() as u16).to_le_bytes());
        buffer[offset + 2..offset + 4].copy_from_slice(&file.mode.to_le_bytes());
        buffer[offset + 4..offset + 8].copy_from_slice(&file.uid.to_le_bytes());
        buffer[offset + 8..offset + 12].copy_from_slice(&file.gid.to_le_bytes());
        buffer[offset + 12..offset + 16].copy_from_slice(&(file.content.len() as u32).to_le_bytes());
        buffer[offset + 32..offset + 32 + path.len()].copy_from_slice(path);
    }
    if !write_file_record_sectors(base, buffer) {
        state.error = "file record write failed";
        return false;
    }
    let crc = gpt::crc32(buffer);
    let header = super_buffer();
    header.fill(0);
    header[0..8].copy_from_slice(FILE_MAGIC);
    header[8..12].copy_from_slice(&FILE_VERSION.to_le_bytes());
    let generation = state.generation.wrapping_add(1);
    header[12..16].copy_from_slice(&generation.to_le_bytes());
    header[16..20].copy_from_slice(&(files.len() as u32).to_le_bytes());
    header[20..24].copy_from_slice(&crc.to_le_bytes());
    if !block::write_sector(block::boot_device(), base + FILE_SUPER_SECTOR, header) {
        state.error = "file superblock write failed";
        return false;
    }
    if !block::write_sector(block::boot_device(), base + FILE_BACKUP_SECTOR, header) {
        state.error = "file backup superblock write failed";
        return false;
    }
    if block::flush(block::boot_device()).is_err() {
        state.error = "flush after file commit failed";
        return false;
    }
    state.generation = generation;
    state.error = "ok";
    true
}

fn fixed_text(bytes: &[u8]) -> Option<&str> {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).ok()
}

fn parse_account_super(sector: &[u8; 512]) -> Option<(usize, u32)> {
    if &sector[0..8] != ACCOUNT_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([sector[8], sector[9], sector[10], sector[11]]);
    if version != ACCOUNT_VERSION {
        return None;
    }
    let count = u32::from_le_bytes([sector[12], sector[13], sector[14], sector[15]]) as usize;
    let crc = u32::from_le_bytes([sector[16], sector[17], sector[18], sector[19]]);
    if count > ACCOUNT_MAX {
        return None;
    }
    Some((count, crc))
}

fn read_account_records(base: u64, buffer: &mut [u8; ACCOUNT_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..ACCOUNT_RECORD_SECTORS {
        if !block::read_sector(block::boot_device(), base + ACCOUNT_RECORD_START + index as u64, &mut sector) {
            return false;
        }
        buffer[index * 512..(index + 1) * 512].copy_from_slice(&sector);
    }
    true
}

/// Load the persistent account table. A missing or invalid table returns
/// `None`; the users subsystem then installs and commits the built-in accounts.
pub fn load_accounts() -> Option<Vec<AccountRecord>> {
    let (ready, base, _, _) = status();
    if !ready {
        return None;
    }
    let mut header = [0u8; 512];
    if !block::read_sector(block::boot_device(), base + ACCOUNT_SECTOR, &mut header) {
        return None;
    }
    let mut parsed = parse_account_super(&header);
    if parsed.is_none() {
        if !block::read_sector(block::boot_device(), base + ACCOUNT_BACKUP_SECTOR, &mut header) {
            return None;
        }
        parsed = parse_account_super(&header);
    }
    let (count, expected_crc) = parsed?;
    let buffer = account_buffer();
    if !read_account_records(base, buffer) {
        return None;
    }
    if gpt::crc32(buffer) != expected_crc {
        return None;
    }
    let mut result = Vec::new();
    for index in 0..count {
        let record = &buffer[index * ACCOUNT_RECORD_SIZE..(index + 1) * ACCOUNT_RECORD_SIZE];
        let name = fixed_text(&record[0..16])?;
        let home = fixed_text(&record[24..60])?;
        let shell = fixed_text(&record[60..80])?;
        if name.is_empty() || home.is_empty() {
            return None;
        }
        result.push(AccountRecord {
            name: String::from(name),
            uid: u32::from_le_bytes([record[16], record[17], record[18], record[19]]),
            gid: u32::from_le_bytes([record[20], record[21], record[22], record[23]]),
            home: String::from(home),
            shell: String::from(shell),
            salt: [
                record[80], record[81], record[82], record[83], record[84], record[85], record[86],
                record[87],
            ],
            hash: [
                record[88], record[89], record[90], record[91], record[92], record[93], record[94],
                record[95], record[96], record[97], record[98], record[99], record[100], record[101],
                record[102], record[103], record[104], record[105], record[106], record[107],
                record[108], record[109], record[110], record[111], record[112], record[113],
                record[114], record[115], record[116], record[117], record[118], record[119],
            ],
            locked: record[120] & 1 != 0,
            password_set: record[120] & 2 != 0,
        });
    }
    Some(result)
}

fn write_account_records(base: u64, records: &[u8; ACCOUNT_BYTES]) -> bool {
    let mut sector = [0u8; 512];
    for index in 0..ACCOUNT_RECORD_SECTORS {
        sector.copy_from_slice(&records[index * 512..(index + 1) * 512]);
        if !block::write_sector(block::boot_device(), base + ACCOUNT_RECORD_START + index as u64, &sector) {
            return false;
        }
    }
    true
}

/// Commit the complete account table after useradd/userdel/passwd/lock changes.
pub fn save_accounts(records: &[AccountRecord]) -> bool {
    let mut state = STORE.lock();
    if !state.ready {
        return false;
    }
    if block::boot_read_only() {
        state.error = "read-only media (CD-ROM)";
        return false;
    }
    if records.len() > ACCOUNT_MAX {
        state.error = "account table full";
        return false;
    }
    if records.iter().any(|record| {
        record.name.len() >= 16 || record.home.len() >= 36 || record.shell.len() >= 20
    }) {
        state.error = "account field too long for the on-disk record";
        return false;
    }
    let buffer = account_buffer();
    buffer.fill(0);
    for (index, record) in records.iter().enumerate() {
        let offset = index * ACCOUNT_RECORD_SIZE;
        let row = &mut buffer[offset..offset + ACCOUNT_RECORD_SIZE];
        row[0..record.name.len()].copy_from_slice(record.name.as_bytes());
        row[16..20].copy_from_slice(&record.uid.to_le_bytes());
        row[20..24].copy_from_slice(&record.gid.to_le_bytes());
        row[24..24 + record.home.len()].copy_from_slice(record.home.as_bytes());
        row[60..60 + record.shell.len()].copy_from_slice(record.shell.as_bytes());
        row[80..88].copy_from_slice(&record.salt);
        row[88..120].copy_from_slice(&record.hash);
        row[120] = (record.locked as u8) | ((record.password_set as u8) << 1);
    }
    let base = state.base_lba;
    if !write_account_records(base, buffer) {
        state.error = "account record write failed";
        return false;
    }
    let crc = gpt::crc32(buffer);
    let header = super_buffer();
    header.fill(0);
    header[0..8].copy_from_slice(ACCOUNT_MAGIC);
    header[8..12].copy_from_slice(&ACCOUNT_VERSION.to_le_bytes());
    header[12..16].copy_from_slice(&(records.len() as u32).to_le_bytes());
    header[16..20].copy_from_slice(&crc.to_le_bytes());
    if !block::write_sector(block::boot_device(), base + ACCOUNT_SECTOR, header) {
        state.error = "account superblock write failed";
        return false;
    }
    if !block::write_sector(block::boot_device(), base + ACCOUNT_BACKUP_SECTOR, header) {
        state.error = "account backup superblock write failed";
        return false;
    }
    if block::flush(block::boot_device()).is_err() {
        state.error = "flush after account commit failed";
        return false;
    }
    state.error = "ok";
    true
}
