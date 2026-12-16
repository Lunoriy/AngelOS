//! ANGEL PKG — package format, verification and installation core.
//!
//! The package manager is deliberately small and local. A package is a plain
//! ustar archive with a `manifest` and the program files, with a `.sha256`
//! checksum next to the archive. The index lists name, version, sha256 and
//! size per package. This module has no kernel dependency: the shell and the
//! host tests drive it through the `Volume` trait, so the same install, remove
//! and search-path rules run in both places.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Dedicated package area on the persistent volume.
pub const PACKAGE_ROOT: &str = "/system/packages";
/// Installed program prefix: `/usr/pkgs/<name>/<version>/`.
pub const INSTALL_ROOT: &str = "/usr/pkgs";
/// The index file inside [`PACKAGE_ROOT`].
pub const INDEX_PATH: &str = "/system/packages/index";
/// The manifest file at the root of every package archive.
pub const MANIFEST_NAME: &str = "manifest";
/// Stream chunk size in bytes. Downloads hand at most this many bytes to the
/// volume per write, and hashing, extraction and signature checks use a
/// buffer of this size. Files larger than this limit move through it in
/// chunks.
pub const STREAM_BUFFER_BYTES: usize = 4096;
/// Directories searched for installed programs, in order.
pub const SEARCH_PATH: &[&str] = &[INSTALL_ROOT];

/// One index row: name, version, sha256 of the archive and archive size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub name: String,
    pub version: String,
    pub sha256: String,
    pub size: u64,
}

/// Fields of the `manifest` file inside a package archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub depends: Vec<String>,
    pub files: Vec<String>,
}

/// One installed package version, read back from its metadata manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    pub depends: Vec<String>,
    pub files: Vec<String>,
}

/// A program found on the package search path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramHit {
    pub package: String,
    pub version: String,
    pub path: String,
}

/// What `pkg info <name>` reports from the index and the installed tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageInfo {
    pub index: Vec<IndexEntry>,
    pub installed: Vec<InstalledPackage>,
}

/// One entry returned by [`Volume::list`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeEntry {
    pub name: String,
    pub is_dir: bool,
}

/// One regular file extracted from a tar archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TarEntry {
    pub path: String,
    pub mode: u32,
    pub data: Vec<u8>,
}

/// The storage surface the package core needs. The kernel implements this on
/// top of the VFS; host tests implement it on an in-memory fake volume.
pub trait Volume {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, String>;
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), String>;
    fn size(&mut self, path: &str) -> Result<usize, String> {
        Ok(self.read(path)?.len())
    }
    fn read_at(&mut self, path: &str, offset: usize, out: &mut [u8]) -> Result<usize, String> {
        let data = self.read(path)?;
        if offset >= data.len() { return Ok(0); }
        let count = out.len().min(data.len() - offset);
        out[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }
    fn write_at(&mut self, path: &str, offset: usize, data: &[u8]) -> Result<(), String> {
        let mut original = self.read(path)?;
        let end = offset.checked_add(data.len()).ok_or_else(|| String::from("file size overflow"))?;
        original.resize(end.max(original.len()), 0);
        original[offset..end].copy_from_slice(data);
        self.write(path, &original)
    }
    fn remove(&mut self, path: &str) -> Result<(), String>;
    fn mkdir(&mut self, path: &str) -> Result<(), String>;
    fn rmdir(&mut self, path: &str) -> Result<(), String>;
    fn list(&mut self, path: &str) -> Result<Vec<VolumeEntry>, String>;
    fn exists(&mut self, path: &str) -> bool;
    fn is_dir(&mut self, path: &str) -> bool;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), String>;

    /// Largest addressable file. Actual capacity also depends on free blocks.
    fn max_file_bytes(&self) -> usize {
        usize::MAX
    }
}

fn is_lower_hex(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Package names are short lowercase identifiers: `[a-z0-9][a-z0-9._-]*`.
pub fn valid_package_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 32 {
        return false;
    }
    let bytes = name.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
    })
}

/// Version strings are short tokens without whitespace or path separators.
pub fn valid_version(version: &str) -> bool {
    if version.is_empty() || version.len() > 32 {
        return false;
    }
    version
        .as_bytes()
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
}

/// A sha256 digest in the index is exactly 64 lowercase hex digits.
pub fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && is_lower_hex(text)
}

fn valid_relative_path(path: &str) -> bool {
    if path.is_empty() || path.len() > 100 || path.starts_with('/') || path.contains('\0') {
        return false;
    }
    path.split('/').all(|component| {
        !component.is_empty()
            && component.len() <= 32
            && component != "."
            && component != ".."
    })
}

/// Parse the package index. Comments start with `#`, blank lines are allowed,
/// and every other line has exactly four fields:
/// `name version sha256 size`.
pub fn parse_index(text: &str) -> Result<Vec<IndexEntry>, String> {
    let mut entries: Vec<IndexEntry> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(name), Some(version), Some(sha256), Some(size_text), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(format!(
                "index line {}: expected four fields (name version sha256 size)",
                line_no
            ));
        };
        if !valid_package_name(name) {
            return Err(format!(
                "index line {}: invalid package name '{}'",
                line_no, name
            ));
        }
        if !valid_version(version) {
            return Err(format!(
                "index line {}: invalid package version '{}' for '{}'",
                line_no, version, name
            ));
        }
        if !valid_sha256(sha256) {
            return Err(format!(
                "index line {}: sha256 for '{}' must be 64 lowercase hex digits",
                line_no, name
            ));
        }
        if size_text.is_empty() || !size_text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!(
                "index line {}: size for '{}' is not a decimal byte count",
                line_no, name
            ));
        }
        let size = size_text
            .parse::<u64>()
            .map_err(|_| format!("index line {}: size for '{}' is out of range", line_no, name))?;
        if entries
            .iter()
            .any(|entry| entry.name == name && entry.version == version)
        {
            return Err(format!(
                "index line {}: duplicate entry '{}' {}",
                line_no, name, version
            ));
        }
        entries.push(IndexEntry {
            name: name.to_string(),
            version: version.to_string(),
            sha256: sha256.to_string(),
            size,
        });
    }
    Ok(entries)
}

