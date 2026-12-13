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

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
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

/// Read one 4096-byte block as eight sectors.
fn read_block<D: BlockDevice>(dev: &mut D, block: u32) -> Result<[u8; BLOCK_SIZE], Error> {
    let mut out = [0u8; BLOCK_SIZE];
    let base = block as u64 * SECTORS_PER_BLOCK;
    if base + SECTORS_PER_BLOCK > dev.sector_count() {
        return Err(Error::Io);
    }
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
    let base = block as u64 * SECTORS_PER_BLOCK;
    if base + SECTORS_PER_BLOCK > dev.sector_count() {
        return Err(Error::Io);
    }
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

/// One finding of the checker. `kind` is a short stable category.
#[derive(Clone, Debug)]
pub struct Issue {
    pub kind: &'static str,
    pub block: u32,
    pub ino: u32,
    pub detail: String,
}

fn issue(
    issues: &mut Vec<Issue>,
    kind: &'static str,
    block: u32,
    ino: u32,
    detail: String,
) {
    if issues.len() < 64 {
        issues.push(Issue {
            kind,
            block,
            ino,
            detail,
        });
    }
}

/// Result of walking the filesystem and checking every checksum, every block
/// pointer and the free-space accounting.
#[derive(Clone, Debug)]
pub struct CheckReport {
    pub slot_a: Option<Superblock>,
    pub slot_b: Option<Superblock>,
    pub active_slot: u8,
    pub generation: u32,
    pub recovered_from_previous: bool,
    pub total_blocks: u32,
    pub blocks_used_by_metadata: u32,
    pub blocks_used_by_data: u32,
    pub blocks_free_declared: u32,
    pub blocks_free_in_bitmap: u32,
    pub inodes_used: u32,
    pub reachable_inodes: u32,
    pub files: u32,
    pub dirs: u32,
    pub max_depth: u32,
    pub issues: Vec<Issue>,
}

impl CheckReport {
    fn empty() -> Self {
        Self {
            slot_a: None,
            slot_b: None,
            active_slot: 0,
            generation: 0,
            recovered_from_previous: false,
            total_blocks: 0,
            blocks_used_by_metadata: 0,
            blocks_used_by_data: 0,
            blocks_free_declared: 0,
            blocks_free_in_bitmap: 0,
            inodes_used: 0,
            reachable_inodes: 0,
            files: 0,
            dirs: 0,
            max_depth: 0,
            issues: Vec::new(),
        }
    }

    /// True when no structural, checksum or accounting problem was found.
    pub fn clean(&self) -> bool {
        self.issues.is_empty() && self.active_slot_valid()
    }

    /// True when the mounted generation itself is sound and the only findings
    /// are damaged superblock slots that an interrupted commit left behind.
    /// Such a slot is replaced by the next commit and does not affect the data
    /// that mount selected.
    pub fn consistent(&self) -> bool {
        self.active_slot_valid()
            && self
                .issues
                .iter()
                .all(|issue| issue.kind.starts_with("superblock slot "))
    }

    fn active_slot_valid(&self) -> bool {
        match self.active_slot {
            0 => self.slot_a.is_some(),
            _ => self.slot_b.is_some(),
        }
    }
}

struct Analysis {
    issues: Vec<Issue>,
    inodes_used: u32,
    reachable_inodes: u32,
    files: u32,
    dirs: u32,
    max_depth: u32,
    blocks_used_by_metadata: u32,
    blocks_used_by_data: u32,
    blocks_free_in_bitmap: u32,
}

fn analyze(snapshot: &Snapshot, total_blocks: u32) -> Analysis {
    let mut issues: Vec<Issue> = Vec::new();
    let mut used = vec![false; total_blocks as usize];
    let mut block = 0u32;
    while block < DATA_FIRST_BLOCK && block < total_blocks {
        used[block as usize] = true;
        block += 1;
    }

    // Every inode must be structurally valid and must not claim the same
    // block twice.
    let mut ino = 0usize;
    while ino < INODE_COUNT {
        let node = &snapshot.inodes[ino];
        if node.is_file() {
            if node.size as usize > MAX_FILE_BYTES {
                issue(
                    &mut issues,
                    "file too large",
                    0,
                    ino as u32,
                    format!("inode {} size {} exceeds 65536 bytes", ino, node.size),
                );
            }
            let expected = blocks_for(node.size as usize);
            let mut held = 0u32;
            let mut index = 0usize;
            while index < MAX_FILE_BLOCKS {
                let pointer = node.pointers[index];
                if index < expected {
                    if pointer >= total_blocks || pointer < DATA_FIRST_BLOCK {
                        issue(
                            &mut issues,
                            "block pointer out of range",
                            pointer,
                            ino as u32,
                            format!("inode {} pointer {} is {}", ino, index, pointer),
                        );
                    } else if used[pointer as usize] {
                        issue(
                            &mut issues,
                            "block claimed twice",
                            pointer,
                            ino as u32,
                            format!("inode {} pointer {} reuses block {}", ino, index, pointer),
                        );
                    } else {
                        used[pointer as usize] = true;
                        held += 1;
                    }
                } else if pointer != NONE {
                    issue(
                        &mut issues,
                        "stray block pointer",
                        pointer,
                        ino as u32,
                        format!("inode {} pointer {} lies beyond the file size", ino, index),
                    );
                }
                index += 1;
            }
            if node.blocks != held {
                issue(
                    &mut issues,
                    "inode block count mismatch",
                    node.blocks,
                    ino as u32,
                    format!("inode {} says {} blocks, {} are linked", ino, node.blocks, held),
                );
            }
        } else if node.is_dir() {
            if node.dir_slot >= DIR_BLOCKS as u32 {
                issue(
                    &mut issues,
                    "directory slot out of range",
                    node.dir_slot,
                    ino as u32,
                    format!("inode {} directory slot {}", ino, node.dir_slot),
                );
            } else if snapshot.dir_used & (1 << node.dir_slot) == 0 {
                issue(
                    &mut issues,
                    "directory slot not allocated",
                    node.dir_slot,
                    ino as u32,
                    format!("inode {} uses unallocated directory slot {}", ino, node.dir_slot),
                );
            }
        }
        ino += 1;
    }

    // Walk from the root. Every reachable entry must name a live inode with
    // the same parent, and the walk must terminate.
    let mut visited = vec![false; INODE_COUNT];
    let mut max_depth = 0u32;
    let mut files = 0u32;
    let mut dirs = 0u32;
    if !snapshot.inodes[0].is_dir() {
        issue(
            &mut issues,
            "root inode missing",
            0,
            0,
            String::from("inode 0 is not a directory"),
        );
    } else {
        visited[0] = true;
        dirs += 1;
        let mut stack: Vec<(u32, u32)> = vec![(0, 0)];
        while let Some((directory, depth)) = stack.pop() {
            if depth > max_depth {
                max_depth = depth;
            }
            let slot = snapshot.inodes[directory as usize].dir_slot;
            if slot >= DIR_BLOCKS as u32 {
                continue;
            }
            let entries = &snapshot.dirs[slot as usize];
            let mut index = 0usize;
            while index < DIR_ENTRIES {
                let entry = &entries[index];
                if entry.kind == 0 {
                    index += 1;
                    continue;
                }
                let name = match entry.name() {
                    Some(name) if name.len() <= DIR_NAME_MAX => name,
                    _ => {
                        issue(
                            &mut issues,
                            "directory entry name invalid",
                            dir_block_number(slot),
                            directory,
                            format!("directory inode {} entry {} has a bad name", directory, index),
                        );
                        index += 1;
                        continue;
                    }
                };
                if entry.ino >= INODE_COUNT as u32 {
                    issue(
                        &mut issues,
                        "directory entry inode out of range",
                        0,
                        directory,
                        format!("entry '{}' names inode {}", name, entry.ino),
                    );
                    index += 1;
                    continue;
                }
                let child = &snapshot.inodes[entry.ino as usize];
                if !child.in_use() {
                    issue(
                        &mut issues,
                        "directory entry names a free inode",
                        0,
                        directory,
                        format!("entry '{}' names free inode {}", name, entry.ino),
                    );
                    index += 1;
                    continue;
                }
                if child.parent != directory {
                    issue(
                        &mut issues,
                        "parent pointer mismatch",
                        0,
                        entry.ino,
                        format!("inode {} parent is {}, reachable from {}", entry.ino, child.parent, directory),
                    );
                }
                let expected_kind = if child.is_dir() { 2u8 } else { 1u8 };
                if entry.kind != expected_kind {
                    issue(
                        &mut issues,
                        "entry type mismatch",
                        0,
                        entry.ino,
                        format!("entry '{}' type {} but inode is kind {}", name, entry.kind, child.kind),
                    );
                }
                if visited[entry.ino as usize] {
                    issue(
                        &mut issues,
                        "inode reachable twice",
                        0,
                        entry.ino,
                        format!("inode {} is linked twice or forms a cycle", entry.ino),
                    );
                } else {
                    visited[entry.ino as usize] = true;
                    if child.is_dir() {
                        dirs += 1;
                        if depth + 1 > MAX_DEPTH {
                            issue(
                                &mut issues,
                                "directory nesting too deep",
                                0,
                                entry.ino,
                                format!("inode {} is deeper than {} levels", entry.ino, MAX_DEPTH),
                            );
                        } else {
                            stack.push((entry.ino, depth + 1));
                        }
                    } else {
                        files += 1;
                    }
                }
                index += 1;
            }
        }
    }

    let mut reachable = 0u32;
    ino = 0;
    while ino < INODE_COUNT {
        let node = &snapshot.inodes[ino];
        if node.in_use() {
            if !visited[ino] {
                issue(
                    &mut issues,
                    "unreachable inode",
                    0,
                    ino as u32,
                    format!("inode {} is in use but not reachable from the root", ino),
                );
            } else {
                reachable += 1;
            }
        }
        ino += 1;
    }

    // Free-space accounting: the bitmap must match exactly what the walk found.
    let mut used_count = 0u32;
    block = 0;
    while block < total_blocks {
        let marked = bitmap_get(&snapshot.bitmap, block);
        if used[block as usize] && !marked {
            issue(
                &mut issues,
                "free-space accounting: used block not marked",
                block,
                0,
                format!("block {} is in use but the bitmap says free", block),
            );
        } else if !used[block as usize] && marked {
            issue(
                &mut issues,
                "free-space accounting: block marked used but unreferenced",
                block,
                0,
                format!("block {} is marked used but nothing references it", block),
            );
        }
        if used[block as usize] {
            used_count += 1;
        }
        block += 1;
    }
    let free_in_bitmap = count_free(&snapshot.bitmap, total_blocks);
    if free_in_bitmap != snapshot.free_blocks {
        issue(
            &mut issues,
            "free-space accounting: free count mismatch",
            0,
            0,
            format!(
                "superblock declares {} free blocks, bitmap counts {}",
                snapshot.free_blocks, free_in_bitmap
            ),
        );
    }
    let used_inodes = count_used_inodes(&snapshot.inodes);
    if used_inodes != snapshot.used_inodes {
        issue(
            &mut issues,
            "inode count mismatch",
            0,
            0,
            format!(
                "metadata header says {} used inodes, table holds {}",
                snapshot.used_inodes, used_inodes
            ),
        );
    }

    Analysis {
        issues,
        inodes_used: used_inodes,
        reachable_inodes: reachable,
        files,
        dirs,
        max_depth,
        blocks_used_by_metadata: DATA_FIRST_BLOCK.min(total_blocks),
        blocks_used_by_data: used_count.saturating_sub(DATA_FIRST_BLOCK.min(total_blocks)),
        blocks_free_in_bitmap: free_in_bitmap,
    }
}

fn blocks_for(size: usize) -> usize {
    if size == 0 {
        0
    } else {
        (size + BLOCK_SIZE - 1) / BLOCK_SIZE
    }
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

/// An opened AngelFS volume. Every mutating call writes its data blocks to
/// blocks that the live generation calls free, flushes, writes a complete new
/// metadata snapshot, flushes, and then writes the other superblock slot.
pub struct Volume<D: BlockDevice> {
    dev: D,
    total_blocks: u32,
    generation: u32,
    live_slot: u8,
    inodes: Vec<Inode>,
    dirs: Vec<[DirEntry; DIR_ENTRIES]>,
    bitmap: Vec<u8>,
    dir_used: u32,
    recovered: bool,
    poisoned: bool,
}

impl<D: BlockDevice> Volume<D> {
    /// Format a volume. Both superblock slots are erased and slot 0 is written
    /// with generation 1. Formatting is deliberately destructive and is not a
    /// crash-safe operation; it is the only operation that touches both slots.
    pub fn format(dev: &mut D, total_blocks: u32) -> Result<(), Error> {
        if total_blocks < MIN_BLOCKS || total_blocks > MAX_BLOCKS {
            return Err(Error::InvalidGeometry);
        }
        if dev.sector_count() < total_blocks as u64 * SECTORS_PER_BLOCK {
            return Err(Error::DeviceTooSmall);
        }
        let mut inodes: Vec<Inode> = Vec::with_capacity(INODE_COUNT);
        let mut index = 0usize;
        while index < INODE_COUNT {
            inodes.push(Inode::EMPTY);
            index += 1;
        }
        let root = &mut inodes[0];
        root.mode = 0o755;
        root.kind = KIND_DIR;
        root.uid = 0;
        root.gid = 0;
        root.size = 0;
        root.blocks = 1;
        root.dir_slot = 0;
        root.parent = 0;

        let dirs: Vec<[DirEntry; DIR_ENTRIES]> = vec![[DirEntry::EMPTY; DIR_ENTRIES]; DIR_BLOCKS];
        let mut bitmap = vec![0u8; BLOCK_SIZE - 4];
        let mut block = 0u32;
        while block < DATA_FIRST_BLOCK && block < total_blocks {
            bitmap_set(&mut bitmap, block, true);
            block += 1;
        }

        let mut volume = Volume {
            dev,
            total_blocks,
            generation: 1,
            live_slot: 0,
            inodes,
            dirs,
            bitmap,
            dir_used: 1,
            recovered: false,
            poisoned: false,
        };

        // Write snapshot 0 and superblock slot 0. Slot 1 is cleared so a stale
        // volume with a higher generation cannot win the mount race.
        volume.write_snapshot(0, 1)?;
        let superblock = volume.encode_superblock(0, 1);
        write_block(&mut volume.dev, 0, &superblock)?;
        write_block(&mut volume.dev, 1, &[0u8; BLOCK_SIZE])?;
        volume.dev.flush()?;
        Ok(())
    }

    /// Open a volume. The superblock slot with the highest valid generation is
    /// tried first; if its metadata is damaged the other slot is tried, which
    /// is the state before the interrupted commit.
    pub fn mount(mut dev: D) -> Result<Self, Error> {
        if dev.sector_count() < MIN_BLOCKS as u64 * SECTORS_PER_BLOCK {
            return Err(Error::DeviceTooSmall);
        }
        let block_a = read_block(&mut dev, 0)?;
        let block_b = read_block(&mut dev, 1)?;
        let parsed_a = parse_superblock(&block_a, 0);
        let parsed_b = parse_superblock(&block_b, 1);
        // A slot without the magic was never written (a fresh `format` clears
        // slot B). A slot with the magic but an invalid checksum is damage.
        let damaged_a = parsed_a.is_none() && block_a[0..8] == MAGIC;
        let damaged_b = parsed_b.is_none() && block_b[0..8] == MAGIC;
        let damaged_slots = damaged_a as u32 + damaged_b as u32;
        if parsed_a.is_none() && parsed_b.is_none() {
            if damaged_slots > 0 {
                return Err(Error::Damaged("both superblock slots failed their checksum"));
            }
            return Err(Error::NotAngelFs);
        }

        let mut candidates: [(u8, u32); 2] = [(0, 0); 2];
        let mut count = 0usize;
        if let Some(superblock) = parsed_a {
            candidates[count] = (0, superblock.generation);
            count += 1;
        }
        if let Some(superblock) = parsed_b {
            candidates[count] = (1, superblock.generation);
            count += 1;
        }
        if count == 2 && candidates[1].1 > candidates[0].1 {
            candidates.swap(0, 1);
        }
        let newest_generation = candidates[0].1;

        let mut failure = Error::Damaged("no snapshot could be read");
        let mut chosen: Option<(u8, u32, Snapshot, Analysis)> = None;
        let mut index = 0usize;
        while index < count {
            let (slot, generation) = candidates[index];
            match read_snapshot(&mut dev, slot, generation) {
                Ok(snapshot) => {
                    if snapshot.free_blocks > dev.sector_count() as u32 {
                        failure = Error::Damaged("free block count is impossible");
                        index += 1;
                        continue;
                    }
                    let total_blocks = if slot == 0 {
                        parsed_a.map(|item| item.total_blocks).unwrap_or(0)
                    } else {
                        parsed_b.map(|item| item.total_blocks).unwrap_or(0)
                    };
                    if total_blocks as u64 * SECTORS_PER_BLOCK > dev.sector_count() {
                        failure = Error::DeviceTooSmall;
                        index += 1;
                        continue;
                    }
                    let analysis = analyze(&snapshot, total_blocks);
                    if let Some(first) = analysis.issues.first() {
                        failure = Error::Damaged(first.kind);
                        index += 1;
                        continue;
                    }
                    chosen = Some((slot, generation, snapshot, analysis));
                    break;
                }
                Err(error) => {
                    failure = error;
                }
            }
            index += 1;
        }
        let Some((slot, generation, snapshot, _)) = chosen else {
            return Err(failure);
        };
        let superblock = if slot == 0 {
            parsed_a.unwrap()
        } else {
            parsed_b.unwrap()
        };
        // "Recovered" means the newest pair was not usable: a written slot
        // failed its checksum or the newest snapshot was rejected and the
        // previous generation was used. An unused, never-written slot is not
        // damage and does not set the flag.
        let recovered = damaged_slots > 0 || generation != newest_generation;
        Ok(Volume {
            dev,
            total_blocks: superblock.total_blocks,
            generation,
            live_slot: slot,
            inodes: snapshot.inodes,
            dirs: snapshot.dirs,
            bitmap: snapshot.bitmap,
            dir_used: snapshot.dir_used,
            recovered,
            poisoned: false,
        })
    }

    /// Flush buffered writes. All mutations flush as part of their commit;
    /// `sync` exists for unmount and for callers that want an extra barrier.
    pub fn sync(&mut self) -> Result<(), Error> {
        self.dev.flush()
    }

    pub fn info(&self) -> VolumeInfo {
        VolumeInfo {
            total_blocks: self.total_blocks,
            free_blocks: count_free(&self.bitmap, self.total_blocks),
            used_inodes: count_used_inodes(&self.inodes),
            files: self.count_kind(KIND_FILE),
            dirs: self.count_kind(KIND_DIR),
            generation: self.generation,
            slot: self.live_slot,
            recovered_from_previous: self.recovered,
        }
    }

    fn count_kind(&self, kind: u16) -> u32 {
        let mut count = 0u32;
        for inode in &self.inodes {
            if inode.kind == kind {
                count += 1;
            }
        }
        count
    }

    fn encode_superblock(&self, slot: u8, generation: u32) -> [u8; BLOCK_SIZE] {
        let superblock = Superblock {
            slot,
            generation,
            total_blocks: self.total_blocks,
            free_blocks: count_free(&self.bitmap, self.total_blocks),
            used_inodes: count_used_inodes(&self.inodes),
            meta_blocks: META_BLOCKS,
            inode_count: INODE_COUNT as u32,
            dir_blocks: DIR_BLOCKS as u32,
            data_first_block: DATA_FIRST_BLOCK,
        };
        encode_superblock(&superblock)
    }

    fn write_snapshot(&mut self, slot: u8, generation: u32) -> Result<(), Error> {
        let base = snapshot_base(slot);
        let header = encode_meta_header(
            generation,
            self.dir_used,
            count_free(&self.bitmap, self.total_blocks),
            count_used_inodes(&self.inodes),
        );
        write_block(&mut self.dev, base, &header)?;
        let mut index = 0u32;
        while index < INODE_BLOCKS {
            let block = encode_inode_block(&self.inodes, index as usize);
            write_block(&mut self.dev, base + 1 + index, &block)?;
            index += 1;
        }
        let mut slot_index = 0usize;
        while slot_index < DIR_BLOCKS {
            let block = encode_dir_block(&self.dirs[slot_index]);
            write_block(
                &mut self.dev,
                base + 1 + INODE_BLOCKS + slot_index as u32,
                &block,
            )?;
            slot_index += 1;
        }
        let mut bitmap_block = [0u8; BLOCK_SIZE];
        bitmap_block[..BLOCK_SIZE - 4].copy_from_slice(&self.bitmap);
        set_block_crc(&mut bitmap_block);
        write_block(&mut self.dev, base + META_BLOCKS - 1, &bitmap_block)?;
        self.dev.flush()
    }

    /// Publish the in-memory metadata as a new generation. The snapshot goes to
    /// the region the live superblock does not point at, then the other
    /// superblock slot is written and flushed. This is the only place where a
    /// metadata change becomes visible.
    fn commit(&mut self) -> Result<(), Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        let target = 1 - self.live_slot;
        let generation = self.generation.wrapping_add(1);
        let result = (|| -> Result<(), Error> {
            self.write_snapshot(target, generation)?;
            let superblock = self.encode_superblock(target, generation);
            write_block(&mut self.dev, target as u32, &superblock)?;
            self.dev.flush()
        })();
        match result {
            Ok(()) => {
                self.live_slot = target;
                self.generation = generation;
                Ok(())
            }
            Err(error) => {
                // The media may hold a partial snapshot. The live superblock
                // still names the old state, so the volume can be remounted;
                // this handle must not issue more writes.
                self.poisoned = true;
                Err(error)
            }
        }
    }

    fn allocate_block(&mut self) -> Result<u32, Error> {
        let mut block = DATA_FIRST_BLOCK;
        while block < self.total_blocks {
            if !bitmap_get(&self.bitmap, block) {
                bitmap_set(&mut self.bitmap, block, true);
                return Ok(block);
            }
            block += 1;
        }
        Err(Error::NoSpace)
    }

    fn release_block(&mut self, block: u32) {
        if block >= DATA_FIRST_BLOCK && block < self.total_blocks {
            bitmap_set(&mut self.bitmap, block, false);
        }
    }

    fn allocate_inode(&mut self, kind: u16, parent: u32) -> Result<u32, Error> {
        let mut ino = 0usize;
        while ino < INODE_COUNT {
            if !self.inodes[ino].in_use() {
                self.inodes[ino] = Inode {
                    mode: 0,
                    kind,
                    uid: 0,
                    gid: 0,
                    size: 0,
                    blocks: 0,
                    dir_slot: NONE,
                    parent,
                    pointers: [NONE; MAX_FILE_BLOCKS],
                };
                return Ok(ino as u32);
            }
            ino += 1;
        }
        Err(Error::TableFull)
    }

    fn allocate_dir_slot(&mut self) -> Result<u32, Error> {
        let mut slot = 0u32;
        while slot < DIR_BLOCKS as u32 {
            if self.dir_used & (1 << slot) == 0 {
                self.dir_used |= 1 << slot;
                self.dirs[slot as usize] = [DirEntry::EMPTY; DIR_ENTRIES];
                return Ok(slot);
            }
            slot += 1;
        }
        Err(Error::TableFull)
    }

    fn dir_slot_of(&self, ino: u32) -> Result<usize, Error> {
        let node = self.inodes.get(ino as usize).ok_or(Error::NotFound)?;
        if !node.is_dir() {
            return Err(Error::NotADirectory);
        }
        if node.dir_slot >= DIR_BLOCKS as u32 {
            return Err(Error::Damaged("directory inode has no block"));
        }
        Ok(node.dir_slot as usize)
    }

    fn lookup(&self, dir_slot: usize, name: &str) -> Option<u32> {
        let entries = self.dirs.get(dir_slot)?;
        for entry in entries {
            if entry.kind != 0 && entry.name() == Some(name) {
                return Some(entry.ino);
            }
        }
        None
    }

    fn insert_entry(&mut self, dir_slot: usize, name: &str, ino: u32, kind: u8) -> Result<(), Error> {
        let bytes = name.as_bytes();
        let entries = self.dirs.get_mut(dir_slot).ok_or(Error::Damaged("directory slot"))?;
        if entries.iter().any(|entry| entry.kind != 0 && entry.name() == Some(name)) {
            return Err(Error::Exists);
        }
        for entry in entries.iter_mut() {
            if entry.kind == 0 {
                entry.ino = ino;
                entry.kind = kind;
                entry.name_len = bytes.len() as u8;
                entry.name = [0; DIR_NAME_MAX];
                entry.name[..bytes.len()].copy_from_slice(bytes);
                return Ok(());
            }
        }
        Err(Error::DirectoryFull)
    }

    fn remove_entry(&mut self, dir_slot: usize, name: &str) -> Result<u32, Error> {
        let entries = self.dirs.get_mut(dir_slot).ok_or(Error::Damaged("directory slot"))?;
        for entry in entries.iter_mut() {
            if entry.kind != 0 && entry.name() == Some(name) {
                let ino = entry.ino;
                *entry = DirEntry::EMPTY;
                return Ok(ino);
            }
        }
        Err(Error::NotFound)
    }

    fn dir_is_empty(&self, dir_slot: usize) -> bool {
        match self.dirs.get(dir_slot) {
            Some(entries) => entries.iter().all(|entry| entry.kind == 0),
            None => false,
        }
    }

    /// Resolve an absolute path to an inode number. `.` and `..` are honoured;
    /// the root's parent is the root.
    pub fn resolve(&self, path: &str) -> Result<u32, Error> {
        if path.len() >= PATH_MAX {
            return Err(Error::InvalidName);
        }
        let mut ino = 0u32;
        let mut depth = 0u32;
        for component in path.split('/') {
            if component.is_empty() || component == "." {
                continue;
            }
            if component == ".." {
                ino = self.inodes[ino as usize].parent;
                continue;
            }
            depth += 1;
            if depth > MAX_DEPTH {
                return Err(Error::InvalidName);
            }
            let slot = self.dir_slot_of(ino)?;
            ino = self.lookup(slot, component).ok_or(Error::NotFound)?;
        }
        Ok(ino)
    }

    fn split_parent(path: &str) -> Result<(&str, &str), Error> {
        if path.len() >= PATH_MAX {
            return Err(Error::InvalidName);
        }
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(Error::IsADirectory);
        }
        let (parent, name) = match trimmed.rfind('/') {
            Some(0) => ("/", &trimmed[1..]),
            Some(index) => (&trimmed[..index], &trimmed[index + 1..]),
            None => ("/", trimmed),
        };
        if name.is_empty()
            || name.len() > NAME_MAX
            || name == "."
            || name == ".."
            || name.bytes().any(|byte| byte == b'/' || byte == 0)
        {
            return Err(Error::InvalidName);
        }
        Ok((parent, name))
    }

    fn entry_info(&self, ino: u32, name: &str) -> EntryInfo {
        let node = &self.inodes[ino as usize];
        EntryInfo {
            ino,
            parent: node.parent,
            name: String::from(name),
            is_dir: node.is_dir(),
            size: node.size,
            uid: node.uid,
            gid: node.gid,
            mode: node.mode,
        }
    }

    /// Stat one path.
    pub fn stat(&self, path: &str) -> Result<EntryInfo, Error> {
        let ino = self.resolve(path)?;
        let name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("/");
        let name = if ino == 0 { "/" } else { name };
        Ok(self.entry_info(ino, name))
    }

    /// List one directory, sorted by name.
    pub fn list(&self, path: &str) -> Result<Vec<EntryInfo>, Error> {
        let ino = self.resolve(path)?;
        let slot = self.dir_slot_of(ino)?;
        let mut result = Vec::new();
        for entry in &self.dirs[slot] {
            if entry.kind == 0 {
                continue;
            }
            if let Some(name) = entry.name() {
                result.push(self.entry_info(entry.ino, name));
            }
        }
        result.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(result)
    }

    /// Read a file. A missing block pointer is reported as damage, never as
    /// zero-filled data.
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let ino = self.resolve(path)?;
        let node = self.inodes[ino as usize];
        if !node.is_file() {
            return Err(Error::NotAFile);
        }
        let mut out = Vec::with_capacity(node.size as usize);
        let mut remaining = node.size as usize;
        let mut index = 0usize;
        while remaining > 0 && index < MAX_FILE_BLOCKS {
            let pointer = node.pointers[index];
            if pointer == NONE {
                return Err(Error::Damaged("file is missing a block pointer"));
            }
            let block = read_block(&mut self.dev, pointer)?;
            let amount = remaining.min(BLOCK_SIZE);
            out.extend_from_slice(&block[..amount]);
            remaining -= amount;
            index += 1;
        }
        Ok(out)
    }

    /// Create an empty file.
    pub fn create_file(&mut self, path: &str, uid: u32, gid: u32, mode: u16) -> Result<u32, Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        if self.lookup(slot, name).is_some() {
            return Err(Error::Exists);
        }
        let ino = self.allocate_inode(KIND_FILE, parent)?;
        if let Err(error) = self.insert_entry(slot, name, ino, 1) {
            self.inodes[ino as usize] = Inode::EMPTY;
            return Err(error);
        }
        {
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
        }
        self.commit()?;
        Ok(ino)
    }

    /// Write a file: new data goes to free blocks, is flushed, and only then
    /// becomes reachable through the committed inode.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let ino = self.resolve(path)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.store_data(ino, data)
    }

    /// Append to a file. AngelFS keeps files below 64 KiB, so the append is a
    /// rewrite into fresh blocks; the old generation stays valid until commit.
    pub fn append_file(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let existing = self.read_file(path)?;
        if existing.len() + data.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let mut combined = Vec::with_capacity(existing.len() + data.len());
        combined.extend_from_slice(&existing);
        combined.extend_from_slice(data);
        self.write_file(path, &combined)
    }

    fn store_data(&mut self, ino: u32, data: &[u8]) -> Result<(), Error> {
        if data.len() > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let needed = blocks_for(data.len());
        let mut allocated: Vec<u32> = Vec::with_capacity(needed);
        let mut index = 0usize;
        while index < needed {
            match self.allocate_block() {
                Ok(block) => allocated.push(block),
                Err(error) => {
                    for block in &allocated {
                        self.release_block(*block);
                    }
                    return Err(error);
                }
            }
            index += 1;
        }
        // Data reaches the free blocks before any metadata names them.
        let mut buffer = [0u8; BLOCK_SIZE];
        let mut written = 0usize;
        for block in &allocated {
            buffer.fill(0);
            let amount = (data.len() - written).min(BLOCK_SIZE);
            buffer[..amount].copy_from_slice(&data[written..written + amount]);
            if let Err(error) = write_block(&mut self.dev, *block, &buffer) {
                for block in &allocated {
                    self.release_block(*block);
                }
                self.poisoned = true;
                return Err(error);
            }
            written += amount;
        }
        self.dev.flush()?;

        let old = self.inodes[ino as usize].pointers;
        let mut pointers = [NONE; MAX_FILE_BLOCKS];
        for (index, block) in allocated.iter().enumerate() {
            pointers[index] = *block;
        }
        let node = &mut self.inodes[ino as usize];
        node.pointers = pointers;
        node.size = data.len() as u32;
        node.blocks = allocated.len() as u32;
        for block in old {
            if block != NONE {
                self.release_block(block);
            }
        }
        self.commit()
    }

    /// Create a directory.
    pub fn mkdir(&mut self, path: &str, uid: u32, gid: u32, mode: u16) -> Result<u32, Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        if self.lookup(slot, name).is_some() {
            return Err(Error::Exists);
        }
        let ino = self.allocate_inode(KIND_DIR, parent)?;
        let dir_slot = match self.allocate_dir_slot() {
            Ok(slot) => slot,
            Err(error) => {
                self.inodes[ino as usize] = Inode::EMPTY;
                return Err(error);
            }
        };
        if let Err(error) = self.insert_entry(slot, name, ino, 2) {
            self.inodes[ino as usize] = Inode::EMPTY;
            self.dir_used &= !(1 << dir_slot);
            return Err(error);
        }
        {
            let node = &mut self.inodes[ino as usize];
            node.uid = uid;
            node.gid = gid;
            node.mode = mode;
            node.dir_slot = dir_slot;
            node.blocks = 1;
        }
        self.commit()?;
        Ok(ino)
    }

    /// Remove a file.
    pub fn unlink(&mut self, path: &str) -> Result<(), Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        let ino = self.lookup(slot, name).ok_or(Error::NotFound)?;
        if !self.inodes[ino as usize].is_file() {
            return Err(Error::IsADirectory);
        }
        self.remove_entry(slot, name)?;
        let node = self.inodes[ino as usize];
        for block in node.pointers {
            if block != NONE {
                self.release_block(block);
            }
        }
        self.inodes[ino as usize] = Inode::EMPTY;
        self.commit()
    }

    /// Remove an empty directory. The root directory cannot be removed.
    pub fn rmdir(&mut self, path: &str) -> Result<(), Error> {
        let (parent_path, name) = Self::split_parent(path)?;
        let parent = self.resolve(parent_path)?;
        let slot = self.dir_slot_of(parent)?;
        let ino = self.lookup(slot, name).ok_or(Error::NotFound)?;
        if ino == 0 {
            return Err(Error::IsADirectory);
        }
        if !self.inodes[ino as usize].is_dir() {
            return Err(Error::NotADirectory);
        }
        let dir_slot = self.inodes[ino as usize].dir_slot;
        if !self.dir_is_empty(dir_slot as usize) {
            return Err(Error::NotEmpty);
        }
        self.remove_entry(slot, name)?;
        self.dir_used &= !(1 << dir_slot);
        self.dirs[dir_slot as usize] = [DirEntry::EMPTY; DIR_ENTRIES];
        self.inodes[ino as usize] = Inode::EMPTY;
        self.commit()
    }

    /// Every reachable path with its metadata, sorted by path. Used by the VFS
    /// to import a mounted volume into its directory tree.
    pub fn tree(&self) -> Vec<(String, EntryInfo)> {
        let mut result: Vec<(String, EntryInfo)> = Vec::new();
        let mut stack: Vec<(u32, String, u32)> = vec![(0, String::new(), 0)];
        while let Some((ino, prefix, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                continue;
            }
            let slot = match self.dir_slot_of(ino) {
                Ok(slot) => slot,
                Err(_) => continue,
            };
            for entry in &self.dirs[slot] {
                if entry.kind == 0 {
                    continue;
                }
                let Some(name) = entry.name() else { continue };
                let mut path = prefix.clone();
                path.push('/');
                path.push_str(name);
                if path.len() >= PATH_MAX {
                    continue;
                }
                let info = self.entry_info(entry.ino, name);
                if info.is_dir {
                    stack.push((entry.ino, path.clone(), depth + 1));
                }
                result.push((path, info));
            }
        }
        result.sort_by(|left, right| left.0.cmp(&right.0));
        result
    }

    /// Walk the volume and report what is wrong, if anything. The checker
    /// reads from the device; it never trusts the in-memory model and never
    /// writes.
    pub fn check(&mut self) -> CheckReport {
        check(&mut self.dev)
    }

    /// Borrow the device, for diagnostics.
    pub fn device(&self) -> &D {
        &self.dev
    }

    /// Give the device back. The caller must call [`Volume::sync`] first if it
    /// needs the media to be durable.
    pub fn into_device(self) -> D {
        self.dev
    }
}

