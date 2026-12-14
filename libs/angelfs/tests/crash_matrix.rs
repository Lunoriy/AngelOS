//! The crash matrix: every sector write of a transaction, cut three ways.
//!
//! The device in this file wraps the library RAM image and can be told to drop
//! a write (a power cut), to fail it with an I/O error (a device that stops
//! accepting data), or to store only the first half of a sector (a torn
//! sector). For each transaction the test counts the sector writes of a clean
//! run, then repeats the transaction with the fault armed at every one of those
//! writes, including after the last one.
//!
//! After every injection point three things must hold: the media mounts, the
//! mounted generation is consistent, and the visible state is the old one or
//! the new one. Nothing else is accepted.

mod common;

use angelfs::ramdisk::RamDisk;
use angelfs::{BlockDevice, Error, Volume, BLOCK_SIZE, SECTOR_SIZE};
use common::populated_ram_disk;

/// How the device under test fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// Accept every write.
    None,
    /// Accept `count` writes, then drop every later one and report success.
    Stop(usize),
    /// Fail write `count` and every later write with an I/O error.
    Fail(usize),
    /// Store the first half of sector `count`, fail that write, then stop.
    Tear(usize),
}

/// The library RAM image plus a write counter and a fault.
struct FaultDisk {
    inner: RamDisk,
    fault: Fault,
    writes: usize,
}

impl FaultDisk {
    fn new(inner: RamDisk) -> Self {
        Self {
            inner,
            fault: Fault::None,
            writes: 0,
        }
    }

    fn snapshot(&self) -> Self {
        Self {
            inner: self.inner.snapshot(),
            fault: self.fault,
            writes: self.writes,
        }
    }

    /// Arm a fault and restart the counter, so `count` counts the writes of the
    /// operation under test.
    fn set_fault(&mut self, fault: Fault) {
        self.fault = fault;
        self.writes = 0;
    }

    fn clear_fault(&mut self) {
        self.fault = Fault::None;
    }

    fn writes(&self) -> usize {
        self.writes
    }

    /// Flip one byte of the image, for the damaged-media tests.
    fn corrupt(&mut self, lba: u64, offset: usize) {
        self.inner.corrupt(lba, offset);
    }
}

impl BlockDevice for FaultDisk {
    fn sector_count(&self) -> u64 {
        self.inner.sector_count()
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), Error> {
        self.inner.read_sector(lba, out)
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), Error> {
        let index = self.writes;
        self.writes += 1;
        match self.fault {
            Fault::None => {}
            Fault::Stop(limit) => {
                if index >= limit {
                    // Power loss: the write never reaches the media.
                    return Ok(());
                }
            }
            Fault::Fail(limit) => {
                if index >= limit {
                    return Err(Error::Io);
                }
            }
            Fault::Tear(limit) => {
                if index == limit {
                    let mut sector = [0u8; SECTOR_SIZE];
                    self.inner.read_sector(lba, &mut sector)?;
                    sector[..SECTOR_SIZE / 2].copy_from_slice(&data[..SECTOR_SIZE / 2]);
                    self.inner.write_sector(lba, &sector)?;
                    self.fault = Fault::Stop(limit + 1);
                    return Err(Error::Io);
                }
            }
        }
        self.inner.write_sector(lba, data)
    }

    fn flush(&mut self) -> Result<(), Error> {
        match self.fault {
            Fault::Fail(limit) if self.writes >= limit => return Err(Error::Io),
            Fault::Stop(limit) if self.writes >= limit => return Ok(()),
            _ => {}
        }
        self.inner.flush()
    }
}

/// Which committed state a volume shows after an interrupted transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Old,
    New,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MatrixResult {
    writes: usize,
    points: usize,
    old: usize,
    new: usize,
}

