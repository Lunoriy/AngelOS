//! Malformed-input tests.
//!
//! Each test damages one structure on purpose, on its own freshly created
//! image. The mount path and the offline checker must reject the damage with a
//! reason and must not panic.

mod common;

use angelfs::{check, BlockDevice, Volume, DATA_FIRST_BLOCK, DIR_ENTRIES, INODE_COUNT, SECTOR_SIZE};
use common::{fresh_ram_disk_v1, patch_block, patch_dir_entry, patch_inode, populated_ram_disk, TEST_BLOCKS};

/// Mount a populated image, note the live superblock slot, and return the
/// media so a test can damage the live generation.
fn live_image() -> (angelfs::ramdisk::RamDisk, u8) {
    let disk = populated_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount populated image");
    let slot = volume.info().slot;
    volume.sync().expect("sync");
    (volume.into_device(), slot)
}

fn issue_kinds(report: &angelfs::CheckReport) -> Vec<&'static str> {
    report.issues.iter().map(|issue| issue.kind).collect()
}

#[test]
fn a_junk_image_is_not_an_angel_volume() {
    let mut disk = angelfs::ramdisk::RamDisk::new(1024);
    for lba in 0..8u64 {
        for offset in 0..SECTOR_SIZE {
            disk.poke(lba, offset, 0xA5);
        }
    }
    match Volume::mount(disk.snapshot()) {
        Err(error) => assert_eq!(error, angelfs::Error::NotAngelFs),
        Ok(_) => panic!("junk must not mount"),
    }
    let report = check(&mut disk);
    assert!(!report.clean());
    assert!(report.slot_a.is_none() && report.slot_b.is_none());
    // Without the magic the slots were never written; that is reported as
    // "no volume", not as a damaged slot.
    assert!(issue_kinds(&report).contains(&"volume has no valid superblock"));
}

#[test]
fn a_device_smaller_than_the_superblock_claim_is_refused() {
    let disk = populated_ram_disk();
    let mut short = angelfs::ramdisk::RamDisk::new(64);
    let bytes = disk.raw();
    // Copy only the first 64 sectors of a valid volume onto the small device.
    for lba in 0..64u64 {
        let mut sector = [0u8; SECTOR_SIZE];
        sector.copy_from_slice(&bytes[lba as usize * SECTOR_SIZE..(lba as usize + 1) * SECTOR_SIZE]);
        short.write_sector(lba, &sector).expect("copy sector");
    }
    match Volume::mount(short) {
        Err(error) => assert_eq!(error, angelfs::Error::DeviceTooSmall),
        Ok(_) => panic!("truncated device must not mount"),
    }
}

#[test]
fn one_damaged_superblock_slot_falls_back_to_the_other() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    damaged.corrupt(slot as u64 * 8, 40);
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(
        report.issues.iter().any(|issue| issue.kind.contains("superblock")),
        "checker must name the damaged slot: {:?}",
        issue_kinds(&report)
    );
    let mut volume = Volume::mount(damaged).expect("other slot must still mount");
    assert!(volume.info().recovered_from_previous);
    assert!(volume.read_file("/etc/hostname").unwrap() == b"angel");
}

#[test]
fn both_damaged_superblocks_are_refused_with_a_reason() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    damaged.corrupt(slot as u64 * 8, 40);
    damaged.corrupt((1 - slot) as u64 * 8, 40);
    let before = damaged.raw().to_vec();
    let error = match Volume::mount(damaged.snapshot()) {
        Err(error) => error,
        Ok(_) => panic!("a volume without a superblock must not mount"),
    };
    assert!(
        matches!(error, angelfs::Error::NotAngelFs | angelfs::Error::Damaged(_)),
        "unexpected error: {:?}",
        error
    );
    assert_eq!(before, damaged.raw(), "mount must not write to the media");
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(report.issues.iter().any(|issue| issue.kind.contains("no valid superblock")));
}

