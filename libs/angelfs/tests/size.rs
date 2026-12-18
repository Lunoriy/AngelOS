//! Size, block-map, compatibility and free-space tests for the version 2
//! AngelFS layout.

mod common;

use angelfs::ramdisk::RamDisk;
use angelfs::{
    snapshot_base, Volume, BLOCK_SIZE, DATA_FIRST_BLOCK, DIR_BLOCKS, DIR_ENTRIES, Error,
    INODE_COUNT, MAX_FILE_BLOCKS, MAX_FILE_BYTES, NONE, V1_MAX_FILE_BYTES, VERSION_1,
    VERSION_3, V3_MAX_FILE_BYTES,
};
use common::{read_block_bytes, read_inode, TEST_BLOCKS};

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
fn format_limit_is_large_and_oversize_requests_are_rejected() {
    let disk = disk_with_blocks(TEST_BLOCKS);
    let mut volume = Volume::mount(disk).expect("mount");
    assert_eq!(volume.max_file_bytes(), MAX_FILE_BYTES);
    assert_eq!(MAX_FILE_BYTES, MAX_FILE_BLOCKS * BLOCK_SIZE);
    assert!(MAX_FILE_BYTES >= 128 * 1024 * 1024);
    volume.create_file("/limit", 0, 0, 0o644).expect("create");

    // A file past the old 256 KiB limit (65 blocks + 7 bytes) fits on the
    // 1 MiB test volume.
    let over_old: Vec<u8> = (0..65 * BLOCK_SIZE + 7)
        .map(|index| (index % 239) as u8)
        .collect();
    volume.write_file("/limit", &over_old).expect("large file fits");
    assert_eq!(
        volume.stat("/limit").unwrap().size as usize,
        over_old.len()
    );
    assert_eq!(volume.read_file("/limit").unwrap(), over_old);
    assert!(volume.check().clean());

    // The format limit is enforced without allocating a four-gigabyte buffer.
    assert_eq!(
        volume.write_at("/limit", MAX_FILE_BYTES, b"x"),
        Err(Error::TooLarge)
    );
    assert_eq!(
        volume.write_at("/limit", MAX_FILE_BYTES - 1, b"xy"),
        Err(Error::TooLarge)
    );
    assert_eq!(
        volume.truncate("/limit", MAX_FILE_BYTES + 1),
        Err(Error::TooLarge)
    );
    assert_eq!(volume.read_file("/limit").unwrap(), over_old);
    assert!(volume.check().clean());
}