/// Offline checker. Reads both superblock slots, verifies every metadata
/// block checksum of the newest readable snapshot, walks the directory tree,
/// and compares the free-space bitmap with the blocks actually in use.
pub fn check<D: BlockDevice>(dev: &mut D) -> CheckReport {
    let mut report = CheckReport::empty();
    let block_a = match read_block(dev, 0) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                0,
                0,
                String::from("block 0 could not be read"),
            );
            return report;
        }
    };
    let block_b = match read_block(dev, 1) {
        Ok(block) => block,
        Err(_) => {
            issue(
                &mut report.issues,
                "superblock unreadable",
                1,
                0,
                String::from("block 1 could not be read"),
            );
            return report;
        }
    };
    report.slot_a = parse_superblock(&block_a, 0);
    report.slot_b = parse_superblock(&block_b, 1);
    if report.slot_a.is_none() && block_a[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot A damaged",
            0,
            0,
            String::from("slot A has the magic but no valid version or checksum"),
        );
    }
    if report.slot_b.is_none() && block_b[0..8] == MAGIC {
        issue(
            &mut report.issues,
            "superblock slot B damaged",
            1,
            0,
            String::from("slot B has the magic but no valid version or checksum"),
        );
    }

    let mut candidates: [(u8, u32); 2] = [(0, 0); 2];
    let mut count = 0usize;
    if let Some(superblock) = report.slot_a {
        candidates[count] = (0, superblock.generation);
        count += 1;
    }
    if let Some(superblock) = report.slot_b {
        candidates[count] = (1, superblock.generation);
        count += 1;
    }
    if count == 2 && candidates[1].1 > candidates[0].1 {
        candidates.swap(0, 1);
    }
    if count == 0 {
        issue(
            &mut report.issues,
            "volume has no valid superblock",
            0,
            0,
            String::from("both superblock slots are damaged"),
        );
        return report;
    }
    let newest = candidates[0].1;
    report.total_blocks = report
        .slot_a
        .or(report.slot_b)
        .map(|superblock| superblock.total_blocks)
        .unwrap_or(0);

    let mut index = 0usize;
    let mut analysis: Option<Analysis> = None;
    while index < count {
        let (slot, generation) = candidates[index];
        match read_snapshot(dev, slot, generation) {
            Ok(snapshot) => {
                let result = analyze(&snapshot, report.total_blocks);
                report.active_slot = slot;
                report.generation = generation;
                report.recovered_from_previous = generation != newest
                    || (report.slot_a.is_none() && block_a[0..8] == MAGIC)
                    || (report.slot_b.is_none() && block_b[0..8] == MAGIC);
                report.inodes_used = result.inodes_used;
                report.reachable_inodes = result.reachable_inodes;
                report.files = result.files;
                report.dirs = result.dirs;
                report.max_depth = result.max_depth;
                report.blocks_used_by_metadata = result.blocks_used_by_metadata;
                report.blocks_used_by_data = result.blocks_used_by_data;
                report.blocks_free_in_bitmap = result.blocks_free_in_bitmap;
                analysis = Some(result);
                break;
            }
            Err(error) => {
                issue(
                    &mut report.issues,
                    "metadata snapshot unreadable",
                    snapshot_base(slot),
                    0,
                    format!("slot {} generation {}: {}", slot, generation, error.reason()),
                );
            }
        }
        index += 1;
    }
    if let Some(result) = analysis {
        report.blocks_free_declared = if report.active_slot == 0 {
            report.slot_a.map(|item| item.free_blocks).unwrap_or(0)
        } else {
            report.slot_b.map(|item| item.free_blocks).unwrap_or(0)
        };
        report.issues.extend(result.issues);
    }
    report
}

