//! Size, block-map, compatibility and free-space tests for the version 2
//! AngelFS layout.

mod common;

use angelfs::ramdisk::RamDisk;
use angelfs::{
    snapshot_base, Volume, BLOCK_SIZE, DATA_FIRST_BLOCK, DIR_BLOCKS, DIR_ENTRIES, Error,
    INODE_COUNT, MAX_FILE_BLOCKS, MAX_FILE_BYTES, NONE, V1_MAX_FILE_BYTES, VERSION_1,
};
use common::{read_block_bytes, read_inode, FileDisk, TEST_BLOCKS};
use std::path::PathBuf;

fn disk_with_blocks(blocks: u32) -> RamDisk {
    let mut disk = RamDisk::new(blocks as u64 * 8);
    Volume::format(&mut disk, blocks).expect("format");
    disk
}

#[test]
fn block_map_uses_direct_and_indirect_entries() {
    let disk = disk_with_blocks(TEST_BLOCKS);
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    assert_eq!(initial_free, TEST_BLOCKS - DATA_FIRST_BLOCK);

    volume.create_file("/map", 0, 0, 0o644).expect("create");
    let ino = volume.stat("/map").unwrap().ino as usize;
    let blocks = 13usize;
    let mut payload = Vec::with_capacity(blocks * BLOCK_SIZE);
    for index in 0..blocks {
        payload.extend(std::iter::repeat((index + 1) as u8).take(BLOCK_SIZE));
    }
    volume.write_file("/map", &payload).expect("write 13 blocks");
    assert_eq!(volume.info().free_blocks, initial_free - blocks as u32 - 1);
    let slot = volume.info().slot;
    let device = volume.into_device();

    let mut device = device;
    let inode = read_inode(&mut device, slot, ino);
    let mut direct = [NONE; 8];
    for (index, pointer) in direct.iter_mut().enumerate() {
        *pointer = u32::from_le_bytes(inode[32 + index * 4..36 + index * 4].try_into().unwrap());
    }
    let indirect = u32::from_le_bytes(inode[96..100].try_into().unwrap());
    assert_ne!(indirect, NONE, "13 blocks need an indirect block");
    assert!((indirect as u32) >= DATA_FIRST_BLOCK);
    let mut seen = Vec::new();
    for (logical, pointer) in direct.iter().enumerate() {
        assert!(*pointer != NONE, "direct entry {} is empty", logical);
        assert!(*pointer >= DATA_FIRST_BLOCK);
        assert!(!seen.contains(pointer), "duplicate data block");
        seen.push(*pointer);
        let data = read_block_bytes(&mut device, *pointer);
        assert!(data.iter().all(|byte| *byte == (logical + 1) as u8));
    }
    assert!(!seen.contains(&indirect), "indirect block must be separate");
    let table = read_block_bytes(&mut device, indirect);
    for index in 0..5usize {
        let pointer =
            u32::from_le_bytes(table[index * 4..index * 4 + 4].try_into().unwrap());
        assert!(pointer >= DATA_FIRST_BLOCK);
        assert!(!seen.contains(&pointer));
        seen.push(pointer);
        let data = read_block_bytes(&mut device, pointer);
        assert!(data.iter().all(|byte| *byte == (index + 9) as u8));
    }

    let mut volume = Volume::mount(device).expect("remount");
    assert_eq!(volume.read_file("/map").unwrap(), payload);
    volume.unlink("/map").expect("unlink");
    assert_eq!(volume.info().free_blocks, initial_free);
    assert!(volume.check().clean());
}

#[test]
fn double_indirect_read_back_and_release() {
    let blocks = 1200;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/angelfs-double-indirect.img");
    let mut disk = FileDisk::create(&path, blocks as u64 * 8);
    Volume::format(&mut disk, blocks).expect("format sparse image");
    let mut volume = Volume::mount(disk).expect("mount");
    let free = volume.info().free_blocks;
    volume.create_file("/large", 0, 0, 0o644).expect("create");
    let count = angelfs::DIRECT_BLOCKS + angelfs::INDIRECT_POINTERS + 2;
    let payload: Vec<u8> = (0..count * BLOCK_SIZE).map(|i| (i % 251) as u8).collect();
    volume.write_file("/large", &payload).expect("write through double indirect");
    assert_eq!(volume.info().free_blocks, free - count as u32 - 3);
    assert!(volume.check().clean());
    let mut volume = Volume::mount(volume.into_device()).expect("remount");
    assert_eq!(volume.read_file("/large").unwrap(), payload);
    volume.unlink("/large").expect("unlink");
    assert_eq!(volume.info().free_blocks, free);
    assert!(volume.check().clean());
    std::fs::remove_file(path).expect("remove sparse image");
}

