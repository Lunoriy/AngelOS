//! Unix-style permission rules shared by the VFS, syscalls and host tests.
//!
//! The code here is deliberately free of kernel state and allocation so the
//! same checks run in the kernel and in `tests/permissions.rs` on the host.

/// Maximum number of supplementary groups a process credential can carry.
pub const MAX_GROUPS: usize = 8;

pub const MODE_READ: u16 = 0o4;
pub const MODE_WRITE: u16 = 0o2;
pub const MODE_EXEC: u16 = 0o1;

pub const MODE_DIR_DEFAULT: u16 = 0o755;
pub const MODE_FILE_DEFAULT: u16 = 0o644;
pub const MODE_DIR_OWNER_ONLY: u16 = 0o755;
pub const MODE_PRIVATE: u16 = 0o700;
pub const MODE_WORLD: u16 = 0o777;
pub const UMASK_DEFAULT: u16 = 0o022;

/// Linux errno values (returned negated from syscalls).
pub const EPERM: i64 = -1;
pub const ENOENT: i64 = -2;
pub const EIO: i64 = -5;
pub const EBADF: i64 = -9;
pub const EACCES: i64 = -13;
pub const EEXIST: i64 = -17;
pub const ENOTDIR: i64 = -20;
pub const EISDIR: i64 = -21;
pub const EINVAL: i64 = -22;
pub const ERANGE: i64 = -34;
pub const ENAMETOOLONG: i64 = -36;
pub const ENOSYS: i64 = -38;
pub const ENOTEMPTY: i64 = -39;

pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;

/// Size of the Linux x86_64 `struct stat` returned by stat/lstat.
pub const STAT_SIZE: usize = 144;
pub const STAT_MODE_OFFSET: usize = 24;
pub const STAT_UID_OFFSET: usize = 28;
pub const STAT_GID_OFFSET: usize = 32;
pub const STAT_SIZE_OFFSET: usize = 48;

/// Real and effective identity of a process, its groups and its umask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub uid: u32,
    pub gid: u32,
    pub groups: [u32; MAX_GROUPS],
    pub group_count: usize,
    pub umask: u16,
}

impl Credentials {
    pub const fn root() -> Self {
        Self {
            uid: 0,
            gid: 0,
            groups: [0; MAX_GROUPS],
            group_count: 0,
            umask: UMASK_DEFAULT,
        }
    }

    pub const fn from_uid_gid(uid: u32, gid: u32) -> Self {
        let mut groups = [0u32; MAX_GROUPS];
        groups[0] = gid;
        Self {
            uid,
            gid,
            groups,
            group_count: 1,
            umask: UMASK_DEFAULT,
        }
    }

    pub const fn with_groups(uid: u32, gid: u32, groups: &[u32]) -> Self {
        let mut list = [0u32; MAX_GROUPS];
        let mut count = 0usize;
        let mut include_primary = false;
        let mut index = 0usize;
        while index < groups.len() && count < MAX_GROUPS {
            let group = groups[index];
            if group == gid {
                include_primary = true;
            }
            let mut duplicate = false;
            let mut seen = 0usize;
            while seen < count {
                if list[seen] == group {
                    duplicate = true;
                    break;
                }
                seen += 1;
            }
            if !duplicate {
                list[count] = group;
                count += 1;
            }
            index += 1;
        }
        if !include_primary && count < MAX_GROUPS {
            let mut duplicate = false;
            let mut seen = 0usize;
            while seen < count {
                if list[seen] == gid {
                    duplicate = true;
                    break;
                }
                seen += 1;
            }
            if !duplicate {
                list[count] = gid;
                count += 1;
            }
        }
        Self {
            uid,
            gid,
            groups: list,
            group_count: count,
            umask: UMASK_DEFAULT,
        }
    }

    pub const fn with_umask(mut self, umask: u16) -> Self {
        self.umask = umask & 0o777;
        self
    }

    pub fn is_root(&self) -> bool {
        self.uid == 0
    }

    pub fn in_group(&self, gid: u32) -> bool {
        if self.gid == gid {
            return true;
        }
        let limit = if self.group_count > MAX_GROUPS {
            MAX_GROUPS
        } else {
            self.group_count
        };
        let mut index = 0usize;
        while index < limit {
            if self.groups[index] == gid {
                return true;
            }
            index += 1;
        }
        false
    }

    /// The mode bits that apply to this credential on a node.
    pub fn class_bits(&self, owner_uid: u32, owner_gid: u32, mode: u16) -> u16 {
        let mode = mode & 0o777;
        if self.uid == owner_uid {
            (mode >> 6) & 0o7
        } else if self.in_group(owner_gid) {
            (mode >> 3) & 0o7
        } else {
            mode & 0o7
        }
    }
}