/// Run one transaction against every injection point of its commit path.
fn fault_matrix<F, V>(baseline: &FaultDisk, label: &str, apply: F, verify: V) -> MatrixResult
where
    F: Fn(&mut Volume<FaultDisk>) -> Result<(), Error>,
    V: Fn(&mut Volume<FaultDisk>) -> State,
{
    let already = baseline.writes();
    let mut probe = Volume::mount(baseline.snapshot()).expect("mount baseline for probe");
    apply(&mut probe).expect("apply on baseline");
    probe.sync().expect("sync probe");
    let total = probe.into_device().writes() - already;
    assert!(total > 0, "{}: the transaction wrote nothing", label);

    let modes: [(&str, fn(usize) -> Fault); 3] = [
        ("power cut", Fault::Stop),
        ("failed write", Fault::Fail),
        ("torn sector", Fault::Tear),
    ];
    let mut result = MatrixResult {
        writes: total,
        ..MatrixResult::default()
    };
    for (name, mode) in modes {
        for cut in 0..=total {
            let mut trial = baseline.snapshot();
            trial.set_fault(mode(cut));
            let mut volume = match Volume::mount(trial) {
                Ok(volume) => volume,
                Err(error) => panic!(
                    "{}: {} at write {} left no mountable volume: {:?}",
                    label, name, cut, error
                ),
            };
            // Replay the transaction with the fault in place.
            let _ = apply(&mut volume);
            let media = volume.into_device();
            let mut volume = match Volume::mount(media) {
                Ok(volume) => volume,
                Err(error) => panic!(
                    "{}: {} at write {} left media that does not mount: {:?}",
                    label, name, cut, error
                ),
            };
            let report = volume.check();
            assert!(
                report.consistent(),
                "{}: {} at write {} left an inconsistent mounted state: {:?}",
                label,
                name,
                cut,
                report
                    .issues
                    .iter()
                    .map(|issue| issue.detail.clone())
                    .collect::<Vec<_>>()
            );
            match verify(&mut volume) {
                State::Old => result.old += 1,
                State::New => result.new += 1,
            }
            result.points += 1;
        }
        println!(
            "[angelfs] {:<9} {:<12} {} points (writes 0..={})",
            label,
            name,
            total + 1,
            total
        );
    }
    assert_eq!(result.points, 3 * (total + 1));
    assert!(result.old >= 3, "{}: no mode kept the old state", label);
    assert!(result.new >= 3, "{}: no mode reached the new state", label);
    println!(
        "[angelfs] {:<9} {:>5} points, {} old, {} new",
        label, result.points, result.old, result.new
    );
    result
}

#[test]
fn every_write_of_every_transaction_is_survivable() {
    let base = FaultDisk::new(populated_ram_disk());
    let old = b"hello angelfs".to_vec();
    let fresh = vec![0x3Cu8; 2 * BLOCK_SIZE + 7];
    let mut rows: Vec<(String, MatrixResult)> = Vec::new();
    let mut points = 0usize;

    // Rewrite an existing file with three blocks of new data.
    {
        let disk = base.snapshot();
        let new = fresh.clone();
        let previous = old.clone();
        let result = fault_matrix(
            &disk,
            "write",
            move |volume| volume.write_file("/home/readme", &new),
            move |volume| {
                let data = volume.read_file("/home/readme").expect("read after fault");
                if data == previous {
                    State::Old
                } else if data == fresh {
                    State::New
                } else {
                    panic!("mixed file content after a fault: {} bytes", data.len())
                }
            },
        );
        points += result.points;
        rows.push((String::from("write"), result));
    }

    // Append to an existing file.
    {
        let disk = base.snapshot();
        let previous = old.clone();
        let appended = b"hello angelfs, again".to_vec();
        let result = fault_matrix(
            &disk,
            "append",
            |volume| volume.append_file("/home/readme", b", again"),
            move |volume| {
                let data = volume.read_file("/home/readme").expect("read after fault");
                if data == previous {
                    State::Old
                } else if data == appended {
                    State::New
                } else {
                    panic!("mixed file content after a fault")
                }
            },
        );
        points += result.points;
        rows.push((String::from("append"), result));
    }

    // Truncate an existing file.
    {
        let disk = base.snapshot();
        let previous = old.clone();
        let result = fault_matrix(
            &disk,
            "truncate",
            |volume| volume.write_file("/home/readme", b""),
            move |volume| {
                let data = volume.read_file("/home/readme").expect("read after fault");
                if data == previous {
                    State::Old
                } else if data.is_empty() {
                    State::New
                } else {
                    panic!("a truncated file kept part of its content")
                }
            },
        );
        points += result.points;
        rows.push((String::from("truncate"), result));
    }

    // Create a file: one commit.
    {
        let disk = base.snapshot();
        let result = fault_matrix(
            &disk,
            "create",
            |volume| volume.create_file("/home/report", 0, 0, 0o644).map(|_| ()),
            |volume| match volume.stat("/home/report") {
                Ok(entry) => {
                    assert!(!entry.is_dir);
                    State::New
                }
                Err(_) => State::Old,
            },
        );
        points += result.points;
        rows.push((String::from("create"), result));
    }

    // Remove a file.
    {
        let disk = base.snapshot();
        let previous = old.clone();
        let result = fault_matrix(
            &disk,
            "unlink",
            |volume| volume.unlink("/home/readme"),
            move |volume| match volume.read_file("/home/readme") {
                Ok(data) => {
                    assert_eq!(data, previous, "unlink kept other bytes");
                    State::Old
                }
                Err(_) => State::New,
            },
        );
        points += result.points;
        rows.push((String::from("unlink"), result));
    }

    // Create a directory.
    {
        let disk = base.snapshot();
        let result = fault_matrix(
            &disk,
            "mkdir",
            |volume| volume.mkdir("/home/work", 1000, 1000, 0o755).map(|_| ()),
            |volume| match volume.stat("/home/work") {
                Ok(entry) => {
                    assert!(entry.is_dir);
                    State::New
                }
                Err(_) => State::Old,
            },
        );
        points += result.points;
        rows.push((String::from("mkdir"), result));
    }

    // Remove an empty directory.
    {
        let mut disk = base.snapshot();
        let mut volume = Volume::mount(disk).expect("mount baseline");
        volume.mkdir("/home/work", 1000, 1000, 0o755).expect("mkdir");
        volume.sync().expect("sync");
        disk = volume.into_device();
        let result = fault_matrix(
            &disk,
            "rmdir",
            |volume| volume.rmdir("/home/work"),
            |volume| match volume.stat("/home/work") {
                Ok(entry) => {
                    assert!(entry.is_dir);
                    State::Old
                }
                Err(_) => State::New,
            },
        );
        points += result.points;
        rows.push((String::from("rmdir"), result));
    }

    for (label, result) in &rows {
        println!(
            "[angelfs] {:<9} {} writes per transaction, {} points, {} old, {} new",
            label, result.writes, result.points, result.old, result.new
        );
    }
    println!("[angelfs] total injected points: {}", points);
    assert!(points >= 3000, "the crash matrix shrank to {} points", points);
}

