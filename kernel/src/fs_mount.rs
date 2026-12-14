//! ANGELFS MOUNT — kernel side of the AngelFS volume.
//!
//! AngelFS itself lives in `libs/angelfs`, which knows nothing about AHCI or
//! NVMe. This module adapts the block layer to the `BlockDevice` trait, owns
//! the one mounted volume, and exposes the small operation set that
//! `vfs.rs` uses for paths below a mount point.
//!
//! The volume lives at a fixed offset inside the `AngelData` GPT partition:
//! sectors 0..165 of that partition stay reserved for the legacy `ANGELDIR`,
//! `ANGELUSR` and `ANGELFIL` store, and AngelFS starts at sector 2048 (1 MiB).
//! Nothing here formats a disk on its own; `format` is an explicit shell
//! command and the boot path only reads the superblock slots.

use alloc::string::String;
use alloc::vec::Vec;

use angelfs::{BlockDevice, CheckReport, EntryInfo, Error as FsError, Volume, VolumeInfo};
use crate::block;
use crate::gpt;
use crate::sync::SpinLock;

/// First sector of the AngelFS volume inside the `AngelData` partition. The
/// legacy store owns the first 166 sectors.
pub const VOLUME_OFFSET_SECTORS: u64 = 2048;
/// Volume geometry in 4096-byte blocks (16 MiB). A smaller partition is
/// truncated to what fits.
pub const VOLUME_BLOCKS: u32 = 4096;
const SECTOR: usize = 512;

/// Why a write through the mount failed. A refused address keeps its numbers so
/// the shell can show them; every other failure stays a constant sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Reason(&'static str),
    OutOfRange { lba: u64, count: u32, capacity: u64 },
}

impl Error {
    /// One constant sentence for `last_error`, which cannot hold numbers.
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Reason(text) => text,
            Self::OutOfRange { .. } => "block address outside the device",
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Reason(text) => f.write_str(text),
            Self::OutOfRange { lba, count, capacity } => write!(
                f,
                "out of range (lba {}, {} sectors, capacity {})",
                lba, count, capacity
            ),
        }
    }
}

impl From<&'static str> for Error {
    fn from(text: &'static str) -> Self {
        Self::Reason(text)
    }
}

/// A block error keeps its range numbers; every other driver failure is I/O.
fn map_block_error(error: block::Error) -> FsError {
    match error {
        block::Error::OutOfRange { lba, count, capacity } => {
            FsError::OutOfRange { lba, count, capacity }
        }
        _ => FsError::Io,
    }
}

/// AngelFS reports a refused block in volume sectors. The shell line names the
/// device, so the volume offset and the clamped end are added back here.
fn translate(error: FsError, base_lba: u64) -> Error {
    match error {
        FsError::OutOfRange { lba, count, capacity } => Error::OutOfRange {
            lba: base_lba.saturating_add(lba),
            count,
            // Zero means "no capacity at all"; it stays zero rather than
            // becoming the volume offset.
            capacity: if capacity == 0 {
                0
            } else {
                base_lba.saturating_add(capacity)
            },
        },
        other => Error::Reason(other.reason()),
    }
}

/// Block device for the AngelFS partition, addressed from the volume start.
#[derive(Clone, Copy)]
pub struct AhciDisk {
    base: u64,
    sectors: u64,
}

impl AhciDisk {
    /// A volume may only address sectors the whole device really has. When the
    /// block layer knows the capacity, the partition is clamped to it, so
    /// AngelFS refuses a block that would leave the device before the first of
    /// its eight sectors is written. An unknown capacity is left alone here;
    /// the block layer then refuses the first sector instead.
    fn new(base: u64, sectors: u64) -> Self {
        let capacity = block::info(block::Device::Ahci).sectors;
        let sectors = if capacity == 0 {
            sectors
        } else {
            sectors.min(capacity.saturating_sub(base))
        };
        Self { base, sectors }
    }
}

