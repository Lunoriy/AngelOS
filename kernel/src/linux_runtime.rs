//! Read-only Linux runtime files on the boot disk's LinuxRuntime partition.
//! The index is resident; file data is read by offset from the block device.

use alloc::{string::String, vec::Vec};

use crate::{block, gpt, linux_syscall as linux, sync::SpinLock};

pub const PREFIX: &str = "/linux";
pub const FIREFOX: &str = "/linux/firefox/firefox-esr";
pub const INTERPRETER: &str = "/linux/lib/ld-linux-x86-64.so.2";
pub const LIBRARY_PATH: &[u8] = b"LD_LIBRARY_PATH=/linux/lib:/linux/firefox";
/// Environment passed to Firefox. HOME/TMPDIR point at writable VFS
/// directories; the MOZ_DISABLE_* switches keep Gecko from requiring kernel
/// features AngelOS does not provide yet.
pub const ENVIRONMENT: &[&[u8]] = &[
    LIBRARY_PATH,
    b"HOME=/root",
    b"TMPDIR=/tmp",
    b"PATH=/bin:/usr/bin",
    b"MOZ_DISABLE_CONTENT_SANDBOX=1",
    b"MOZ_DISABLE_GMP_SANDBOX=1",
    b"MOZ_DISABLE_RDD_SANDBOX=1",
    b"MOZ_DISABLE_SOCKET_PROCESS_SANDBOX=1",
    b"MOZ_DISABLE_UTILITY_SANDBOX=1",
    b"MOZ_DISABLE_GPU_SANDBOX=1",
    b"MOZ_CRASHREPORTER=0",
];
const SECTOR: usize = 512;
const RECORD_BYTES: usize = 256;
const MAX_RECORDS: usize = 4096;

struct Entry {
    path: String,
    start: u64,
    len: u64,
}

struct Runtime {
    device: block::Device,
    entries: Vec<Entry>,
}

static RUNTIME: SpinLock<Option<Runtime>> = SpinLock::new(None);

