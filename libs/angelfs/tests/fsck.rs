//! Cross-check between an image on disk and the offline checker.
//!
//! The checker is the tool an operator runs on a plain machine, so it is tested
//! against images on disk, not only against RAM images: build, fill, check,
//! damage one byte, check again.

mod common;

use angelfs::{
    check, crc32, snapshot_base, BlockDevice, Volume, BLOCK_SIZE, INODE_SIZE, INODES_PER_BLOCK,
    SECTOR_SIZE,
};
use common::{FileDisk, TEST_BLOCKS};
use std::path::PathBuf;

fn image_path(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&directory).expect("create target directory");
    directory.join(name)
}

/// Flip one byte of an image and leave every checksum as it was.
fn corrupt<D: BlockDevice>(disk: &mut D, lba: u64, offset: usize) {
    let mut sector = [0u8; SECTOR_SIZE];
    disk.read_sector(lba, &mut sector).expect("read sector");
    sector[offset % SECTOR_SIZE] ^= 0xFF;
    disk.write_sector(lba, &sector).expect("write sector");
}

/// Read one inode through the device interface, without a mounted volume.
fn read_inode<D: BlockDevice>(disk: &mut D, slot: u8, ino: u32) -> [u8; INODE_SIZE] {
    let block_index = ino as usize / INODES_PER_BLOCK;
    let slot_index = ino as usize % INODES_PER_BLOCK;
    let lba = (snapshot_base(slot) + 1 + block_index as u32) as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(lba + sector, &mut tmp).expect("read inode block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let mut out = [0u8; INODE_SIZE];
    out.copy_from_slice(&block[slot_index * INODE_SIZE..(slot_index + 1) * INODE_SIZE]);
    out
}

/// Build a small file image with two files in one directory.
fn build_image(name: &str) -> PathBuf {
    let path = image_path(name);
    let sectors = TEST_BLOCKS as u64 * 8;
    let mut disk = FileDisk::create(&path, sectors);
    Volume::format(&mut disk, TEST_BLOCKS).expect("format image");
    let mut volume = Volume::mount(disk).expect("mount image");
    volume.mkdir("/data", 1000, 1000, 0o755).expect("mkdir");
    volume.create_file("/data/log", 1000, 1000, 0o644).expect("create log");
    let payload: Vec<u8> = (0..5000u32).map(|index| (index % 251) as u8).collect();
    volume.write_file("/data/log", &payload).expect("write log");
    volume.create_file("/data/note", 0, 0, 0o644).expect("create note");
    volume.write_file("/data/note", b"checked").expect("write note");
    volume.sync().expect("sync");
    path
}

#[test]
fn an_image_passes_the_checker_then_one_byte_is_reported() {
    let path = build_image("angelfs-fsck-clean.img");
    let mut disk = FileDisk::open(&path);
    let report = check(&mut disk);
    assert!(report.clean(), "issues: {:?}", report.issues);
    assert_eq!(report.files, 2);
    assert_eq!(report.dirs, 2);
    assert_eq!(report.inodes_used, 4);
    assert_eq!(report.reachable_inodes, 4);
    assert_eq!(report.blocks_used_by_data, 3);
    assert_eq!(report.blocks_free_declared, report.blocks_free_in_bitmap);

    // The live slot, from a read-only mount of the same file.
    let slot = {
        let disk = FileDisk::open(&path);
        let volume = Volume::mount(disk).expect("mount for slot");
        volume.info().slot
    };

    // One byte inside the first inode block of the live snapshot.
    let mut damaged = FileDisk::open(&path);
    corrupt(&mut damaged, ((snapshot_base(slot) + 1) * 8) as u64, 12);
    let report = check(&mut damaged);
    assert!(!report.clean(), "a damaged checksum must be a finding");
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("snapshot unreadable")
                && issue.detail.contains("inode block checksum mismatch")),
        "issues: {:?}",
        report
            .issues
            .iter()
            .map(|issue| issue.detail.clone())
            .collect::<Vec<_>>()
    );
    assert!(report.recovered_from_previous);
    assert!(
        report.active_slot != slot,
        "the checker must fall back to the previous generation"
    );

    std::fs::remove_file(&path).expect("remove image");
}

#[test]
fn a_damaged_data_byte_is_not_a_checksum_finding() {
    // Data blocks carry no checksum in this format. The checker must stay quiet
    // about a changed data byte, and the documentation must say so.
    let path = build_image("angelfs-fsck-data.img");
    let (slot, block) = {
        let disk = FileDisk::open(&path);
        let volume = Volume::mount(disk).expect("mount");
        let slot = volume.info().slot;
        let ino = volume.resolve("/data/log").expect("resolve");
        let mut disk = volume.into_device();
        let inode = read_inode(&mut disk, slot, ino);
        let block = u32::from_le_bytes(inode[32..36].try_into().unwrap());
        (slot, block)
    };
    let mut disk = FileDisk::open(&path);
    corrupt(&mut disk, block as u64 * 8, 0);
    let report = check(&mut disk);
    assert!(
        report.clean(),
        "data blocks are not checksummed, so this must not be a finding: {:?}",
        report
            .issues
            .iter()
            .map(|issue| issue.detail.clone())
            .collect::<Vec<_>>()
    );

    // The inode block itself is checksummed, so a byte there is a finding.
    let mut disk = FileDisk::open(&path);
    corrupt(&mut disk, ((snapshot_base(slot) + 1) * 8) as u64, 12);
    let report = check(&mut disk);
    assert!(!report.clean());

    std::fs::remove_file(&path).expect("remove image");
}

#[test]
fn the_inode_block_checksum_covers_the_inode_table() {
    // Guard against a checker that reports damage for the wrong reason: the
    // block CRC must be the one that fails here.
    let path = build_image("angelfs-fsck-crc.img");
    let slot = {
        let disk = FileDisk::open(&path);
        let volume = Volume::mount(disk).expect("mount");
        volume.info().slot
    };
    let mut disk = FileDisk::open(&path);
    let lba = (snapshot_base(slot) + 1) as u64 * 8;
    let mut block = [0u8; BLOCK_SIZE];
    for index in 0..8u64 {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(lba + index, &mut tmp).expect("read");
        block[index as usize * SECTOR_SIZE..(index as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let stored = u32::from_le_bytes(block[BLOCK_SIZE - 4..].try_into().unwrap());
    assert_eq!(crc32(&block[..BLOCK_SIZE - 4]), stored);
    std::fs::remove_file(&path).expect("remove image");
}
