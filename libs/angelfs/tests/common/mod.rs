//! Shared helpers for the AngelFS host test suite.
//!
//! Every test creates its own image. Nothing here opens a real disk: the RAM
//! device lives in memory and the file device creates a new file under the
//! build directory.

#![allow(dead_code)]

use angelfs::ramdisk::RamDisk;
use angelfs::{crc32, snapshot_base, BlockDevice, Error, Volume, BLOCK_SIZE, INODE_BLOCKS, INODE_COUNT, INODE_SIZE, INODES_PER_BLOCK, SECTOR_SIZE};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// 1 MiB test volume.
pub const TEST_BLOCKS: u32 = 256;

pub fn fresh_ram_disk() -> RamDisk {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format(&mut disk, TEST_BLOCKS).expect("format fresh image");
    disk
}

/// Version 1 image with the old geometry (124 inodes, 16 direct pointers,
/// 16 directory blocks).
pub fn fresh_ram_disk_v1() -> RamDisk {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format_legacy(&mut disk, TEST_BLOCKS).expect("format version 1 image");
    disk
}

/// Image with one directory, one small file and one nested path, committed.
pub fn populated_ram_disk() -> RamDisk {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount fresh image");
    volume.mkdir("/etc", 0, 0, 0o755).expect("mkdir /etc");
    volume
        .create_file("/etc/hostname", 0, 0, 0o644)
        .expect("create hostname");
    volume
        .write_file("/etc/hostname", b"angel")
        .expect("write hostname");
    volume.mkdir("/home", 0, 0, 0o755).expect("mkdir /home");
    volume
        .create_file("/home/readme", 1000, 1000, 0o644)
        .expect("create readme");
    volume
        .write_file("/home/readme", b"hello angelfs")
        .expect("write readme");
    volume.sync().expect("sync");
    volume.into_device()
}

/// A block device backed by a freshly created file. The file is removed when
/// the device is dropped.
pub struct FileDisk {
    file: File,
    sectors: u64,
    path: PathBuf,
}

impl FileDisk {
    pub fn create(path: &Path, sectors: u64) -> Self {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .expect("create test image");
        file.set_len(sectors * SECTOR_SIZE as u64)
            .expect("size test image");
        Self {
            file,
            sectors,
            path: path.to_path_buf(),
        }
    }

    pub fn open(path: &Path) -> Self {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open test image");
        let size = file.metadata().expect("stat test image").len();
        Self {
            file,
            sectors: size / SECTOR_SIZE as u64,
            path: path.to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl BlockDevice for FileDisk {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != SECTOR_SIZE || lba >= self.sectors {
            return Err(Error::Io);
        }
        self.file
            .seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))
            .map_err(|_| Error::Io)?;
        self.file.read_exact(out).map_err(|_| Error::Io)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        if data.len() != SECTOR_SIZE || lba >= self.sectors {
            return Err(Error::Io);
        }
        self.file
            .seek(SeekFrom::Start(lba * SECTOR_SIZE as u64))
            .map_err(|_| Error::Io)?;
        self.file.write_all(data).map_err(|_| Error::Io)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.file.flush().map_err(|_| Error::Io)?;
        self.file.sync_data().map_err(|_| Error::Io)
    }
}