/// Parse the `manifest` file of a package.
///
/// Lines are `key=value`; `#` starts a comment. `name`, `version` and `files`
/// are required. `depends` is optional and comma separated.
pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut depends: Option<Vec<String>> = None;
    let mut files: Option<Vec<String>> = None;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_value)) = line.split_once('=') else {
            return Err(format!("manifest line {}: expected key=value", line_no));
        };
        let key = raw_key.trim();
        let value = raw_value.trim();
        match key {
            "name" => {
                if name.is_some() {
                    return Err(format!("manifest line {}: duplicate field 'name'", line_no));
                }
                if !valid_package_name(value) {
                    return Err(format!(
                        "manifest line {}: invalid package name '{}'",
                        line_no, value
                    ));
                }
                name = Some(value.to_string());
            }
            "version" => {
                if version.is_some() {
                    return Err(format!("manifest line {}: duplicate field 'version'", line_no));
                }
                if !valid_version(value) {
                    return Err(format!(
                        "manifest line {}: invalid package version '{}'",
                        line_no, value
                    ));
                }
                version = Some(value.to_string());
            }
            "depends" => {
                if depends.is_some() {
                    return Err(format!("manifest line {}: duplicate field 'depends'", line_no));
                }
                let mut list: Vec<String> = Vec::new();
                if !value.is_empty() {
                    for item in value.split(',') {
                        let item = item.trim();
                        if !valid_package_name(item) {
                            return Err(format!(
                                "manifest line {}: invalid dependency name '{}'",
                                line_no, item
                            ));
                        }
                        if list.iter().any(|seen| seen == item) {
                            return Err(format!(
                                "manifest line {}: duplicate dependency '{}'",
                                line_no, item
                            ));
                        }
                        list.push(item.to_string());
                    }
                }
                depends = Some(list);
            }
            "files" => {
                if files.is_some() {
                    return Err(format!("manifest line {}: duplicate field 'files'", line_no));
                }
                if value.is_empty() {
                    return Err(format!(
                        "manifest line {}: 'files' must list at least one file",
                        line_no
                    ));
                }
                let mut list: Vec<String> = Vec::new();
                for item in value.split(',') {
                    let item = item.trim();
                    if !valid_relative_path(item) {
                        return Err(format!(
                            "manifest line {}: invalid file path '{}'",
                            line_no, item
                        ));
                    }
                    if item == MANIFEST_NAME {
                        return Err(format!(
                            "manifest line {}: 'files' must not list the manifest itself",
                            line_no
                        ));
                    }
                    if list.iter().any(|seen| seen == item) {
                        return Err(format!("manifest line {}: duplicate file '{}'", line_no, item));
                    }
                    list.push(item.to_string());
                }
                files = Some(list);
            }
            other => {
                return Err(format!("manifest line {}: unknown field '{}'", line_no, other));
            }
        }
    }
    let name = name.ok_or_else(|| String::from("manifest: missing field 'name'"))?;
    let version = version.ok_or_else(|| String::from("manifest: missing field 'version'"))?;
    let depends = depends.unwrap_or_default();
    let files = files.ok_or_else(|| String::from("manifest: missing field 'files'"))?;
    if depends.iter().any(|item| item == &name) {
        return Err(format!("manifest: package '{}' depends on itself", name));
    }
    Ok(Manifest {
        name,
        version,
        depends,
        files,
    })
}

/// Parse a `.sha256` sidecar. The first whitespace-separated word must be the
/// digest; the rest is an optional file name, as `sha256sum` writes it.
pub fn parse_sha256_file(text: &str) -> Result<String, String> {
    let Some(token) = text.split_whitespace().next() else {
        return Err(String::from("checksum file is empty"));
    };
    if !valid_sha256(token) {
        return Err(String::from(
            "checksum file does not start with 64 lowercase hex digits",
        ));
    }
    Ok(token.to_string())
}

/// Compare two versions segment by segment; numeric segments compare as
/// numbers so 1.10.0 is newer than 1.2.0.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (Some(a), Some(b)) => {
                let ordering = compare_segment(a, b);
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (Some(a), None) => {
                if is_zero_segment(a) {
                    continue;
                }
                return Ordering::Greater;
            }
            (None, Some(b)) => {
                if is_zero_segment(b) {
                    continue;
                }
                return Ordering::Less;
            }
        }
    }
}

fn is_zero_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.bytes().all(|byte| byte == b'0')
}

fn compare_segment(left: &str, right: &str) -> Ordering {
    let left_numeric = !left.is_empty() && left.bytes().all(|byte| byte.is_ascii_digit());
    let right_numeric = !right.is_empty() && right.bytes().all(|byte| byte.is_ascii_digit());
    if left_numeric && right_numeric {
        let left_trimmed = left.trim_start_matches('0');
        let right_trimmed = right.trim_start_matches('0');
        match left_trimmed.len().cmp(&right_trimmed.len()) {
            Ordering::Equal => left_trimmed.cmp(right_trimmed),
            other => other,
        }
    } else {
        left.cmp(right)
    }
}

