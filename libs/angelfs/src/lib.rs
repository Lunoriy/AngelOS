//! ANGELFS — a checksummed, crash-consistent filesystem on a block device.
//!
//! AngelFS is a small, self-describing filesystem with a versioned superblock
//! in two slots, a fixed inode table, directory-entry blocks, block-pointer
//! file mapping (16 direct pointers per inode), a free-space bitmap, and a
//! CRC-32 checksum on every metadata block. Metadata is never updated in place:
//! a commit writes a complete new metadata snapshot into the region that the
//! live superblock does not reference, flushes, and then writes the other
//! superblock slot. A crash at any point therefore leaves the previous state
//! or the new state, never a mix. The exact ordering and the argument are in
//! `docs/ANGELFS.md`.
//!
//! The crate is `no_std` and dependency-free. It does not know AHCI or NVMe;
//! callers implement [`BlockDevice`] over 512-byte sectors. The geometry and
//! every on-disk field are documented in `docs/ANGELFS.md`; the byte offsets
//! used by this file are the same offsets.
//!
//! The code contains no `unsafe` block.
//!
//! The layout is the crate root (geometry, [`Error`], the on-disk codec and
//! the checked block read and write), [`Volume`], the offline checker and the
//! RAM device the self-test uses.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Unit of device transfer. AngelFS reads and writes this fixed size.
pub const SECTOR_SIZE: usize = 512;
/// Filesystem block. Every checksum covers one whole block.
pub const BLOCK_SIZE: usize = 4096;
/// Sectors per filesystem block.
pub const SECTORS_PER_BLOCK: u64 = (BLOCK_SIZE / SECTOR_SIZE) as u64;

/// Superblock magic, eight bytes, including the terminator.
pub const MAGIC: [u8; 8] = *b"ANGELFS\0";
/// Metadata snapshot header magic.
pub const META_MAGIC: [u8; 8] = *b"ANGELMD\0";
/// On-disk format version. A reader accepts exactly this version.
pub const VERSION: u32 = 1;

/// Superblock slots: block 0 is slot 0, block 1 is slot 1.
pub const SUPERBLOCK_BLOCKS: u32 = 2;
/// Inode-table blocks per snapshot.
pub const INODE_BLOCKS: u32 = 4;
/// Inodes per inode-table block.
pub const INODES_PER_BLOCK: usize = 31;
/// Total inodes, including the root inode (index 0).
pub const INODE_COUNT: usize = INODE_BLOCKS as usize * INODES_PER_BLOCK;
/// Serialised inode size.
pub const INODE_SIZE: usize = 128;
/// Directory-content blocks per snapshot.
pub const DIR_BLOCKS: usize = 16;
/// Serialised directory-entry size.
pub const DIR_ENTRY_SIZE: usize = 64;
/// Entries per directory block. Two entry slots are left empty so the block
/// checksum fits in the last four bytes.
pub const DIR_ENTRIES: usize = 63;
/// Longest name stored in a directory entry.
pub const DIR_NAME_MAX: usize = 56;
/// Longest path component accepted by the API (matches the kernel VFS).
pub const NAME_MAX: usize = 32;
/// Direct block pointers per inode.
pub const MAX_FILE_BLOCKS: usize = 16;
/// Largest file the format can hold.
pub const MAX_FILE_BYTES: usize = MAX_FILE_BLOCKS * BLOCK_SIZE;
/// Blocks per metadata snapshot: header, inodes, directories, bitmap.
pub const META_BLOCKS: u32 = 1 + INODE_BLOCKS + DIR_BLOCKS as u32 + 1;
/// Two snapshots, one per superblock slot.
pub const SNAPSHOT_BLOCKS: u32 = META_BLOCKS * 2;
/// First data block; everything below it is metadata.
pub const DATA_FIRST_BLOCK: u32 = SUPERBLOCK_BLOCKS + SNAPSHOT_BLOCKS;
/// Smallest volume the format accepts.
pub const MIN_BLOCKS: u32 = DATA_FIRST_BLOCK + 8;
/// Largest volume the one-block bitmap can describe.
pub const MAX_BLOCKS: u32 = (BLOCK_SIZE as u32 - 4) * 8;
/// Longest path accepted by the API.
pub const PATH_MAX: usize = 160;
/// Deepest directory nesting accepted by path resolution and the checker.
pub const MAX_DEPTH: u32 = 32;