#[test]
fn a_torn_superblock_write_keeps_the_previous_generation() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    // A torn write: the generation field reached the media, the checksum did
    // not. The slot must be rejected and the other slot must carry the old state.
    damaged.poke(slot as u64 * 8, 28, 0xEE);
    let mut volume = Volume::mount(damaged).expect("previous superblock must mount");
    assert!(volume.info().recovered_from_previous);
    assert_eq!(volume.read_file("/etc/hostname").unwrap(), b"angel");
}

#[test]
fn a_damaged_inode_block_is_rejected_then_recovered_from_the_previous_snapshot() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    damaged.corrupt((angelfs::snapshot_base(slot) + 1) as u64 * 8, 12);
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("snapshot unreadable")),
        "checker must reject the damaged snapshot: {:?}",
        issue_kinds(&report)
    );
    let volume = Volume::mount(damaged).expect("previous snapshot must mount");
    assert!(volume.info().recovered_from_previous);
}

#[test]
fn a_damaged_directory_block_is_rejected() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    let dir_block = angelfs::snapshot_base(slot) + 1 + angelfs::INODE_BLOCKS;
    damaged.corrupt(dir_block as u64 * 8, 200);
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(issue_kinds(&report).iter().any(|kind| kind.contains("snapshot unreadable")));
    match Volume::mount(damaged) {
        Ok(volume) => assert!(volume.info().recovered_from_previous),
        Err(_) => panic!("the previous snapshot is complete and must mount"),
    }
}

#[test]
fn a_damaged_bitmap_fails_the_free_space_check() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    // Flip one bit and repair the block checksum, so only the accounting is
    // wrong. The previous snapshot is then destroyed, leaving no fallback.
    let bitmap = angelfs::snapshot_base(slot) + angelfs::META_BLOCKS - 1;
    patch_block(&mut damaged, bitmap, &|block| {
        block[6] ^= 0x01;
    });
    let other_bitmap = angelfs::snapshot_base(1 - slot) + angelfs::META_BLOCKS - 1;
    damaged.corrupt(other_bitmap as u64 * 8, 6);
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("free-space accounting")),
        "checker must report an accounting problem: {:?}",
        issue_kinds(&report)
    );
    assert!(Volume::mount(damaged).is_err());
}

#[test]
fn a_block_pointer_into_the_metadata_area_is_rejected() {
    let (mut disk, slot) = live_image();
    let ino = {
        let volume = Volume::mount(disk.snapshot()).expect("mount");
        volume.resolve("/home/readme").expect("resolve")
    };
    patch_inode(&mut disk, slot, ino as usize, &|inode| {
        inode[32..36].copy_from_slice(&0u32.to_le_bytes());
    });
    // Damage the previous snapshot too, so no complete generation is left.
    disk.corrupt((angelfs::snapshot_base(1 - slot) + 1) as u64 * 8, 12);
    let report = check(&mut disk);
    assert!(!report.clean());
    assert!(
        issue_kinds(&report).contains(&"block pointer out of range"),
        "issues: {:?}",
        issue_kinds(&report)
    );
    assert!(Volume::mount(disk.snapshot()).is_err());
}

#[test]
fn a_block_claimed_twice_is_rejected() {
    let (mut disk, slot) = live_image();
    let inodes = {
        let volume = Volume::mount(disk.snapshot()).expect("mount");
        (
            volume.resolve("/etc/hostname").expect("resolve a"),
            volume.resolve("/home/readme").expect("resolve b"),
        )
    };
    patch_inode(&mut disk, slot, inodes.0 as usize, &|inode| {
        inode[32..36].copy_from_slice(&DATA_FIRST_BLOCK.to_le_bytes());
    });
    patch_inode(&mut disk, slot, inodes.1 as usize, &|inode| {
        inode[32..36].copy_from_slice(&DATA_FIRST_BLOCK.to_le_bytes());
    });
    disk.corrupt((angelfs::snapshot_base(1 - slot) + 1) as u64 * 8, 12);
    let report = check(&mut disk);
    assert!(!report.clean());
    assert!(
        issue_kinds(&report).contains(&"block claimed twice"),
        "issues: {:?}",
        issue_kinds(&report)
    );
    assert!(Volume::mount(disk.snapshot()).is_err());
}