fn hex_digit(value: u8) -> char {
    if value < 10 {
        (b'0' + value) as char
    } else {
        (b'a' + value - 10) as char
    }
}

/// Incremental SHA-256 state. The package downloader can hash fixed-size
/// chunks without retaining the complete archive in RAM.
pub struct Sha256 {
    hash: [u32; 8],
    block: [u8; 64],
    used: usize,
    bytes: u64,
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            hash: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            block: [0; 64], used: 0, bytes: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.bytes = self.bytes.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let count = (64 - self.used).min(data.len());
            self.block[self.used..self.used + count].copy_from_slice(&data[..count]);
            self.used += count;
            data = &data[count..];
            if self.used == 64 {
                let block = self.block;
                self.compress(&block);
                self.used = 0;
            }
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bit_len = self.bytes.wrapping_mul(8);
        self.update(&[0x80]);
        if self.used > 56 {
            self.update(&[0u8; 64][..64 - self.used]);
        }
        self.update(&[0u8; 64][..56 - self.used]);
        self.update(&bit_len.to_be_bytes());
        let mut output = [0u8; 32];
        for index in 0..8 {
            output[index * 4..index * 4 + 4].copy_from_slice(&self.hash[index].to_be_bytes());
        }
        output
    }

    fn compress(&mut self, chunk: &[u8; 64]) {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut schedule = [0u32; 64];
    {
        for index in 0..16 {
            let offset = index * 4;
            schedule[index] = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = schedule[index - 15].rotate_right(7)
                ^ schedule[index - 15].rotate_right(18)
                ^ (schedule[index - 15] >> 3);
            let s1 = schedule[index - 2].rotate_right(17)
                ^ schedule[index - 2].rotate_right(19)
                ^ (schedule[index - 2] >> 10);
            schedule[index] = schedule[index - 16]
                .wrapping_add(s0)
                .wrapping_add(schedule[index - 7])
                .wrapping_add(s1);
        }
        let mut a = self.hash[0];
        let mut b = self.hash[1];
        let mut c = self.hash[2];
        let mut d = self.hash[3];
        let mut e = self.hash[4];
        let mut f = self.hash[5];
        let mut g = self.hash[6];
        let mut h = self.hash[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(schedule[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.hash[0] = self.hash[0].wrapping_add(a);
        self.hash[1] = self.hash[1].wrapping_add(b);
        self.hash[2] = self.hash[2].wrapping_add(c);
        self.hash[3] = self.hash[3].wrapping_add(d);
        self.hash[4] = self.hash[4].wrapping_add(e);
        self.hash[5] = self.hash[5].wrapping_add(f);
        self.hash[6] = self.hash[6].wrapping_add(g);
        self.hash[7] = self.hash[7].wrapping_add(h);
    }
    }
}

/// SHA-256 over a byte slice, FIPS 180-4, no external crate.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = Sha256::new();
    state.update(data);
    state.finish()
}

/// Lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    digest_hex(&sha256(data))
}

fn digest_hex(digest: &[u8; 32]) -> String {
    let mut text = String::with_capacity(64);
    for &byte in digest {
        text.push(hex_digit(byte >> 4));
        text.push(hex_digit(byte & 0x0f));
    }
    text
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    let mut start = 0usize;
    while start < field.len() && (field[start] == b' ' || field[start] == 0) {
        start += 1;
    }
    let mut value = 0u64;
    let mut digits = 0usize;
    for byte in &field[start..] {
        if *byte == 0 || *byte == b' ' {
            break;
        }
        if !(b'0'..=b'7').contains(byte) {
            return Err(String::from("invalid octal field"));
        }
        value = value
            .checked_mul(8)
            .and_then(|value| value.checked_add((byte - b'0') as u64))
            .ok_or_else(|| String::from("octal field overflow"))?;
        digits += 1;
    }
    if digits == 0 {
        return Err(String::from("empty octal field"));
    }
    Ok(value)
}

fn field_text(field: &[u8]) -> &[u8] {
    let end = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    &field[..end]
}