/// Marker for "no block" and "no directory slot".
pub const NONE: u32 = 0xFFFF_FFFF;

/// Inode kind stored on disk.
pub const KIND_FREE: u16 = 0;
pub const KIND_FILE: u16 = 1;
pub const KIND_DIR: u16 = 2;

/// Every failure AngelFS reports. No function panics on malformed input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The device refused a read, write or flush.
    Io,
    /// A sector address outside the device. `lba` and `capacity` are device
    /// sectors and `count` is the number of sectors the block needed.
    OutOfRange { lba: u64, count: u32, capacity: u64 },
    /// The device is smaller than the geometry the superblock claims.
    DeviceTooSmall,
    /// The requested block count is outside the format limits.
    InvalidGeometry,
    /// No valid superblock slot.
    NotAngelFs,
    /// A superblock holds a format version this reader does not support.
    UnsupportedVersion(u32),
    /// A checksum or a structural rule failed.
    Damaged(&'static str),
    /// No free block.
    NoSpace,
    /// No free inode or directory slot.
    TableFull,
    /// The path or name is invalid.
    InvalidName,
    /// The path component does not exist.
    NotFound,
    /// A node with this name exists already.
    Exists,
    /// A path component is not a directory.
    NotADirectory,
    /// The target is a directory.
    IsADirectory,
    /// The target is not a directory.
    NotAFile,
    /// The directory still has entries.
    NotEmpty,
    /// The file is larger than 16 blocks.
    TooLarge,
    /// A previous I/O error left the in-memory model out of step with the
    /// media; remount before the next operation.
    Poisoned,
    /// The directory cannot hold more entries.
    DirectoryFull,
}

impl Error {
    /// Short human-readable reason, used in boot logs and shell messages.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Io => "device I/O failed",
            Self::OutOfRange { .. } => "block address outside the device",
            Self::DeviceTooSmall => "device is smaller than the volume geometry",
            Self::InvalidGeometry => "block count outside the AngelFS limits",
            Self::NotAngelFs => "no valid AngelFS superblock",
            Self::UnsupportedVersion(_) => "unsupported AngelFS format version",
            Self::Damaged(reason) => reason,
            Self::NoSpace => "no free data block",
            Self::TableFull => "inode or directory table full",
            Self::InvalidName => "invalid path or name",
            Self::NotFound => "no such file or directory",
            Self::Exists => "name already exists",
            Self::NotADirectory => "path component is not a directory",
            Self::IsADirectory => "target is a directory",
            Self::NotAFile => "target is not a regular file",
            Self::NotEmpty => "directory is not empty",
            Self::TooLarge => "file exceeds 16 data blocks",
            Self::Poisoned => "volume is poisoned by an earlier I/O error; remount",
            Self::DirectoryFull => "directory entry block is full",
        }
    }
}

/// The shell prints the numbers of a refused address, so a range violation
/// reads differently from a controller failure. Every other variant keeps its
/// constant sentence from `reason`.
impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::OutOfRange { lba, count, capacity } => write!(
                f,
                "out of range (lba {}, {} sectors, capacity {})",
                lba, count, capacity
            ),
            other => f.write_str(other.reason()),
        }
    }
}

/// Block device over fixed 512-byte sectors. Implementations must not panic.
pub trait BlockDevice {
    /// Sectors the device can address.
    fn sector_count(&self) -> u64;
    /// Read one sector into `out`, which must be exactly 512 bytes.
    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error>;
    /// Write one sector from `data`, which must be exactly 512 bytes.
    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error>;
    /// Make previous writes durable on the media.
    fn flush(&mut self) -> Result<(), Error>;
}

/// Forwarding implementation so a `&mut D` is itself a device. Formatting
/// takes the device by reference and thus builds a `Volume<&mut D>`.
impl<T: BlockDevice + ?Sized> BlockDevice for &mut T {
    fn sector_count(&self) -> u64 {
        (**self).sector_count()
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        (**self).read_sector(lba, out)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        (**self).write_sector(lba, data)
    }

