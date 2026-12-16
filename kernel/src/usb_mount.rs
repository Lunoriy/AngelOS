//! ANGEL USB MOUNT — the first partition of a stick as a read-only path.
//!
//! `mount usb` reads the GPT at the start of the stick, takes the first
//! partition that carries a type GUID, parses its FAT32 boot sector with the
//! same reader the installer uses (`kernel/src/installer_plan.rs`) and
//! publishes the volume at `/usb`. `vfs::list`, `vfs::stat` and `vfs::read_file`
//! ask this module first, so `ls /usb` and `cat /usb/NAME.TXT` work without a
//! second filesystem implementation.
//!
//! Nothing here writes. There is no create, write, rename or remove call, and
//! the volume is only readable while the stick stays in the port: there is no
//! hot-plug and no unmount marker on the medium, so a reboot forgets the mount.

use alloc::string::String;
use alloc::vec::Vec;

use crate::block;
use crate::gpt;
use crate::installer::plan::{self, SectorReader};
use crate::sync::SpinLock;
use crate::xhci::usb_storage;
use crate::vfs;

pub const MOUNT_POINT: &str = "/usb";
const SECTOR: usize = plan::SECTOR_BYTES;
/// One directory listing is bounded: a FAT32 root with more entries than this
/// is listed in part rather than copied into the heap without a limit.
const MAX_ENTRIES: usize = 32;

#[derive(Clone, Copy)]
pub struct Info {
    pub partition: u32,
    pub first_lba: u64,
    pub last_lba: u64,
    pub fat_lba: u64,
    pub data_lba: u64,
    pub clusters: u32,
    pub sectors_per_cluster: u32,
    pub total_sectors: u32,
    /// Recognised partition type from `gpt::type_name`, for the log line.
    pub kind: &'static str,
}

struct State {
    volume: Option<plan::FatVolume>,
    partition: Option<plan::Partition>,
    info: Option<Info>,
    error: &'static str,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    volume: None,
    partition: None,
    info: None,
    error: "not mounted",
});

/// Sector reader over the stick. The GPT and the FAT32 reader only need this,
/// which is why they do not know that the device is USB.
struct UsbSource;

impl plan::SectorReader for UsbSource {
    fn read(&mut self, lba: u64, out: &mut [u8; SECTOR]) -> bool {
        block::read_sector(block::Device::Usb, lba, out)
    }
}

pub fn mounted() -> bool {
    STATE.lock().volume.is_some()
}

pub fn mount_point() -> &'static str {
    MOUNT_POINT
}

pub fn info() -> Option<Info> {
    STATE.lock().info
}

pub fn last_error() -> &'static str {
    STATE.lock().error
}

/// Read the primary GPT through the stick and return its first partition.
fn first_partition() -> Result<(plan::Partition, [u8; SECTOR]), &'static str> {
    let mut source = UsbSource;
    let mut header = [0u8; SECTOR];
    if !source.read(1, &mut header) {
        return Err("GPT header sector unreadable");
    }
    let mut table = [0u8; plan::GPT_TABLE_BYTES];
    let mut sector = 0usize;
    while sector < plan::GPT_TABLE_SECTORS {
        let mut data = [0u8; SECTOR];
        if !source.read(2 + sector as u64, &mut data) {
            return Err("partition-entry sector unreadable");
        }
        let offset = sector * SECTOR;
        table[offset..offset + SECTOR].copy_from_slice(&data);
        sector += 1;
    }
    let partition =
        plan::first_partition(&header, &table).map_err(|error| error.reason())?;
    let mut bpb = [0u8; SECTOR];
    if !source.read(partition.first_lba, &mut bpb) {
        return Err("partition boot sector unreadable");
    }
    Ok((partition, bpb))
}

/// Mount the first partition of the stick at `/usb`. The volume must be FAT32;
/// anything else is refused with the reason, not guessed at.
pub fn mount() -> Result<Info, &'static str> {
    let mut state = STATE.lock();
    if state.volume.is_some() {
        return Err("a USB stick is already mounted at /usb");
    }
    if !usb_storage::present() {
        state.error = "no USB mass storage device";
        return Err(state.error);
    }
    let (partition, bpb) = match first_partition() {
        Ok(result) => result,
        Err(error) => {
            state.error = error;
            return Err(error);
        }
    };
    let Some(volume) = plan::parse_fat(&bpb, partition.first_lba) else {
        state.error = "the first partition is not a FAT32 volume this reader understands";
        return Err(state.error);
    };
    let info = Info {
        partition: 0,
        first_lba: partition.first_lba,
        last_lba: partition.last_lba,
        fat_lba: volume.fat_lba,
        data_lba: volume.data_lba,
        clusters: volume.clusters,
        sectors_per_cluster: volume.spc,
        total_sectors: volume.total_sectors,
        kind: gpt::type_name(&partition.type_guid),
    };
    state.volume = Some(volume);
    state.partition = Some(partition);
    state.info = Some(info);
    state.error = "ok";
    Ok(info)
}