/// Parse a ustar archive into its regular files. Directories are accepted and
/// skipped; links, devices and unknown entry types are refused.
pub fn parse_tar(archive: &[u8]) -> Result<Vec<TarEntry>, String> {
    let mut entries: Vec<TarEntry> = Vec::new();
    let mut offset = 0usize;
    let mut terminated = false;
    while offset + 512 <= archive.len() {
        let header = &archive[offset..offset + 512];
        if header.iter().all(|byte| *byte == 0) {
            terminated = true;
            break;
        }
        let stored = parse_octal(&header[148..156])
            .map_err(|_| format!("tar header at offset {} has no valid checksum", offset))?;
        let mut sum = 0u32;
        for (index, byte) in header.iter().enumerate() {
            let value = if (148..156).contains(&index) {
                b' '
            } else {
                *byte
            };
            sum = sum.wrapping_add(value as u32);
        }
        if sum as u64 != stored {
            return Err(format!(
                "tar header at offset {} has a bad checksum",
                offset
            ));
        }
        if &header[257..262] != b"ustar" {
            return Err(format!(
                "tar header at offset {} is not a ustar archive",
                offset
            ));
        }
        let name_bytes = field_text(&header[0..100]);
        let prefix_bytes = field_text(&header[345..500]);
        let mut raw_path = Vec::with_capacity(prefix_bytes.len() + 1 + name_bytes.len());
        if !prefix_bytes.is_empty() {
            raw_path.extend_from_slice(prefix_bytes);
            raw_path.push(b'/');
        }
        raw_path.extend_from_slice(name_bytes);
        let raw_text = core::str::from_utf8(&raw_path)
            .map_err(|_| format!("tar entry at offset {} has a non-UTF-8 name", offset))?;
        let mut path = raw_text;
        while let Some(rest) = path.strip_prefix("./") {
            path = rest;
        }
        let typeflag = header[156];
        let is_dir = typeflag == b'5';
        if !is_dir && typeflag != b'0' && typeflag != 0 {
            return Err(format!(
                "tar entry '{}' has unsupported type '{}' (only regular files and directories are allowed)",
                path, typeflag as char
            ));
        }
        let mode = parse_octal(&header[100..108]).unwrap_or(0o644) as u32;
        let size = parse_octal(&header[124..136])
            .map_err(|_| format!("tar entry '{}' has an invalid size", path))? as usize;
        let data_start = offset + 512;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| format!("tar entry '{}' size overflows", path))?;
        if data_end > archive.len() {
            return Err(format!("tar archive is truncated inside entry '{}'", path));
        }
        let padded = (size + 511) / 512 * 512;
        let next = data_start
            .checked_add(padded)
            .ok_or_else(|| String::from("tar archive offset overflows"))?;
        if next > archive.len() {
            return Err(format!("tar archive is truncated after entry '{}'", path));
        }
        if is_dir {
            if size != 0 {
                return Err(format!("tar directory entry '{}' carries data", path));
            }
            offset = next;
            continue;
        }
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty()
            || trimmed.starts_with('/')
            || !trimmed.split('/').all(|component| {
                !component.is_empty()
                    && component != "."
                    && component != ".."
                    && !component.contains('\\')
            })
        {
            return Err(format!(
                "tar entry '{}' has an unsafe path (absolute paths and '..' are refused)",
                raw_text
            ));
        }
        if entries.iter().any(|entry| entry.path == trimmed) {
            return Err(format!("tar archive lists '{}' twice", trimmed));
        }
        entries.push(TarEntry {
            path: trimmed.to_string(),
            mode,
            data: archive[data_start..data_end].to_vec(),
        });
        offset = next;
    }
    if !terminated {
        return Err(String::from(
            "tar archive is missing its end-of-archive marker (it is truncated)",
        ));
    }
    Ok(entries)
}

struct TarLocation {
    path: String,
    offset: usize,
    size: usize,
}

fn read_exact_at(volume: &mut dyn Volume, path: &str, mut offset: usize, out: &mut [u8]) -> Result<(), String> {
    let mut copied = 0usize;
    while copied < out.len() {
        let count = volume.read_at(path, offset, &mut out[copied..])?;
        if count == 0 { return Err(format!("file {} is truncated", path)); }
        copied += count;
        offset = offset.checked_add(count).ok_or_else(|| String::from("file offset overflow"))?;
    }
    Ok(())
}

fn scan_tar(volume: &mut dyn Volume, path: &str, length: usize) -> Result<Vec<TarLocation>, String> {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut terminated = false;
    while length.saturating_sub(offset) >= 512 {
        let mut header = [0u8; 512];
        read_exact_at(volume, path, offset, &mut header)?;
        if header.iter().all(|byte| *byte == 0) {
            terminated = true;
            break;
        }
        let stored = parse_octal(&header[148..156])
            .map_err(|_| format!("tar header at offset {} has no valid checksum", offset))?;
        let mut sum = 0u32;
        for (index, byte) in header.iter().enumerate() {
            sum = sum.wrapping_add(if (148..156).contains(&index) { b' ' as u32 } else { *byte as u32 });
        }
        if sum as u64 != stored {
            return Err(format!("tar header at offset {} has a bad checksum", offset));
        }
        if &header[257..262] != b"ustar" {
            return Err(format!("tar header at offset {} is not a ustar archive", offset));
        }
        let name = field_text(&header[..100]);
        let prefix = field_text(&header[345..500]);
        let mut raw = Vec::with_capacity(prefix.len() + name.len() + 1);
        if !prefix.is_empty() { raw.extend_from_slice(prefix); raw.push(b'/'); }
        raw.extend_from_slice(name);
        let raw_text = core::str::from_utf8(&raw)
            .map_err(|_| format!("tar entry at offset {} has a non-UTF-8 name", offset))?;
        let mut entry_path = raw_text;
        while let Some(rest) = entry_path.strip_prefix("./") { entry_path = rest; }
        let kind = header[156];
        let is_dir = kind == b'5';
        if !is_dir && kind != b'0' && kind != 0 {
            return Err(format!("tar entry '{}' has unsupported type '{}' (only regular files and directories are allowed)", entry_path, kind as char));
        }
        let size_u64 = parse_octal(&header[124..136])
            .map_err(|_| format!("tar entry '{}' has an invalid size", entry_path))?;
        let size = usize::try_from(size_u64).map_err(|_| format!("tar entry '{}' size overflows", entry_path))?;
        let data_start = offset.checked_add(512).ok_or_else(|| String::from("tar archive offset overflows"))?;
        let data_end = data_start.checked_add(size).ok_or_else(|| format!("tar entry '{}' size overflows", entry_path))?;
        if data_end > length { return Err(format!("tar archive is truncated inside entry '{}'", entry_path)); }
        let padded = size.checked_add(511).ok_or_else(|| String::from("tar archive offset overflows"))? / 512 * 512;
        let next = data_start.checked_add(padded).ok_or_else(|| String::from("tar archive offset overflows"))?;
        if next > length { return Err(format!("tar archive is truncated after entry '{}'", entry_path)); }
        if is_dir {
            if size != 0 { return Err(format!("tar directory entry '{}' carries data", entry_path)); }
        } else {
            let trimmed = entry_path.trim_end_matches('/');
            if trimmed.is_empty() || trimmed.starts_with('/') ||
                !trimmed.split('/').all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains('\\')) {
                return Err(format!("tar entry '{}' has an unsafe path (absolute paths and '..' are refused)", raw_text));
            }
            if entries.iter().any(|entry: &TarLocation| entry.path == trimmed) {
                return Err(format!("tar archive lists '{}' twice", trimmed));
            }
            entries.push(TarLocation { path: trimmed.to_string(), offset: data_start, size });
        }
        offset = next;
    }
    if !terminated {
        return Err(String::from("tar archive is missing its end-of-archive marker (it is truncated)"));
    }
    Ok(entries)
}