    fn flush(&mut self) -> Result<(), Error> {
        (**self).flush()
    }
}

/// CRC-32/ISO-HDLC, bitwise and dependency-free (the GPT polynomial).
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

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// The trailing four bytes of every metadata block are its CRC-32, computed
/// with those four bytes read as zero.
fn set_block_crc(block: &mut [u8; BLOCK_SIZE]) {
    block[BLOCK_SIZE - 4..].fill(0);
    let crc = crc32(&block[..BLOCK_SIZE - 4]);
    put32(block, BLOCK_SIZE - 4, crc);
}

fn block_crc_ok(block: &[u8]) -> bool {
    crc32(&block[..BLOCK_SIZE - 4]) == le32(block, BLOCK_SIZE - 4)
}

/// Refuse a sector range the device cannot hold. `lba` and `capacity` are
/// device sectors; a capacity of zero refuses every request, because an
/// unknown size cannot be checked.
pub fn check_range(lba: u64, count: u32, capacity: u64) -> Result<(), Error> {
    let error = Error::OutOfRange { lba, count, capacity };
    if count == 0 || capacity == 0 {
        return Err(error);
    }
    match lba.checked_add(count as u64) {
        Some(end) if end <= capacity => Ok(()),
        _ => Err(error),
    }
}

/// Read one 4096-byte block as eight sectors.
fn read_block<D: BlockDevice>(dev: &mut D, block: u32) -> Result<[u8; BLOCK_SIZE], Error> {
    let mut out = [0u8; BLOCK_SIZE];
    let base = block as u64 * SECTORS_PER_BLOCK;
    check_range(base, SECTORS_PER_BLOCK as u32, dev.sector_count())?;
    let mut sector = 0usize;
    while sector < SECTORS_PER_BLOCK as usize {
        let mut tmp = [0u8; SECTOR_SIZE];
        dev.read_sector(base + sector as u64, &mut tmp)?;
        out[sector * SECTOR_SIZE..(sector + 1) * SECTOR_SIZE].copy_from_slice(&tmp);
        sector += 1;
    }
    Ok(out)
}

/// Write one 4096-byte block as eight sectors. Callers flush when the order
/// of a commit depends on it.
fn write_block<D: BlockDevice>(dev: &mut D, block: u32, data: &[u8; BLOCK_SIZE]) -> Result<(), Error> {
    // The whole block is checked before the first sector is written, so a
    // refused request leaves no partial write behind.
    let base = block as u64 * SECTORS_PER_BLOCK;
    check_range(base, SECTORS_PER_BLOCK as u32, dev.sector_count())?;
    let mut sector = 0usize;
    while sector < SECTORS_PER_BLOCK as usize {
        dev.write_sector(
            base + sector as u64,
            &data[sector * SECTOR_SIZE..(sector + 1) * SECTOR_SIZE],
        )?;
        sector += 1;
    }
    Ok(())
}

/// Parsed superblock. Also used by the checker to report a damaged slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Superblock {
    pub slot: u8,
    pub generation: u32,
    pub total_blocks: u32,
    pub free_blocks: u32,
    pub used_inodes: u32,
    pub meta_blocks: u32,
    pub inode_count: u32,
    pub dir_blocks: u32,
    pub data_first_block: u32,
}

fn encode_superblock(superblock: &Superblock) -> [u8; BLOCK_SIZE] {
    let mut block = [0u8; BLOCK_SIZE];
    block[0..8].copy_from_slice(&MAGIC);
    put32(&mut block, 8, VERSION);
    put32(&mut block, 12, BLOCK_SIZE as u32);
    put64(&mut block, 16, superblock.total_blocks as u64);
    block[24] = superblock.slot;
    put32(&mut block, 28, superblock.generation);
    put32(&mut block, 32, META_BLOCKS);
    put32(&mut block, 36, INODE_COUNT as u32);
    put32(&mut block, 40, DIR_BLOCKS as u32);
    put32(&mut block, 44, DATA_FIRST_BLOCK);
    put32(&mut block, 48, superblock.free_blocks);
    put32(&mut block, 52, superblock.used_inodes);
    set_block_crc(&mut block);
    block
}

