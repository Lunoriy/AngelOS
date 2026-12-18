//! On-disk format and file-operation tests. Every test formats its own image.

mod common;

use angelfs::{
    check, crc32, Volume, BLOCK_SIZE, DATA_FIRST_BLOCK, DIR_BLOCKS, DIR_ENTRIES, INODE_COUNT,
    MAGIC, MAX_FILE_BYTES, MAX_FILE_BLOCKS, MAX_BLOCKS, MIN_BLOCKS, META_BLOCKS, NAME_MAX,
    SECTOR_SIZE, VERSION, snapshot_base,
};
use common::{
    crash_matrix, fresh_ram_disk, patch_inode, populated_ram_disk, read_block_bytes, FileDisk,
    TEST_BLOCKS,
};
use std::path::PathBuf;

fn block_crc_ok(block: &[u8; BLOCK_SIZE]) -> bool {
    crc32(&block[..BLOCK_SIZE - 4]) == u32::from_le_bytes(block[BLOCK_SIZE - 4..].try_into().unwrap())
}

#[test]
fn format_writes_a_versioned_superblock_with_checksum() {
    let mut disk = fresh_ram_disk();
    let block = read_block_bytes(&mut disk, 0);
    assert_eq!(&block[0..8], &MAGIC);
    assert_eq!(u32::from_le_bytes(block[8..12].try_into().unwrap()), VERSION);
    assert_eq!(
        u32::from_le_bytes(block[12..16].try_into().unwrap()),
        BLOCK_SIZE as u32
    );
    assert_eq!(
        u64::from_le_bytes(block[16..24].try_into().unwrap()),
        TEST_BLOCKS as u64
    );
    assert_eq!(block[24], 0, "format writes slot A");
    assert_eq!(u32::from_le_bytes(block[28..32].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(block[32..36].try_into().unwrap()),
        META_BLOCKS
    );
    assert_eq!(
        u32::from_le_bytes(block[36..40].try_into().unwrap()),
        INODE_COUNT as u32
    );
    assert_eq!(
        u32::from_le_bytes(block[40..44].try_into().unwrap()),
        DIR_BLOCKS as u32
    );
    assert_eq!(
        u32::from_le_bytes(block[44..48].try_into().unwrap()),
        DATA_FIRST_BLOCK
    );
    assert!(block_crc_ok(&block), "superblock checksum must validate");

    let backup = read_block_bytes(&mut disk, 1);
    assert!(
        backup.iter().all(|byte| *byte == 0),
        "format clears the second slot so a stale generation cannot win"
    );

    let first = read_block_bytes(&mut disk, snapshot_base(0));
    assert_eq!(&first[0..8], b"ANGELMD\0");
    assert!(block_crc_ok(&first));

    let volume = Volume::mount(disk).expect("mount formatted image");
    let info = volume.info();
    assert_eq!(info.used_inodes, 1);
    assert_eq!(info.dirs, 1);
    assert_eq!(info.files, 0);
    assert_eq!(info.free_blocks, TEST_BLOCKS - DATA_FIRST_BLOCK);
    assert_eq!(info.generation, 1);
    assert_eq!(info.slot, 0);
}

#[test]
fn format_rejects_impossible_geometry() {
    let mut small = angelfs::ramdisk::RamDisk::new(8 * 8);
    assert!(Volume::format(&mut small, MIN_BLOCKS - 1).is_err());
    let mut huge = angelfs::ramdisk::RamDisk::new(8 * 8);
    assert!(Volume::format(&mut huge, MAX_BLOCKS + 1).is_err());
    let mut tiny_device = angelfs::ramdisk::RamDisk::new(MIN_BLOCKS as u64 * 8);
    assert!(Volume::format(&mut tiny_device, MIN_BLOCKS + 32).is_err());
}

#[test]
fn create_read_write_append_delete_list() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.create_file("/note", 0, 0, 0o644).expect("create");
    volume.write_file("/note", b"hello").expect("write");
    assert_eq!(volume.read_file("/note").unwrap(), b"hello");
    volume.append_file("/note", b" world").expect("append");
    assert_eq!(volume.read_file("/note").unwrap(), b"hello world");
    volume.write_file("/note", b"rewritten").expect("rewrite");
    assert_eq!(volume.read_file("/note").unwrap(), b"rewritten");
    volume.write_file("/note", b"").expect("truncate");
    assert_eq!(volume.read_file("/note").unwrap(), b"");
    assert_eq!(volume.stat("/note").unwrap().size, 0);

    volume.create_file("/second", 0, 0, 0o600).expect("create second");
    let names: Vec<String> = volume
        .list("/")
        .expect("list")
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, vec!["note", "second"]);

    volume.unlink("/note").expect("unlink");
    assert!(volume.read_file("/note").is_err());
    assert_eq!(volume.list("/").unwrap().len(), 1);
    assert!(volume.unlink("/note").is_err());
    assert!(volume.check().clean());
}

