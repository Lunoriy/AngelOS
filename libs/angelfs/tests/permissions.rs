//! Permission metadata and old-image compatibility tests for AngelFS.

mod common;

use angelfs::{Volume, VERSION, VERSION_1, VERSION_2};
use common::{fresh_ram_disk_v1, read_inode, TEST_BLOCKS};

#[test]
fn version_3_persists_mode_owner_group_and_chmod_chown() {
    let disk = common::fresh_ram_disk();
    let mut volume = Volume::mount(disk).expect("mount fresh image");
    assert_eq!(volume.version(), VERSION);
    let root = volume.stat("/").expect("stat root");
    assert_eq!((root.uid, root.gid, root.mode), (0, 0, 0o755));

    volume.mkdir("/home", 1000, 100, 0o750).expect("mkdir");
    volume
        .create_file("/home/note", 1000, 100, 0o640)
        .expect("create");
    volume.write_file("/home/note", b"hello").expect("write");
    volume.sync().expect("sync");
    let device = volume.into_device();

    let volume = Volume::mount(device).expect("remount");
    let dir = volume.stat("/home").expect("stat dir");
    assert_eq!((dir.uid, dir.gid, dir.mode), (1000, 100, 0o750));
    let file = volume.stat("/home/note").expect("stat file");
    assert_eq!((file.uid, file.gid, file.mode), (1000, 100, 0o640));
    assert_eq!(file.size, 5);
    let ino = file.ino as usize;
    let slot = volume.info().slot;
    let device = volume.into_device();
    let mut device = device;
    let inode = read_inode(&mut device, slot, ino);
    assert_eq!(u16::from_le_bytes([inode[0], inode[1]]) & 0o777, 0o640);
    assert_eq!(
        u32::from_le_bytes([inode[4], inode[5], inode[6], inode[7]]),
        1000
    );
    assert_eq!(
        u32::from_le_bytes([inode[8], inode[9], inode[10], inode[11]]),
        100
    );

    let mut volume = Volume::mount(device).expect("remount for chmod");
    volume.chmod("/home/note", 0o600).expect("chmod");
    volume
        .chown("/home/note", Some(2000), Some(200))
        .expect("chown");
    volume.chmod("/home", 0o700).expect("chmod dir");
    volume.sync().expect("sync");
    let device = volume.into_device();
    let mut volume = Volume::mount(device).expect("remount after chmod/chown");
    let file = volume.stat("/home/note").expect("stat changed file");
    assert_eq!((file.uid, file.gid, file.mode), (2000, 200, 0o600));
    let dir = volume.stat("/home").expect("stat changed dir");
    assert_eq!((dir.uid, dir.gid, dir.mode), (1000, 100, 0o700));
    assert_eq!(volume.read_file("/home/note").unwrap(), b"hello");
    assert!(volume.check().clean());
}

#[test]
fn version_2_image_mounts_with_owner_root_and_default_modes() {
    let mut disk = angelfs::ramdisk::RamDisk::new(TEST_BLOCKS as u64 * 8);
    Volume::format_at_version(&mut disk, TEST_BLOCKS, VERSION_2).expect("format v2");
    let mut volume = Volume::mount(disk).expect("mount v2");
    assert_eq!(volume.version(), VERSION_2);
    let root = volume.stat("/").expect("stat root v2");
    assert_eq!((root.uid, root.gid, root.mode), (0, 0, 0o755));
    assert_eq!((root.created, root.modified, root.accessed), (0, 0, 0));
    volume.mkdir("/etc", 1000, 1000, 0o700).expect("mkdir v2");
    volume
        .create_file("/etc/conf", 1000, 1000, 0o600)
        .expect("create v2");
    volume.write_file("/etc/conf", b"old").expect("write v2");
    assert_eq!(volume.version(), VERSION);
    volume.sync().expect("sync v2");
    let device = volume.into_device();

    let mut volume = Volume::mount(device).expect("remount v3");
    assert_eq!(volume.version(), VERSION);
    let root = volume.stat("/").expect("stat root v3");
    assert_eq!((root.uid, root.gid, root.mode), (0, 0, 0o755));
    let dir = volume.stat("/etc").expect("stat dir v3");
    assert_eq!((dir.uid, dir.gid, dir.mode), (1000, 1000, 0o700));
    let file = volume.stat("/etc/conf").expect("stat file v3");
    assert_eq!((file.uid, file.gid, file.mode), (1000, 1000, 0o600));
    assert_eq!(volume.read_file("/etc/conf").unwrap(), b"old");
    assert!(volume.check().clean());
}

#[test]
fn large_file_keeps_mode_owner_and_chmod_chown() {
    let mut disk = angelfs::ramdisk::RamDisk::new(4096u64 * 8);
    Volume::format(&mut disk, 4096).expect("format large volume");
    let mut volume = Volume::mount(disk).expect("mount");
    volume.mkdir("/data", 1000, 100, 0o750).expect("mkdir");
    volume
        .create_file("/data/big", 1000, 100, 0o640)
        .expect("create large file");
    let payload: Vec<u8> = (0..1024 * 1024 + 321)
        .map(|index| (index % 233) as u8)
        .collect();
    volume.write_file("/data/big", &payload).expect("write 1 MiB");
    let info = volume.stat("/data/big").expect("stat large file");
    assert_eq!(info.size as usize, payload.len());
    assert_eq!((info.uid, info.gid, info.mode), (1000, 100, 0o640));

    volume.chmod("/data/big", 0o600).expect("chmod large file");
    volume
        .chown("/data/big", Some(2000), Some(200))
        .expect("chown large file");
    volume.sync().expect("sync");
    let mut reopened = Volume::mount(volume.into_device()).expect("remount");
    let info = reopened.stat("/data/big").expect("stat after remount");
    assert_eq!((info.uid, info.gid, info.mode), (2000, 200, 0o600));
    assert_eq!(reopened.read_file("/data/big").unwrap(), payload);
    assert!(reopened.check().clean());
}

#[test]
fn version_1_image_mounts_with_owner_root_and_default_modes() {
    let disk = fresh_ram_disk_v1();
    let mut volume = Volume::mount(disk).expect("mount v1");
    assert_eq!(volume.version(), VERSION_1);
    volume.mkdir("/old", 1000, 1000, 0o700).expect("mkdir v1");
    volume
        .create_file("/old/data", 1000, 1000, 0o600)
        .expect("create v1");
    volume.write_file("/old/data", b"legacy").expect("write v1");
    volume.sync().expect("sync v1");
    let device = volume.into_device();

    let mut volume = Volume::mount(device).expect("remount v1");
    assert_eq!(volume.version(), VERSION_1);
    let dir = volume.stat("/old").expect("stat dir v1");
    assert_eq!((dir.uid, dir.gid, dir.mode), (0, 0, 0o755));
    let file = volume.stat("/old/data").expect("stat file v1");
    assert_eq!((file.uid, file.gid, file.mode), (0, 0, 0o644));
    assert_eq!(volume.read_file("/old/data").unwrap(), b"legacy");
    assert!(volume.check().clean());
}