#[test]
fn full_disk_during_double_indirect_map_leaves_no_leak() {
    let count = angelfs::DIRECT_BLOCKS + angelfs::INDIRECT_POINTERS + 2;
    let disk = disk_with_blocks(DATA_FIRST_BLOCK + count as u32 + 2);
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/large", 0, 0, 0o644).expect("create");
    let free = volume.info().free_blocks;
    let payload = vec![0x53; count * BLOCK_SIZE];
    assert_eq!(volume.write_file("/large", &payload), Err(Error::NoSpace));
    assert_eq!(volume.info().free_blocks, free);
    assert_eq!(volume.stat("/large").unwrap().size, 0);
    assert!(volume.check().clean());
    let mut volume = Volume::mount(volume.into_device()).expect("remount");
    assert!(volume.read_file("/large").unwrap().is_empty());
    assert!(volume.check().clean());
}

#[test]
fn large_file_read_back_in_pieces() {
    let disk = disk_with_blocks(TEST_BLOCKS);
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/pieces", 0, 0, 0o644).expect("create");
    let payload: Vec<u8> = (0..64 * 1024).map(|index| (index % 251) as u8).collect();
    volume.write_file("/pieces", &payload).expect("write 64 KiB");
    assert_eq!(volume.stat("/pieces").unwrap().size as usize, 64 * 1024);
    assert_eq!(volume.info().free_blocks, TEST_BLOCKS - DATA_FIRST_BLOCK - 17);

    let sizes = [1usize, 7, 512, 1000, 4096, 777, 8192, 4095, 13, 16384];
    let mut offset = 0usize;
    let mut index = 0usize;
    while offset < payload.len() {
        let len = sizes[index % sizes.len()];
        let mut buffer = vec![0u8; len];
        let copied = if index % 2 == 0 {
            volume.read_at("/pieces", offset, &mut buffer).unwrap()
        } else {
            volume.read_range("/pieces", offset, &mut buffer).unwrap()
        };
        let expected = len.min(payload.len() - offset);
        assert_eq!(copied, expected, "read at offset {}", offset);
        assert_eq!(&buffer[..copied], &payload[offset..offset + copied]);
        offset += copied;
        index += 1;
    }
    let mut eof = [0u8; 16];
    assert_eq!(volume.read_at("/pieces", payload.len(), &mut eof).unwrap(), 0);
    assert_eq!(
        volume.read_at("/pieces", payload.len() + 100, &mut eof).unwrap(),
        0
    );
    assert!(volume.check().clean());
}

#[test]
fn format_limit_and_available_space() {
    let disk = disk_with_blocks(TEST_BLOCKS);
    let mut volume = Volume::mount(disk).expect("mount");
    assert_eq!(volume.max_file_bytes(), MAX_FILE_BYTES);
    assert_eq!(MAX_FILE_BYTES, MAX_FILE_BLOCKS * BLOCK_SIZE);
    volume.create_file("/limit", 0, 0, 0o644).expect("create");

    let exact: Vec<u8> = (0..64 * BLOCK_SIZE).map(|index| (index % 239) as u8).collect();
    volume.write_file("/limit", &exact).expect("file fits");
    assert_eq!(
        volume.stat("/limit").unwrap().size as usize,
        exact.len()
    );
    assert_eq!(volume.read_file("/limit").unwrap(), exact);
    assert!(volume.check().clean());

    assert_eq!(volume.write_at("/limit", MAX_FILE_BYTES, b"x"), Err(Error::TooLarge));
    assert_eq!(volume.read_file("/limit").unwrap(), exact);
    assert_eq!(volume.write_at("/limit", (TEST_BLOCKS as usize) * BLOCK_SIZE, b"x"), Err(Error::NoSpace));
    assert_eq!(volume.read_file("/limit").unwrap(), exact);
    assert!(volume.check().clean());
}

#[test]
fn five_hundred_twelve_files_created_and_removed() {
    assert!(INODE_COUNT >= 512);
    assert!(DIR_BLOCKS >= (512 + DIR_ENTRIES - 1) / DIR_ENTRIES);
    let disk = disk_with_blocks(1024);
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    volume.mkdir("/many", 0, 0, 0o755).expect("mkdir");
    for index in 0..512usize {
        let path = format!("/many/file-{}", index);
        volume.create_file(&path, 0, 0, 0o644).expect("create file");
        volume
            .write_file(&path, format!("content {}", index).as_bytes())
            .expect("write file");
    }
    let entries = volume.list("/many").expect("list");
    assert_eq!(entries.len(), 512);
    let info = volume.info();
    assert_eq!(info.files, 512);
    assert_eq!(info.free_blocks, initial_free - 512);
    assert!(volume.check().clean());

    for index in 0..512usize {
        volume
            .unlink(&format!("/many/file-{}", index))
            .expect("unlink file");
    }
    assert_eq!(volume.list("/many").unwrap().len(), 0);
    assert_eq!(volume.info().free_blocks, initial_free);
    volume.rmdir("/many").expect("rmdir");
    let info = volume.info();
    assert_eq!(info.files, 0);
    assert_eq!(info.used_inodes, 1);
    assert_eq!(info.free_blocks, initial_free);
    assert!(volume.check().clean());
}