#[test]
fn nested_directories_and_many_files() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.mkdir("/a", 0, 0, 0o755).expect("mkdir /a");
    volume.mkdir("/a/b", 0, 0, 0o755).expect("mkdir /a/b");
    volume.mkdir("/a/b/c", 0, 0, 0o755).expect("mkdir /a/b/c");
    assert!(volume.mkdir("/a/b/c", 0, 0, 0o755).is_err());
    assert!(volume.rmdir("/a").is_err(), "non-empty directory");
    volume
        .create_file("/a/b/c/deep", 0, 0, 0o644)
        .expect("create deep");
    volume.write_file("/a/b/c/deep", b"deep").expect("write deep");
    assert_eq!(volume.read_file("/a/b/c/deep").unwrap(), b"deep");
    assert!(volume.stat("/a/b/c/deep").unwrap().is_dir == false);
    assert!(volume.list("/a/b").unwrap()[0].is_dir);

    let mut count = 0;
    for index in 0..40 {
        let path = format!("/a/b/c/many-{}", index);
        volume.create_file(&path, 1000, 1000, 0o644).expect("create many");
        volume
            .write_file(&path, format!("content {}", index).as_bytes())
            .expect("write many");
        count += 1;
    }
    assert_eq!(volume.list("/a/b/c").unwrap().len(), count + 1);
    let tree = volume.tree();
    assert!(tree.iter().any(|(path, _)| path == "/a/b/c/many-39"));
    assert!(volume.check().clean());

    // Nested removal in the right order.
    for index in 0..40 {
        volume.unlink(&format!("/a/b/c/many-{}", index)).expect("unlink");
    }
    volume.unlink("/a/b/c/deep").expect("unlink deep");
    volume.rmdir("/a/b/c").expect("rmdir c");
    volume.rmdir("/a/b").expect("rmdir b");
    volume.rmdir("/a").expect("rmdir a");
    assert!(volume.rmdir("/").is_err());
    assert!(volume.check().clean());
}

#[test]
fn paths_and_names_are_validated() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    assert!(volume.create_file("relative", 0, 0, 0o644).is_ok());
    assert!(volume.create_file("/", 0, 0, 0o644).is_err());
    assert!(volume.mkdir("/a/../b", 0, 0, 0o755).is_err());
    assert!(volume.mkdir("/ok", 0, 0, 0o755).is_ok());
    assert!(volume.mkdir("/ok/../..", 0, 0, 0o755).is_err());
    let longest = format!("/{}", "x".repeat(NAME_MAX));
    assert!(volume.create_file(&longest, 0, 0, 0o644).is_ok());
    let long = format!("/{}", "x".repeat(NAME_MAX + 1));
    assert!(volume.create_file(&long, 0, 0, 0o644).is_err());
    assert!(volume.create_file("/ok/nested-missing/deep", 0, 0, 0o644).is_err());
    assert!(volume.stat("/missing").is_err());
    assert!(volume.list("/relative").is_err(), "files are not directories");
    assert!(volume.write_file("/ok", b"x").is_err());
    assert!(volume.mkdir("/ok/..", 0, 0, 0o755).is_err());
    assert!(volume.check().clean());
}