/// Minimal in-memory block device. Used by the kernel self-test and by the
/// host tests; it can simulate a power loss after a fixed number of sector
/// writes, which is how the crash matrix is exercised.
pub mod ramdisk {
    use super::{BlockDevice, Error, SECTOR_SIZE};
    use alloc::vec;
    use alloc::vec::Vec;

    /// RAM-backed device with optional write-count crash injection.
    pub struct RamDisk {
        data: Vec<u8>,
        writes: usize,
        crash_at: Option<usize>,
        flushes: usize,
    }

    impl RamDisk {
        /// Blank device of `sectors` 512-byte sectors.
        pub fn new(sectors: u64) -> Self {
            Self {
                data: vec![0u8; sectors as usize * SECTOR_SIZE],
                writes: 0,
                crash_at: None,
                flushes: 0,
            }
        }

        /// Copy the media, including the write counter and crash setting.
        pub fn snapshot(&self) -> Self {
            Self {
                data: self.data.clone(),
                writes: self.writes,
                crash_at: self.crash_at,
                flushes: self.flushes,
            }
        }

        /// Accept `count` sector writes, then drop every later write. Reads see
        /// the media as it was at the moment of the simulated power loss.
        pub fn crash_after(&mut self, count: usize) {
            self.crash_at = Some(count);
            self.writes = 0;
        }

