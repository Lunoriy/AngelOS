//! Deterministic AngelFS self-test over a freshly created RAM image.
//!
//! The test never touches a real disk. It formats its own image, runs the
//! file/directory operations, checks the free-space accounting, corrupts
//! metadata on purpose, and replays one write commit with a power loss at
//! every defined sector-write boundary. The kernel exposes it as
//! `angelfs test`; the host test suite runs the same library calls.

use alloc::vec;
use alloc::vec::Vec;

use crate::ramdisk::RamDisk;
use crate::{
    check, crc32, snapshot_base, BlockDevice, Error, Volume, BLOCK_SIZE, DATA_FIRST_BLOCK,
    DIR_BLOCKS, INODE_BLOCKS, META_BLOCKS, MAX_FILE_BYTES, SECTOR_SIZE,
};

/// 1 MiB image: enough data blocks for every test file.
const BLOCKS: u32 = 256;

pub struct Tally {
    pub checks: usize,
    pub failures: usize,
    pub failing: Vec<usize>,
}

impl Tally {
    pub fn new() -> Self {
        Self { checks: 0, failures: 0, failing: Vec::new() }
    }

    pub fn check(&mut self, condition: bool) {
        self.checks += 1;
        if !condition {
            self.failures += 1;
            self.failing.push(self.checks);
        }
    }
}

fn fresh_disk() -> Option<RamDisk> {
    let mut disk = RamDisk::new(BLOCKS as u64 * 8);
    Volume::format(&mut disk, BLOCKS).ok()?;
    Some(disk)
}

pub fn run_files(tally: &mut Tally) {
    let Some(disk) = fresh_disk() else {
        tally.check(false);
        return;
    };
    let mut volume = match Volume::mount(disk) {
        Ok(volume) => volume,
        Err(_) => {
            tally.check(false);
            return;
        }
    };
    let info = volume.info();
    tally.check(info.total_blocks == BLOCKS);
    tally.check(info.free_blocks == BLOCKS - DATA_FIRST_BLOCK);
    tally.check(info.used_inodes == 1);
    tally.check(info.dirs == 1);
    tally.check(volume.check().clean());

    tally.check(volume.create_file("/note", 1000, 1000, 0o644).is_ok());
    tally.check(volume.write_file("/note", b"hello").is_ok());
    tally.check(volume.read_file("/note").map(|d| d == b"hello").unwrap_or(false));
    tally.check(volume.append_file("/note", b" angel").is_ok());
    tally.check(
        volume
            .read_file("/note")
            .map(|d| d == b"hello angel")
            .unwrap_or(false),
    );
    tally.check(volume.create_file("/note", 0, 0, 0o644).is_err());
    tally.check(volume.list("/").map(|items| items.len() == 1).unwrap_or(false));
    tally.check(volume.stat("/note").map(|item| item.size == 11).unwrap_or(false));
    tally.check(volume.read_file("/missing").is_err());

    tally.check(volume.mkdir("/a", 0, 0, 0o755).is_ok());
    tally.check(volume.mkdir("/a/b", 0, 0, 0o755).is_ok());
    tally.check(volume.mkdir("/a/b/c", 0, 0, 0o755).is_ok());
    tally.check(volume.mkdir("/a/b/c", 0, 0, 0o755).is_err());
    tally.check(volume.rmdir("/a").is_err());
    tally.check(volume.create_file("/a/b/c/deep", 0, 0, 0o644).is_ok());
    tally.check(volume.write_file("/a/b/c/deep", b"deep data").is_ok());
    tally.check(
        volume
            .read_file("/a/b/c/deep")
            .map(|d| d == b"deep data")
            .unwrap_or(false),
    );
    tally.check(volume.list("/a/b").map(|items| items.len() == 1).unwrap_or(false));
    tally.check(volume.check().clean());

    // Many files in one directory and a near-limit file.
    let mut created = 0usize;
    let mut index = 0usize;
    while index < 24 {
        let path = alloc::format!("/a/b/file{}", index);
        if volume.create_file(&path, 0, 0, 0o644).is_ok() {
            let payload = alloc::format!("payload {}", index);
            if volume.write_file(&path, payload.as_bytes()).is_ok() {
                created += 1;
            }
        }
        index += 1;
    }
    tally.check(created == 24);
    tally.check(
        volume
            .list("/a/b")
            .map(|items| items.len() == 25)
            .unwrap_or(false),
    );

    // Larger than the old 256 KiB format limit; this needs the version 4
    // single-indirect block map (66 data blocks plus the indirect block).
    let large = vec![0xA5u8; 65 * BLOCK_SIZE + 37];
    tally.check(volume.create_file("/large", 0, 0, 0o644).is_ok());
    tally.check(volume.write_file("/large", &large).is_ok());
    tally.check(
        volume
            .read_file("/large")
            .map(|data| data == large)
            .unwrap_or(false),
    );
    tally.check(volume.truncate("/large", MAX_FILE_BYTES + 1).is_err());
    tally.check(volume.write_at("/large", MAX_FILE_BYTES, b"x").is_err());
    tally.check(
        volume
            .read_file("/large")
            .map(|data| data == large)
            .unwrap_or(false),
    );
    tally.check(volume.check().clean());

    tally.check(volume.unlink("/note").is_ok());
    tally.check(volume.read_file("/note").is_err());
    tally.check(volume.rmdir("/a/b/c").is_err());
    tally.check(volume.unlink("/a/b/c/deep").is_ok());
    tally.check(volume.rmdir("/a/b/c").is_ok());
    let report = volume.check();
    tally.check(report.clean());
    tally.check(report.files as usize == created + 1);
    let free_after = volume.info().free_blocks;
    let files_seen = volume.list("/a/b").map(|items| items.len()).unwrap_or(0);
    tally.check(files_seen == 24);

    // Reboot against the same media.
    tally.check(volume.sync().is_ok());
    let disk = volume.into_device();
    let mut reopened = match Volume::mount(disk) {
        Ok(volume) => volume,
        Err(_) => {
            tally.check(false);
            return;
        }
    };
    tally.check(reopened.info().free_blocks == free_after);
    tally.check(
        reopened
            .read_file("/large")
            .map(|data| data == large)
            .unwrap_or(false),
    );
    tally.check(reopened.check().clean());
    tally.check(reopened.unlink("/large").is_ok());
    tally.check(reopened.rmdir("/a/b").is_err());
}

