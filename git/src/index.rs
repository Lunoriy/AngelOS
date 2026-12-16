//! Git index version 2 parsing and serialization.
//!
//! Layout per entry (all integers big endian):
//! 0..4 ctime seconds, 4..8 ctime ns, 8..12 mtime seconds, 12..16 mtime ns,
//! 16..20 dev, 20..24 ino, 24..28 mode, 28..32 uid, 32..36 gid, 36..40 size,
//! 40..60 object id, 60..62 flags, 62.. path, NUL padding to an 8-byte multiple.
//! The file ends with a 20-byte SHA-1 over everything before it.

use alloc::string::String;
use alloc::vec::Vec;

use crate::sha1;
use crate::GitError;

pub const HEADER_SIZE: usize = 12;
pub const ENTRY_FIXED_SIZE: usize = 62;
pub const TRAILER_SIZE: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub path: String,
    pub oid: [u8; 20],
    pub ctime_seconds: u32,
    pub ctime_nanos: u32,
    pub mtime_seconds: u32,
    pub mtime_nanos: u32,
    pub dev: u32,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
}

impl IndexEntry {
    /// On-disk entry length for `path_len` bytes, including one or more NULs.
    pub fn on_disk_size(path_len: usize) -> usize {
        (ENTRY_FIXED_SIZE + path_len + 8) & !7
    }
}

pub fn parse(data: &[u8]) -> Result<Vec<IndexEntry>, GitError> {
    if data.len() < HEADER_SIZE + TRAILER_SIZE {
        return Err(GitError::InvalidIndex);
    }
    if &data[0..4] != b"DIRC" {
        return Err(GitError::InvalidIndex);
    }
    let version = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    if version != 2 {
        return Err(GitError::InvalidIndex);
    }
    let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let body_end = data.len() - TRAILER_SIZE;
    let digest = sha1::sha1(&data[..body_end]);
    if digest != data[body_end..] {
        return Err(GitError::InvalidIndex);
    }
    let max_entries = (body_end - HEADER_SIZE) / IndexEntry::on_disk_size(0);
    if count > max_entries {
        return Err(GitError::InvalidIndex);
    }

    let mut entries = Vec::with_capacity(count);
    let mut pos = HEADER_SIZE;
    let mut index = 0usize;
    while index < count {
        if pos + ENTRY_FIXED_SIZE > body_end {
            return Err(GitError::InvalidIndex);
        }
        let entry = &data[pos..];
        let flags = u16::from_be_bytes([entry[60], entry[61]]);
        if flags & 0xC000 != 0 {
            return Err(GitError::InvalidIndex);
        }
        let name_len = (flags & 0x0FFF) as usize;
        if name_len == 0x0FFF {
            return Err(GitError::InvalidIndex);
        }
        let size = IndexEntry::on_disk_size(name_len);
        if pos + size > body_end {
            return Err(GitError::InvalidIndex);
        }
        let name =
            core::str::from_utf8(&entry[62..62 + name_len]).map_err(|_| GitError::InvalidIndex)?;
        if !valid_path(name) {
            return Err(GitError::InvalidIndex);
        }
        let mut oid = [0u8; 20];
        oid.copy_from_slice(&entry[40..60]);
        entries.push(IndexEntry {
            path: String::from(name),
            oid,
            ctime_seconds: u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]),
            ctime_nanos: u32::from_be_bytes([entry[4], entry[5], entry[6], entry[7]]),
            mtime_seconds: u32::from_be_bytes([entry[8], entry[9], entry[10], entry[11]]),
            mtime_nanos: u32::from_be_bytes([entry[12], entry[13], entry[14], entry[15]]),
            dev: u32::from_be_bytes([entry[16], entry[17], entry[18], entry[19]]),
            ino: u32::from_be_bytes([entry[20], entry[21], entry[22], entry[23]]),
            mode: u32::from_be_bytes([entry[24], entry[25], entry[26], entry[27]]),
            uid: u32::from_be_bytes([entry[28], entry[29], entry[30], entry[31]]),
            gid: u32::from_be_bytes([entry[32], entry[33], entry[34], entry[35]]),
            size: u32::from_be_bytes([entry[36], entry[37], entry[38], entry[39]]),
        });
        pos += size;
        index += 1;
    }
    if pos != body_end {
        return Err(GitError::InvalidIndex);
    }
    Ok(entries)
}

pub fn encode(entries: &[IndexEntry]) -> Result<Vec<u8>, GitError> {
    let mut out = Vec::new();
    out.extend_from_slice(b"DIRC");
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for item in entries {
        let name = item.path.as_bytes();
        if name.is_empty() || name.len() >= 0x0FFF {
            return Err(GitError::InvalidPath);
        }
        let start = out.len();
        out.extend_from_slice(&item.ctime_seconds.to_be_bytes());
        out.extend_from_slice(&item.ctime_nanos.to_be_bytes());
        out.extend_from_slice(&item.mtime_seconds.to_be_bytes());
        out.extend_from_slice(&item.mtime_nanos.to_be_bytes());
        out.extend_from_slice(&item.dev.to_be_bytes());
        out.extend_from_slice(&item.ino.to_be_bytes());
        out.extend_from_slice(&item.mode.to_be_bytes());
        out.extend_from_slice(&item.uid.to_be_bytes());
        out.extend_from_slice(&item.gid.to_be_bytes());
        out.extend_from_slice(&item.size.to_be_bytes());
        out.extend_from_slice(&item.oid);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name);
        let target = IndexEntry::on_disk_size(name.len());
        while out.len() - start < target {
            out.push(0);
        }
    }
    let digest = sha1::sha1(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

fn valid_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.as_bytes().contains(&0) {
        return false;
    }
    path.split('/').all(|part| {
        !part.is_empty() && part != "." && part != ".." && part != ".git"
    })
}