#[test]
fn a_directory_entry_naming_a_free_inode_is_rejected() {
    let (mut disk, slot) = live_image();
    // Entry 0 of the root directory names "/etc".
    patch_dir_entry(&mut disk, slot, 0, 0, &|entry| {
        entry[0..4].copy_from_slice(&(INODE_COUNT as u32 - 1).to_le_bytes());
    });
    let report = check(&mut disk);
    assert!(!report.clean());
    assert!(
        issue_kinds(&report).contains(&"directory entry names a free inode"),
        "issues: {:?}",
        issue_kinds(&report)
    );
}

#[test]
fn a_wrong_parent_pointer_is_rejected() {
    let (mut disk, slot) = live_image();
    let ino = {
        let volume = Volume::mount(disk.snapshot()).expect("mount");
        volume.resolve("/etc").expect("resolve")
    };
    patch_inode(&mut disk, slot, ino as usize, &|inode| {
        inode[24..28].copy_from_slice(&77u32.to_le_bytes());
    });
    let report = check(&mut disk);
    assert!(!report.clean());
    assert!(
        issue_kinds(&report).contains(&"parent pointer mismatch"),
        "issues: {:?}",
        issue_kinds(&report)
    );
}

#[test]
fn a_free_space_leak_is_reported() {
    let (disk, slot) = live_image();
    let mut damaged = disk.snapshot();
    // Mark the last data block of the volume used although nothing points at it.
    let block = TEST_BLOCKS - 2;
    let byte = (block / 8) as usize;
    let mask = 1u8 << (block % 8);
    let bitmap = angelfs::snapshot_base(slot) + angelfs::META_BLOCKS - 1;
    patch_block(&mut damaged, bitmap, &|block| {
        block[byte] |= mask;
    });
    let other_bitmap = angelfs::snapshot_base(1 - slot) + angelfs::META_BLOCKS - 1;
    damaged.corrupt(other_bitmap as u64 * 8, 6);
    let report = check(&mut damaged);
    assert!(!report.clean());
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("marked used but unreferenced")),
        "issues: {:?}",
        issue_kinds(&report)
    );
    assert!(Volume::mount(damaged).is_err());
}

#[test]
fn a_full_directory_block_is_a_normal_error_not_damage() {
    // Version 1 keeps one directory block per directory, so the 64th entry is
    // a normal DirectoryFull error and the volume stays clean.
    let disk = fresh_ram_disk_v1();
    let mut volume = Volume::mount(disk).expect("mount");
    assert_eq!(volume.version(), angelfs::VERSION_1);
    volume.mkdir("/d", 0, 0, 0o755).expect("mkdir");
    for index in 0..DIR_ENTRIES {
        volume
            .create_file(&format!("/d/f{}", index), 0, 0, 0o644)
            .expect("create");
    }
    assert_eq!(
        volume.create_file("/d/overflow", 0, 0, 0o644),
        Err(angelfs::Error::DirectoryFull)
    );
    assert!(volume.check().clean());
}

#[test]
fn a_corrupted_name_table_still_mounts_or_fails_without_panicking() {
    // Fuzz the live metadata with single-byte changes. Every outcome must be
    // either a clean mount or a clear error; nothing may panic.
    let (disk, slot) = live_image();
    let base = angelfs::snapshot_base(slot) as u64 * 8;
    for offset in 0..40u64 {
        let mut damaged = disk.snapshot();
        damaged.corrupt(base + (offset % 176), (offset * 7) as usize % SECTOR_SIZE);
        let _ = check(&mut damaged);
        let _ = Volume::mount(damaged.snapshot());
    }
}