/// Crash matrix: one write commit, interrupted after every possible number of
/// sector writes. The volume must mount and the file must hold the old or the
/// new content, never a mix.
pub fn run_crash(tally: &mut Tally) {
    let Some(disk) = fresh_disk() else {
        tally.check(false);
        return;
    };
    let mut volume = match Volume::mount(disk) {
        Ok(volume) => volume,
        Err(_) => {
            tally.check(false);
            return;
        }
    };
    if volume.create_file("/crash", 0, 0, 0o644).is_err()
        || volume.write_file("/crash", b"old").is_err()
        || volume.sync().is_err()
    {
        tally.check(false);
        return;
    }
    let baseline = volume.into_device();
    let already_written = baseline.writes();

    let payload = vec![0x5Au8; 3 * BLOCK_SIZE];
    let mut probe = match Volume::mount(baseline.snapshot()) {
        Ok(volume) => volume,
        Err(_) => {
            tally.check(false);
            return;
        }
    };
    if probe.write_file("/crash", &payload).is_err() {
        tally.check(false);
        return;
    }
    let total_writes = probe
        .into_device()
        .writes()
        .saturating_sub(already_written);
    tally.check(total_writes > 0);

    let mut seen_old = 0usize;
    let mut seen_new = 0usize;
    let mut broken = 0usize;
    let mut cut = 0usize;
    while cut <= total_writes {
        let mut trial = baseline.snapshot();
        trial.crash_after(cut);
        let outcome = (|| -> Result<Vec<u8>, Error> {
            let mut volume = Volume::mount(trial)?;
            // Replay the write with the power loss in place. Writes past the
            // cut are dropped by the RAM device.
            let _ = volume.write_file("/crash", &payload);
            let media = volume.into_device();
            let mut survivor = Volume::mount(media)?;
            survivor.read_file("/crash")
        })();
        match outcome {
            Ok(data) => {
                if data == b"old" {
                    seen_old += 1;
                } else if data == payload {
                    seen_new += 1;
                } else {
                    broken += 1;
                }
            }
            Err(_) => broken += 1,
        }
        cut += 1;
    }
    tally.check(broken == 0);
    tally.check(seen_old + seen_new == total_writes + 1);
    tally.check(seen_old > 0);
    tally.check(seen_new > 0);
}