#[test]
fn one_mebibyte_and_eight_mebibyte_files_write_read_grow_truncate() {
    let blocks = 4096u32;
    let disk = disk_with_blocks(blocks);
    let mut volume = Volume::mount(disk).expect("mount");
    let initial_free = volume.info().free_blocks;
    let one_mib: Vec<u8> = (0..1024 * 1024)
        .map(|index| ((index / BLOCK_SIZE + index % 251) % 256) as u8)
        .collect();
    volume.create_file("/one", 0, 0, 0o644).expect("create 1 MiB file");
    volume.write_file("/one", &one_mib).expect("write 1 MiB");
    assert_eq!(volume.read_file("/one").unwrap(), one_mib);
    assert_eq!(volume.stat("/one").unwrap().size as usize, 1024 * 1024);
    // 256 data blocks plus one single-indirect block.
    assert_eq!(volume.info().free_blocks, initial_free - 257);
    assert!(volume.check().clean());

    let eight_mib: Vec<u8> = (0..8 * 1024 * 1024)
        .map(|index| ((index / BLOCK_SIZE * 7 + index % 241) % 256) as u8)
        .collect();
    volume.create_file("/eight", 0, 0, 0o644).expect("create 8 MiB file");
    volume.write_file("/eight", &eight_mib).expect("write 8 MiB");
    assert_eq!(volume.read_file("/eight").unwrap(), eight_mib);
    assert_eq!(volume.stat("/eight").unwrap().size as usize, 8 * 1024 * 1024);
    // 2048 data blocks, one single-indirect, one double-indirect root and one
    // second-level block.
    assert_eq!(volume.info().free_blocks, initial_free - 257 - 2051);
    assert!(volume.check().clean());

    // Overwrite inside the double-indirect range and verify only that range.
    let patch_offset = 4 * 1024 * 1024 + 123;
    let patch: Vec<u8> = (0..500u32).map(|index| (index % 199) as u8).collect();
    volume
        .write_at("/eight", patch_offset, &patch)
        .expect("write_at in double-indirect range");
    assert_eq!(
        &volume.read_file("/eight").unwrap()[patch_offset..patch_offset + patch.len()],
        &patch[..]
    );
    let mut check_patch = vec![0u8; patch.len()];
    assert_eq!(
        volume
            .read_at("/eight", patch_offset, &mut check_patch)
            .expect("read_at"),
        patch.len()
    );
    assert_eq!(check_patch, patch);
    assert!(volume.check().clean());

    // Append one byte past the 8 MiB mark (new data block + indirect blocks).
    volume.append_file("/eight", b"Z").expect("append 1 byte");
    assert_eq!(
        volume.stat("/eight").unwrap().size as usize,
        8 * 1024 * 1024 + 1
    );
    let mut tail = [0u8; 1];
    assert_eq!(
        volume
            .read_at("/eight", 8 * 1024 * 1024, &mut tail)
            .expect("read appended byte"),
        1
    );
    assert_eq!(&tail, b"Z");
    assert!(volume.check().clean());

    // Shrink into the single-indirect range and grow again with zero fill.
    let shrunk = 1024 * 1024 + 123;
    volume.truncate("/eight", shrunk).expect("shrink 8 MiB file");
    let data = volume.read_file("/eight").expect("read shrunk");
    assert_eq!(data.len(), shrunk);
    // The first 1 MiB of /eight matches its original pattern.
    assert_eq!(&data[..1024 * 1024], &eight_mib[..1024 * 1024]);
    assert!(volume.check().clean());

    let grown = 2 * 1024 * 1024;
    volume.truncate("/eight", grown).expect("grow again");
    let data = volume.read_file("/eight").expect("read grown");
    assert_eq!(data.len(), grown);
    assert_eq!(&data[..shrunk], &eight_mib[..shrunk]);
    assert!(data[shrunk..].iter().all(|byte| *byte == 0));
    assert!(volume.check().clean());

    volume.sync().expect("sync");
    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount large files");
    assert_eq!(reopened.read_file("/one").unwrap(), one_mib);
    let data = reopened.read_file("/eight").expect("read after remount");
    assert_eq!(data.len(), grown);
    assert_eq!(&data[..shrunk], &eight_mib[..shrunk]);
    reopened.unlink("/one").expect("unlink 1 MiB");
    reopened.unlink("/eight").expect("unlink 8 MiB");
    assert_eq!(reopened.info().free_blocks, initial_free);
    assert!(reopened.check().clean());
}

#[test]
fn version_3_image_mounts_and_upgrades_for_large_files() {
    let mut disk = RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format_at_version(&mut disk, TEST_BLOCKS, VERSION_3).expect("format v3");
    let mut volume = Volume::mount(disk).expect("mount v3");
    assert_eq!(volume.info().version, VERSION_3);
    assert_eq!(volume.max_file_bytes(), V3_MAX_FILE_BYTES);
    volume.mkdir("/old", 0, 0, 0o755).expect("mkdir v3");
    volume.create_file("/old/data", 0, 0, 0o644).expect("create v3");
    assert_eq!(volume.version(), angelfs::VERSION);
    let payload: Vec<u8> = (0..65 * BLOCK_SIZE + 9)
        .map(|index| (index % 211) as u8)
        .collect();
    volume.write_file("/old/data", &payload).expect("write large v3");
    assert_eq!(volume.read_file("/old/data").unwrap(), payload);
    assert!(volume.check().clean());
    volume.sync().expect("sync v3 upgrade");
    let disk = volume.into_device();
    let mut reopened = Volume::mount(disk).expect("remount upgraded");
    assert_eq!(reopened.version(), angelfs::VERSION);
    assert_eq!(reopened.read_file("/old/data").unwrap(), payload);
    assert!(reopened.check().clean());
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
