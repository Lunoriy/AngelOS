//! Crash-consistency tests.
//!
//! Each test takes a committed image, performs one mutation with a simulated
//! power loss after a defined sector-write boundary, then mounts the surviving
//! media. The volume must mount, pass the offline checker with no issues, and
//! show either the old state or the new state of the file or directory.

mod common;

use angelfs::{Volume, BLOCK_SIZE};
use common::{crash_matrix, fresh_ram_disk, populated_ram_disk};

#[test]
fn crash_during_write_keeps_old_or_new_content() {
    let baseline = populated_ram_disk();
    let old = b"hello angelfs".to_vec();
    let new = vec![0x77u8; 3 * BLOCK_SIZE];
    let expected = new.clone();
    crash_matrix(
        &baseline,
        move |volume| volume.write_file("/home/readme", &new),
        move |volume| {
            let data = volume.read_file("/home/readme").expect("read");
            data == old || data == expected
        },
    );
}

#[test]
fn crash_during_large_write_is_atomic() {
    let baseline = fresh_ram_disk();
    let payload: Vec<u8> = (0..(10 * BLOCK_SIZE + 123))
        .map(|index| (index % 251) as u8)
        .collect();
    let baseline = {
        let mut volume = Volume::mount(baseline).expect("mount");
        volume.create_file("/big", 0, 0, 0o644).expect("create");
        volume.write_file("/big", b"small").expect("write");
        volume.sync().expect("sync");
        volume.into_device()
    };
    let expected = payload.clone();
    crash_matrix(
        &baseline,
        move |volume| volume.write_file("/big", &payload),
        move |volume| {
            let data = volume.read_file("/big").expect("read");
            data == b"small" || data == expected
        },
    );
}

#[test]
fn crash_during_write_at_keeps_old_or_new_content() {
    let baseline = populated_ram_disk();
    let old = b"hello angelfs".to_vec();
    let mut expected = old.clone();
    expected[2..6].copy_from_slice(b"OVER");
    crash_matrix(
        &baseline,
        |volume| volume.write_at("/home/readme", 2, b"OVER"),
        |volume| {
            let data = volume.read_file("/home/readme").expect("read");
            data == old || data == expected
        },
    );
}

#[test]
fn crash_during_append_keeps_old_or_new_content() {
    let baseline = populated_ram_disk();
    let old = b"hello angelfs".to_vec();
    let tail = vec![0x66u8; 10 * BLOCK_SIZE + 17];
    let mut expected = old.clone();
    expected.extend_from_slice(&tail);
    crash_matrix(
        &baseline,
        move |volume| volume.append_file("/home/readme", &tail),
        move |volume| {
            let data = volume.read_file("/home/readme").expect("read");
            data == old || data == expected
        },
    );
}

#[test]
fn crash_during_create_leaves_no_half_file() {
    let baseline = populated_ram_disk();
    crash_matrix(
        &baseline,
        |volume| {
            volume.create_file("/home/new", 0, 0, 0o644)?;
            volume.write_file("/home/new", b"new content")
        },
        |volume| match volume.read_file("/home/new") {
            // The create and the write are two commits, so an empty file is the
            // committed intermediate state; a partial content is not.
            Ok(data) => data == b"new content" || data.is_empty(),
            Err(_) => {
                // A missing file is the old state and must not be half-visible.
                volume.stat("/home/new").is_err()
            }
        },
    );
}

#[test]
fn crash_during_unlink_keeps_the_file_or_removes_it() {
    let baseline = populated_ram_disk();
    crash_matrix(
        &baseline,
        |volume| volume.unlink("/home/readme"),
        |volume| match volume.read_file("/home/readme") {
            Ok(data) => data == b"hello angelfs",
            Err(_) => volume.stat("/home/readme").is_err(),
        },
    );
}

#[test]
fn crash_during_mkdir_is_atomic() {
    let baseline = populated_ram_disk();
    crash_matrix(
        &baseline,
        |volume| volume.mkdir("/home/work", 1000, 1000, 0o755).map(|_| ()),
        |volume| match volume.stat("/home/work") {
            Ok(entry) => entry.is_dir,
            Err(_) => true,
        },
    );
}

#[test]
fn crash_during_rmdir_is_atomic() {
    let baseline = populated_ram_disk();
    let baseline = {
        let mut volume = Volume::mount(baseline).expect("mount");
        volume.mkdir("/home/work", 1000, 1000, 0o755).expect("mkdir");
        volume.sync().expect("sync");
        volume.into_device()
    };
    crash_matrix(
        &baseline,
        |volume| volume.rmdir("/home/work"),
        |volume| match volume.stat("/home/work") {
            Ok(entry) => entry.is_dir,
            Err(_) => true,
        },
    );
}

#[test]
fn unfinished_commits_are_never_visible_in_the_previous_generation() {
    // A write commit that dies before its superblock write must leave exactly
    // the previous generation: the old file content, not new data.
    let baseline = populated_ram_disk();
    let already_written = baseline.writes();
    let mut probe = Volume::mount(baseline.snapshot()).expect("mount");
    probe
        .write_file("/home/readme", b"new generation")
        .expect("write");
    probe.sync().expect("sync");
    let total = probe.into_device().writes() - already_written;

    // Count only the superblock write (8 sectors at the end) and stop before
    // it: data and metadata are on the media, the commit is not.
    let before_superblock = total - 8;
    let mut trial = baseline.snapshot();
    trial.crash_after(before_superblock);
    let mut volume = Volume::mount(trial).expect("mount interrupted commit");
    volume
        .write_file("/home/readme", b"new generation")
        .expect("interrupted write");
    let media = volume.into_device();
    let mut volume = Volume::mount(media).expect("mount surviving media");
    assert_eq!(volume.read_file("/home/readme").unwrap(), b"hello angelfs");
    assert!(volume.check().clean());
    // The commit targeted slot B with generation 8; the media still shows the
    // committed generation 7 in slot A with the old content.
    assert_eq!(volume.info().generation, 7);
}