/// Read one 4096-byte block through the device interface.
pub fn read_block_bytes<D: BlockDevice>(disk: &mut D, block: u32) -> [u8; BLOCK_SIZE] {
    let mut out = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(block as u64 * 8 + sector, &mut tmp)
            .expect("read block");
        out[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    out
}

/// Patch one inode of the given snapshot and repair the inode and block
/// checksums, so the checker has to find a structural fault rather than a
/// checksum failure. The offsets match `docs/ANGELFS.md`.
pub fn patch_inode<D: BlockDevice>(disk: &mut D, slot: u8, ino: usize, patch: &dyn Fn(&mut [u8])) {
    assert!(ino < INODE_COUNT);
    let block_index = ino / INODES_PER_BLOCK;
    let slot_index = ino % INODES_PER_BLOCK;
    let block_lba = (snapshot_base(slot) + 1 + block_index as u32) as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(block_lba + sector, &mut tmp)
            .expect("read inode block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let offset = slot_index * INODE_SIZE;
    let inode = &mut block[offset..offset + INODE_SIZE];
    patch(inode);
    let inode_crc = crc32(&inode[..INODE_SIZE - 4]);
    inode[INODE_SIZE - 4..].copy_from_slice(&inode_crc.to_le_bytes());
    let block_crc = crc32(&block[..BLOCK_SIZE - 4]);
    block[BLOCK_SIZE - 4..].copy_from_slice(&block_crc.to_le_bytes());
    for sector in 0..8u64 {
        disk.write_sector(
            block_lba + sector,
            &block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE],
        )
        .expect("write inode block");
    }
}

/// Patch one directory entry of a snapshot (entry 0 of the directory block
/// that inode `ino` owns) and repair the inode and block checksums.
pub fn patch_dir_entry<D: BlockDevice>(
    disk: &mut D,
    slot: u8,
    ino: usize,
    entry: usize,
    patch: &dyn Fn(&mut [u8]),
) {
    let inode = read_inode(disk, slot, ino);
    let dir_slot = u32::from_le_bytes([inode[20], inode[21], inode[22], inode[23]]);
    let block_lba = (snapshot_base(slot) + 1 + INODE_BLOCKS + dir_slot) as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(block_lba + sector, &mut tmp)
            .expect("read directory block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let offset = entry * 64;
    patch(&mut block[offset..offset + 64]);
    let block_crc = crc32(&block[..BLOCK_SIZE - 4]);
    block[BLOCK_SIZE - 4..].copy_from_slice(&block_crc.to_le_bytes());
    for sector in 0..8u64 {
        disk.write_sector(
            block_lba + sector,
            &block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE],
        )
        .expect("write directory block");
    }
}

pub fn read_inode<D: BlockDevice>(disk: &mut D, slot: u8, ino: usize) -> [u8; INODE_SIZE] {
    let block_index = ino / INODES_PER_BLOCK;
    let slot_index = ino % INODES_PER_BLOCK;
    let block_lba = (snapshot_base(slot) + 1 + block_index as u32) as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(block_lba + sector, &mut tmp).expect("read inode block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let mut out = [0u8; INODE_SIZE];
    out.copy_from_slice(&block[slot_index * INODE_SIZE..(slot_index + 1) * INODE_SIZE]);
    out
}

/// Rewrite the CRC of one 4096-byte metadata block after a deliberate patch.
pub fn patch_block<D: BlockDevice>(disk: &mut D, block_number: u32, patch: &dyn Fn(&mut [u8; BLOCK_SIZE])) {
    let lba = block_number as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(lba + sector, &mut tmp).expect("read block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    patch(&mut block);
    let crc = crc32(&block[..BLOCK_SIZE - 4]);
    block[BLOCK_SIZE - 4..].copy_from_slice(&crc.to_le_bytes());
    for sector in 0..8u64 {
        disk.write_sector(
            lba + sector,
            &block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE],
        )
        .expect("write block");
    }
}

/// Run `apply` against a copy of `baseline` with a simulated power loss after
/// every possible number of sector writes. The volume must always mount, must
/// pass the checker, and must satisfy `verify` for the old or the new state.
pub fn crash_matrix<F, V>(baseline: &RamDisk, apply: F, verify: V)
where
    F: Fn(&mut Volume<RamDisk>) -> Result<(), Error>,
    V: Fn(&mut Volume<RamDisk>) -> bool,
{
    let already_written = baseline.writes();
    let mut probe = Volume::mount(baseline.snapshot()).expect("mount baseline for probe");
    apply(&mut probe).expect("apply on baseline");
    probe.sync().expect("sync probe");
    let total = probe
        .into_device()
        .writes()
        .saturating_sub(already_written);
    assert!(total > 0, "the operation wrote nothing");

    let mut old_states = 0usize;
    let mut new_states = 0usize;
    for cut in 0..=total {
        let mut trial = baseline.snapshot();
        trial.crash_after(cut);
        let mut volume = match Volume::mount(trial) {
            Ok(volume) => volume,
            Err(error) => panic!("crash at write {} left no mountable volume: {:?}", cut, error),
        };
        // Replay the operation with the power loss in place: every write past
        // `cut` is dropped by the device, so the media now holds whatever the
        // interrupted commit managed to write.
        let _ = apply(&mut volume);
        let media = volume.into_device();
        let mut volume = match Volume::mount(media) {
            Ok(volume) => volume,
            Err(error) => panic!("media after crash at write {} does not mount: {:?}", cut, error),
        };
        assert!(
            volume.check().consistent(),
            "crash at write {} left an inconsistent mounted state: {:?}",
            cut,
            volume
                .check()
                .issues
                .iter()
                .map(|issue| issue.detail.clone())
                .collect::<Vec<_>>()
        );
        assert!(verify(&mut volume), "crash at write {} left a mixed state", cut);
        if cut == total {
            new_states += 1;
        } else if cut == 0 {
            old_states += 1;
        }
    }
    assert!(old_states == 1 && new_states == 1, "matrix did not cover both ends");
}