pub fn run_malformed(tally: &mut Tally) {
    let Some(disk) = fresh_disk() else {
        tally.check(false);
        return;
    };
    let mut volume = match Volume::mount(disk) {
        Ok(volume) => volume,
        Err(_) => {
            tally.check(false);
            return;
        }
    };
    if volume.create_file("/guard", 0, 0, 0o644).is_err()
        || volume.write_file("/guard", b"data").is_err()
        || volume.sync().is_err()
    {
        tally.check(false);
        return;
    }
    let slot = volume.info().slot;
    let live = snapshot_base(slot);
    let image = volume.into_device();

    // Both superblock slots destroyed: nothing can mount, the checker says so.
    let mut corrupt = image.snapshot();
    corrupt.corrupt(0, 40);
    corrupt.corrupt(8, 40);
    tally.check(Volume::mount(corrupt.snapshot()).is_err());
    let report = check(&mut corrupt);
    tally.check(!report.clean());
    tally.check(report.slot_a.is_none() && report.slot_b.is_none());
    tally.check(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("superblock")),
    );

    // One damaged inode block in the live snapshot: the checker rejects that
    // generation and the volume still mounts from the previous one.
    let mut corrupt = image.snapshot();
    corrupt.corrupt((live + 1) as u64 * 8, 10);
    let report = check(&mut corrupt);
    tally.check(!report.clean());
    tally.check(report.recovered_from_previous);
    match Volume::mount(corrupt.snapshot()) {
        Ok(volume) => {
            tally.check(volume.info().recovered_from_previous);
            // Two commits ran (create and write); a mount from the previous
            // snapshot therefore shows generation 2.
            tally.check(volume.info().generation == 2);
        }
        Err(_) => tally.check(false),
    }

    // One damaged directory block in the live snapshot.
    let mut corrupt = image.snapshot();
    corrupt.corrupt((live + 1 + INODE_BLOCKS) as u64 * 8, 100);
    let report = check(&mut corrupt);
    tally.check(!report.clean());
    tally.check(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("snapshot")),
    );

    // A bitmap that lies about one block (checksum repaired) must fail the
    // free-space accounting check, and with no previous snapshot left the
    // volume must refuse to mount.
    let mut corrupt = image.snapshot();
    patch_block_bit(&mut corrupt, live + META_BLOCKS - 1, 6, 0x01);
    corrupt.corrupt((snapshot_base(1 - slot) + META_BLOCKS - 1) as u64 * 8, 6);
    let report = check(&mut corrupt);
    tally.check(!report.clean());
    tally.check(
        report
            .issues
            .iter()
            .any(|issue| issue.kind.contains("free-space")),
    );
    tally.check(Volume::mount(corrupt.snapshot()).is_err());

    let _ = DIR_BLOCKS;
}

/// Flip a bit in a metadata block and repair the block checksum, so only the
/// content is wrong, not the checksum.
fn patch_block_bit(disk: &mut RamDisk, block: u32, offset: usize, mask: u8) {
    let lba = block as u64 * 8;
    let mut buffer = [0u8; BLOCK_SIZE];
    let mut sector = 0usize;
    while sector < 8 {
        let mut tmp = [0u8; SECTOR_SIZE];
        if disk.read_sector(lba + sector as u64, &mut tmp).is_err() {
            return;
        }
        buffer[sector * SECTOR_SIZE..(sector + 1) * SECTOR_SIZE].copy_from_slice(&tmp);
        sector += 1;
    }
    buffer[offset] ^= mask;
    let crc = crc32(&buffer[..BLOCK_SIZE - 4]);
    buffer[BLOCK_SIZE - 4..].copy_from_slice(&crc.to_le_bytes());
    sector = 0;
    while sector < 8 {
        let _ = disk.write_sector(
            lba + sector as u64,
            &buffer[sector * SECTOR_SIZE..(sector + 1) * SECTOR_SIZE],
        );
        sector += 1;
    }
}

/// Run every AngelFS self-test over RAM images. Returns (checks, failures).
pub fn run() -> (usize, usize) {
    let mut tally = Tally {
        checks: 0,
        failures: 0,
        failing: Vec::new(),
    };
    run_files(&mut tally);
    run_crash(&mut tally);
    run_malformed(&mut tally);
    (tally.checks, tally.failures)
}