/// Parse a superblock slot. Returns `None` for a torn, foreign or impossible
/// block; the caller then tries the other slot.
fn parse_superblock(block: &[u8; BLOCK_SIZE], expected_slot: u8) -> Option<Superblock> {
    if block[0..8] != MAGIC {
        return None;
    }
    if !block_crc_ok(block) {
        return None;
    }
    if le32(block, 8) != VERSION {
        return None;
    }
    if le32(block, 12) != BLOCK_SIZE as u32 {
        return None;
    }
    let total = le64(block, 16);
    if total < MIN_BLOCKS as u64 || total > MAX_BLOCKS as u64 {
        return None;
    }
    if block[24] != expected_slot {
        return None;
    }
    if le32(block, 32) != META_BLOCKS
        || le32(block, 36) != INODE_COUNT as u32
        || le32(block, 40) != DIR_BLOCKS as u32
        || le32(block, 44) != DATA_FIRST_BLOCK
    {
        return None;
    }
    Some(Superblock {
        slot: expected_slot,
        generation: le32(block, 28),
        total_blocks: total as u32,
        free_blocks: le32(block, 48),
        used_inodes: le32(block, 52),
        meta_blocks: le32(block, 32),
        inode_count: le32(block, 36),
        dir_blocks: le32(block, 40),
        data_first_block: le32(block, 44),
    })
}

/// In-memory inode. The on-disk form is 128 bytes, documented in
/// `docs/ANGELFS.md`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Inode {
    pub mode: u16,
    pub kind: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    pub blocks: u32,
    pub dir_slot: u32,
    pub parent: u32,
    pub pointers: [u32; MAX_FILE_BLOCKS],
}

impl Inode {
    const EMPTY: Inode = Inode {
        mode: 0,
        kind: KIND_FREE,
        uid: 0,
        gid: 0,
        size: 0,
        blocks: 0,
        dir_slot: NONE,
        parent: 0,
        pointers: [NONE; MAX_FILE_BLOCKS],
    };

    pub fn is_dir(&self) -> bool {
        self.kind == KIND_DIR
    }

    pub fn is_file(&self) -> bool {
        self.kind == KIND_FILE
    }

    pub fn in_use(&self) -> bool {
        self.kind != KIND_FREE
    }
}

fn encode_inode(inode: &Inode, out: &mut [u8]) {
    out.fill(0);
    put16(out, 0, inode.mode);
    put16(out, 2, inode.kind);
    put32(out, 4, inode.uid);
    put32(out, 8, inode.gid);
    put32(out, 12, inode.size);
    put32(out, 16, inode.blocks);
    put32(out, 20, inode.dir_slot);
    put32(out, 24, inode.parent);
    let mut index = 0usize;
    while index < MAX_FILE_BLOCKS {
        put32(out, 32 + index * 4, inode.pointers[index]);
        index += 1;
    }
    let crc = crc32(&out[..INODE_SIZE - 4]);
    put32(out, INODE_SIZE - 4, crc);
}

fn decode_inode(bytes: &[u8]) -> Result<Inode, Error> {
    if crc32(&bytes[..INODE_SIZE - 4]) != le32(bytes, INODE_SIZE - 4) {
        return Err(Error::Damaged("inode checksum mismatch"));
    }
    let kind = le16(bytes, 2);
    if kind > KIND_DIR {
        return Err(Error::Damaged("inode kind is invalid"));
    }
    let mut pointers = [NONE; MAX_FILE_BLOCKS];
    let mut index = 0usize;
    while index < MAX_FILE_BLOCKS {
        pointers[index] = le32(bytes, 32 + index * 4);
        index += 1;
    }
    Ok(Inode {
        mode: le16(bytes, 0),
        kind,
        uid: le32(bytes, 4),
        gid: le32(bytes, 8),
        size: le32(bytes, 12),
        blocks: le32(bytes, 16),
        dir_slot: le32(bytes, 20),
        parent: le32(bytes, 24),
        pointers,
    })
}

/// One directory entry. `kind` is 0 (free), 1 (file) or 2 (directory).
#[derive(Clone, Copy)]
pub struct DirEntry {
    pub ino: u32,
    pub kind: u8,
    pub name_len: u8,
    pub name: [u8; DIR_NAME_MAX],
}

