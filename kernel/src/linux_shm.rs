//! In-memory POSIX shared memory files for Linux `/dev/shm` and memfd.
//!
//! Firefox uses `shm_open` (which glibc turns into opens under `/dev/shm`)
//! plus `ftruncate` and shared `mmap` for its IPC channels. The store is a
//! small named byte arena; mappings read and flush through the same names.

use alloc::string::String;
use alloc::vec::Vec;

use crate::sync::SpinLock;

const MAX_FILES: usize = 64;
const MAX_BYTES: usize = 64 * 1024 * 1024;

struct ShmFile {
    name: String,
    data: Vec<u8>,
    frames: Vec<Option<u64>>,
    hidden: bool,
}

static FILES: SpinLock<Vec<ShmFile>> = SpinLock::new(Vec::new());

fn name_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/dev/shm/")?;
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some(rest)
}

pub fn is_dir(path: &str) -> bool {
    path == "/dev/shm" || path == "/dev/shm/"
}

pub fn is_path(path: &str) -> bool {
    name_of(path).is_some()
}

fn find_visible<'a>(files: &'a mut Vec<ShmFile>, name: &str) -> Option<&'a mut ShmFile> {
    files.iter_mut().find(|file| !file.hidden && file.name == name)
}

fn find_any<'a>(files: &'a mut Vec<ShmFile>, name: &str) -> Option<&'a mut ShmFile> {
    files.iter_mut().find(|file| file.name == name)
}

pub fn open(path: &str, create: bool, exclusive: bool, truncate: bool) -> Result<(), i64> {
    let Some(name) = name_of(path) else {
        return Err(crate::linux_syscall::ENOENT);
    };
    let hidden = name.starts_with(".memfd-");
    let mut files = FILES.lock();
    if find_visible(&mut files, name).is_some() {
        if create && exclusive {
            return Err(crate::linux_syscall::EEXIST);
        }
        let file = find_visible(&mut files, name).unwrap();
        if truncate {
            file.data.clear();
        }
        return Ok(());
    }
    if find_any(&mut files, name).is_some() {
        if !create {
            return Ok(());
        }
        let file = find_any(&mut files, name).unwrap();
        file.data.clear();
        file.hidden = hidden;
        return Ok(());
    }
    if !create {
        return Err(crate::linux_syscall::ENOENT);
    }
    if files.len() >= MAX_FILES {
        return Err(crate::linux_syscall::ENOMEM);
    }
    files.push(ShmFile {
        name: String::from(name),
        data: Vec::new(),
        frames: Vec::new(),
        hidden,
    });
    Ok(())
}

pub fn exists(path: &str) -> bool {
    let Some(name) = name_of(path) else {
        return false;
    };
    let mut files = FILES.lock();
    find_visible(&mut files, name).is_some()
}

pub fn size(path: &str) -> Option<u64> {
    let name = name_of(path)?;
    let mut files = FILES.lock();
    find_any(&mut files, name).map(|file| file.data.len() as u64)
}

fn ensure_frame(file: &mut ShmFile, page: usize) -> Result<u64, i64> {
    while file.frames.len() <= page {
        file.frames.push(None);
    }
    if let Some(frame) = file.frames[page] {
        return Ok(frame);
    }
    let frame = crate::memmap::alloc_zeroed_frame().ok_or(crate::linux_syscall::ENOMEM)?;
    let base = page * 4096;
    if base < file.data.len() {
        let amount = (file.data.len() - base).min(4096);
        // SAFETY: frame is a freshly allocated identity-mapped RAM page.
        unsafe {
            core::ptr::copy_nonoverlapping(
                file.data.as_ptr().add(base),
                frame as *mut u8,
                amount,
            );
        }
    }
    file.frames[page] = Some(frame);
    Ok(frame)
}

/// Shared physical frame for a `/dev/shm` page, allocated on first use.
pub fn shared_frame(path: &str, offset: u64) -> Result<u64, i64> {
    let name = name_of(path).ok_or(crate::linux_syscall::ENOENT)?;
    let page = (offset / 4096) as usize;
    let mut files = FILES.lock();
    let file = find_any(&mut files, name).ok_or(crate::linux_syscall::ENOENT)?;
    ensure_frame(file, page)
}

