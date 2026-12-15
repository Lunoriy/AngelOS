//! Host tests for AngelFS and VFS inode timestamps.
//!
//! The library is `no_std`, so this test compiles the same sources into a host
//! binary and drives them with a fake clock:
//!
//!   rustc --edition 2021 --test tests/fs_times.rs -o build/fs_times-test
//!   ./build/fs_times-test

#![allow(dead_code)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

include!("../libs/angelfs/src/body_a.rs");
include!("../libs/angelfs/src/body_b.rs");

use ramdisk::RamDisk;

#[path = "../kernel/src/rtc.rs"]
mod rtc;

const TEST_BLOCKS: u32 = 256;

fn fresh_disk() -> RamDisk {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format(&mut disk, TEST_BLOCKS).expect("format fresh image");
    disk
}

fn mount_with_clock(disk: RamDisk, clock: Arc<AtomicU64>) -> Volume<RamDisk> {
    Volume::mount_with_clock(disk, move || clock.load(Ordering::Relaxed)).expect("mount with clock")
}

fn set_time(clock: &AtomicU64, seconds: u64) {
    clock.store(seconds, Ordering::Relaxed);
}

fn times(info: &EntryInfo) -> (u64, u64, u64) {
    (info.created, info.modified, info.accessed)
}

#[test]
fn create_write_read_append_truncate_rename_times() {
    let t0 = 1_700_000_000u64;
    let now = Arc::new(AtomicU64::new(t0));
    let mut volume = mount_with_clock(fresh_disk(), Arc::clone(&now));
    assert_eq!(volume.version(), VERSION);

    volume.create_file("/note", 0, 0, 0o644).expect("create");
    let info = volume.stat("/note").expect("stat created");
    assert_eq!(times(&info), (t0, t0, t0));

    set_time(&now, t0 + 10);
    volume.write_file("/note", b"hello").expect("write");
    let info = volume.stat("/note").expect("stat written");
    assert_eq!(times(&info), (t0, t0 + 10, t0));

    set_time(&now, t0 + 20);
    assert_eq!(volume.read_file("/note").expect("read"), b"hello");
    let info = volume.stat("/note").expect("stat read");
    assert_eq!(times(&info), (t0, t0 + 10, t0 + 20));

    set_time(&now, t0 + 30);
    volume.append_file("/note", b" world").expect("append");
    let info = volume.stat("/note").expect("stat appended");
    assert_eq!(times(&info), (t0, t0 + 30, t0 + 20));
    assert_eq!(info.size, 11);

    set_time(&now, t0 + 40);
    volume.write_file("/note", b"").expect("truncate");
    let info = volume.stat("/note").expect("stat truncated");
    assert_eq!(times(&info), (t0, t0 + 40, t0 + 20));
    assert_eq!(info.size, 0);

    set_time(&now, t0 + 50);
    volume.rename("/note", "/renamed").expect("rename");
    assert!(volume.stat("/note").is_err());
    let info = volume.stat("/renamed").expect("stat renamed");
    assert_eq!(times(&info), (t0, t0 + 40, t0 + 20));

    set_time(&now, t0 + 60);
    let mut empty = [0u8; 4];
    assert_eq!(volume.read_at("/renamed", 0, &mut empty).expect("read at"), 0);
    let info = volume.stat("/renamed").expect("stat read at");
    assert_eq!(times(&info), (t0, t0 + 40, t0 + 60));

    // The three values must survive a remount through the on-disk inode.
    volume.sync().expect("sync");
    let disk = volume.into_device();
    let reopened = mount_with_clock(disk, Arc::clone(&now));
    let info = reopened.stat("/renamed").expect("stat reopened");
    assert_eq!(times(&info), (t0, t0 + 40, t0 + 60));
}