#[test]
fn limits_are_enforced_and_reported() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    volume.mkdir("/big", 0, 0, 0o755).expect("mkdir");
    volume.create_file("/big/data", 0, 0, 0o644).expect("create");
    // Version 4 allows files past the old 256 KiB limit (64 blocks).
    let largest = vec![0x42u8; 65 * BLOCK_SIZE + 17];
    volume.write_file("/big/data", &largest).expect("version 4 large file fits");
    assert_eq!(volume.read_file("/big/data").unwrap(), largest);
    assert_eq!(volume.stat("/big/data").unwrap().size as usize, largest.len());
    assert_eq!(MAX_FILE_BYTES, MAX_FILE_BLOCKS * BLOCK_SIZE);
    assert!(MAX_FILE_BYTES >= 128 * 1024 * 1024);
    assert!(volume.truncate("/big/data", MAX_FILE_BYTES + 1).is_err());
    assert!(volume.write_at("/big/data", MAX_FILE_BYTES, b"x").is_err());
    assert_eq!(volume.read_file("/big/data").unwrap(), largest);

    // The first directory block holds 63 entries; version 2 chains another
    // directory block instead of returning DirectoryFull.
    for index in 0..(DIR_ENTRIES + 4) {
        let path = format!("/big/f{}", index);
        volume.create_file(&path, 0, 0, 0o644).expect("create chained entry");
    }
    let listed = volume.list("/big").unwrap().len();
    assert_eq!(
        listed,
        DIR_ENTRIES + 5,
        "directory must continue in a second block"
    );
    assert!(volume.check().clean());
}

#[test]
fn inode_table_limit_is_reported() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    // Root plus 619 files fill the table; further creates report TableFull.
    let attempts = INODE_COUNT + 20;
    let mut created = 0usize;
    let mut rejected = 0usize;
    for file in 0..attempts {
        match volume.create_file(&format!("/f{}", file), 0, 0, 0o644) {
            Ok(_) => created += 1,
            Err(error) => {
                assert_eq!(error, angelfs::Error::TableFull);
                rejected += 1;
            }
        }
    }
    assert_eq!(
        created + 1,
        INODE_COUNT,
        "inode table must stop at the version 2 inode count"
    );
    assert_eq!(rejected, attempts - created);
    assert_eq!(volume.list("/").unwrap().len(), created);
    assert!(volume.check().clean());
}

#[test]
fn both_superblock_slots_are_used_alternately() {
    let disk = fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    let slot_after_format = volume.info().slot;
    volume.mkdir("/a", 0, 0, 0o755).expect("mkdir");
    let first = volume.info();
    assert_ne!(first.slot, slot_after_format, "commit flips the superblock slot");
    volume.mkdir("/b", 0, 0, 0o755).expect("mkdir");
    let second = volume.info();
    assert_ne!(second.slot, first.slot);
    assert_eq!(second.generation, first.generation + 1);

    volume.sync().expect("sync");
    let mut disk = volume.into_device();
    let a = read_block_bytes(&mut disk, 0);
    let b = read_block_bytes(&mut disk, 1);
    assert!(block_crc_ok(&a) && block_crc_ok(&b), "both slots stay valid");
    let generation_a = u32::from_le_bytes(a[28..32].try_into().unwrap());
    let generation_b = u32::from_le_bytes(b[28..32].try_into().unwrap());
    assert_eq!(generation_a.max(generation_b), second.generation);
    assert_eq!(generation_a.min(generation_b), second.generation - 1);
}