impl DirEntry {
    const EMPTY: DirEntry = DirEntry {
        ino: NONE,
        kind: 0,
        name_len: 0,
        name: [0; DIR_NAME_MAX],
    };

    pub fn name(&self) -> Option<&str> {
        if self.kind == 0 || self.name_len as usize > DIR_NAME_MAX {
            return None;
        }
        core::str::from_utf8(&self.name[..self.name_len as usize]).ok()
    }
}

fn encode_dir_block(entries: &[DirEntry; DIR_ENTRIES]) -> [u8; BLOCK_SIZE] {
    let mut block = [0u8; BLOCK_SIZE];
    let mut index = 0usize;
    while index < DIR_ENTRIES {
        let offset = index * DIR_ENTRY_SIZE;
        let item = &entries[index];
        put32(&mut block, offset, item.ino);
        block[offset + 4] = item.kind;
        block[offset + 5] = item.name_len;
        let mut byte = 0usize;
        while byte < DIR_NAME_MAX {
            block[offset + 8 + byte] = item.name[byte];
            byte += 1;
        }
        index += 1;
    }
    set_block_crc(&mut block);
    block
}

fn decode_dir_block(block: &[u8; BLOCK_SIZE]) -> Result<[DirEntry; DIR_ENTRIES], Error> {
    if !block_crc_ok(block) {
        return Err(Error::Damaged("directory block checksum mismatch"));
    }
    let mut entries = [DirEntry::EMPTY; DIR_ENTRIES];
    let mut slot = 0usize;
    while slot < DIR_ENTRIES {
        let offset = slot * DIR_ENTRY_SIZE;
        let mut name = [0u8; DIR_NAME_MAX];
        name.copy_from_slice(&block[offset + 8..offset + 8 + DIR_NAME_MAX]);
        entries[slot] = DirEntry {
            ino: le32(block, offset),
            kind: block[offset + 4],
            name_len: block[offset + 5],
            name,
        };
        slot += 1;
    }
    Ok(entries)
}

fn encode_inode_block(inodes: &[Inode], index: usize) -> [u8; BLOCK_SIZE] {
    let mut block = [0u8; BLOCK_SIZE];
    let mut slot = 0usize;
    while slot < INODES_PER_BLOCK {
        let ino = index * INODES_PER_BLOCK + slot;
        if ino >= INODE_COUNT {
            break;
        }
        encode_inode(
            &inodes[ino],
            &mut block[slot * INODE_SIZE..(slot + 1) * INODE_SIZE],
        );
        slot += 1;
    }
    set_block_crc(&mut block);
    block
}

/// Where a snapshot lives. Slot 0 and slot 1 never overlap.
pub const fn snapshot_base(slot: u8) -> u32 {
    SUPERBLOCK_BLOCKS + slot as u32 * META_BLOCKS
}

/// Block that holds directory slot `slot` of the live geometry. Directory
/// blocks are part of the metadata snapshot, not of the data area.
pub const fn dir_block_number(slot: u32) -> u32 {
    SUPERBLOCK_BLOCKS + 1 + INODE_BLOCKS + slot
}

fn encode_meta_header(
    generation: u32,
    dir_used: u32,
    free_blocks: u32,
    used_inodes: u32,
) -> [u8; BLOCK_SIZE] {
    let mut block = [0u8; BLOCK_SIZE];
    block[0..8].copy_from_slice(&META_MAGIC);
    put32(&mut block, 8, VERSION);
    put32(&mut block, 12, generation);
    put32(&mut block, 16, dir_used);
    put32(&mut block, 20, free_blocks);
    put32(&mut block, 24, used_inodes);
    set_block_crc(&mut block);
    block
}

/// Decoded metadata snapshot, the unit that is committed as a whole.
struct Snapshot {
    inodes: Vec<Inode>,
    dirs: Vec<[DirEntry; DIR_ENTRIES]>,
    bitmap: Vec<u8>,
    dir_used: u32,
    free_blocks: u32,
    used_inodes: u32,
}

fn bitmap_get(bitmap: &[u8], block: u32) -> bool {
    let index = block as usize;
    if index * 8 >= bitmap.len() * 8 {
        return false;
    }
    bitmap[index / 8] & (1 << (index % 8)) != 0
}