        pub fn clear_crash(&mut self) {
            self.crash_at = None;
            self.writes = 0;
        }

        /// Sector writes accepted so far.
        pub fn writes(&self) -> usize {
            self.writes
        }

        pub fn flushes(&self) -> usize {
            self.flushes
        }

        /// Flip one byte, for the malformed-input tests.
        pub fn corrupt(&mut self, lba: u64, offset: usize) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] ^= 0x5A;
            }
        }

        /// Overwrite one byte, for the malformed-input tests.
        pub fn poke(&mut self, lba: u64, offset: usize, value: u8) {
            let index = lba as usize * SECTOR_SIZE + offset;
            if index < self.data.len() {
                self.data[index] = value;
            }
        }

        pub fn byte(&self, lba: u64, offset: usize) -> u8 {
            let index = lba as usize * SECTOR_SIZE + offset;
            self.data.get(index).copied().unwrap_or(0)
        }

        pub fn raw(&self) -> &[u8] {
            &self.data
        }
    }

    impl BlockDevice for RamDisk {
        fn sector_count(&self) -> u64 {
            (self.data.len() / SECTOR_SIZE) as u64
        }

        fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
            if out.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            out.copy_from_slice(&self.data[start..start + SECTOR_SIZE]);
            Ok(())
        }

        fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
            if data.len() != SECTOR_SIZE {
                return Err(Error::Io);
            }
            let start = lba as usize * SECTOR_SIZE;
            if start + SECTOR_SIZE > self.data.len() {
                return Err(Error::Io);
            }
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    // Power loss: the write never reaches the media.
                    self.writes += 1;
                    return Ok(());
                }
            }
            self.data[start..start + SECTOR_SIZE].copy_from_slice(data);
            self.writes += 1;
            Ok(())
        }

        fn flush(&mut self) -> Result<(), Error> {
            if let Some(limit) = self.crash_at {
                if self.writes >= limit {
                    return Ok(());
                }
            }
            self.flushes += 1;
            Ok(())
        }
    }
}

pub mod selftest;
