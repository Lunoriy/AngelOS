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

use angelfs::{BlockDevice, CacheStats, CheckReport, EntryInfo, Error as FsError, Volume, VolumeInfo};
use crate::block;
use crate::gpt;
use crate::sync::SpinLock;

/// First sector of the AngelFS volume inside the `AngelData` partition. The
/// legacy store owns the first 166 sectors.
pub const VOLUME_OFFSET_SECTORS: u64 = 2048;
/// Volume geometry in 4096-byte blocks: up to the AngelFS version 4 format
/// limit (32736 blocks, about 127 MiB). A smaller partition is truncated to
/// what fits.
pub const VOLUME_BLOCKS: u32 = angelfs::MAX_BLOCKS;
const SECTOR: usize = 512;

/// Block device for the AngelFS partition, addressed from the volume start.
#[derive(Clone, Copy)]
pub struct AhciDisk {
    base: u64,
    sectors: u64,
}

impl AhciDisk {
    fn new(base: u64, sectors: u64) -> Self {
        Self { base, sectors }
    }
}

impl BlockDevice for AhciDisk {
    fn sector_count(&self) -> u64 {
        self.sectors
    }

    fn read_sector(&mut self, lba: u64, out: &mut [u8]) -> Result<(), FsError> {
        if out.len() != SECTOR || lba >= self.sectors {
            return Err(FsError::Io);
        }
        let mut sector = [0u8; SECTOR];
        if !block::read_sector(block::boot_device(), self.base + lba, &mut sector) {
            return Err(FsError::Io);
        }
        out.copy_from_slice(&sector);
        Ok(())
    }

    fn write_sector(&mut self, lba: u64, data: &[u8]) -> Result<(), FsError> {
        if data.len() != SECTOR || lba >= self.sectors {
            return Err(FsError::Io);
        }
        let mut sector = [0u8; SECTOR];
        sector.copy_from_slice(data);
        if !block::write_sector(block::boot_device(), self.base + lba, &sector) {
            return Err(FsError::Io);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), FsError> {
        if block::boot_read_only() {
            // Nothing was written on read-only media, so there is nothing to
            // flush and unmount stays possible.
            return Ok(());
        }
        block::flush(block::boot_device()).map_err(|_| FsError::Io)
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
    match Volume::mount_with_clock(disk, || {
        let unix = crate::clock::now().unix();
        if unix < 0 {
            0
        } else {
            unix as u64
        }
    }) {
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

/// Flush the mounted volume to its backing device without detaching it.
pub fn flush() -> Result<(), &'static str> {
    with_volume(&|volume| volume.sync())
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

/// Flush dirty pages and metadata when a volume is mounted. Shutdown, reboot,
/// `fsync(74)` and the background flusher use this entry point.
pub fn sync() -> Result<(), &'static str> {
    let mut state = STATE.lock();
    match state.volume.as_mut() {
        Some(volume) => match volume.sync() {
            Ok(()) => {
                state.error = "ok";
                Ok(())
            }
            Err(error) => {
                let reason = reason(error);
                state.error = reason;
                Err(reason)
            }
        },
        None => Ok(()),
    }
}

/// Periodic write-back hook called by the kernel flusher thread.
pub fn flush_background() {
    let mut state = STATE.lock();
    if let Some(volume) = state.volume.as_mut() {
        if volume.has_pending() {
            if let Err(error) = volume.sync() {
                state.error = reason(error);
            }
        }
    }
}

pub fn cache_stats() -> Option<CacheStats> {
    let state = STATE.lock();
    state.volume.as_ref().map(|volume| volume.cache_stats())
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

/// One directory of the mounted volume, sorted by name. This is the call the
/// Files window uses: it reads the directory block and nothing else.
pub fn list(path: &str) -> Result<Vec<EntryInfo>, &'static str> {
    with_volume(&|volume| volume.list(path))
}

/// One node of the mounted volume, without reading its data.
pub fn stat(path: &str) -> Result<EntryInfo, &'static str> {
    with_volume(&|volume| volume.stat(path))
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

/// Read part of a file block-wise without loading the rest of it.
pub fn read_at(path: &str, offset: usize, out: &mut [u8]) -> Result<usize, &'static str> {
    let mut state = STATE.lock();
    match state.volume.as_mut() {
        Some(volume) => match volume.read_at(path, offset, out) {
            Ok(amount) => Ok(amount),
            Err(error) => {
                let reason = reason(error);
                state.error = reason;
                Err(reason)
            }
        },
        None => Err("no AngelFS volume is mounted"),
    }
}

pub fn create_file(path: &str, uid: u32, gid: u32, mode: u16) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
    with_volume(&|volume| volume.create_file(path, uid, gid, mode).map(|_| ()))
}

pub fn mkdir(path: &str, uid: u32, gid: u32, mode: u16) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
    with_volume(&|volume| volume.mkdir(path, uid, gid, mode).map(|_| ()))
}

pub fn chmod(path: &str, mode: u16) -> Result<(), &'static str> {
    with_volume(&|volume| volume.chmod(path, mode))
}

pub fn chown(path: &str, uid: Option<u32>, gid: Option<u32>) -> Result<(), &'static str> {
    with_volume(&|volume| volume.chown(path, uid, gid))
}

pub fn write_file(path: &str, data: &[u8]) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
    with_volume(&|volume| volume.write_file(path, data))
}

/// Overwrite part of a file. Existing blocks that are not touched stay in
/// place, so the call does not need a second copy of the whole file.
pub fn write_at(path: &str, offset: usize, data: &[u8]) -> Result<(), &'static str> {
    with_volume(&|volume| volume.write_at(path, offset, data))
}

/// Append to a file; only the new tail is allocated.
pub fn append_file(path: &str, data: &[u8]) -> Result<(), &'static str> {
    with_volume(&|volume| volume.append_file(path, data))
}

/// Set the length of a file. Pending pages of that inode are dropped and
/// growth is zero-filled.
pub fn truncate(path: &str, length: usize) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
    with_volume(&|volume| volume.truncate(path, length))
}

/// Move or rename one path inside the mounted volume.
pub fn rename(from: &str, to: &str) -> Result<(), &'static str> {
    with_volume(&|volume| volume.rename(from, to))
}

pub fn unlink(path: &str) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
    with_volume(&|volume| volume.unlink(path))
}

pub fn rmdir(path: &str) -> Result<(), &'static str> {
    if block::boot_read_only() {
        return Err("read-only media (CD-ROM)");
    }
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