#[test]
fn old_version_1_image_mounts_and_reads() {
    let mut disk = common::fresh_ram_disk_v1();
    let mut volume = Volume::mount(disk).expect("mount v1");
    assert_eq!(volume.info().version, VERSION_1);
    assert_eq!(volume.max_file_bytes(), V1_MAX_FILE_BYTES);
    volume.mkdir("/old", 0, 0, 0o755).expect("mkdir");
    volume.create_file("/old/data", 0, 0, 0o644).expect("create");
    let payload: Vec<u8> = (0..V1_MAX_FILE_BYTES)
        .map(|index| (index % 197) as u8)
        .collect();
    volume.write_file("/old/data", &payload).expect("write 64 KiB v1");
    assert_eq!(volume.read_file("/old/data").unwrap(), payload);
    assert_eq!(
        volume.write_file("/old/data", &vec![0u8; V1_MAX_FILE_BYTES + 1]),
        Err(Error::TooLarge)
    );
    assert_eq!(volume.read_file("/old/data").unwrap(), payload);
    assert!(volume.check().clean());
    volume.sync().expect("sync");
    let disk = volume.into_device();

    let mut reopened = Volume::mount(disk).expect("remount v1");
    assert_eq!(reopened.info().version, VERSION_1);
    assert_eq!(reopened.read_file("/old/data").unwrap(), payload);
    reopened.unlink("/old/data").expect("unlink");
    reopened.rmdir("/old").expect("rmdir");
    assert!(reopened.check().clean());
    let mut device = reopened.into_device();
    let report = angelfs::check(&mut device);
    assert!(report.clean());
    let _ = disk;
}

#[test]
fn out_of_space_is_reported_and_leaves_the_old_file() {
    let blocks = DATA_FIRST_BLOCK + 20;
    let disk = disk_with_blocks(blocks);
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    assert_eq!(initial_free, 20);
    volume.create_file("/fill", 0, 0, 0o644).expect("create");
    let seed = vec![0x11u8; BLOCK_SIZE];
    volume.write_file("/fill", &seed).expect("seed file");
    assert_eq!(volume.info().free_blocks, 19);

    let too_much = vec![0x22u8; 20 * BLOCK_SIZE];
    assert_eq!(volume.write_file("/fill", &too_much), Err(Error::NoSpace));
    assert_eq!(volume.read_file("/fill").unwrap(), seed);
    assert_eq!(volume.info().free_blocks, 19);
    assert!(volume.check().clean());

    let tail = vec![0x33u8; 18 * BLOCK_SIZE];
    volume.append_file("/fill", &tail).expect("append fills volume");
    assert_eq!(volume.info().free_blocks, 0);
    let full: Vec<u8> = seed.iter().chain(tail.iter()).copied().collect();
    assert_eq!(volume.read_file("/fill").unwrap(), full);

    assert_eq!(volume.append_file("/fill", b"x"), Err(Error::NoSpace));
    assert_eq!(volume.read_file("/fill").unwrap(), full);
    assert_eq!(
        volume.write_at("/fill", 0, b"z"),
        Err(Error::NoSpace)
    );
    assert_eq!(volume.read_file("/fill").unwrap(), full);
    assert!(volume.check().clean());

    volume.unlink("/fill").expect("unlink");
    assert_eq!(volume.info().free_blocks, initial_free);
    assert!(volume.check().clean());

    volume.create_file("/small", 0, 0, 0o644).expect("create again");
    volume.write_file("/small", b"ok after free").expect("write again");
    assert_eq!(volume.read_file("/small").unwrap(), b"ok after free");
    assert!(volume.check().clean());
}

#[test]
fn snapshot_base_matches_the_version_1_layout() {
    assert_eq!(snapshot_base(0), angelfs::snapshot_base_for(2, 0));
    assert_eq!(snapshot_base(1), angelfs::snapshot_base_for(2, 1));
    assert_eq!(angelfs::snapshot_base_for(1, 0), 2);
    assert_eq!(angelfs::snapshot_base_for(1, 1), 24);
    assert_eq!(common::fresh_ram_disk_v1().raw().len() as u64, TEST_BLOCKS as u64 * 4096);
}