/// A failing device must report the error, poison the handle, and leave the
/// last committed generation on the media.
#[test]
fn a_failed_write_poisons_the_handle_and_keeps_the_media() {
    let mut disk = FaultDisk::new(populated_ram_disk());
    disk.set_fault(Fault::Fail(0));
    let mut volume = Volume::mount(disk).expect("mount");
    assert_eq!(
        volume.write_file("/home/readme", b"never committed"),
        Err(Error::Io)
    );
    assert_eq!(
        volume.mkdir("/home/never", 0, 0, 0o755),
        Err(Error::Poisoned)
    );
    let mut media = volume.into_device();
    media.clear_fault();
    let mut volume = Volume::mount(media).expect("remount");
    assert_eq!(volume.read_file("/home/readme").unwrap(), b"hello angelfs");
    assert!(volume.check().clean());
    assert!(!volume.info().recovered_from_previous);
}

/// A torn superblock write must be detected on mount and rolled back to the
/// previous complete generation, without losing what was committed there.
#[test]
fn a_torn_superblock_write_rolls_back_to_the_previous_generation() {
    let base = FaultDisk::new(populated_ram_disk());
    let already = base.writes();
    let mut probe = Volume::mount(base.snapshot()).expect("mount");
    let before = probe.info();
    probe
        .write_file("/home/readme", b"next generation")
        .expect("write");
    probe.sync().expect("sync");
    let total = probe.into_device().writes() - already;

    // The superblock is the last eight sector writes of a commit. Tear its
    // first sector, so the slot carries the magic and no valid checksum.
    let mut trial = base.snapshot();
    trial.set_fault(Fault::Tear(total - 8));
    let mut volume = Volume::mount(trial).expect("mount baseline");
    assert!(volume
        .write_file("/home/readme", b"next generation")
        .is_err());
    let media = volume.into_device();

    let mut volume = Volume::mount(media).expect("previous generation must mount");
    let info = volume.info();
    assert!(info.recovered_from_previous);
    assert_eq!(info.generation, before.generation);
    assert_eq!(volume.read_file("/home/readme").unwrap(), b"hello angelfs");
    let report = volume.check();
    assert!(
        report.consistent(),
        "issues: {:?}",
        report
            .issues
            .iter()
            .map(|issue| issue.detail.clone())
            .collect::<Vec<_>>()
    );
    assert!(
        !report.clean(),
        "the torn slot must stay a finding until the next commit"
    );

    // The next commit writes the damaged slot and leaves the media clean.
    let mut media = volume.into_device();
    media.clear_fault();
    let mut volume = Volume::mount(media).expect("remount");
    volume
        .write_file("/home/readme", b"next generation")
        .expect("write after recovery");
    let media = volume.into_device();
    let mut volume = Volume::mount(media).expect("mount healed media");
    assert!(!volume.info().recovered_from_previous, "no second rollback");
    assert!(volume.check().clean(), "the damaged slot must be replaced");
    assert_eq!(volume.read_file("/home/readme").unwrap(), b"next generation");
}

/// A complete superblock whose snapshot is damaged: mount must open the
/// previous generation and say so, and must not serve the damaged one.
#[test]
fn a_damaged_snapshot_rolls_back_to_the_previous_generation() {
    let base = FaultDisk::new(populated_ram_disk());
    let mut probe = Volume::mount(base.snapshot()).expect("mount");
    let before = probe.info();
    probe
        .write_file("/home/readme", b"lost generation")
        .expect("write");
    probe.sync().expect("sync");
    let mut media = probe.into_device();
    let target = 1 - before.slot;
    // One byte in the first inode block of the new snapshot.
    media.corrupt((angelfs::snapshot_base(target) + 1) as u64 * 8, 12);

    let mut volume = Volume::mount(media).expect("previous generation must mount");
    let info = volume.info();
    assert!(info.recovered_from_previous);
    assert_eq!(info.generation, before.generation);
    assert_eq!(info.slot, 1 - target);
    assert_eq!(volume.read_file("/home/readme").unwrap(), b"hello angelfs");
    assert!(!volume.check().clean(), "the damaged snapshot is a finding");
}
