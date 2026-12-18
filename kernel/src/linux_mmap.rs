//! Linux file-backed memory mappings: lazy page-in, copy-on-write and writeback.
//!
//! The table is independent of page tables and the VFS: [`Memory`] is the
//! small kernel surface the table calls, so the host tests run the same code
//! against a fake frame allocator and fake file store. Anonymous entries stay
//! in the same table for mprotect and munmap checks, but the anonymous mmap
//! allocation path in `process.rs` is unchanged.

use alloc::string::String;
use alloc::vec::Vec;

use crate::linux_syscall::{EACCES, EINVAL, ENOMEM, EIO};

pub const PAGE_SIZE: u64 = 4096;
pub const PROT_READ: u64 = 1;
pub const PROT_WRITE: u64 = 2;
pub const PROT_EXEC: u64 = 4;
pub const MAX_MAPS: usize = 8192;

/// A file kept by a mapping after the descriptor is closed. `size` is the
/// file length seen at mmap time; pages past it are zero-filled and writeback
/// stops at the old end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileBacking {
    pub path: String,
    pub size: u64,
    pub offset: u64,
    pub shared: bool,
    pub readable_fd: bool,
    pub writable_fd: bool,
    pub uid: u32,
    pub gid: u32,
}

/// One Linux mapping. `file == None` means an anonymous mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
    pub start: u64,
    pub end: u64,
    pub prot: u64,
    pub file: Option<FileBacking>,
}

/// Page-table and backing operations used by [`MmapTable`].
pub trait Memory {
    fn alloc_zeroed_frame(&mut self) -> Option<u64>;
    fn free_frame(&mut self, frame: u64);
    /// Physical frame mapped at this page-aligned user address.
    fn translate(&mut self, page: u64) -> Option<u64>;
    fn map_page(&mut self, va: u64, frame: u64, writable: bool, executable: bool) -> bool;
    fn unmap_page(&mut self, va: u64) -> bool;
    fn protect_page(&mut self, va: u64, writable: bool, executable: bool) -> bool;
    /// Fill a fresh frame with the file bytes at `offset`; the rest stays zero.
    fn fill_frame(&mut self, file: &FileBacking, offset: u64, frame: u64) -> Result<(), i64>;
    fn copy_frame(&mut self, from: u64, to: u64);
    /// Write `length` bytes from `frame` back to `file` at `offset`.
    fn flush_frame(
        &mut self,
        file: &FileBacking,
        offset: u64,
        frame: u64,
        length: usize,
    ) -> Result<(), i64>;
    /// Map a page of a shared in-memory file directly to its shared frame.
    fn map_shared_frame(
        &mut self,
        _file: &FileBacking,
        _offset: u64,
        _page: u64,
        _writable: bool,
        _executable: bool,
    ) -> bool {
        false
    }
    /// Drop a shared file page after munmap; shared stores keep their frame.
    fn release_shared_frame(&mut self, file: &FileBacking, frame: u64) {
        self.free_frame(frame);
    }
}

pub fn valid_prot(prot: u64) -> bool {
    prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) == 0
}

fn validate_file_prot(file: &FileBacking, prot: u64) -> Result<(), i64> {
    if !file.shared {
        if !file.readable_fd {
            return Err(EACCES);
        }
        return Ok(());
    }
    if prot & (PROT_READ | PROT_EXEC) != 0 && !file.readable_fd {
        return Err(EACCES);
    }
    if prot & PROT_WRITE != 0 && !file.writable_fd {
        return Err(EACCES);
    }
    Ok(())
}

fn align_up(length: u64) -> Option<u64> {
    length
        .checked_add(PAGE_SIZE - 1)
        .map(|value| value & !(PAGE_SIZE - 1))
}

#[derive(Clone)]
pub struct MmapTable {
    maps: Vec<Mapping>,
    free: Vec<(u64, u64)>,
}