pub fn normalize_mode(mode: u16) -> u16 {
    mode & 0o777
}

/// Apply a umask to a requested creation mode.
pub fn apply_umask(mode: u16, umask: u16) -> u16 {
    normalize_mode(mode) & !(umask & 0o777)
}

pub fn file_create_mode(umask: u16) -> u16 {
    apply_umask(0o666, umask)
}

pub fn dir_create_mode(umask: u16) -> u16 {
    apply_umask(0o777, umask)
}

/// Check `bits` on a node. Root bypasses every check.
pub fn check_access(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
    bits: u16,
) -> Result<(), i64> {
    let wanted = bits & 0o7;
    if creds.is_root() {
        return Ok(());
    }
    if creds.class_bits(owner_uid, owner_gid, mode) & wanted == wanted {
        Ok(())
    } else {
        Err(EACCES)
    }
}

pub fn check_read(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_READ)
}

pub fn check_write(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_WRITE)
}

pub fn check_execute(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_EXEC)
}

/// Traverse a directory.
pub fn check_traverse(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_EXEC)
}

/// List a directory: read permission.
pub fn check_list(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_READ)
}

/// Create or delete an entry inside a directory: write and execute.
pub fn check_modify_dir(
    mode: u16,
    owner_uid: u32,
    owner_gid: u32,
    creds: &Credentials,
) -> Result<(), i64> {
    check_access(mode, owner_uid, owner_gid, creds, MODE_WRITE | MODE_EXEC)
}

/// Only root or the owner may change mode bits.
pub fn check_chmod(owner_uid: u32, creds: &Credentials) -> Result<(), i64> {
    if creds.is_root() || creds.uid == owner_uid {
        Ok(())
    } else {
        Err(EPERM)
    }
}

/// Changing ownership requires root.
pub fn check_chown(creds: &Credentials) -> Result<(), i64> {
    if creds.is_root() {
        Ok(())
    } else {
        Err(EPERM)
    }
}

/// Nine-character symbolic mode for `ls -l`, including the type character.
pub fn format_mode(is_dir: bool, mode: u16) -> [u8; 10] {
    let mut out = [b'-'; 10];
    out[0] = if is_dir { b'd' } else { b'-' };
    let bits = [
        (mode >> 6) & 0o7,
        (mode >> 3) & 0o7,
        mode & 0o7,
    ];
    let mut index = 0usize;
    while index < 3 {
        let group = bits[index];
        let base = 1 + index * 3;
        out[base] = if group & 0o4 != 0 { b'r' } else { b'-' };
        out[base + 1] = if group & 0o2 != 0 { b'w' } else { b'-' };
        out[base + 2] = if group & 0o1 != 0 { b'x' } else { b'-' };
        index += 1;
    }
    out
}

pub fn error_text(code: i64) -> &'static str {
    match code {
        EACCES => "permission denied",
        EPERM => "operation not permitted",
        ENOENT => "file does not exist",
        EEXIST => "name already exists",
        ENOTDIR => "not a directory",
        EISDIR => "is a directory",
        EINVAL => "invalid argument",
        ENOSYS => "not supported",
        ENOTEMPTY => "directory is not empty",
        ENAMETOOLONG => "path is too long",
        _ => "I/O error",
    }
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Encode a Linux x86_64 `struct stat` (144 bytes) with the fields the shell
/// and user programs rely on: inode, mode, owner, group, size and blocks.
pub fn encode_stat(
    ino: u64,
    is_dir: bool,
    size: u32,
    mode: u16,
    uid: u32,
    gid: u32,
) -> [u8; STAT_SIZE] {
    let mut bytes = [0u8; STAT_SIZE];
    put_u64(&mut bytes, 0, 0); // st_dev
    put_u64(&mut bytes, 8, ino);
    put_u64(&mut bytes, 16, if is_dir { 2 } else { 1 }); // st_nlink
    let type_bits = if is_dir { S_IFDIR } else { S_IFREG };
    put_u32(&mut bytes, STAT_MODE_OFFSET, type_bits | normalize_mode(mode) as u32);
    put_u32(&mut bytes, STAT_UID_OFFSET, uid);
    put_u32(&mut bytes, STAT_GID_OFFSET, gid);
    put_u64(&mut bytes, 40, 0); // st_rdev
    put_u64(&mut bytes, STAT_SIZE_OFFSET, size as u64);
    put_u64(&mut bytes, 56, 4096); // st_blksize
    let blocks = (size as u64).saturating_add(511) / 512;
    put_u64(&mut bytes, 64, blocks);
    bytes
}