fn word(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

fn read_sector(device: block::Device, lba: u64, sector: &mut [u8; SECTOR]) -> Result<(), i64> {
    block::read(device, lba, sector).map_err(|_| linux::EIO)
}

fn read_runtime() -> Result<Runtime, i64> {
    let partition = gpt::find_name("LinuxRuntime").ok_or(linux::ENOENT)?;
    let device = block::boot_device();
    let mut sector = [0; SECTOR];
    read_sector(device, partition.first_lba, &mut sector)?;
    if &sector[..8] != b"ANGRLNX1" {
        return Err(linux::EINVAL);
    }
    let count = usize::try_from(word(&sector, 8)).map_err(|_| linux::EINVAL)?;
    if count == 0 || count > MAX_RECORDS {
        return Err(linux::EINVAL);
    }
    let data_start = 1 + (count * RECORD_BYTES).div_ceil(SECTOR) as u64;
    let sectors = partition.last_lba - partition.first_lba + 1;
    if data_start > sectors {
        return Err(linux::EINVAL);
    }

    let mut entries: Vec<Entry> = Vec::new();
    entries.try_reserve_exact(count).map_err(|_| linux::ENOMEM)?;
    for index in 0..count {
        let offset = index * RECORD_BYTES;
        if offset % SECTOR == 0 {
            read_sector(device, partition.first_lba + 1 + (offset / SECTOR) as u64, &mut sector)?;
        }
        let start = offset % SECTOR;
        let record = &sector[start..start + RECORD_BYTES];
        let relative_lba = word(record, 0);
        let len = word(record, 8);
        if relative_lba < data_start || relative_lba > sectors
            || len.div_ceil(SECTOR as u64) > sectors - relative_lba
        {
            return Err(linux::EINVAL);
        }
        let name = &record[16..];
        let end = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
        let path = core::str::from_utf8(&name[..end]).map_err(|_| linux::EINVAL)?;
        if !owns_path(path) || path == PREFIX || !path.split('/').skip(1)
            .all(|part| !matches!(part, "" | "." | ".."))
            || entries.last().is_some_and(|entry| entry.path.as_str() >= path)
        {
            return Err(linux::EINVAL);
        }
        entries.push(Entry { path: String::from(path), start: partition.first_lba + relative_lba, len });
    }
    Ok(Runtime { device, entries })
}

pub fn mount() -> Result<usize, i64> {
    let mut runtime = RUNTIME.lock();
    if runtime.is_none() {
        *runtime = Some(read_runtime()?);
    }
    Ok(runtime.as_ref().unwrap().entries.len())
}

pub fn owns_path(path: &str) -> bool {
    path == PREFIX || path.starts_with("/linux/")
}

fn canonical(path: &str) -> Option<String> {
    if !owns_path(path) {
        return None;
    }
    let mut name = String::from(PREFIX);
    for part in path[PREFIX.len()..].split('/') {
        match part {
            "" | "." => {}
            ".." => {
                let slash = name.rfind('/')?;
                if slash < PREFIX.len() {
                    return None;
                }
                name.truncate(slash);
            }
            component => {
                name.push('/');
                name.push_str(component);
            }
        }
    }
    Some(name)
}

impl Runtime {
    fn file(&self, path: &str) -> Result<(usize, &Entry), usize> {
        self.entries.binary_search_by(|entry| entry.path.as_str().cmp(path))
            .map(|index| (index, &self.entries[index]))
    }
}

pub fn stat(path: &str) -> Result<linux::Stat, i64> {
    let name = canonical(path).ok_or(linux::ENOENT)?;
    let mounted = RUNTIME.lock();
    let runtime = mounted.as_ref().ok_or(linux::ENOENT)?;
    let (ino, size, mode) = match runtime.file(&name) {
        Ok((index, entry)) => (index as u64 + 2, entry.len, linux::S_IFREG | 0o555),
        Err(_) => {
            let mut prefix = name;
            prefix.push('/');
            // The exact search can stop before siblings that sort ahead of
            // the slash, so look up the directory prefix itself.
            let index = runtime.entries.partition_point(|entry| entry.path < prefix);
            if !runtime.entries.get(index).is_some_and(|entry| entry.path.starts_with(&prefix)) {
                return Err(linux::ENOENT);
            }
            ((index as u64 + 2) | (1 << 32), 0, linux::S_IFDIR | 0o555)
        }
    };
    Ok(linux::Stat {
        dev: 1, ino, mode, size: size as i64, nlink: 1,
        blksize: 4096, blocks: size.div_ceil(SECTOR as u64) as i64,
        ..linux::Stat::default()
    })
}

pub fn read_at(path: &str, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
    let name = canonical(path).ok_or(linux::ENOENT)?;
    let mounted = RUNTIME.lock();
    let runtime = mounted.as_ref().ok_or(linux::ENOENT)?;
    let (_, entry) = runtime.file(&name).map_err(|_| linux::ENOENT)?;
    let total = entry.len.saturating_sub(offset).min(out.len() as u64) as usize;
    let mut sector = [0; SECTOR];
    let mut done = 0;
    while done < total {
        let position = offset + done as u64;
        let within = position as usize % SECTOR;
        let amount = (total - done).min(SECTOR - within);
        read_sector(runtime.device, entry.start + position / SECTOR as u64, &mut sector)?;
        out[done..done + amount].copy_from_slice(&sector[within..within + amount]);
        done += amount;
    }
    Ok(done)
}

pub fn read_image(path: &str) -> Result<Vec<u8>, i64> {
    let size = stat(path)?.size as usize;
    if size > 16 * 1024 * 1024 {
        return Err(linux::EFBIG);
    }
    let mut image = Vec::new();
    image.try_reserve_exact(size).map_err(|_| linux::ENOMEM)?;
    image.resize(size, 0);
    if read_at(path, 0, &mut image)? != size {
        return Err(linux::EIO);
    }
    Ok(image)
}