impl BlockDevice for AhciDisk {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), FsError> {
        if out.len() != SECTOR {
            return Err(FsError::Io);
        }
        if lba >= self.sectors {
            return Err(FsError::OutOfRange {
                lba,
                count: 1,
                capacity: self.sectors,
            });
        }
        let mut sector = [0u8; SECTOR];
        match block::read(block::Device::Ahci, self.base + lba, &mut sector) {
            Ok(()) => {
                out.copy_from_slice(&sector);
                Ok(())
            }
            Err(error) => Err(map_block_error(error)),
        }
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), FsError> {
        if data.len() != SECTOR {
            return Err(FsError::Io);
        }
        if lba >= self.sectors {
            return Err(FsError::OutOfRange {
                lba,
                count: 1,
                capacity: self.sectors,
            });
        }
        let mut sector = [0u8; SECTOR];
        sector.copy_from_slice(data);
        block::write(block::Device::Ahci, self.base + lba, &sector).map_err(map_block_error)
    }

    fn flush(&mut self) -> Result<(), FsError> {
        block::flush(block::Device::Ahci).map_err(|_| FsError::Io)
    }
}

struct State {
    volume: Option<Volume<AhciDisk>>,
    base_lba: u64,
    blocks: u32,
    error: &'static str,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    volume: None,
    base_lba: 0,
    blocks: 0,
    error: "not mounted",
});

fn reason(error: FsError) -> &'static str {
    error.reason()
}

/// Locate the volume inside the `AngelData` partition. `None` means the
/// partition or the room after the legacy store is missing.
fn locate() -> Option<(u64, u64, u32)> {
    let partition = gpt::find_name("AngelData")?;
    if partition.last_lba < partition.first_lba {
        return None;
    }
    let total = partition.last_lba - partition.first_lba + 1;
    if total <= VOLUME_OFFSET_SECTORS + 64 {
        return None;
    }
    let sectors = total - VOLUME_OFFSET_SECTORS;
    let blocks = (sectors / 8).min(VOLUME_BLOCKS as u64) as u32;
    if blocks < angelfs::MIN_BLOCKS {
        return None;
    }
    Some((partition.first_lba + VOLUME_OFFSET_SECTORS, sectors, blocks))
}

/// Read the two superblock slots and report what the boot log can say without
/// mounting: present, versions, generation.
pub fn probe() -> &'static str {
    let Some((base, sectors, _)) = locate() else {
        return "no AngelData partition with room for a volume";
    };
    let mut disk = AhciDisk::new(base, sectors);
    let mut slot_a = [0u8; SECTOR];
    let mut slot_b = [0u8; SECTOR];
    if disk.read_sector(0, &mut slot_a).is_err() || disk.read_sector(8, &mut slot_b).is_err() {
        return "AngelFS superblock slots unreadable";
    }
    if slot_a[..8] != angelfs::MAGIC && slot_b[..8] != angelfs::MAGIC {
        return "no AngelFS volume (run 'angelfs format')";
    }
    "AngelFS volume present (mount with 'angelfs mount /mnt')"
}

/// Format the volume. This is destructive and only runs from the shell. The
/// fresh volume is mounted once to validate it, then left unmounted so the
/// caller has to mount it explicitly.
pub fn format() -> Result<(VolumeInfo, u64, u32), &'static str> {
    let Some((base, sectors, blocks)) = locate() else {
        return Err("no AngelData partition with room for a volume");
    };
    let mut state = STATE.lock();
    if state.volume.is_some() {
        return Err("unmount the volume before formatting it");
    }
    let mut disk = AhciDisk::new(base, sectors);
    angelfs::Volume::format(&mut disk, blocks).map_err(reason)?;
    let volume = Volume::mount(disk).map_err(reason)?;
    let info = volume.info();
    state.error = "not mounted";
    Ok((info, base, blocks))
}