#[test]
fn directory_create_sets_all_three_times() {
    let t0 = 1_710_000_000u64;
    let now = Arc::new(AtomicU64::new(t0));
    let mut volume = mount_with_clock(fresh_disk(), Arc::clone(&now));
    volume.mkdir("/dir", 0, 0, 0o755).expect("mkdir");
    let info = volume.stat("/dir").expect("stat dir");
    assert!(info.is_dir);
    assert_eq!(times(&info), (t0, t0, t0));
    set_time(&now, t0 + 5);
    volume.create_file("/dir/file", 0, 0, 0o644).expect("create");
    assert_eq!(times(&volume.stat("/dir/file").unwrap()), (t0 + 5, t0 + 5, t0 + 5));
    volume.rename("/dir", "/moved").expect("rename dir");
    assert_eq!(times(&volume.stat("/moved").unwrap()), (t0, t0, t0));
    volume.unlink("/moved/file").expect("unlink");
    volume.rmdir("/moved").expect("rmdir");
    assert!(volume.stat("/moved").is_err());
}

#[test]
fn version_2_layout_loads_and_migrates_on_next_write() {
    let t = 1_750_000_000u64;
    let now = Arc::new(AtomicU64::new(t));
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format_at_version(&mut disk, TEST_BLOCKS, VERSION_2).expect("format v2");
    let mut volume = mount_with_clock(disk, Arc::clone(&now));
    assert_eq!(volume.version(), VERSION_2);
    let root = volume.stat("/").expect("stat root");
    assert_eq!(times(&root), (0, 0, 0));

    volume.create_file("/old", 0, 0, 0o644).expect("create");
    assert_eq!(volume.version(), VERSION);
    let root = volume.stat("/").expect("stat root after migration");
    assert_eq!(times(&root), (0, 0, 0));
    let created = volume.stat("/old").expect("stat new file");
    assert_eq!(times(&created), (t, t, t));

    volume.sync().expect("sync");
    let reopened = mount_with_clock(volume.into_device(), Arc::clone(&now));
    assert_eq!(reopened.version(), VERSION);
    assert_eq!(reopened.stat("/old").unwrap().created, t);
    let mut device = reopened.into_device();
    assert!(check(&mut device).clean());
}

#[test]
fn serialisation_round_trips_three_distinct_times() {
    let now = Arc::new(AtomicU64::new(1_000_000_000u64));
    let mut volume = mount_with_clock(fresh_disk(), Arc::clone(&now));
    volume.create_file("/f", 0, 0, 0o644).expect("create");
    set_time(&now, 1_000_000_111);
    volume.write_file("/f", b"x").expect("write");
    set_time(&now, 1_000_000_222);
    volume.read_file("/f").expect("read");
    let info = volume.stat("/f").expect("stat");
    assert_eq!(times(&info), (1_000_000_000, 1_000_000_111, 1_000_000_222));
    let disk = volume.into_device();
    let reopened = mount_with_clock(disk, Arc::clone(&now));
    let info = reopened.stat("/f").expect("stat reopened");
    assert_eq!(times(&info), (1_000_000_000, 1_000_000_111, 1_000_000_222));
}

fn active_slot(disk: &mut RamDisk) -> u8 {
    let mut best_slot = 0u8;
    let mut best_generation = 0u32;
    for slot in 0..2u8 {
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sector(slot as u64 * SECTORS_PER_BLOCK, &mut sector)
            .expect("read superblock");
        if sector[0..8] != MAGIC {
            continue;
        }
        let generation = u32::from_le_bytes([sector[28], sector[29], sector[30], sector[31]]);
        if generation >= best_generation {
            best_generation = generation;
            best_slot = slot;
        }
    }
    best_slot
}