fn hash_file(volume: &mut dyn Volume, path: &str, size: usize) -> Result<[u8; 32], String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; STREAM_BUFFER_BYTES];
    let mut offset = 0usize;
    while offset < size {
        let count = (size - offset).min(buffer.len());
        read_exact_at(volume, path, offset, &mut buffer[..count])?;
        hash.update(&buffer[..count]);
        offset += count;
    }
    Ok(hash.finish())
}

fn copy_tar_entry(volume: &mut dyn Volume, archive: &str, item: &TarLocation,
    destination: &str, created: &mut Vec<String>) -> Result<[u8; 32], String> {
    if let Some(parent) = parent_path(destination) { ensure_dir_chain(volume, parent, created)?; }
    volume.write(destination, &[]).map_err(|error| format!("write '{}': {}", destination, error))?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; STREAM_BUFFER_BYTES];
    let mut offset = 0usize;
    while offset < item.size {
        let count = (item.size - offset).min(buffer.len());
        read_exact_at(volume, archive, item.offset + offset, &mut buffer[..count])?;
        volume.write_at(destination, offset, &buffer[..count])
            .map_err(|error| format!("write '{}': {}", destination, error))?;
        hash.update(&buffer[..count]);
        offset += count;
    }
    Ok(hash.finish())
}

/// Refuse an administrative action before anything is touched when the
/// caller is not root. The message names the command and the `fly` path.
pub fn authorize(is_root: bool, action: &str) -> Result<(), String> {
    if is_root {
        return Ok(());
    }
    Err(format!(
        "permission denied: 'pkg {}' requires root (try fly pkg {})",
        action, action
    ))
}

fn read_index(volume: &mut dyn Volume) -> Result<Vec<IndexEntry>, String> {
    let bytes = volume.read(INDEX_PATH).map_err(|error| {
        format!(
            "no package index at {} ({}); nothing can be installed from this volume",
            INDEX_PATH, error
        )
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("package index {} is not valid UTF-8", INDEX_PATH))?;
    parse_index(&text).map_err(|error| format!("package index {} is invalid: {}", INDEX_PATH, error))
}

/// Packages the index offers.
pub fn available(volume: &mut dyn Volume) -> Result<Vec<IndexEntry>, String> {
    read_index(volume)
}

fn install_dir_path(name: &str, version: &str) -> String {
    format!("{}/{}/{}", INSTALL_ROOT, name, version)
}

fn meta_dir_path(name: &str, version: &str) -> String {
    format!("{}/{}/{}", PACKAGE_ROOT, name, version)
}

fn meta_manifest_path(name: &str, version: &str) -> String {
    format!("{}/manifest", meta_dir_path(name, version))
}

/// Installed packages, read from `/system/packages/<name>/<version>/manifest`.
pub fn installed_packages(volume: &mut dyn Volume) -> Result<Vec<InstalledPackage>, String> {
    let mut result: Vec<InstalledPackage> = Vec::new();
    if !volume.is_dir(PACKAGE_ROOT) {
        return Ok(result);
    }
    let names = volume
        .list(PACKAGE_ROOT)
        .map_err(|error| format!("cannot list {}: {}", PACKAGE_ROOT, error))?;
    for entry in names {
        if !entry.is_dir || !valid_package_name(&entry.name) {
            continue;
        }
        let name_dir = format!("{}/{}", PACKAGE_ROOT, entry.name);
        let versions = volume
            .list(&name_dir)
            .map_err(|error| format!("cannot list {}: {}", name_dir, error))?;
        for version_entry in versions {
            if !version_entry.is_dir || !valid_version(&version_entry.name) {
                continue;
            }
            let manifest_path = format!("{}/{}/manifest", name_dir, version_entry.name);
            if !volume.exists(&manifest_path) {
                continue;
            }
            let bytes = volume
                .read(&manifest_path)
                .map_err(|error| format!("cannot read {}: {}", manifest_path, error))?;
            let text = String::from_utf8(bytes)
                .map_err(|_| format!("installed manifest {} is not valid UTF-8", manifest_path))?;
            let manifest = parse_manifest(&text).map_err(|error| {
                format!(
                    "installed manifest {} is invalid: {}",
                    manifest_path, error
                )
            })?;
            if manifest.name != entry.name || manifest.version != version_entry.name {
                return Err(format!(
                    "installed manifest {} does not match its directory",
                    manifest_path
                ));
            }
            result.push(InstalledPackage {
                name: manifest.name,
                version: manifest.version,
                depends: manifest.depends,
                files: manifest.files,
            });
        }
    }
    result.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| compare_versions(&left.version, &right.version))
    });
    Ok(result)
}