/// Mount the volume. A damaged volume is refused with the reason from the
/// library; the mount point itself is a VFS concern (`vfs::mount_angelfs`).
pub fn mount() -> Result<VolumeInfo, &'static str> {
    let Some((base, sectors, blocks)) = locate() else {
        return Err("no AngelData partition with room for a volume");
    };
    let mut state = STATE.lock();
    if state.volume.is_some() {
        state.error = "an AngelFS volume is already mounted";
        return Err(state.error);
    }
    let disk = AhciDisk::new(base, sectors);
    match Volume::mount(disk) {
        Ok(volume) => {
            let info = volume.info();
            state.base_lba = base;
            state.blocks = blocks;
            state.error = "ok";
            state.volume = Some(volume);
            Ok(info)
        }
        Err(error) => {
            state.error = error.reason();
            Err(state.error)
        }
    }
}

/// Flush and drop the mounted volume.
pub fn unmount() -> Result<(), &'static str> {
    let mut state = STATE.lock();
    let Some(mut volume) = state.volume.take() else {
        return Err("no AngelFS volume is mounted");
    };
    let result = volume.sync().map_err(|error| {
        state.error = error.reason();
        state.error
    });
    if result.is_err() {
        // The volume is already detached; a failed final flush is reported and
        // the data stays as committed by the last successful commit.
        return result;
    }
    state.error = "not mounted";
    Ok(())
}

pub fn mounted() -> bool {
    STATE.lock().volume.is_some()
}

pub fn info() -> Option<(VolumeInfo, u64, u32)> {
    let state = STATE.lock();
    state
        .volume
        .as_ref()
        .map(|volume| (volume.info(), state.base_lba, state.blocks))
}

pub fn last_error() -> &'static str {
    STATE.lock().error
}

/// Run one closure against the mounted volume.
fn with_volume<T>(f: &dyn Fn(&mut Volume<AhciDisk>) -> Result<T, FsError>) -> Result<T, &'static str> {
    let mut state = STATE.lock();
    match state.volume.as_mut() {
        Some(volume) => f(volume).map_err(|error| {
            state.error = error.reason();
            state.error
        }),
        None => Err("no AngelFS volume is mounted"),
    }
}

/// Files and directories of the mounted volume, sorted by path.
pub fn tree() -> Result<Vec<(String, EntryInfo)>, &'static str> {
    let state = STATE.lock();
    match state.volume.as_ref() {
        Some(volume) => Ok(volume.tree()),
        None => Err("no AngelFS volume is mounted"),
    }
}

pub fn read_file(path: &str) -> Result<Vec<u8>, &'static str> {
    with_volume(&|volume| volume.read_file(path))
}

pub fn create_file(path: &str, uid: u32, gid: u32, mode: u16) -> Result<(), &'static str> {
    with_volume(&|volume| volume.create_file(path, uid, gid, mode).map(|_| ()))
}

pub fn mkdir(path: &str, uid: u32, gid: u32, mode: u16) -> Result<(), &'static str> {
    with_volume(&|volume| volume.mkdir(path, uid, gid, mode).map(|_| ()))
}

/// Write a file. This is the one mount operation that reports a refused block
/// address, because a write is where a wrong geometry shows up first.
pub fn write_file(path: &str, data: &[u8]) -> Result<(), Error> {
    let mut state = STATE.lock();
    let base = state.base_lba;
    let result = match state.volume.as_mut() {
        Some(volume) => volume.write_file(path, data).map_err(|error| translate(error, base)),
        None => Err(Error::Reason("no AngelFS volume is mounted")),
    };
    if let Err(error) = &result {
        state.error = error.summary();
    }
    result
}

pub fn unlink(path: &str) -> Result<(), &'static str> {
    with_volume(&|volume| volume.unlink(path))
}

pub fn rmdir(path: &str) -> Result<(), &'static str> {
    with_volume(&|volume| volume.rmdir(path))
}

/// Offline checker. It reads the partition through a fresh device, so it works
/// whether or not the volume is mounted, and never writes.
pub fn fsck() -> Result<CheckReport, &'static str> {
    let Some((base, sectors, _)) = locate() else {
        return Err("no AngelData partition with room for a volume");
    };
    let mut disk = AhciDisk::new(base, sectors);
    Ok(angelfs::check(&mut disk))
}

/// In-kernel self-test over a RAM image. Never touches the disk.
pub fn self_test() -> (usize, usize) {
    angelfs::selftest::run()
}