#[test]
fn checker_reports_a_clean_volume_after_real_use() {
    let disk = populated_ram_disk();
    let mut disk = disk;
    let report = check(&mut disk);
    assert!(report.clean(), "issues: {:?}", report.issues);
    assert_eq!(report.files, 2);
    assert_eq!(report.dirs, 3);
    assert_eq!(report.inodes_used, 5);
    assert_eq!(report.reachable_inodes, 5);
    assert_eq!(report.total_blocks, TEST_BLOCKS);
    assert_eq!(report.max_depth, 1);
    assert!(report.blocks_free_in_bitmap > 0);
    assert_eq!(report.blocks_free_declared, report.blocks_free_in_bitmap);
    assert_eq!(report.blocks_used_by_metadata, DATA_FIRST_BLOCK);
    assert_eq!(report.blocks_used_by_data, 2);
}

#[test]
fn file_image_survives_unmount_and_remount() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/angelfs-test-file.img");
    let sectors = TEST_BLOCKS as u64 * 8;
    {
        let mut disk = FileDisk::create(&path, sectors);
        Volume::format(&mut disk, TEST_BLOCKS).expect("format file image");
        let mut volume = Volume::mount(disk).expect("mount file image");
        volume.mkdir("/data", 0, 0, 0o755).expect("mkdir");
        volume.create_file("/data/log", 0, 0, 0o644).expect("create");
        volume.write_file("/data/log", b"durable").expect("write");
        volume.sync().expect("sync");
    }
    {
        let disk = FileDisk::open(&path);
        let mut volume = Volume::mount(disk).expect("remount file image");
        assert_eq!(volume.read_file("/data/log").unwrap(), b"durable");
        assert!(volume.check().clean());
        volume.unlink("/data/log").expect("unlink");
        volume.rmdir("/data").expect("rmdir");
        volume.sync().expect("sync");
    }
    {
        let mut disk = FileDisk::open(&path);
        let mut volume = Volume::mount(disk).expect("third mount");
        assert!(volume.read_file("/data/log").is_err());
        assert!(volume.list("/").unwrap().is_empty());
        assert!(volume.check().clean());
        let report = check(&mut volume.into_device());
        assert!(report.clean());
        std::fs::remove_file(&path).expect("remove test image");
    }
}

#[test]
fn formatted_ram_disk_is_a_fresh_test_image_every_time() {
    let a = fresh_ram_disk();
    let b = fresh_ram_disk();
    assert_eq!(a.raw().len(), b.raw().len());
    assert_eq!(a.raw(), b.raw(), "format is deterministic");
    assert!(a.raw().len() == TEST_BLOCKS as usize * BLOCK_SIZE);
    assert_eq!(TEST_BLOCKS as usize * BLOCK_SIZE / SECTOR_SIZE, TEST_BLOCKS as usize * 8);
}

#[test]
fn append_never_loses_the_old_content() {
    let baseline = populated_ram_disk();
    let old = b"hello angelfs".to_vec();
    let appended = b"hello angelfs, again".to_vec();
    crash_matrix(
        &baseline,
        |volume| volume.append_file("/home/readme", b", again"),
        move |volume| {
            let data = volume.read_file("/home/readme").expect("read after crash");
            data == old || data == appended
        },
    );
}

#[test]
fn patch_helper_can_break_a_volume() {
    // Sanity check for the malformed-input helpers: patching an inode and
    // repairing its checksum must be accepted by the loader, and the change
    // must be visible.
    let disk = populated_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount");
    let slot = volume.info().slot;
    let ino = volume.resolve("/etc/hostname").expect("resolve");
    volume.sync().expect("sync");
    let mut disk = volume.into_device();
    patch_inode(&mut disk, slot, ino as usize, &|inode| {
        inode[12..16].copy_from_slice(&7u32.to_le_bytes());
    });
    let volume = Volume::mount(disk).expect("mount patched image");
    assert_eq!(volume.stat("/etc/hostname").unwrap().size, 7);
}