fn patch_inode_times(
    disk: &mut RamDisk,
    ino: usize,
    created: u64,
    modified: u64,
    accessed: u64,
) {
    let slot = active_slot(disk);
    let base = snapshot_base_for(VERSION, slot);
    let block_number = base + 1 + (ino / INODES_PER_BLOCK) as u32;
    let offset = (ino % INODES_PER_BLOCK) * INODE_SIZE;
    let mut block = [0u8; BLOCK_SIZE];
    for sector in 0..SECTORS_PER_BLOCK {
        let mut tmp = [0u8; SECTOR_SIZE];
        disk.read_sector(block_number as u64 * SECTORS_PER_BLOCK + sector, &mut tmp)
            .expect("read inode block");
        block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE]
            .copy_from_slice(&tmp);
    }
    let bytes = &mut block[offset..offset + INODE_SIZE];
    bytes[64..72].copy_from_slice(&created.to_le_bytes());
    bytes[72..80].copy_from_slice(&modified.to_le_bytes());
    bytes[80..88].copy_from_slice(&accessed.to_le_bytes());
    let inode_crc = crc32(&bytes[..INODE_SIZE - 4]);
    bytes[INODE_SIZE - 4..].copy_from_slice(&inode_crc.to_le_bytes());
    let block_crc = crc32(&block[..BLOCK_SIZE - 4]);
    block[BLOCK_SIZE - 4..].copy_from_slice(&block_crc.to_le_bytes());
    for sector in 0..SECTORS_PER_BLOCK {
        disk.write_sector(
            block_number as u64 * SECTORS_PER_BLOCK + sector,
            &block[sector as usize * SECTOR_SIZE..(sector as usize + 1) * SECTOR_SIZE],
        )
        .expect("write inode block");
    }
}

#[test]
fn bad_or_zero_times_do_not_panic() {
    let now = Arc::new(AtomicU64::new(1_760_000_000u64));
    let mut volume = mount_with_clock(fresh_disk(), Arc::clone(&now));
    volume.create_file("/bad", 0, 0, 0o644).expect("create");
    let ino = volume.stat("/bad").expect("stat").ino as usize;
    let mut disk = volume.into_device();
    patch_inode_times(&mut disk, ino, u64::MAX, 0, 0xDEAD_BEEF_CAFE_F00D);
    let mut reopened = mount_with_clock(disk, Arc::clone(&now));
    let info = reopened.stat("/bad").expect("stat bad times");
    assert_eq!(times(&info), (u64::MAX, 0, 0xDEAD_BEEF_CAFE_F00D));
    assert!(reopened.check().clean());

    // The default mount clock is zero; every timestamp is zero and reads,
    // writes and renames still work.
    let zero_disk = fresh_disk();
    let mut zero = Volume::mount(zero_disk).expect("mount zero clock");
    zero.create_file("/z", 0, 0, 0o644).expect("create zero");
    assert_eq!(times(&zero.stat("/z").unwrap()), (0, 0, 0));
    zero.write_file("/z", b"zero").expect("write zero");
    assert_eq!(zero.read_file("/z").expect("read zero"), b"zero");
    zero.rename("/z", "/z2").expect("rename zero");
    let info = zero.stat("/z2").expect("stat zero");
    assert_eq!(times(&info), (0, 0, 0));

    // The clock formatter handles the epoch and very large values without a
    // panic and always produces a 19-byte calendar line.
    let epoch = rtc::format_with_offset(rtc::Timestamp::from_unix(0), 0);
    assert_eq!(core::str::from_utf8(&epoch).unwrap(), "1970-01-01 00:00:00");
    let huge = rtc::format_with_offset(rtc::Timestamp::from_unix(i64::MAX), 0);
    assert_eq!(huge.len(), 19);
}

#[test]
fn rename_rejects_moving_a_directory_into_itself() {
    let now = Arc::new(AtomicU64::new(1_770_000_000u64));
    let mut volume = mount_with_clock(fresh_disk(), Arc::clone(&now));
    volume.mkdir("/a", 0, 0, 0o755).expect("mkdir a");
    volume.mkdir("/a/b", 0, 0, 0o755).expect("mkdir b");
    volume.create_file("/a/file", 0, 0, 0o644).expect("create");
    assert_eq!(volume.rename("/a", "/a/b/a"), Err(Error::InvalidName));
    assert!(volume.stat("/a/file").is_ok());
    volume.rename("/a/file", "/a/file2").expect("rename file");
    assert!(volume.stat("/a/file2").is_ok());
}