fn ensure_dir_tracked(
    volume: &mut dyn Volume,
    path: &str,
    created: &mut Vec<String>,
) -> Result<(), String> {
    if volume.is_dir(path) {
        return Ok(());
    }
    if volume.exists(path) {
        return Err(format!("'{}' exists and is not a directory", path));
    }
    volume
        .mkdir(path)
        .map_err(|error| format!("cannot create directory '{}': {}", path, error))?;
    created.push(path.to_string());
    Ok(())
}

fn ensure_dir_chain(
    volume: &mut dyn Volume,
    path: &str,
    created: &mut Vec<String>,
) -> Result<(), String> {
    if path.is_empty() || path == "/" {
        return Ok(());
    }
    let mut current = String::new();
    for component in path.split('/').filter(|component| !component.is_empty()) {
        current.push('/');
        current.push_str(component);
        ensure_dir_tracked(volume, &current, created)?;
    }
    Ok(())
}

fn parent_path(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    trimmed
        .rfind('/')
        .map(|index| if index == 0 { "/" } else { &trimmed[..index] })
}

fn remove_tree(volume: &mut dyn Volume, path: &str) -> Result<(), String> {
    if volume.is_dir(path) {
        let entries = volume
            .list(path)
            .map_err(|error| format!("cannot list '{}': {}", path, error))?;
        for entry in entries {
            let child = format!("{}/{}", path, entry.name);
            remove_tree(volume, &child)?;
        }
        volume
            .rmdir(path)
            .map_err(|error| format!("cannot remove directory '{}': {}", path, error))
    } else if volume.exists(path) {
        volume
            .remove(path)
            .map_err(|error| format!("cannot remove file '{}': {}", path, error))
    } else {
        Ok(())
    }
}

fn rollback(volume: &mut dyn Volume, staging: &str, created: &mut Vec<String>) {
    let _ = remove_tree(volume, staging);
    for path in created.drain(..).rev() {
        let _ = volume.rmdir(&path);
    }
}

fn write_file_checked(
    volume: &mut dyn Volume,
    path: &str,
    data: &[u8],
    created: &mut Vec<String>,
) -> Result<(), String> {
    let limit = volume.max_file_bytes();
    if data.len() > limit {
        return Err(format!(
            "file '{}' is {} bytes and does not fit the volume limit of {} bytes",
            path,
            data.len(),
            limit
        ));
    }
    if let Some(parent) = parent_path(path) {
        ensure_dir_chain(volume, parent, created)?;
    }
    volume
        .write(path, data)
        .map_err(|error| format!("write '{}': {}", path, error))
}