fn bitmap_set(bitmap: &mut [u8], block: u32, value: bool) {
    let index = block as usize;
    if index / 8 >= bitmap.len() {
        return;
    }
    let mask = 1u8 << (index % 8);
    if value {
        bitmap[index / 8] |= mask;
    } else {
        bitmap[index / 8] &= !mask;
    }
}

fn count_free(bitmap: &[u8], total_blocks: u32) -> u32 {
    let mut free = 0u32;
    let mut block = 0u32;
    while block < total_blocks {
        if !bitmap_get(bitmap, block) {
            free += 1;
        }
        block += 1;
    }
    free
}

fn count_used_inodes(inodes: &[Inode]) -> u32 {
    let mut used = 0u32;
    for inode in inodes {
        if inode.in_use() {
            used += 1;
        }
    }
    used
}

fn read_snapshot<D: BlockDevice>(
    dev: &mut D,
    slot: u8,
    generation: u32,
) -> Result<Snapshot, Error> {
    let base = snapshot_base(slot);
    let header = read_block(dev, base)?;
    if !block_crc_ok(&header) {
        return Err(Error::Damaged("metadata header checksum mismatch"));
    }
    if header[0..8] != META_MAGIC {
        return Err(Error::Damaged("metadata header magic mismatch"));
    }
    if le32(&header, 8) != VERSION {
        return Err(Error::Damaged("metadata header version mismatch"));
    }
    if le32(&header, 12) != generation {
        return Err(Error::Damaged("metadata generation does not match superblock"));
    }
    let dir_used = le32(&header, 16);
    let free_blocks = le32(&header, 20);
    let used_inodes = le32(&header, 24);

    let mut inodes: Vec<Inode> = Vec::with_capacity(INODE_COUNT);
    let mut index = 0usize;
    while index < INODE_COUNT {
        inodes.push(Inode::EMPTY);
        index += 1;
    }
    let mut block_index = 0u32;
    while block_index < INODE_BLOCKS {
        let block = read_block(dev, base + 1 + block_index)?;
        if !block_crc_ok(&block) {
            return Err(Error::Damaged("inode block checksum mismatch"));
        }
        let mut slot_index = 0usize;
        while slot_index < INODES_PER_BLOCK {
            let ino = block_index as usize * INODES_PER_BLOCK + slot_index;
            let offset = slot_index * INODE_SIZE;
            inodes[ino] = decode_inode(&block[offset..offset + INODE_SIZE])?;
            slot_index += 1;
        }
        block_index += 1;
    }

    let mut dirs: Vec<[DirEntry; DIR_ENTRIES]> = Vec::with_capacity(DIR_BLOCKS as usize);
    let mut dir_index = 0u32;
    while dir_index < DIR_BLOCKS as u32 {
        let block = read_block(dev, base + 1 + INODE_BLOCKS + dir_index)?;
        dirs.push(decode_dir_block(&block)?);
        dir_index += 1;
    }

    let bitmap_block = read_block(dev, base + META_BLOCKS - 1)?;
    if !block_crc_ok(&bitmap_block) {
        return Err(Error::Damaged("free-space bitmap checksum mismatch"));
    }
    let bitmap = bitmap_block[..BLOCK_SIZE - 4].to_vec();

    Ok(Snapshot {
        inodes,
        dirs,
        bitmap,
        dir_used,
        free_blocks,
        used_inodes,
    })
}

/// Stat-style view of one node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryInfo {
    pub ino: u32,
    pub parent: u32,
    pub name: String,
    pub is_dir: bool,
    pub size: u32,
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
}

/// Runtime information about an opened volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    pub total_blocks: u32,
    pub free_blocks: u32,
    pub used_inodes: u32,
    pub files: u32,
    pub dirs: u32,
    pub generation: u32,
    pub slot: u8,
    pub recovered_from_previous: bool,
}

mod checker;
mod tail;
mod volume;

pub(crate) use checker::{analyze, blocks_for, issue, Analysis};
pub use checker::{CheckReport, Issue};
pub use tail::{check, ramdisk};
pub use volume::Volume;

pub mod selftest;