pub fn read_at(path: &str, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
    let name = name_of(path).ok_or(crate::linux_syscall::ENOENT)?;
    let mut files = FILES.lock();
    let file = find_any(&mut files, name).ok_or(crate::linux_syscall::ENOENT)?;
    let Ok(offset) = usize::try_from(offset) else {
        return Ok(0);
    };
    if offset >= file.data.len() || out.is_empty() {
        return Ok(0);
    }
    let amount = (file.data.len() - offset).min(out.len());
    let mut done = 0usize;
    while done < amount {
        let at = offset + done;
        let page = at / 4096;
        let in_page = at % 4096;
        let chunk = (4096 - in_page).min(amount - done);
        if let Some(Some(frame)) = file.frames.get(page) {
            // SAFETY: frame is identity mapped and in_page+chunk fits one page.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (frame + in_page as u64) as *const u8,
                    out.as_mut_ptr().add(done),
                    chunk,
                );
            }
        } else {
            out[done..done + chunk].copy_from_slice(&file.data[at..at + chunk]);
        }
        done += chunk;
    }
    Ok(amount)
}

pub fn write_at(path: &str, offset: u64, data: &[u8]) -> Result<usize, i64> {
    let name = name_of(path).ok_or(crate::linux_syscall::ENOENT)?;
    let offset = usize::try_from(offset).map_err(|_| crate::linux_syscall::EFBIG)?;
    let end = offset
        .checked_add(data.len())
        .ok_or(crate::linux_syscall::EFBIG)?;
    if end > MAX_BYTES {
        return Err(crate::linux_syscall::EFBIG);
    }
    let mut files = FILES.lock();
    let file = find_any(&mut files, name).ok_or(crate::linux_syscall::ENOENT)?;
    if file.data.len() < end {
        file.data.resize(end, 0);
    }
    file.data[offset..end].copy_from_slice(data);
    let mut done = 0usize;
    while done < data.len() {
        let at = offset + done;
        let page = at / 4096;
        let in_page = at % 4096;
        let chunk = (4096 - in_page).min(data.len() - done);
        if let Some(Some(frame)) = file.frames.get(page).copied() {
            // SAFETY: frame is identity mapped and in_page+chunk fits one page.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    data.as_ptr().add(done),
                    (frame + in_page as u64) as *mut u8,
                    chunk,
                );
            }
        }
        done += chunk;
    }
    Ok(data.len())
}

pub fn truncate(path: &str, length: u64) -> Result<(), i64> {
    let name = name_of(path).ok_or(crate::linux_syscall::ENOENT)?;
    let length = usize::try_from(length).map_err(|_| crate::linux_syscall::EFBIG)?;
    if length > MAX_BYTES {
        return Err(crate::linux_syscall::EFBIG);
    }
    let mut files = FILES.lock();
    let file = find_any(&mut files, name).ok_or(crate::linux_syscall::ENOENT)?;
    let old = file.data.len();
    file.data.resize(length, 0);
    if length > old {
        // Zero any existing shared frames in the newly extended tail.
        let start_page = old / 4096;
        let end_page = (length + 4095) / 4096;
        for page in start_page..end_page {
            if let Some(Some(frame)) = file.frames.get(page).copied() {
                let from = if page == start_page { old % 4096 } else { 0 };
                let to = if page + 1 == end_page {
                    let tail = length % 4096;
                    if tail == 0 { 4096 } else { tail }
                } else {
                    4096
                };
                if to > from {
                    // SAFETY: bounds are within one 4096-byte frame.
                    unsafe {
                        core::ptr::write_bytes((frame + from as u64) as *mut u8, 0, to - from);
                    }
                }
            }
        }
    }
    Ok(())
}

/// True when `frame` is owned by the shared-memory store and must not be freed
/// by a process teardown.
pub fn owns_frame(frame: u64) -> bool {
    let page = frame & !4095;
    let files = FILES.lock();
    for file in files.iter() {
        if file.frames.iter().any(|entry| *entry == Some(page)) {
            return true;
        }
    }
    false
}

pub fn unlink(path: &str) -> Result<(), i64> {
    let name = name_of(path).ok_or(crate::linux_syscall::ENOENT)?;
    let mut files = FILES.lock();
    let Some(file) = find_visible(&mut files, name) else {
        return Err(crate::linux_syscall::ENOENT);
    };
    file.hidden = true;
    Ok(())
}