/// Install the newest index version of `name`, or an explicit `version`.
///
/// The archive checksum and size are checked before unpacking, files are
/// staged in a temporary directory and verified by re-reading them, and the
/// staged tree is moved into place with one rename. Any failure removes the
/// staging tree and the directories created for this install, so a failed
/// install leaves nothing half-written.
pub fn install(
    volume: &mut dyn Volume,
    name: &str,
    version: Option<&str>,
    is_root: bool,
) -> Result<InstalledPackage, String> {
    authorize(is_root, "install")?;
    if !valid_package_name(name) {
        return Err(format!("invalid package name '{}'", name));
    }
    if let Some(version) = version {
        if !valid_version(version) {
            return Err(format!("invalid package version '{}'", version));
        }
    }
    let index = read_index(volume)?;
    let candidates: Vec<&IndexEntry> = index.iter().filter(|entry| entry.name == name).collect();
    if candidates.is_empty() {
        return Err(format!(
            "package '{}' is not in the index {}",
            name, INDEX_PATH
        ));
    }
    let entry = match version {
        Some(wanted) => candidates
            .iter()
            .find(|entry| entry.version == wanted)
            .copied()
            .ok_or_else(|| {
                format!(
                    "package '{}' version {} is not in the index {}",
                    name, wanted, INDEX_PATH
                )
            })?,
        None => {
            let mut best = candidates[0];
            for candidate in candidates.iter().skip(1) {
                if compare_versions(&candidate.version, &best.version) == Ordering::Greater {
                    best = candidate;
                }
            }
            best
        }
    };

    let archive_path = format!("{}/{}-{}.tar", PACKAGE_ROOT, entry.name, entry.version);
    let sidecar_path = format!("{}.sha256", archive_path);
    let archive_size = volume
        .size(&archive_path)
        .map_err(|error| format!("cannot read package archive {}: {}", archive_path, error))?;
    let sidecar_bytes = volume.read(&sidecar_path).map_err(|error| {
        format!(
            "checksum file {} is missing or unreadable: {}",
            sidecar_path, error
        )
    })?;
    let sidecar_text = String::from_utf8(sidecar_bytes)
        .map_err(|_| format!("checksum file {} is not valid UTF-8", sidecar_path))?;
    let sidecar_hash = parse_sha256_file(&sidecar_text)
        .map_err(|error| format!("checksum file {} is invalid: {}", sidecar_path, error))?;
    if sidecar_hash != entry.sha256 {
        return Err(format!(
            "checksum file {} does not match the index entry for '{}' {} (index says {}, file says {}); refusing to install",
            sidecar_path, entry.name, entry.version, entry.sha256, sidecar_hash
        ));
    }
    if archive_size as u64 != entry.size {
        return Err(format!(
            "size mismatch for {}: the index says {} bytes but the archive has {} bytes; refusing to install '{}' {}",
            archive_path,
            entry.size,
            archive_size,
            entry.name,
            entry.version
        ));
    }
    let actual_hash = digest_hex(&hash_file(volume, &archive_path, archive_size)?);
    if actual_hash != entry.sha256 {
        return Err(format!(
            "sha256 mismatch for {}: the index expects {} but the archive has {}; the archive is corrupt or was changed, refusing to install '{}' {}",
            archive_path, entry.sha256, actual_hash, entry.name, entry.version
        ));
    }

    let installed = installed_packages(volume)?;
    if installed
        .iter()
        .any(|pkg| pkg.name == entry.name && pkg.version == entry.version)
    {
        return Err(format!(
            "package '{}' version {} is already installed; remove it first",
            entry.name, entry.version
        ));
    }
    if archive_size > volume.max_file_bytes() {
        return Err(format!(
            "package archive {} is {} bytes and does not fit the volume limit of {} bytes",
            archive_path,
            archive_size,
            volume.max_file_bytes()
        ));
    }

    let tar_entries = scan_tar(volume, &archive_path, archive_size).map_err(|error| {
        format!(
            "package archive {} is not a valid package: {}",
            archive_path, error
        )
    })?;
    let manifest_entry = tar_entries
        .iter()
        .find(|item| item.path == MANIFEST_NAME)
        .ok_or_else(|| format!("package archive {} has no {} file", archive_path, MANIFEST_NAME))?;
    let mut manifest_bytes = vec![0u8; manifest_entry.size];
    read_exact_at(volume, &archive_path, manifest_entry.offset, &mut manifest_bytes)?;
    let manifest_text = core::str::from_utf8(&manifest_bytes)
        .map_err(|_| format!("manifest in {} is not valid UTF-8", archive_path))?;
    let manifest = parse_manifest(manifest_text)
        .map_err(|error| format!("manifest in {} is invalid: {}", archive_path, error))?;
    if manifest.name != entry.name || manifest.version != entry.version {
        return Err(format!(
            "manifest in {} names '{}' {} but the index entry is '{}' {}; refusing to install",
            archive_path, manifest.name, manifest.version, entry.name, entry.version
        ));
    }
    for dependency in &manifest.depends {
        if !installed.iter().any(|pkg| pkg.name == *dependency) {
            return Err(format!(
                "cannot install '{}' {}: it depends on '{}', which is not installed",
                entry.name, entry.version, dependency
            ));
        }
    }

    let mut packed: Vec<&TarLocation> = Vec::new();
    for file in &manifest.files {
        let item = tar_entries
            .iter()
            .find(|entry| entry.path == *file)
            .ok_or_else(|| {
                format!(
                    "package archive {} is missing '{}' listed in the manifest",
                    archive_path, file
                )
            })?;
        if item.size > volume.max_file_bytes() {
            return Err(format!(
                "file '{}' is {} bytes and does not fit the volume limit of {} bytes",
                file,
                item.size,
                volume.max_file_bytes()
            ));
        }
        packed.push(item);
    }
    for item in &tar_entries {
        if item.path == MANIFEST_NAME {
            continue;
        }
        if !manifest.files.iter().any(|file| file == &item.path) {
            return Err(format!(
                "package archive {} contains '{}' which the manifest does not list",
                archive_path, item.path
            ));
        }
    }
    if manifest_entry.size > volume.max_file_bytes() {
        return Err(format!(
            "manifest in {} does not fit the volume limit of {} bytes",
            archive_path,
            volume.max_file_bytes()
        ));
    }

    let final_dir = install_dir_path(&entry.name, &entry.version);
    let staging = format!("{}/.staging-{}-{}", INSTALL_ROOT, entry.name, entry.version);
    let mut created: Vec<String> = Vec::new();
    if volume.exists(&staging) {
        let _ = remove_tree(volume, &staging);
    }
    let unpack_result = (|| -> Result<(), String> {
        ensure_dir_chain(volume, INSTALL_ROOT, &mut created)?;
        ensure_dir_tracked(volume, &staging, &mut created)?;
        write_file_checked(volume, &format!("{}/{}", staging, MANIFEST_NAME),
            &manifest_bytes, &mut created)?;
        for item in &packed {
            copy_tar_entry(volume, &archive_path, item,
                &format!("{}/{}", staging, item.path), &mut created)?;
        }
        Ok(())
    })();
    if let Err(error) = unpack_result {
        rollback(volume, &staging, &mut created);
        return Err(format!(
            "install of '{}' {} failed while unpacking: {}; nothing was installed",
            entry.name, entry.version, error
        ));
    }

    let verify_result = (|| -> Result<(), String> {
        let manifest_path = format!("{}/{}", staging, MANIFEST_NAME);
        let manifest_back = volume
            .read(&manifest_path)
            .map_err(|error| format!("re-read {}: {}", manifest_path, error))?;
        if manifest_back != manifest_bytes {
            return Err(format!(
                "file '{}' does not match its checksum after unpacking",
                manifest_path
            ));
        }
        for item in &packed {
            let path = format!("{}/{}", staging, item.path);
            let actual = hash_file(volume, &path, item.size)?;
            let mut expected = Sha256::new();
            let mut buffer = [0u8; STREAM_BUFFER_BYTES];
            let mut offset = 0usize;
            while offset < item.size {
                let count = (item.size - offset).min(buffer.len());
                read_exact_at(volume, &archive_path, item.offset + offset, &mut buffer[..count])?;
                expected.update(&buffer[..count]);
                offset += count;
            }
            if volume.size(&path)? != item.size || actual != expected.finish() {
                return Err(format!("file '{}' does not match its checksum after unpacking", path));
            }
        }
        Ok(())
    })();
    if let Err(error) = verify_result {
        rollback(volume, &staging, &mut created);
        return Err(format!(
            "install of '{}' {} failed verification after unpacking: {}; nothing was installed",
            entry.name, entry.version, error
        ));
    }

    let commit_result = (|| -> Result<(), String> {
        let parent = format!("{}/{}", INSTALL_ROOT, entry.name);
        ensure_dir_chain(volume, &parent, &mut created)?;
        volume
            .rename(&staging, &final_dir)
            .map_err(|error| format!("move staged files into {}: {}", final_dir, error))?;
        let meta_dir = meta_dir_path(&entry.name, &entry.version);
        ensure_dir_chain(volume, &meta_dir, &mut created)?;
        let meta_manifest = meta_manifest_path(&entry.name, &entry.version);
        write_file_checked(volume, &meta_manifest, &manifest_bytes, &mut created)?;
        Ok(())
    })();
    if let Err(error) = commit_result {
        let _ = remove_tree(volume, &final_dir);
        let _ = remove_tree(volume, &meta_dir_path(&entry.name, &entry.version));
        rollback(volume, &staging, &mut created);
        return Err(format!(
            "install of '{}' {} failed while committing: {}; nothing was installed",
            entry.name, entry.version, error
        ));
    }

    Ok(InstalledPackage {
        name: entry.name.clone(),
        version: entry.version.clone(),
        depends: manifest.depends,
        files: manifest.files,
    })
}

