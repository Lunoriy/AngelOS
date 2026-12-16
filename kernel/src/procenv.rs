//! ANGEL PROCENV — process working directory, environment and credentials.
//!
//! Pure, fixed-size state so the kernel and the host tests share the same
//! rules. Each process owns one `CwdPath`, one `EnvBlock` and four credential
//! values. No heap allocation is used by these helpers.

pub const PATH_MAX: usize = 160;
pub const ENV_MAX: usize = 8;
pub const ENV_ENTRY_MAX: usize = 128;

pub const SYS_GETCWD: u64 = 79;
pub const SYS_CHDIR: u64 = 80;
pub const SYS_FCHDIR: u64 = 81;
pub const SYS_GETUID: u64 = 102;
pub const SYS_GETGID: u64 = 104;
pub const SYS_GETEUID: u64 = 107;
pub const SYS_GETEGID: u64 = 108;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    TooLong,
    Invalid,
}

fn push_component(
    stack: &mut [([u8; 64], usize); 32],
    depth: &mut usize,
    component: &str,
) -> Result<(), PathError> {
    if component.is_empty() || component == "." {
        return Ok(());
    }
    if component == ".." {
        *depth = depth.saturating_sub(1);
        return Ok(());
    }
    if component.len() > 63 || *depth >= stack.len() {
        return Err(PathError::TooLong);
    }
    stack[*depth].0[..component.len()].copy_from_slice(component.as_bytes());
    stack[*depth].1 = component.len();
    *depth += 1;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CwdPath {
    bytes: [u8; PATH_MAX],
    len: usize,
}

impl CwdPath {
    pub const fn root() -> Self {
        let mut bytes = [0u8; PATH_MAX];
        bytes[0] = b'/';
        Self { bytes, len: 1 }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("/")
    }

    pub fn reset_root(&mut self) {
        *self = Self::root();
    }

    /// Resolve `path` against this directory and copy the canonical absolute
    /// result into `out` without a trailing slash. Returns its length.
    pub fn resolve(&self, path: &str, out: &mut [u8]) -> Result<usize, PathError> {
        if out.is_empty() || path.as_bytes().contains(&0) {
            return Err(PathError::Invalid);
        }
        let mut stack: [([u8; 64], usize); 32] = [([0u8; 64], 0usize); 32];
        let mut depth = 0usize;
        if !path.starts_with('/') {
            let current = self.as_str();
            for component in current.split('/') {
                push_component(&mut stack, &mut depth, component)?;
            }
        }
        for component in path.split('/') {
            push_component(&mut stack, &mut depth, component)?;
        }
        let mut written = 0usize;
        out[written] = b'/';
        written += 1;
        for index in 0..depth {
            let name = &stack[index].0[..stack[index].1];
            if index > 0 {
                if written >= out.len() {
                    return Err(PathError::TooLong);
                }
                out[written] = b'/';
                written += 1;
            }
            if written + name.len() > out.len() {
                return Err(PathError::TooLong);
            }
            out[written..written + name.len()].copy_from_slice(name);
            written += name.len();
        }
        Ok(written)
    }

    pub fn chdir(&mut self, path: &str) -> Result<(), PathError> {
        let mut resolved = [0u8; PATH_MAX];
        let len = self.resolve(path, &mut resolved)?;
        self.bytes = [0u8; PATH_MAX];
        self.bytes[..len].copy_from_slice(&resolved[..len]);
        self.len = len;
        Ok(())
    }

    /// Set an already canonical absolute path returned by `resolve`.
    pub fn set_canonical(&mut self, resolved: &[u8]) -> Result<(), PathError> {
        if resolved.is_empty() || resolved[0] != b'/' || resolved.len() > PATH_MAX {
            return Err(PathError::Invalid);
        }
        if resolved.contains(&0) || resolved.contains(&b'\n') {
            return Err(PathError::Invalid);
        }
        self.bytes = [0u8; PATH_MAX];
        self.bytes[..resolved.len()].copy_from_slice(resolved);
        self.len = resolved.len();
        Ok(())
    }
}


#[derive(Clone, Copy)]
pub struct EnvBlock {
    entries: [[u8; ENV_ENTRY_MAX]; ENV_MAX],
    lens: [usize; ENV_MAX],
    count: usize,
}

impl EnvBlock {
    pub const fn new() -> Self {
        Self {
            entries: [[0; ENV_ENTRY_MAX]; ENV_MAX],
            lens: [0; ENV_MAX],
            count: 0,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn entry(&self, index: usize) -> Option<&str> {
        if index >= self.count {
            return None;
        }
        core::str::from_utf8(&self.entries[index][..self.lens[index]]).ok()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        let key_len = key.len();
        for index in 0..self.count {
            let entry = &self.entries[index][..self.lens[index]];
            if entry.len() > key_len && entry[key_len] == b'=' && &entry[..key_len] == key.as_bytes() {
                return core::str::from_utf8(&entry[key_len + 1..]).ok();
            }
        }
        None
    }

    /// Set `KEY=VALUE`, replacing an existing entry with the same key. Returns
    /// false when the entry has no key, is too long or the block is full.
    pub fn set(&mut self, entry: &str) -> bool {
        let bytes = entry.as_bytes();
        if bytes.is_empty() || bytes.len() >= ENV_ENTRY_MAX || bytes.contains(&0) {
            return false;
        }
        let Some(equal) = bytes.iter().position(|byte| *byte == b'=') else {
            return false;
        };
        if equal == 0 {
            return false;
        }
        let key = &bytes[..equal];
        let mut slot = self.count;
        for index in 0..self.count {
            let existing = &self.entries[index][..self.lens[index]];
            if existing.len() > equal
                && existing[equal] == b'='
                && &existing[..equal] == key
            {
                slot = index;
                break;
            }
        }
        if slot == self.count {
            if self.count >= ENV_MAX {
                return false;
            }
            self.count += 1;
        }
        self.entries[slot] = [0; ENV_ENTRY_MAX];
        self.entries[slot][..bytes.len()].copy_from_slice(bytes);
        self.lens[slot] = bytes.len();
        true
    }

    pub fn set_bytes(&mut self, entry: &[u8]) -> bool {
        match core::str::from_utf8(entry) {
            Ok(text) => self.set(text),
            Err(_) => false,
        }
    }

    /// Copy the strings into a fixed caller-owned array; returns the count.
    pub fn snapshot(&self, out: &mut [[u8; ENV_ENTRY_MAX]; ENV_MAX]) -> usize {
        let count = self.count.min(out.len());
        for index in 0..count {
            out[index] = self.entries[index];
        }
        count
    }

    pub fn byte_len(&self, index: usize) -> usize {
        self.lens.get(index).copied().unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub uid: u32,
    pub euid: u32,
    pub gid: u32,
    pub egid: u32,
}

impl Credentials {
    pub const fn new(uid: u32, gid: u32) -> Self {
        Self {
            uid,
            euid: uid,
            gid,
            egid: gid,
        }
    }

    pub const fn root() -> Self {
        Self::new(0, 0)
    }
}