impl MmapTable {
    pub const fn new() -> Self {
        Self {
            maps: Vec::new(),
            free: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.maps.clear();
        self.free.clear();
    }

    pub fn len(&self) -> usize {
        self.maps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.maps.is_empty()
    }

    pub fn maps(&self) -> &[Mapping] {
        &self.maps
    }

    pub fn free_ranges(&self) -> &[(u64, u64)] {
        &self.free
    }

    pub fn mapping_at(&self, address: u64) -> Option<&Mapping> {
        self.maps
            .iter()
            .find(|mapping| mapping.start <= address && address < mapping.end)
    }

    pub fn remove_exact(&mut self, start: u64, end: u64) -> Option<Mapping> {
        let index = self
            .maps
            .iter()
            .position(|mapping| mapping.start == start && mapping.end == end)?;
        Some(self.maps.remove(index))
    }

    /// Clone `mapping` for a sub-range, advancing the file offset by the
    /// moved start so lazy page-in still reads the right bytes.
    fn slice(mapping: &Mapping, start: u64, end: u64) -> Mapping {
        let mut out = mapping.clone();
        if let Some(file) = out.file.as_mut() {
            if start > mapping.start {
                file.offset = file.offset.saturating_add(start - mapping.start);
            }
        }
        out.start = start;
        out.end = end;
        out
    }

    /// Trim or drop every mapping overlapping `[start, end)` without touching
    /// page tables. MAP_FIXED replacement uses this before recording the new
    /// mapping over the same range.
    pub fn remove_range(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let mut kept: Vec<Mapping> = Vec::new();
        for mapping in &self.maps {
            if mapping.end <= start || mapping.start >= end {
                kept.push(mapping.clone());
                continue;
            }
            if mapping.start < start {
                kept.push(Self::slice(mapping, mapping.start, start));
            }
            if mapping.end > end {
                kept.push(Self::slice(mapping, end, mapping.end));
            }
        }
        self.maps = kept;
    }

    /// Record an already mapped anonymous range.
    pub fn add_anon(&mut self, start: u64, end: u64, prot: u64) -> Result<(), i64> {
        if !valid_prot(prot) || start >= end || start % PAGE_SIZE != 0 || end % PAGE_SIZE != 0 {
            return Err(EINVAL);
        }
        self.insert(Mapping {
            start,
            end,
            prot,
            file: None,
        })
    }

    /// Register a lazily paged file mapping. No frame is touched here.
    pub fn add_file(
        &mut self,
        start: u64,
        end: u64,
        prot: u64,
        file: FileBacking,
    ) -> Result<(), i64> {
        if !valid_prot(prot) || start >= end || start % PAGE_SIZE != 0 || end % PAGE_SIZE != 0 {
            return Err(EINVAL);
        }
        validate_file_prot(&file, prot)?;
        self.insert(Mapping {
            start,
            end,
            prot,
            file: Some(file),
        })
    }

    fn insert(&mut self, mapping: Mapping) -> Result<(), i64> {
        if self.maps.len() >= MAX_MAPS {
            return Err(ENOMEM);
        }
        if self
            .maps
            .iter()
            .any(|other| mapping.start < other.end && other.start < mapping.end)
        {
            return Err(ENOMEM);
        }
        self.maps.push(mapping);
        self.maps.sort_by_key(|mapping| mapping.start);
        Ok(())
    }

    /// True when every byte in `[start, end)` belongs to a mapping.
    pub fn covers(&self, start: u64, end: u64) -> bool {
        if start >= end {
            return false;
        }
        let mut cursor = start;
        while cursor < end {
            let Some(mapping) = self.mapping_at(cursor) else {
                return false;
            };
            cursor = mapping.end.min(end);
        }
        true
    }

    pub fn release_range(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        self.free.push((start, end));
        self.free.sort_by_key(|range| range.0);
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (range_start, range_end) in self.free.drain(..) {
            if let Some(last) = merged.last_mut() {
                if range_start <= last.1 {
                    if range_end > last.1 {
                        last.1 = range_end;
                    }
                    continue;
                }
            }
            merged.push((range_start, range_end));
        }
        self.free = merged;
    }

    /// First-fit reuse of an unmapped range. Returns the page-aligned start.
    pub fn take_free_range(&mut self, size: u64) -> Option<(u64, u64)> {
        if size == 0 || size % PAGE_SIZE != 0 {
            return None;
        }
        for index in 0..self.free.len() {
            let (start, end) = self.free[index];
            if end - start >= size {
                if end - start == size {
                    self.free.remove(index);
                } else {
                    self.free[index] = (start + size, end);
                }
                return Some((start, start + size));
            }
        }
        None
    }

    /// Resolve a user page fault. Returns true when the page was populated or
    /// copied and the faulting instruction can be retried.
    pub fn fault<M: Memory>(
        &mut self,
        memory: &mut M,
        address: u64,
        write: bool,
        executable: bool,
    ) -> bool {
        let Some(mapping) = self.mapping_at(address).cloned() else {
            return false;
        };
        let writable = mapping.prot & PROT_WRITE != 0;
        let executable_prot = mapping.prot & PROT_EXEC != 0;
        let readable = mapping.prot & (PROT_READ | PROT_WRITE | PROT_EXEC) != 0;
        if write && !writable {
            return false;
        }
        if executable && !executable_prot {
            return false;
        }
        if !write && !executable && !readable {
            return false;
        }
        let page = address & !(PAGE_SIZE - 1);
        if memory.translate(page).is_some() {
            // A present write fault on a private file page is copy-on-write.
            let private_file = mapping
                .file
                .as_ref()
                .map(|file| !file.shared)
                .unwrap_or(false);
            if write && private_file && writable {
                let Some(old) = memory.translate(page) else {
                    return false;
                };
                let Some(new) = memory.alloc_zeroed_frame() else {
                    return false;
                };
                memory.copy_frame(old, new);
                if !memory.map_page(page, new, true, executable_prot) {
                    memory.free_frame(new);
                    return false;
                }
                memory.free_frame(old);
                return true;
            }
            return false;
        }
        let Some(file) = mapping.file.clone() else {
            if !readable && !writable && !executable_prot {
                return false;
            }
            let Some(frame) = memory.alloc_zeroed_frame() else {
                return false;
            };
            if !memory.map_page(page, frame, writable, executable_prot) {
                memory.free_frame(frame);
                return false;
            }
            return true;
        };
        let Some(offset) = file.offset.checked_add(page - mapping.start) else {
            return false;
        };
        let map_writable = if file.shared {
            writable && file.writable_fd
        } else {
            // First write to a private page copies it immediately; first read
            // maps read-only so a later write takes the copy-on-write path.
            writable && write
        };
        if file.shared
            && memory.map_shared_frame(
                &file,
                offset,
                page,
                map_writable,
                executable_prot,
            )
        {
            return true;
        }
        let Some(frame) = memory.alloc_zeroed_frame() else {
            return false;
        };
        if memory.fill_frame(&file, offset, frame).is_err() {
            memory.free_frame(frame);
            return false;
        }
        if !memory.map_page(page, frame, map_writable, executable_prot) {
            memory.free_frame(frame);
            return false;
        }
        true
    }

    pub fn mprotect<M: Memory>(
        &mut self,
        memory: &mut M,
        address: u64,
        length: u64,
        prot: u64,
    ) -> Result<(), i64> {
        if address % PAGE_SIZE != 0 || !valid_prot(prot) {
            return Err(EINVAL);
        }
        if length == 0 {
            return Ok(());
        }
        let size = align_up(length).ok_or(ENOMEM)?;
        let end = address.checked_add(size).ok_or(ENOMEM)?;
        if !self.covers(address, end) {
            return Err(ENOMEM);
        }
        for mapping in &self.maps {
            if mapping.end <= address || mapping.start >= end {
                continue;
            }
            if let Some(file) = &mapping.file {
                validate_file_prot(file, prot)?;
            }
        }
        let mut updated: Vec<Mapping> = Vec::new();
        for mapping in &self.maps {
            if mapping.end <= address || mapping.start >= end {
                updated.push(mapping.clone());
                continue;
            }
            if mapping.start < address {
                updated.push(Self::slice(mapping, mapping.start, address));
            }
            let mut middle = Self::slice(
                mapping,
                mapping.start.max(address),
                mapping.end.min(end),
            );
            middle.prot = prot;
            updated.push(middle);
            if mapping.end > end {
                updated.push(Self::slice(mapping, end, mapping.end));
            }
        }
        if updated.len() > MAX_MAPS {
            return Err(ENOMEM);
        }
        let writable = prot & PROT_WRITE != 0;
        let executable = prot & PROT_EXEC != 0;
        let mut page = address;
        while page < end {
            if memory.translate(page).is_some()
                && !memory.protect_page(page, writable, executable)
            {
                return Err(ENOMEM);
            }
            page += PAGE_SIZE;
        }
        self.maps = updated;
        Ok(())
    }

    /// Drop every page in `[start, end)`, flush shared mappings first, split
    /// mappings at the edges, free frames and return the range to the allocator.
    pub fn munmap<M: Memory>(
        &mut self,
        memory: &mut M,
        start: u64,
        end: u64,
    ) -> Result<(), i64> {
        if start >= end || start % PAGE_SIZE != 0 || end % PAGE_SIZE != 0 {
            return Err(EINVAL);
        }
        if !self.covers(start, end) {
            return Err(EINVAL);
        }
        let mut updated: Vec<Mapping> = Vec::new();
        for mapping in &self.maps {
            if mapping.end <= start || mapping.start >= end {
                updated.push(mapping.clone());
                continue;
            }
            if mapping.start < start {
                updated.push(Self::slice(mapping, mapping.start, start));
            }
            if mapping.end > end {
                updated.push(Self::slice(mapping, end, mapping.end));
            }
        }
        if updated.len() > MAX_MAPS {
            return Err(ENOMEM);
        }
        let mut page = start;
        while page < end {
            if let Some(frame) = memory.translate(page) {
                if let Some(mapping) = self.mapping_at(page) {
                    if let Some(file) = &mapping.file {
                        if file.shared {
                            let offset = file
                                .offset
                                .checked_add(page - mapping.start)
                                .ok_or(EINVAL)?;
                            if offset < file.size {
                                let length = (file.size - offset).min(PAGE_SIZE) as usize;
                                memory.flush_frame(file, offset, frame, length)?;
                            }
                        }
                    }
                }
            }
            page += PAGE_SIZE;
        }
        let mut page = start;
        while page < end {
            if let Some(frame) = memory.translate(page) {
                let frame = frame & !(PAGE_SIZE - 1);
                let shared_file = self
                    .mapping_at(page)
                    .and_then(|mapping| mapping.file.as_ref())
                    .filter(|file| file.shared)
                    .cloned();
                if !memory.unmap_page(page) {
                    return Err(EIO);
                }
                if let Some(file) = shared_file {
                    memory.release_shared_frame(&file, frame);
                } else {
                    memory.free_frame(frame);
                }
            }
            page += PAGE_SIZE;
        }
        self.maps = updated;
        self.release_range(start, end);
        Ok(())
    }
}