/// Drop the mount. Nothing is written, so there is nothing to flush.
pub fn unmount() -> Result<(), &'static str> {
    let mut state = STATE.lock();
    if state.volume.take().is_none() {
        return Err("no USB stick is mounted");
    }
    state.partition = None;
    state.info = None;
    state.error = "not mounted";
    Ok(())
}

/// Path below the mount point, or `None` when `path` is outside it. `.` and
/// `..` are refused rather than resolved: a read-only window does not need
/// them, and refusing them keeps the FAT32 reader away from paths it cannot
/// express anyway.
fn below(path: &str) -> Option<&str> {
    if path == MOUNT_POINT {
        return Some("");
    }
    let rest = path.strip_prefix(MOUNT_POINT)?.strip_prefix('/')?;
    if rest.is_empty() {
        return Some("");
    }
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
    }
    Some(rest)
}

fn entry_name(name: &[u8; 11]) -> String {
    let mut text = String::new();
    for byte in &name[..8] {
        if *byte == b' ' || *byte == 0 {
            break;
        }
        text.push(*byte as char);
    }
    let mut extension = String::new();
    for byte in &name[8..11] {
        if *byte == b' ' || *byte == 0 {
            break;
        }
        extension.push(*byte as char);
    }
    if !extension.is_empty() {
        text.push('.');
        text.push_str(&extension);
    }
    text
}

fn node(name: String, is_dir: bool, size: usize) -> vfs::Entry {
    // The stick owns its inode numbers; the VFS only uses this value for
    // display, and a read-only window has no stable number to offer.
    vfs::Entry {
        ino: 0,
        parent: 0,
        name,
        uid: 0,
        gid: 0,
        mode: if is_dir { 0o555 } else { 0o444 },
        children: 0,
        size,
        is_dir,
        created: 0,
        modified: 0,
        accessed: 0,
    }
}

/// Directory listing for `path`. `None` means the path is not below the mount
/// point, so the VFS answers for it instead.
pub fn list(path: &str) -> Option<Result<Vec<vfs::Entry>, &'static str>> {
    let relative = below(path)?;
    let state = STATE.lock();
    let volume = state.volume?;
    let mut source = UsbSource;
    let cluster = if relative.is_empty() {
        plan::FAT_ROOT_CLUSTER
    } else {
        match plan::open_dir(&volume, &mut source, relative) {
            Some(cluster) => cluster,
            None => return Some(Err("directory does not exist on the stick")),
        }
    };
    let mut entries = [plan::DirEntry {
        name: [0; 11],
        attr: 0,
        cluster: 0,
        size: 0,
    }; MAX_ENTRIES];
    let count = plan::read_dir(&volume, &mut source, cluster, &mut entries);
    let mut result = Vec::new();
    for entry in entries.iter().take(count) {
        result.push(node(
            entry_name(&entry.name),
            entry.attr & 0x10 != 0,
            entry.size as usize,
        ));
    }
    result.sort_by(|left, right| left.name.cmp(&right.name));
    Some(Ok(result))
}

/// One entry of the mounted volume, or `None` when the path is not below the
/// mount point.
pub fn stat(path: &str) -> Option<vfs::Entry> {
    let relative = below(path)?;
    let state = STATE.lock();
    let volume = state.volume?;
    if relative.is_empty() {
        return Some(node(String::from("usb"), true, 0));
    }
    let mut source = UsbSource;
    if plan::open_dir(&volume, &mut source, relative).is_some() {
        let name = relative.rsplit('/').next().unwrap_or(relative);
        return Some(node(String::from(name), true, 0));
    }
    let entry = plan::open_path(&volume, &mut source, relative)?;
    let name = relative.rsplit('/').next().unwrap_or(relative);
    Some(node(String::from(name), false, entry.size as usize))
}

/// File contents from the mounted volume. `None` when the path is not below the
/// mount point.
pub fn read_file(path: &str) -> Option<Result<Vec<u8>, &'static str>> {
    let relative = below(path)?;
    if relative.is_empty() {
        return Some(Err("is a directory"));
    }
    let state = STATE.lock();
    let volume = state.volume?;
    let mut source = UsbSource;
    let Some(entry) = plan::open_path(&volume, &mut source, relative) else {
        return Some(Err("file does not exist on the stick"));
    };
    let mut data = Vec::new();
    data.resize(entry.size as usize, 0u8);
    if plan::read_file(&volume, &mut source, &entry, &mut data).is_err() {
        return Some(Err("the stick could not be read"));
    }
    Some(Ok(data))
}