/// Remove every installed version of `name`. Refuses when another installed
/// package lists `name` in its `depends` list.
pub fn remove(
    volume: &mut dyn Volume,
    name: &str,
    is_root: bool,
) -> Result<Vec<InstalledPackage>, String> {
    authorize(is_root, "remove")?;
    if !valid_package_name(name) {
        return Err(format!("invalid package name '{}'", name));
    }
    let installed = installed_packages(volume)?;
    let targets: Vec<InstalledPackage> = installed
        .iter()
        .filter(|pkg| pkg.name == name)
        .cloned()
        .collect();
    if targets.is_empty() {
        return Err(format!("package '{}' is not installed", name));
    }
    for other in installed.iter().filter(|pkg| pkg.name != name) {
        if other.depends.iter().any(|dependency| dependency == name) {
            return Err(format!(
                "cannot remove '{}': '{}' {} depends on it (remove '{}' first)",
                name, other.name, other.version, other.name
            ));
        }
    }
    for package in &targets {
        let install_dir = install_dir_path(&package.name, &package.version);
        remove_tree(volume, &install_dir).map_err(|error| {
            format!(
                "cannot remove '{}' {} from {}: {}",
                package.name, package.version, install_dir, error
            )
        })?;
        let _ = volume.rmdir(&format!("{}/{}", INSTALL_ROOT, package.name));
        let meta_dir = meta_dir_path(&package.name, &package.version);
        remove_tree(volume, &meta_dir).map_err(|error| {
            format!(
                "cannot remove metadata for '{}' {}: {}",
                package.name, package.version, error
            )
        })?;
        let _ = volume.rmdir(&format!("{}/{}", PACKAGE_ROOT, package.name));
    }
    Ok(targets)
}

/// Find `command` on the program search path. Every installed version
/// directory is searched; when two versions provide the same program the
/// newest version wins.
pub fn find_program(
    volume: &mut dyn Volume,
    command: &str,
) -> Result<Option<ProgramHit>, String> {
    if !valid_package_name(command) {
        return Ok(None);
    }
    let installed = installed_packages(volume)?;
    let mut best: Option<(InstalledPackage, String)> = None;
    for package in installed {
        if !package.files.iter().any(|file| file == command) {
            continue;
        }
        let path = format!(
            "{}/{}/{}/{}",
            INSTALL_ROOT, package.name, package.version, command
        );
        if !volume.exists(&path) {
            continue;
        }
        let replace = match &best {
            None => true,
            Some((current, _)) => {
                let ordering = compare_versions(&package.version, &current.version);
                ordering == Ordering::Greater
                    || (ordering == Ordering::Equal && package.name < current.name)
            }
        };
        if replace {
            best = Some((package, path));
        }
    }
    Ok(best.map(|(package, path)| ProgramHit {
        package: package.name,
        version: package.version,
        path,
    }))
}

/// Details for `pkg info <name>` from both the index and the installed tree.
pub fn info(volume: &mut dyn Volume, name: &str) -> Result<PackageInfo, String> {
    if !valid_package_name(name) {
        return Err(format!("invalid package name '{}'", name));
    }
    let index_all = read_index(volume)?;
    let index: Vec<IndexEntry> = index_all
        .into_iter()
        .filter(|entry| entry.name == name)
        .collect();
    let installed: Vec<InstalledPackage> = installed_packages(volume)?
        .into_iter()
        .filter(|pkg| pkg.name == name)
        .collect();
    if index.is_empty() && installed.is_empty() {
        return Err(format!(
            "package '{}' is not in the index and is not installed",
            name
        ));
    }
    Ok(PackageInfo { index, installed })
}
