//! ANGEL VFS — a real directory tree with a persistent commit path.
//!
//! Every node is an owned directory object with a parent, children, owner,
//! group, mode and path resolution. Kernel code and the shell use the same
//! tree, so `/home/<user>` and `/root` are actual directories, not display
//! metadata. After every successful mutation the live directory list is written
//! to the `AngelData` partition through `store.rs`; without that partition the
//! tree remains RAM-only and reports that honestly.
//!
//! Files are real VFS nodes with owner/mode; a RAM-backed file holds up to
//! 16 MiB and a mounted AngelFS file follows the AngelFS format limit. The
//! persistent file table is independent of the directory table. When an
//! AngelFS volume is mounted on a directory, that subtree is a mirror of the
//! volume: the mirror keeps names, owners, modes and sizes, mutations below
//! the mount point are committed to AngelFS first and then applied to the
//! tree, reads of file content go through AngelFS block-wise, and the legacy
//! store stops recording the mirrored nodes. Without a mount every path is
//! RAM-backed and the legacy store still persists files up to its own smaller
//! limit (16 files, 4096 bytes each), reporting a warning when it cannot.
//!
//! A USB stick is the one read-only window: `stat`, `list` and `read_file` ask
//! `usb_mount` first, and a path below `/usb` is answered from the stick's
//! FAT32 partition. No mutation reaches that window, so no write can be lost by
//! accident.

use alloc::string::String;
use alloc::vec::Vec;

use angelfs::EntryInfo;
use crate::fs_mount;
use crate::permissions::{self, Credentials, EACCES, EEXIST, EINVAL, EIO, ENOENT, ENOTDIR, ENOTEMPTY, EPERM};
use crate::store::{self, FileRecord, Record};
use crate::sync::SpinLock;

pub const NAME_MAX: usize = 56;
pub const PATH_MAX: usize = 160;
/// Node table size. One fully loaded AngelFS volume (620 inodes) plus the
/// default directories fits, with room for dead nodes that are not compacted.
pub const MAX_NODES: usize = 1024;
/// Live files the VFS accepts, matching the AngelFS inode count.
pub const MAX_FILES: usize = angelfs::INODE_COUNT;
/// Per-file limit on a mounted AngelFS volume (version 4 format; the volume
/// capacity gives the practical maximum of about 127 MiB).
pub const FILE_CONTENT_MAX: usize = angelfs::MAX_FILE_BYTES;
/// Per-file limit for RAM-backed VFS files, used by streamed downloads.
pub const RAM_FILE_MAX: usize = 16 * 1024 * 1024;

const MODE_DIR: u16 = permissions::MODE_DIR_DEFAULT;
const MODE_PRIVATE: u16 = permissions::MODE_PRIVATE;
const MODE_WORLD: u16 = permissions::MODE_WORLD;
const MODE_FILE: u16 = permissions::MODE_FILE_DEFAULT;

#[derive(Clone)]
pub struct Entry {
    /// Stable for the lifetime of this boot; indices are reused only after a
    /// node was removed and the table grows again. Persistence is path-based.
    pub ino: u64,
    /// Parent inode, or the node's own ino for the root.
    pub parent: u64,
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub mode: u16,
    pub children: usize,
    pub size: usize,
    pub is_dir: bool,
    /// Creation (birth) time, seconds since the UNIX epoch.
    pub created: u64,
    /// Last modification time, seconds since the UNIX epoch.
    pub modified: u64,
    /// Last access time, seconds since the UNIX epoch.
    pub accessed: u64,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.is_dir
    }

    pub fn is_file(&self) -> bool {
        !self.is_dir
    }
}

/// A VFS failure with the Linux errno code and a shell-friendly message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfsError {
    pub code: i64,
    pub message: &'static str,
}

impl VfsError {
    pub const fn new(code: i64, message: &'static str) -> Self {
        Self { code, message }
    }

    pub fn permission_denied() -> Self {
        Self::new(EACCES, "permission denied")
    }

    pub fn not_permitted() -> Self {
        Self::new(EPERM, "operation not permitted")
    }

    pub fn with_message(mut self, message: &'static str) -> Self {
        self.message = message;
        self
    }
}

impl core::fmt::Display for VfsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message)
    }
}

fn storage_error(message: &'static str) -> VfsError {
    VfsError::new(EIO, message)
}

struct Node {
    name: String,
    parent: usize,
    children: Vec<usize>,
    uid: u32,
    gid: u32,
    mode: u16,
    alive: bool,
    is_dir: bool,
    /// File size in bytes. For a mirrored file this is the size in AngelFS;
    /// the content itself stays on disk and is read block-wise.
    size: usize,
    content: Vec<u8>,
    created: u64,
    modified: u64,
    accessed: u64,
}

struct State {
    nodes: Vec<Node>,
    cwd: usize,
    /// Mount point of the mounted AngelFS volume, when one is mounted.
    mount: Option<String>,
}

impl State {
    const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            cwd: 0,
            mount: None,
        }
    }
}

/// True when `path` is `point` or lies below it.
fn under_path(point: &str, path: &str) -> bool {
    if path == point {
        return true;
    }
    path.len() > point.len()
        && path.starts_with(point)
        && path.as_bytes()[point.len()] == b'/'
}

/// Path relative to the mount point. `None` means the path is outside the
/// mounted volume or names the mount point itself.
fn mount_relative(state: &State, path: &str) -> Option<String> {
    let point = state.mount.as_ref()?;
    if path.len() <= point.len() || !path.starts_with(point.as_str()) {
        return None;
    }
    if path.as_bytes()[point.len()] != b'/' {
        return None;
    }
    Some(String::from(&path[point.len()..]))
}

static TREE: SpinLock<State> = SpinLock::new(State::new());

/// Seconds since the UNIX epoch from the kernel wall clock.
fn now_seconds() -> u64 {
    let unix = crate::clock::now().unix();
    if unix < 0 {
        0
    } else {
        unix as u64
    }
}

fn live(state: &State, index: usize) -> bool {
    state.nodes.get(index).map(|node| node.alive).unwrap_or(false)
}

fn permitted(node: &Node, creds: &Credentials, bits: u16) -> bool {
    permissions::check_access(node.mode, node.uid, node.gid, creds, bits).is_ok()
}

fn require(node: &Node, creds: &Credentials, bits: u16) -> Result<(), VfsError> {
    permissions::check_access(node.mode, node.uid, node.gid, creds, bits)
        .map_err(|_| VfsError::permission_denied())
}

/// Resolve a path while enforcing directory execute permission on every
/// directory traversed, including the parent of the final component.
fn resolve_checked(
    state: &State,
    path: &str,
    creds: &Credentials,
) -> Result<usize, VfsError> {
    let mut current = if path.starts_with('/') { 0 } else { state.cwd };
    if path.is_empty() {
        return if live(state, current) {
            Ok(current)
        } else {
            Err(VfsError::new(ENOENT, "file does not exist"))
        };
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        let node = match state.nodes.get(current) {
            Some(node) if node.alive => node,
            _ => return Err(VfsError::new(ENOENT, "file does not exist")),
        };
        permissions::check_traverse(node.mode, node.uid, node.gid, creds)
            .map_err(|_| VfsError::permission_denied())?;
        if component == ".." {
            current = node.parent;
            continue;
        }
        if !node.is_dir {
            return Err(VfsError::new(ENOTDIR, "not a directory"));
        }
        current = *node
            .children
            .iter()
            .find(|index| {
                state
                    .nodes
                    .get(**index)
                    .map(|child| child.alive && child.name == component)
                    .unwrap_or(false)
            })
            .ok_or(VfsError::new(ENOENT, "file does not exist"))?;
    }
    if live(state, current) {
        Ok(current)
    } else {
        Err(VfsError::new(ENOENT, "file does not exist"))
    }
}

fn resolve_in(state: &State, path: &str) -> Option<usize> {
    let mut current = if path.starts_with('/') { 0 } else { state.cwd };
    if path.is_empty() {
        return live(state, current).then_some(current);
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            current = state.nodes.get(current)?.parent;
            continue;
        }
        let node = state.nodes.get(current)?;
        if !node.alive {
            return None;
        }
        current = *node
            .children
            .iter()
            .find(|index| {
                state
                    .nodes
                    .get(**index)
                    .map(|child| child.alive && child.name == component)
                    .unwrap_or(false)
            })?;
    }
    live(state, current).then_some(current)
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name != "."
        && name != ".."
        && !name.bytes().any(|byte| byte == b'/' || byte == 0)
}

fn split_parent(path: &str) -> Result<(&str, &str), &'static str> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("path names the root directory");
    }
    let (parent, name) = match trimmed.rfind('/') {
        Some(0) => ("/", &trimmed[1..]),
        Some(index) => (&trimmed[..index], &trimmed[index + 1..]),
        None => ("", trimmed),
    };
    if !valid_component(name) {
        return Err("invalid directory name");
    }
    Ok((parent, name))
}

fn entry(state: &State, index: usize) -> Option<Entry> {
    let node = state.nodes.get(index)?;
    if !node.alive {
        return None;
    }
    Some(Entry {
        ino: index as u64,
        parent: node.parent as u64,
        name: node.name.clone(),
        uid: node.uid,
        gid: node.gid,
        mode: node.mode,
        children: node.children.iter().filter(|child| live(state, **child)).count(),
        size: node.size,
        is_dir: node.is_dir,
        created: node.created,
        modified: node.modified,
        accessed: node.accessed,
    })
}

fn push_node(
    state: &mut State,
    parent: usize,
    name: &str,
    uid: u32,
    gid: u32,
    mode: u16,
) -> Result<usize, &'static str> {
    if state.nodes.len() >= MAX_NODES {
        return Err("directory table full");
    }
    let index = state.nodes.len();
    let now = now_seconds();
    state.nodes.push(Node {
        name: String::from(name),
        parent,
        children: Vec::new(),
        uid,
        gid,
        mode,
        alive: true,
        is_dir: true,
        size: 0,
        content: Vec::new(),
        created: now,
        modified: now,
        accessed: now,
    });
    state.nodes[parent].children.push(index);
    Ok(index)
}

fn live_file_count(state: &State) -> usize {
    state
        .nodes
        .iter()
        .filter(|node| node.alive && !node.is_dir)
        .count()
}

fn push_file_node(
    state: &mut State,
    parent: usize,
    name: &str,
    uid: u32,
    gid: u32,
    mode: u16,
    content: &[u8],
    size: usize,
    mirrored: bool,
) -> Result<usize, &'static str> {
    if state.nodes.len() >= MAX_NODES {
        return Err("VFS node table full");
    }
    if live_file_count(state) >= MAX_FILES {
        return Err("file table full");
    }
    if mirrored {
        if size > FILE_CONTENT_MAX {
            return Err("file content exceeds the AngelFS size limit");
        }
    } else if size > RAM_FILE_MAX || content.len() > RAM_FILE_MAX {
        return Err("file content exceeds 16777216 bytes");
    }
    let index = state.nodes.len();
    let now = now_seconds();
    state.nodes.push(Node {
        name: String::from(name),
        parent,
        children: Vec::new(),
        uid,
        gid,
        mode,
        alive: true,
        is_dir: false,
        size,
        content: if mirrored { Vec::new() } else { content.to_vec() },
        created: now,
        modified: now,
        accessed: now,
    });
    state.nodes[parent].children.push(index);
    Ok(index)
}

fn push_file(
    state: &mut State,
    parent: usize,
    name: &str,
    uid: u32,
    gid: u32,
    mode: u16,
    content: &[u8],
) -> Result<usize, &'static str> {
    let size = content.len();
    push_file_node(state, parent, name, uid, gid, mode, content, size, false)
}

/// A file inside a mounted volume keeps only its size in the mirror; its
/// content is read from AngelFS through the block layer.
fn push_mirrored_file(
    state: &mut State,
    parent: usize,
    name: &str,
    uid: u32,
    gid: u32,
    mode: u16,
    size: usize,
) -> Result<usize, &'static str> {
    push_file_node(state, parent, name, uid, gid, mode, &[], size, true)
}

fn mkdir_at(
    state: &mut State,
    path: &str,
    creds: &Credentials,
    mode: u16,
) -> Result<usize, VfsError> {
    let (parent_path, name) = split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
    let parent = resolve_checked(state, parent_path, creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("parent directory does not exist")
        } else {
            error
        }
    })?;
    if !live(state, parent) {
        return Err(VfsError::new(ENOENT, "parent directory is gone"));
    }
    if !state.nodes[parent].is_dir {
        return Err(VfsError::new(ENOTDIR, "parent is not a directory"));
    }
    permissions::check_modify_dir(
        state.nodes[parent].mode,
        state.nodes[parent].uid,
        state.nodes[parent].gid,
        creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if state.nodes[parent]
        .children
        .iter()
        .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
    {
        return Err(VfsError::new(EEXIST, "name already exists"));
    }
    push_node(state, parent, name, creds.uid, creds.gid, permissions::normalize_mode(mode))
        .map_err(storage_error)
}

fn remove_checked(
    state: &mut State,
    path: &str,
    creds: &Credentials,
    expect_dir: bool,
) -> Result<usize, VfsError> {
    let (parent_path, _name) = split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
    let parent = resolve_checked(state, parent_path, creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("parent directory does not exist")
        } else {
            error
        }
    })?;
    let node = resolve_checked(state, path, creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message(if expect_dir {
                "directory does not exist"
            } else {
                "file does not exist"
            })
        } else {
            error
        }
    })?;
    if node == 0 {
        return Err(VfsError::new(EINVAL, "cannot remove the root directory"));
    }
    permissions::check_modify_dir(
        state.nodes[parent].mode,
        state.nodes[parent].uid,
        state.nodes[parent].gid,
        creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if expect_dir {
        if !state.nodes[node].is_dir {
            return Err(VfsError::new(ENOTDIR, "not a directory"));
        }
        if !state.nodes[node].children.iter().all(|child| !live(state, *child)) {
            return Err(VfsError::new(ENOTEMPTY, "directory is not empty"));
        }
        let mut cursor = state.cwd;
        loop {
            if cursor == node {
                return Err(VfsError::new(
                    EINVAL,
                    "directory contains the current working directory",
                ));
            }
            if cursor == 0 {
                break;
            }
            cursor = state.nodes[cursor].parent;
        }
    } else if state.nodes[node].is_dir {
        return Err(VfsError::new(EINVAL, "not a regular file"));
    }
    Ok(node)
}

/// Create the base tree. Idempotent; returns false only if the initial tree
/// could not be created (which is a kernel-initialization failure).
fn ensure_dir(state: &mut State, path: &str, uid: u32, gid: u32, mode: u16) -> bool {
    if resolve_in(state, path).is_some() {
        return true;
    }
    let root = Credentials::root();
    let Ok(index) = mkdir_at(state, path, &root, mode) else {
        return false;
    };
    state.nodes[index].uid = uid;
    state.nodes[index].gid = gid;
    true
}

fn restore_record(state: &mut State, record: &Record) -> bool {
    let Ok((parent_path, name)) = split_parent(&record.path) else {
        return false;
    };
    let Some(parent) = resolve_in(state, parent_path) else {
        return false;
    };
    if state.nodes[parent]
        .children
        .iter()
        .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
    {
        return false;
    }
    push_node(state, parent, name, record.uid, record.gid, record.mode).is_ok()
}

fn restore_file(state: &mut State, record: &FileRecord) -> bool {
    let Ok((parent_path, name)) = split_parent(&record.path) else {
        return false;
    };
    let Some(parent) = resolve_in(state, parent_path) else {
        return false;
    };
    if !state.nodes[parent].is_dir {
        return false;
    }
    if state.nodes[parent]
        .children
        .iter()
        .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
    {
        return false;
    }
    push_file(
        state,
        parent,
        name,
        record.uid,
        record.gid,
        record.mode,
        &record.content,
    )
    .is_ok()
}

fn path_of(state: &State, index: usize) -> Option<String> {
    if index == 0 {
        return Some(String::from("/"));
    }
    let mut chain = [0usize; 32];
    let mut count = 0usize;
    let mut cursor = index;
    while cursor != 0 {
        if count == chain.len() {
            return None;
        }
        chain[count] = cursor;
        count += 1;
        cursor = state.nodes.get(cursor)?.parent;
    }
    let mut path = String::new();
    for item in (0..count).rev() {
        path.push('/');
        path.push_str(&state.nodes[chain[item]].name);
    }
    Some(path)
}

fn snapshot() -> Vec<Record> {
    let state = TREE.lock();
    let mut records = Vec::new();
    for index in 1..state.nodes.len() {
        if !state.nodes[index].alive || !state.nodes[index].is_dir {
            continue;
        }
        let Some(path) = path_of(&state, index) else {
            continue;
        };
        // Mirrored nodes belong to the mounted volume; the legacy store must
        // not duplicate them.
        if let Some(point) = state.mount.as_ref() {
            if under_path(point, &path) {
                continue;
            }
        }
        records.push(Record {
            path,
            uid: state.nodes[index].uid,
            gid: state.nodes[index].gid,
            mode: state.nodes[index].mode,
        });
    }
    records
}

fn snapshot_files() -> Vec<FileRecord> {
    let state = TREE.lock();
    let mut records = Vec::new();
    for index in 1..state.nodes.len() {
        let node = &state.nodes[index];
        if !node.alive || node.is_dir {
            continue;
        }
        let Some(path) = path_of(&state, index) else {
            continue;
        };
        if let Some(point) = state.mount.as_ref() {
            if under_path(point, &path) {
                continue;
            }
        }
        records.push(FileRecord {
            path,
            uid: node.uid,
            gid: node.gid,
            mode: node.mode,
            content: node.content.clone(),
        });
    }
    records
}

/// Persist every live directory. This is called after a successful mutation;
/// `false` means the VFS is still usable but the update did not reach disk.
pub fn persist() -> bool {
    if !store::available() {
        return false;
    }
    store::save(&snapshot())
}

/// Persist every live file's metadata and content. Directory and file tables
/// commit independently so a file write cannot silently rewrite the tree.
pub fn persist_files() -> bool {
    if !store::available() {
        return false;
    }
    store::save_files(&snapshot_files())
}

pub fn init() -> bool {
    let loaded = store::load();
    let had_loaded_records = loaded
        .as_ref()
        .map(|records| !records.is_empty())
        .unwrap_or(false);
    let mut restored = false;
    let mut state = TREE.lock();
    if !state.nodes.is_empty() {
        return true;
    }
    let now = now_seconds();
    state.nodes.push(Node {
        name: String::from("/"),
        parent: 0,
        children: Vec::new(),
        uid: 0,
        gid: 0,
        mode: MODE_DIR,
        alive: true,
        is_dir: true,
        size: 0,
        content: Vec::new(),
        created: now,
        modified: now,
        accessed: now,
    });
    if let Some(mut records) = loaded {
        if !records.is_empty() {
            records.sort_by_key(|record| record.path.matches('/').count());
            for record in &records {
                restored |= restore_record(&mut state, record);
            }
        }
    }
    let loaded_files = store::load_files();
    if let Some(files) = loaded_files {
        for file in &files {
            restored |= restore_file(&mut state, file);
        }
    }
    let defaults = ensure_dir(&mut state, "/root", 0, 0, MODE_PRIVATE)
        && ensure_dir(&mut state, "/home", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/home/angel", 1000, 1000, MODE_DIR)
        && ensure_dir(&mut state, "/tmp", 0, 0, MODE_WORLD)
        && ensure_dir(&mut state, "/etc", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/bin", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/dev", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/mnt", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/usr", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/usr/pkgs", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/system", 0, 0, MODE_DIR)
        && ensure_dir(&mut state, "/system/packages", 0, 0, MODE_DIR);
    if defaults {
        if let Some(root) = resolve_in(&state, "/root") {
            state.cwd = root;
        }
    }
    drop(state);
    if store::available() {
        let _ = persist();
        let _ = persist_files();
    }
    defaults && (restored || !had_loaded_records)
}

pub fn node_count() -> usize {
    let state = TREE.lock();
    state.nodes.iter().filter(|node| node.alive).count()
}

pub fn dir_count() -> usize {
    let state = TREE.lock();
    state
        .nodes
        .iter()
        .filter(|node| node.alive && node.is_dir)
        .count()
}

pub fn file_count() -> usize {
    let state = TREE.lock();
    live_file_count(&state)
}

/// Inode/dentry view: inode number, parent inode, name, type and size. This is
/// the kernel's live VFS table, not an on-disk AngelFS inode table.
pub fn inode_table() -> Vec<(u64, u64, String, bool, usize)> {
    let state = TREE.lock();
    let mut result = Vec::new();
    for index in 0..state.nodes.len() {
        let node = &state.nodes[index];
        if !node.alive {
            continue;
        }
        result.push((
            index as u64,
            node.parent as u64,
            node.name.clone(),
            node.is_dir,
            node.size,
        ));
    }
    result
}

/// Every live directory with its canonical path, sorted for diagnostics.
pub fn tree() -> Vec<(String, Entry)> {
    let state = TREE.lock();
    let mut result = Vec::new();
    for index in 0..state.nodes.len() {
        if !state.nodes[index].alive {
            continue;
        }
        let Some(path) = path_of(&state, index) else {
            continue;
        };
        if let Some(item) = entry(&state, index) {
            result.push((path, item));
        }
    }
    result.sort_by(|left, right| left.0.cmp(&right.0));
    result
}

pub fn stat(path: &str) -> Option<Entry> {
    // A mounted USB stick answers for its own paths: they are not nodes here.
    if let Some(entry) = crate::xhci::usb_mount::stat(path) {
        return Some(entry);
    }
    let state = TREE.lock();
    let index = resolve_in(&state, path)?;
    entry(&state, index)
}

/// Stat one path after enforcing traversal permission on its parent path.
pub fn stat_as(path: &str, creds: Credentials) -> Result<Entry, VfsError> {
    if let Some(entry) = crate::xhci::usb_mount::stat(path) {
        return Ok(entry);
    }
    let state = TREE.lock();
    let index = resolve_checked(&state, path, &creds)?;
    entry(&state, index).ok_or(VfsError::new(ENOENT, "file does not exist"))
}

pub fn list_as(path: &str, creds: Credentials) -> Result<Vec<Entry>, VfsError> {
    // Below a mounted USB stick the volume is authoritative and read only, so
    // the listing comes from the stick before the tree is consulted.
    if let Some(result) = crate::xhci::usb_mount::list(path) {
        return result.map_err(|message| VfsError::new(EIO, message));
    }
    let state = TREE.lock();
    let index = resolve_checked(&state, path, &creds).map_err(|error| {
        if error.code == ENOENT || error.code == ENOTDIR {
            error.with_message("directory does not exist")
        } else {
            error
        }
    })?;
    let node = &state.nodes[index];
    if !node.is_dir {
        return Err(VfsError::new(ENOTDIR, "not a directory"));
    }
    permissions::check_list(node.mode, node.uid, node.gid, &creds)
        .map_err(|_| VfsError::permission_denied())?;
    let mut result = Vec::new();
    for child in &node.children {
        if let Some(item) = entry(&state, *child) {
            result.push(item);
        }
    }
    result.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(result)
}

pub fn list(path: &str, uid: u32, gid: u32) -> Result<Vec<Entry>, &'static str> {
    list_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

/// Create a directory with the process umask applied to 0777.
pub fn mkdir_as(path: &str, creds: Credentials) -> Result<Entry, VfsError> {
    let mode = permissions::dir_create_mode(creds.umask);
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let (parent_path, name) =
            split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
        let parent = resolve_checked(&state, parent_path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("parent directory does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, parent) || !state.nodes[parent].is_dir {
            return Err(VfsError::new(ENOTDIR, "parent is not a directory"));
        }
        permissions::check_modify_dir(
            state.nodes[parent].mode,
            state.nodes[parent].uid,
            state.nodes[parent].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if state.nodes[parent]
            .children
            .iter()
            .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
        {
            return Err(VfsError::new(EEXIST, "name already exists"));
        }
        if state.nodes.len() >= MAX_NODES {
            return Err(storage_error("directory table full"));
        }
        if let Some(relative) = mount_relative(&state, path) {
            if name.is_empty() || name.len() > NAME_MAX {
                return Err(VfsError::new(EINVAL, "invalid directory name"));
            }
            fs_mount::mkdir(&relative, creds.uid, creds.gid, mode).map_err(storage_error)?;
            mirrored = true;
        }
        let index = push_node(&mut state, parent, name, creds.uid, creds.gid, mode)
            .map_err(storage_error)?;
        entry(&state, index).ok_or(storage_error("directory disappeared"))
    };
    if result.is_ok() && !mirrored {
        let _ = persist();
    }
    result
}

pub fn mkdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    mkdir_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

/// Create a directory with explicit permission bits (no umask applied); used by
/// the Linux syscall layer where the caller already applied its own rules.
pub fn mkdir_mode(path: &str, uid: u32, gid: u32, mode: u16) -> Result<Entry, &'static str> {
    mkdir_mode_checked(path, uid, gid, mode).map_err(|error| error.message)
}

fn mkdir_mode_checked(path: &str, uid: u32, gid: u32, mode: u16) -> Result<Entry, VfsError> {
    let creds = Credentials::from_uid_gid(uid, gid);
    let mode = permissions::normalize_mode(mode);
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let (parent_path, name) =
            split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
        let parent = resolve_checked(&state, parent_path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("parent directory does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, parent) || !state.nodes[parent].is_dir {
            return Err(VfsError::new(ENOTDIR, "parent is not a directory"));
        }
        permissions::check_modify_dir(
            state.nodes[parent].mode,
            state.nodes[parent].uid,
            state.nodes[parent].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if state.nodes[parent]
            .children
            .iter()
            .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
        {
            return Err(VfsError::new(EEXIST, "name already exists"));
        }
        if state.nodes.len() >= MAX_NODES {
            return Err(storage_error("directory table full"));
        }
        if let Some(relative) = mount_relative(&state, path) {
            if name.is_empty() || name.len() > NAME_MAX {
                return Err(VfsError::new(EINVAL, "invalid directory name"));
            }
            fs_mount::mkdir(&relative, creds.uid, creds.gid, mode).map_err(storage_error)?;
            mirrored = true;
        }
        let index = push_node(&mut state, parent, name, creds.uid, creds.gid, mode)
            .map_err(storage_error)?;
        entry(&state, index).ok_or(storage_error("directory disappeared"))
    };
    if result.is_ok() && !mirrored {
        let _ = persist();
    }
    result
}

pub fn rmdir_as(path: &str, creds: Credentials) -> Result<(), VfsError> {
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let node = remove_checked(&mut state, path, &creds, true)?;
        let (parent_path, _) =
            split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
        let parent = resolve_checked(&state, parent_path, &creds)?;
        if let Some(relative) = mount_relative(&state, path) {
            fs_mount::rmdir(&relative).map_err(storage_error)?;
            mirrored = true;
        }
        state.nodes[node].alive = false;
        state.nodes[node].children.clear();
        state.nodes[parent].children.retain(|child| *child != node);
        Ok(())
    };
    if result.is_ok() && !mirrored {
        let _ = persist();
    }
    result
}

pub fn rmdir(path: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    rmdir_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

/// Move or rename a file or directory inside the VFS. The package manager
/// stages an install in a temporary directory and commits it with one rename.
/// Paths inside a mounted AngelFS volume are refused because that mirror has
/// no rename operation.
pub fn rename_as(from: &str, to: &str, creds: Credentials) -> Result<(), VfsError> {
    let mut state = TREE.lock();
    let mut mirrored = false;
    if let Some(point) = state.mount.as_ref() {
        let from_inside = under_path(point, from);
        let to_inside = under_path(point, to);
        if from_inside || to_inside {
            if !(from_inside && to_inside) {
                return Err(VfsError::new(EINVAL, "rename cannot cross the mount point"));
            }
            let relative_from = mount_relative(&state, from)
                .ok_or(VfsError::new(EINVAL, "cannot rename the mount point"))?;
            let relative_to = mount_relative(&state, to)
                .ok_or(VfsError::new(EINVAL, "cannot rename the mount point"))?;
            fs_mount::rename(&relative_from, &relative_to).map_err(storage_error)?;
            mirrored = true;
        }
    }
    let (from_parent_path, _from_name) =
        split_parent(from).map_err(|message| VfsError::new(EINVAL, message))?;
    let (to_parent_path, to_name) =
        split_parent(to).map_err(|message| VfsError::new(EINVAL, message))?;
    let from_parent = resolve_checked(&state, from_parent_path, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("source parent directory does not exist")
        } else {
            error
        }
    })?;
    let to_parent = resolve_checked(&state, to_parent_path, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("destination parent directory does not exist")
        } else {
            error
        }
    })?;
    let source = resolve_checked(&state, from, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("source does not exist")
        } else {
            error
        }
    })?;
    if source == 0 {
        return Err(VfsError::new(EINVAL, "cannot rename the root directory"));
    }
    if !live(&state, source) {
        return Err(VfsError::new(ENOENT, "source does not exist"));
    }
    if !live(&state, from_parent) || !state.nodes[from_parent].is_dir {
        return Err(VfsError::new(
            ENOTDIR,
            "source parent is not a directory",
        ));
    }
    if !live(&state, to_parent) || !state.nodes[to_parent].is_dir {
        return Err(VfsError::new(
            ENOTDIR,
            "destination parent is not a directory",
        ));
    }
    permissions::check_modify_dir(
        state.nodes[from_parent].mode,
        state.nodes[from_parent].uid,
        state.nodes[from_parent].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    permissions::check_modify_dir(
        state.nodes[to_parent].mode,
        state.nodes[to_parent].uid,
        state.nodes[to_parent].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if state.nodes[to_parent]
        .children
        .iter()
        .any(|child| {
            state
                .nodes
                .get(*child)
                .map(|node| node.alive && node.name == to_name)
                .unwrap_or(false)
        })
    {
        return Err(VfsError::new(EEXIST, "destination already exists"));
    }
    let mut cursor = to_parent;
    loop {
        if cursor == source {
            return Err(VfsError::new(
                EINVAL,
                "cannot move a directory into itself",
            ));
        }
        if cursor == 0 {
            break;
        }
        cursor = state.nodes[cursor].parent;
    }
    state.nodes[from_parent].children.retain(|child| *child != source);
    state.nodes[to_parent].children.push(source);
    state.nodes[source].parent = to_parent;
    state.nodes[source].name = String::from(to_name);
    drop(state);
    if !mirrored {
        let _ = persist();
        let _ = persist_files();
    }
    Ok(())
}

pub fn rename(from: &str, to: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    rename_as(from, to, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

pub fn create_file_mode_as(
    path: &str,
    content: &[u8],
    creds: Credentials,
    requested_mode: u16,
) -> Result<Entry, VfsError> {
    let mode = permissions::apply_umask(requested_mode, creds.umask);
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let (parent_path, name) =
            split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
        let parent = resolve_checked(&state, parent_path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("parent directory does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, parent) || !state.nodes[parent].is_dir {
            return Err(VfsError::new(ENOTDIR, "parent is not a directory"));
        }
        permissions::check_modify_dir(
            state.nodes[parent].mode,
            state.nodes[parent].uid,
            state.nodes[parent].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if state.nodes[parent]
            .children
            .iter()
            .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
        {
            return Err(VfsError::new(EEXIST, "name already exists"));
        }
        if state.nodes.len() >= MAX_NODES {
            return Err(storage_error("VFS node table full"));
        }
        if live_file_count(&state) >= MAX_FILES {
            return Err(storage_error("file table full"));
        }
        if let Some(relative) = mount_relative(&state, path) {
            if content.len() > FILE_CONTENT_MAX {
                return Err(storage_error("file content exceeds the AngelFS size limit"));
            }
            fs_mount::create_file(&relative, creds.uid, creds.gid, mode).map_err(storage_error)?;
            if !content.is_empty() {
                fs_mount::write_file(&relative, content).map_err(storage_error)?;
            }
            mirrored = true;
        }
        let mirrored_info = if mirrored {
            match mount_relative(&state, path) {
                Some(relative) => fs_mount::stat(&relative).ok(),
                None => None,
            }
        } else {
            None
        };
        let index = if mirrored {
            push_mirrored_file(
                &mut state,
                parent,
                name,
                creds.uid,
                creds.gid,
                mode,
                content.len(),
            )
            .map_err(storage_error)?
        } else {
            push_file(
                &mut state,
                parent,
                name,
                creds.uid,
                creds.gid,
                mode,
                content,
            )
            .map_err(storage_error)?
        };
        if let Some(info) = mirrored_info {
            let node = &mut state.nodes[index];
            node.created = info.created;
            node.modified = info.modified;
            node.accessed = info.accessed;
        }
        entry(&state, index).ok_or(storage_error("file disappeared"))
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

pub fn create_file_as(
    path: &str,
    content: &[u8],
    creds: Credentials,
) -> Result<Entry, VfsError> {
    create_file_mode_as(path, content, creds, 0o666)
}

pub fn create_file(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
) -> Result<Entry, &'static str> {
    create_file_as(path, content, Credentials::from_uid_gid(uid, gid))
        .map_err(|error| error.message)
}

/// Create a file with explicit permission bits (no umask applied); used by the
/// Linux syscall layer.
pub fn create_file_mode(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
    mode: u16,
) -> Result<Entry, &'static str> {
    let creds = Credentials::from_uid_gid(uid, gid).with_umask(0);
    create_file_mode_as(path, content, creds, mode)
        .map_err(|error| error.message)
}

pub fn write_file_as(
    path: &str,
    content: &[u8],
    creds: Credentials,
) -> Result<Entry, VfsError> {
    let mut mirrored = false;
    let stamp = now_seconds();
    let result = {
        let mut state = TREE.lock();
        let index = resolve_checked(&state, path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("file does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, index) {
            return Err(VfsError::new(ENOENT, "file is gone"));
        }
        if state.nodes[index].is_dir {
            return Err(VfsError::new(EINVAL, "not a regular file"));
        }
        permissions::check_write(
            state.nodes[index].mode,
            state.nodes[index].uid,
            state.nodes[index].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if let Some(relative) = mount_relative(&state, path) {
            if content.len() > FILE_CONTENT_MAX {
                return Err(storage_error("file content exceeds the AngelFS size limit"));
            }
            fs_mount::write_file(&relative, content).map_err(storage_error)?;
            state.nodes[index].content.clear();
            state.nodes[index].size = content.len();
            state.nodes[index].modified = stamp;
            state.nodes[index].created = stamp;
            mirrored = true;
        } else {
            if content.len() > RAM_FILE_MAX {
                return Err(storage_error("file content exceeds 16777216 bytes"));
            }
            state.nodes[index].content.clear();
            state.nodes[index].content.extend_from_slice(content);
            state.nodes[index].size = content.len();
            state.nodes[index].modified = stamp;
            state.nodes[index].created = stamp;
        }
        let modified = if mirrored {
            match mount_relative(&state, path) {
                Some(relative) => fs_mount::stat(&relative)
                    .map(|info| info.modified)
                    .unwrap_or_else(|_| now_seconds()),
                None => now_seconds(),
            }
        } else {
            now_seconds()
        };
        state.nodes[index].modified = modified;
        entry(&state, index).ok_or(storage_error("file disappeared"))
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

pub fn write_file(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
) -> Result<Entry, &'static str> {
    write_file_as(path, content, Credentials::from_uid_gid(uid, gid))
        .map_err(|error| error.message)
}

/// Write `data` at `offset` without changing bytes outside the range. A gap
/// between the old end and the offset is zero-filled. Works on RAM-backed
/// files and on the mounted AngelFS volume.
pub fn write_at(
    path: &str,
    offset: usize,
    data: &[u8],
    uid: u32,
    gid: u32,
) -> Result<usize, &'static str> {
    let creds = Credentials::from_uid_gid(uid, gid);
    write_at_as(path, offset, data, creds).map_err(|error| error.message)
}

pub fn write_at_as(
    path: &str,
    offset: usize,
    data: &[u8],
    creds: Credentials,
) -> Result<usize, VfsError> {
    write_at_impl(path, offset, data, creds, true)
}

fn write_at_impl(
    path: &str,
    offset: usize,
    data: &[u8],
    creds: Credentials,
    persist: bool,
) -> Result<usize, VfsError> {
    let end = offset
        .checked_add(data.len())
        .ok_or_else(|| storage_error("file content exceeds 16777216 bytes"))?;
    let mut mirrored = false;
    let stamp = now_seconds();
    let result = {
        let mut state = TREE.lock();
        let index = resolve_checked(&state, path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("file does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, index) {
            return Err(VfsError::new(ENOENT, "file does not exist"));
        }
        if state.nodes[index].is_dir {
            return Err(VfsError::new(EINVAL, "not a regular file"));
        }
        permissions::check_write(
            state.nodes[index].mode,
            state.nodes[index].uid,
            state.nodes[index].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if let Some(relative) = mount_relative(&state, path) {
            if end > FILE_CONTENT_MAX {
                return Err(storage_error("file content exceeds the AngelFS size limit"));
            }
            fs_mount::write_at(&relative, offset, data).map_err(storage_error)?;
            let node = &mut state.nodes[index];
            node.size = node.size.max(end);
            node.modified = stamp;
            node.created = stamp;
            mirrored = true;
        } else {
            if end > RAM_FILE_MAX {
                return Err(storage_error("file content exceeds 16777216 bytes"));
            }
            let node = &mut state.nodes[index];
            if node.content.len() < offset {
                node.content.resize(offset, 0);
            }
            if node.content.len() < end {
                node.content.resize(end, 0);
            }
            node.content[offset..end].copy_from_slice(data);
            node.size = node.content.len();
            node.modified = stamp;
            node.created = stamp;
        }
        Ok(data.len())
    };
    if result.is_ok() && persist && !mirrored {
        let _ = persist_files();
    }
    result
}

/// Set the length of a regular file. Growing zero-fills, shrinking drops the
/// tail; the inode size and times are updated.
pub fn truncate(path: &str, length: usize, uid: u32, gid: u32) -> Result<(), &'static str> {
    let creds = Credentials::from_uid_gid(uid, gid);
    truncate_as(path, length, creds).map_err(|error| error.message)
}

pub fn truncate_as(path: &str, length: usize, creds: Credentials) -> Result<(), VfsError> {
    let mut mirrored = false;
    let stamp = now_seconds();
    let result = {
        let mut state = TREE.lock();
        let index = resolve_checked(&state, path, &creds).map_err(|error| {
            if error.code == ENOENT {
                error.with_message("file does not exist")
            } else {
                error
            }
        })?;
        if !live(&state, index) {
            return Err(VfsError::new(ENOENT, "file does not exist"));
        }
        if state.nodes[index].is_dir {
            return Err(VfsError::new(EINVAL, "not a regular file"));
        }
        permissions::check_write(
            state.nodes[index].mode,
            state.nodes[index].uid,
            state.nodes[index].gid,
            &creds,
        )
        .map_err(|_| VfsError::permission_denied())?;
        if let Some(relative) = mount_relative(&state, path) {
            if length > FILE_CONTENT_MAX {
                return Err(storage_error("file content exceeds the AngelFS size limit"));
            }
            fs_mount::truncate(&relative, length).map_err(storage_error)?;
            let node = &mut state.nodes[index];
            node.size = length;
            node.modified = stamp;
            node.created = stamp;
            mirrored = true;
        } else {
            if length > RAM_FILE_MAX {
                return Err(storage_error("file content exceeds 16777216 bytes"));
            }
            let node = &mut state.nodes[index];
            node.content.resize(length, 0);
            node.size = length;
            node.modified = stamp;
            node.created = stamp;
        }
        Ok(())
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

/// Streaming file writer: appends chunks at the growing end of one file.
/// RAM-backed files grow in place; the legacy store is flushed once at finish.
pub struct FileWriter {
    path: String,
    creds: Credentials,
    offset: usize,
    mirrored: bool,
}

impl FileWriter {
    /// Bytes written so far.
    pub fn len(&self) -> usize {
        self.offset
    }

    pub fn is_empty(&self) -> bool {
        self.offset == 0
    }

    /// Append one chunk at the current end.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, VfsError> {
        if data.is_empty() {
            return Ok(0);
        }
        write_at_impl(&self.path, self.offset, data, self.creds, false)?;
        self.offset += data.len();
        Ok(data.len())
    }

    /// Flush RAM-backed metadata and return the final size.
    pub fn finish(self) -> Result<usize, VfsError> {
        if !self.mirrored {
            let _ = persist_files();
        }
        Ok(self.offset)
    }
}

/// Create or truncate `path` and open it for streamed writes as `creds`.
pub fn open_writer_as(path: &str, creds: Credentials) -> Result<FileWriter, VfsError> {
    if let Some(entry) = stat(path) {
        if entry.is_dir {
            return Err(VfsError::new(EINVAL, "not a regular file"));
        }
        truncate_as(path, 0, creds)?;
    } else {
        create_file_mode_as(path, b"", creds, 0o666)?;
    }
    let mirrored = {
        let state = TREE.lock();
        mount_relative(&state, path).is_some()
    };
    Ok(FileWriter { path: String::from(path), creds, offset: 0, mirrored })
}

/// True when `creds` may overwrite `path` through [`write_file`].
///
/// The editor asks this before it opens a file, so a file the shell account
/// cannot write is marked read-only in the status row instead of failing at
/// save time. The check reads the same permission bits `write_file` enforces;
/// write_file still wins if the two disagree.
pub fn writable_as(path: &str, creds: Credentials) -> bool {
    let state = TREE.lock();
    let Ok(index) = resolve_checked(&state, path, &creds) else {
        return false;
    };
    if !live(&state, index) || state.nodes[index].is_dir {
        return false;
    }
    permissions::check_write(
        state.nodes[index].mode,
        state.nodes[index].uid,
        state.nodes[index].gid,
        &creds,
    )
    .is_ok()
}

pub fn writable(path: &str, uid: u32, gid: u32) -> bool {
    writable_as(path, Credentials::from_uid_gid(uid, gid))
}

pub fn read_file_as(path: &str, creds: Credentials) -> Result<Vec<u8>, VfsError> {
    if let Some(result) = crate::xhci::usb_mount::read_file(path) {
        return result.map_err(|message| VfsError::new(EIO, message));
    }
    let mut state = TREE.lock();
    let index = resolve_checked(&state, path, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("file does not exist")
        } else {
            error
        }
    })?;
    if !live(&state, index) || state.nodes[index].is_dir {
        return Err(VfsError::new(EINVAL, "not a regular file"));
    }
    permissions::check_read(
        state.nodes[index].mode,
        state.nodes[index].uid,
        state.nodes[index].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if let Some(relative) = mount_relative(&state, path) {
        state.nodes[index].accessed = now_seconds();
        drop(state);
        let result = fs_mount::read_file(&relative);
        if result.is_ok() {
            let stamp = fs_mount::stat(&relative)
                .map(|info| info.accessed)
                .unwrap_or_else(|_| now_seconds());
            let mut state = TREE.lock();
            if let Some(index) = resolve_in(&state, path) {
                if live(&state, index) {
                    state.nodes[index].accessed = stamp;
                }
            }
        }
        return result.map_err(storage_error);
    }
    state.nodes[index].accessed = now_seconds();
    Ok(state.nodes[index].content.clone())
}

pub fn read_file(path: &str, uid: u32, gid: u32) -> Result<Vec<u8>, &'static str> {
    read_file_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

/// Read up to `out.len()` bytes starting at `offset`. Files in a mounted
/// volume are read block-wise through AngelFS without loading the rest of
/// the file; RAM-backed files copy directly from their buffer. Returns the
/// number of bytes copied, 0 at EOF.
pub fn read_at_as(
    path: &str,
    offset: usize,
    out: &mut [u8],
    creds: Credentials,
) -> Result<usize, VfsError> {
    let mut state = TREE.lock();
    let index = resolve_checked(&state, path, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("file does not exist")
        } else {
            error
        }
    })?;
    if !live(&state, index) || state.nodes[index].is_dir {
        return Err(VfsError::new(EINVAL, "not a regular file"));
    }
    permissions::check_read(
        state.nodes[index].mode,
        state.nodes[index].uid,
        state.nodes[index].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if let Some(relative) = mount_relative(&state, path) {
        state.nodes[index].accessed = now_seconds();
        drop(state);
        let result = fs_mount::read_at(&relative, offset, out);
        if result.is_ok() {
            let stamp = fs_mount::stat(&relative)
                .map(|info| info.accessed)
                .unwrap_or_else(|_| now_seconds());
            let mut state = TREE.lock();
            if let Some(index) = resolve_in(&state, path) {
                if live(&state, index) {
                    state.nodes[index].accessed = stamp;
                }
            }
        }
        return result.map_err(storage_error);
    }
    let content = &state.nodes[index].content;
    if offset >= content.len() || out.is_empty() {
        state.nodes[index].accessed = now_seconds();
        return Ok(0);
    }
    let amount = out.len().min(content.len() - offset);
    out[..amount].copy_from_slice(&content[offset..offset + amount]);
    state.nodes[index].accessed = now_seconds();
    Ok(amount)
}

pub fn read_at(
    path: &str,
    offset: usize,
    out: &mut [u8],
    uid: u32,
    gid: u32,
) -> Result<usize, &'static str> {
    read_at_as(path, offset, out, Credentials::from_uid_gid(uid, gid))
        .map_err(|error| error.message)
}

/// Read a file for execution: execute permission is enforced, read permission
/// is not required (as on Unix).
pub fn execute_file_as(path: &str, creds: Credentials) -> Result<Vec<u8>, VfsError> {
    let state = TREE.lock();
    let index = resolve_checked(&state, path, &creds).map_err(|error| {
        if error.code == ENOENT {
            error.with_message("file does not exist")
        } else {
            error
        }
    })?;
    if !live(&state, index) || state.nodes[index].is_dir {
        return Err(VfsError::new(EINVAL, "not a regular file"));
    }
    permissions::check_execute(
        state.nodes[index].mode,
        state.nodes[index].uid,
        state.nodes[index].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    if let Some(relative) = mount_relative(&state, path) {
        drop(state);
        return fs_mount::read_file(&relative).map_err(storage_error);
    }
    Ok(state.nodes[index].content.clone())
}

pub fn unlink_as(path: &str, creds: Credentials) -> Result<(), VfsError> {
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let index = remove_checked(&mut state, path, &creds, false)?;
        let (parent_path, _) =
            split_parent(path).map_err(|message| VfsError::new(EINVAL, message))?;
        let parent = resolve_checked(&state, parent_path, &creds)?;
        if let Some(relative) = mount_relative(&state, path) {
            fs_mount::unlink(&relative).map_err(storage_error)?;
            mirrored = true;
        }
        let stamp = now_seconds();
        state.nodes[index].alive = false;
        state.nodes[index].size = 0;
        state.nodes[index].content.clear();
        state.nodes[parent].children.retain(|child| *child != index);
        state.nodes[parent].modified = stamp;
        state.nodes[parent].created = stamp;
        Ok(())
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

pub fn unlink(path: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    unlink_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

pub fn chdir_as(path: &str, creds: Credentials) -> Result<Entry, VfsError> {
    let mut state = TREE.lock();
    let index = resolve_checked(&state, path, &creds)
        .map_err(|error| error.with_message("directory does not exist"))?;
    if !state.nodes[index].is_dir {
        return Err(VfsError::new(ENOTDIR, "not a directory"));
    }
    permissions::check_traverse(
        state.nodes[index].mode,
        state.nodes[index].uid,
        state.nodes[index].gid,
        &creds,
    )
    .map_err(|_| VfsError::permission_denied())?;
    state.cwd = index;
    entry(&state, index).ok_or(storage_error("directory disappeared"))
}

pub fn chdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    chdir_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}

/// Change mode bits. Root or the owner may chmod; other users get EPERM.
pub fn chmod_as(path: &str, creds: Credentials, mode: u16) -> Result<Entry, VfsError> {
    let mode = permissions::normalize_mode(mode);
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let index = resolve_checked(&state, path, &creds)?;
        permissions::check_chmod(state.nodes[index].uid, &creds)
            .map_err(|_| VfsError::not_permitted())?;
        if let Some(relative) = mount_relative(&state, path) {
            fs_mount::chmod(&relative, mode).map_err(storage_error)?;
            mirrored = true;
        }
        state.nodes[index].mode = mode;
        entry(&state, index).ok_or(storage_error("file disappeared"))
    };
    if let Ok(item) = &result {
        if !mirrored {
            if item.is_dir {
                let _ = persist();
            } else {
                let _ = persist_files();
            }
        }
    }
    result
}

/// Change owner and/or group. Only root may chown; other users get EPERM.
pub fn chown_as(
    path: &str,
    creds: Credentials,
    uid: Option<u32>,
    gid: Option<u32>,
) -> Result<Entry, VfsError> {
    permissions::check_chown(&creds).map_err(|_| VfsError::not_permitted())?;
    let mut mirrored = false;
    let result = {
        let mut state = TREE.lock();
        let index = resolve_checked(&state, path, &creds)?;
        if let Some(relative) = mount_relative(&state, path) {
            fs_mount::chown(&relative, uid, gid).map_err(storage_error)?;
            mirrored = true;
        }
        if let Some(uid) = uid {
            state.nodes[index].uid = uid;
        }
        if let Some(gid) = gid {
            state.nodes[index].gid = gid;
        }
        entry(&state, index).ok_or(storage_error("file disappeared"))
    };
    if let Ok(item) = &result {
        if !mirrored {
            if item.is_dir {
                let _ = persist();
            } else {
                let _ = persist_files();
            }
        }
    }
    result
}

/// True when the current working directory is `path`.
pub fn is_cwd(path: &str) -> bool {
    let state = TREE.lock();
    resolve_in(&state, path).map(|index| index == state.cwd).unwrap_or(false)
}

/// Copy the canonical current working directory into `target`.
pub fn cwd_into(target: &mut [u8]) -> Option<usize> {
    let state = TREE.lock();
    let mut chain = [0usize; 32];
    let mut count = 0usize;
    let mut cursor = state.cwd;
    while cursor != 0 {
        if count == chain.len() {
            return None;
        }
        chain[count] = cursor;
        count += 1;
        cursor = state.nodes[cursor].parent;
    }
    let mut len = 1usize;
    target[0] = b'/';
    for index in (0..count).rev() {
        let name = state.nodes[chain[index]].name.as_bytes();
        if len > 1 {
            if len >= target.len() {
                return None;
            }
            target[len] = b'/';
            len += 1;
        }
        if len + name.len() >= target.len() {
            return None;
        }
        target[len..len + name.len()].copy_from_slice(name);
        len += name.len();
    }
    Some(len)
}

/// Directory whose regular files seed every new home.
pub const SKEL: &str = "/etc/skel";

/// Create `/home/<name>` and copy the regular files from `/etc/skel` into it,
/// owned by the new account. Directories inside the skeleton are skipped.
pub fn populate_home(name: &str, uid: u32, gid: u32) {
    if create_home(name, uid, gid).is_err() {
        return;
    }
    let home = alloc::format!("/home/{}", name);
    let root = Credentials::root();
    let entries = match list_as(SKEL, root) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for item in entries {
        if item.is_dir {
            continue;
        }
        let source = alloc::format!("{}/{}", SKEL, item.name);
        let Ok(bytes) = read_file_as(&source, root) else {
            continue;
        };
        let target = alloc::format!("{}/{}", home, item.name);
        if stat(&target).is_some() {
            continue;
        }
        if create_file_mode_as(&target, &bytes, root, item.mode & 0o777).is_ok() {
            let _ = chown_as(&target, root, Some(uid), Some(gid));
        }
    }
}

/// Create `/home/<name>` as a real directory owned by the new account.
pub fn create_home(name: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    let path = alloc::format!("/home/{}", name);
    let mut state = TREE.lock();
    if let Some(index) = resolve_in(&state, &path) {
        let existing = entry(&state, index).ok_or("home is gone")?;
        if existing.is_dir() {
            return Ok(existing);
        }
        return Err("home exists and is not a directory");
    }
    let root = Credentials::root();
    let index = mkdir_at(&mut state, &path, &root, MODE_DIR).map_err(|error| error.message)?;
    state.nodes[index].uid = uid;
    state.nodes[index].gid = gid;
    let created = entry(&state, index).ok_or("home disappeared")?;
    drop(state);
    let _ = persist();
    Ok(created)
}

/// Remove an empty home directory after the account is gone. Non-empty homes
/// are intentionally left in place rather than silently deleting user data.
pub fn remove_home(name: &str) -> Result<(), &'static str> {
    let path = alloc::format!("/home/{}", name);
    if stat(&path).is_none() {
        return Ok(());
    }
    rmdir(&path, 0, 0)
}

/// Canonical mount point of the mounted volume, if any.
pub fn mount_point() -> Option<String> {
    TREE.lock().mount.clone()
}

/// True when a path lies inside the mounted volume.
pub fn in_mount(path: &str) -> bool {
    let state = TREE.lock();
    match state.mount.as_ref() {
        Some(point) => under_path(point, path),
        None => false,
    }
}

/// Import one node from a mounted volume into the mirror tree. Permission
/// checks were done once for the mount point; every imported node keeps the
/// owner and mode stored in the volume.
fn import_node(state: &mut State, path: &str, info: &EntryInfo) -> bool {
    let Ok((parent_path, name)) = split_parent(path) else {
        return false;
    };
    let Some(parent) = resolve_in(state, parent_path) else {
        return false;
    };
    let result = if info.is_dir {
        push_node(state, parent, name, info.uid, info.gid, info.mode)
    } else {
        push_mirrored_file(
            state,
            parent,
            name,
            info.uid,
            info.gid,
            info.mode,
            info.size as usize,
        )
    };
    let Ok(index) = result else {
        return false;
    };
    let node = &mut state.nodes[index];
    node.created = info.created;
    node.modified = info.modified;
    node.accessed = info.accessed;
    true
}

fn detach_subtree(state: &mut State, index: usize) {
    let mut stack = Vec::new();
    stack.push(index);
    while let Some(node) = stack.pop() {
        if let Some(item) = state.nodes.get(node) {
            stack.extend(item.children.iter().copied());
        }
        if let Some(item) = state.nodes.get_mut(node) {
            item.alive = false;
            item.children.clear();
            item.size = 0;
            item.content.clear();
        }
    }
}

/// Mount an AngelFS volume on an empty directory of the VFS. The volume is
/// read from the `AngelData` partition and mirrored into the tree; a damaged
/// volume is refused with the reason the library reported.
pub fn mount_angelfs(point: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    let mut state = TREE.lock();
    if state.mount.is_some() {
        return Err("an AngelFS volume is already mounted");
    }
    let creds = Credentials::from_uid_gid(uid, gid);
    let index = resolve_in(&state, point).ok_or("mount point does not exist")?;
    if index == 0 {
        return Err("cannot mount over the root directory");
    }
    if !state.nodes[index].is_dir {
        return Err("mount point is not a directory");
    }
    if !permitted(&state.nodes[index], &creds, permissions::MODE_WRITE | permissions::MODE_EXEC) {
        return Err("permission denied");
    }
    if state.nodes[index]
        .children
        .iter()
        .any(|child| live(&state, *child))
    {
        return Err("mount point is not empty");
    }
    let canonical = match path_of(&state, index) {
        Some(path) => path,
        None => return Err("mount point has no path"),
    };
    if let Err(error) = fs_mount::mount() {
        return Err(error);
    }
    let mut entries = match fs_mount::tree() {
        Ok(entries) => entries,
        Err(error) => {
            let _ = fs_mount::unmount();
            return Err(error);
        }
    };
    let dirs = entries.iter().filter(|(_, info)| info.is_dir).count();
    let files = entries.iter().filter(|(_, info)| !info.is_dir).count();
    let alive = state.nodes.iter().filter(|node| node.alive).count();
    if alive + dirs + files > MAX_NODES {
        let _ = fs_mount::unmount();
        return Err("volume holds more nodes than the VFS mirror can hold");
    }
    if files > MAX_FILES {
        let _ = fs_mount::unmount();
        return Err("volume holds more files than the VFS mirror supports");
    }
    if entries.iter().any(|(_, info)| info.size as usize > FILE_CONTENT_MAX) {
        let _ = fs_mount::unmount();
        return Err("volume holds a file larger than the AngelFS size limit");
    }

    let baseline = state.nodes.len();
    let point_children = state.nodes[index].children.clone();
    entries.sort_by_key(|(path, _)| path.matches('/').count());
    let mut imported = true;
    for (relative, info) in &entries {
        let path = alloc::format!("{}{}", canonical, relative);
        if !import_node(&mut state, &path, info) {
            imported = false;
            break;
        }
    }
    if !imported {
        state.nodes.truncate(baseline);
        state.nodes[index].children = point_children;
        let _ = fs_mount::unmount();
        return Err("could not mirror the volume into the VFS");
    }
    state.mount = Some(canonical);
    Ok(())
}

/// Unmount the volume at `point`: flush it, drop it, and remove the mirrored
/// nodes from the tree. The mount point directory stays, empty.
pub fn unmount_angelfs(point: &str) -> Result<(), &'static str> {
    let mut state = TREE.lock();
    let Some(mount) = state.mount.clone() else {
        return Err("no AngelFS volume is mounted");
    };
    let index = resolve_in(&state, point).ok_or("mount point does not exist")?;
    let canonical = path_of(&state, index).ok_or("mount point has no path")?;
    if canonical != mount {
        return Err("that directory is not the mount point");
    }
    if let Some(cwd) = path_of(&state, state.cwd) {
        if cwd != mount && under_path(&mount, &cwd) {
            return Err("the current directory is inside the mounted volume");
        }
    }
    fs_mount::unmount()?;
    let children = state.nodes[index].children.clone();
    for child in children {
        detach_subtree(&mut state, child);
    }
    state.nodes[index].children.clear();
    state.mount = None;
    Ok(())
}

/// Deterministic directory-tree checks used by `vfs test`.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;
    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    let root = stat("/");
    check(root.as_ref().map(|item| item.is_dir()).unwrap_or(false));
    check(stat("/home/angel").map(|item| item.uid == 1000).unwrap_or(false));
    check(stat("/root").map(|item| item.mode == MODE_PRIVATE).unwrap_or(false));
    check(stat("/tmp").map(|item| item.mode == MODE_WORLD).unwrap_or(false));

    let created = mkdir("/tmp/vfs-selftest", 0, 0);
    check(created.is_ok());
    check(mkdir("/tmp/vfs-selftest", 0, 0).is_err());
    check(mkdir("/tmp/vfs-selftest/child", 0, 0).is_ok());
    check(
        stat("/tmp/vfs-selftest/child/..")
            .map(|item| item.name == "vfs-selftest")
            .unwrap_or(false),
    );
    check(
        list("/tmp/vfs-selftest", 0, 0)
            .map(|items| items.len() == 1 && items[0].name == "child")
            .unwrap_or(false),
    );
    check(chdir("/root", 1000, 1000).is_err());
    check(mkdir("/root/vfs-denied", 1000, 1000).is_err());
    check(rmdir("/", 0, 0).is_err());
    check(rmdir("/tmp/vfs-selftest", 0, 0).is_err());

    check(mkdir("/tmp/vfs-owned", 1000, 1000).is_ok());
    check(mkdir("/tmp/vfs-owned/child", 2000, 2000).is_err());
    check(mkdir("/tmp/vfs-owned/child", 1000, 1000).is_ok());
    check(rmdir("/tmp/vfs-owned", 1000, 1000).is_err());
    check(rmdir("/tmp/vfs-owned/child", 1000, 1000).is_ok());
    check(rmdir("/tmp/vfs-owned", 1000, 1000).is_ok());
    check(rmdir("/tmp/vfs-selftest/child", 0, 0).is_ok());
    check(rmdir("/tmp/vfs-selftest", 0, 0).is_ok());

    check(create_home("vfsprobe", 60_000, 60_000).is_ok());
    check(stat("/home/vfsprobe").map(|item| item.uid == 60_000).unwrap_or(false));
    check(remove_home("vfsprobe").is_ok());
    check(stat("/home/vfsprobe").is_none());
    check(stat("/does-not-exist").is_none());
    check(mkdir("", 0, 0).is_err());
    check(mkdir("/tmp/", 0, 0).is_err());

    check(mkdir("/tmp/vfs-filetest", 0, 0).is_ok());
    check(create_file("/tmp/vfs-filetest/note", b"hello", 0, 0).is_ok());
    check(
        stat("/tmp/vfs-filetest/note")
            .map(|item| item.is_file() && item.size == 5)
            .unwrap_or(false),
    );
    check(read_file("/tmp/vfs-filetest/note", 0, 0).map(|data| data == b"hello").unwrap_or(false));
    check(create_file("/tmp/vfs-filetest/note", b"again", 0, 0).is_err());
    check(write_file("/tmp/vfs-filetest/note", b"world", 0, 0).is_ok());
    check(read_file("/tmp/vfs-filetest/note", 0, 0).map(|data| data == b"world").unwrap_or(false));
    check(
        list("/tmp/vfs-filetest", 0, 0)
            .map(|items| items.len() == 1 && items[0].size == 5)
            .unwrap_or(false),
    );
    check(unlink("/tmp/vfs-filetest/note", 0, 0).is_ok());
    check(stat("/tmp/vfs-filetest/note").is_none());
    check(rmdir("/tmp/vfs-filetest", 0, 0).is_ok());
    check(
        create_file("/tmp/vfs-owned-note", b"owner", 1000, 1000).is_ok()
            && write_file("/tmp/vfs-owned-note", b"intruder", 2000, 2000).is_err()
            && unlink("/tmp/vfs-owned-note", 1000, 1000).is_ok(),
    );

    // Permission metadata, matrix enforcement, umask, chmod and chown.
    check(
        stat("/etc")
            .map(|item| item.uid == 0 && item.gid == 0 && item.mode == MODE_DIR)
            .unwrap_or(false),
    );
    check(
        stat("/home/angel")
            .map(|item| item.uid == 1000 && item.gid == 1000 && item.mode == MODE_DIR)
            .unwrap_or(false),
    );
    let root = Credentials::root();
    let owner = Credentials::from_uid_gid(1000, 1000);
    check(
        create_file_as("/etc/vfs-denied", b"x", owner)
            .err()
            .map(|error| error.code)
            == Some(EACCES),
    );
    let group = Credentials::with_groups(3000, 3000, &[2000]);
    let other = Credentials::from_uid_gid(3000, 3000);
    check(mkdir_as("/tmp/vfs-perm", root).is_ok());
    check(chmod_as("/tmp/vfs-perm", root, 0o777).is_ok());
    check(create_file_mode_as("/tmp/vfs-perm/file", b"data", root, 0o600).is_ok());
    check(chown_as("/tmp/vfs-perm/file", root, Some(1000), Some(2000)).is_ok());
    check(
        stat("/tmp/vfs-perm/file")
            .map(|item| item.uid == 1000 && item.gid == 2000 && item.mode == 0o600)
            .unwrap_or(false),
    );
    check(
        read_file_as("/tmp/vfs-perm/file", owner).is_ok()
            && write_file_as("/tmp/vfs-perm/file", b"owner", owner).is_ok(),
    );
    check(
        read_file_as("/tmp/vfs-perm/file", group).is_err()
            && read_file_as("/tmp/vfs-perm/file", other).is_err(),
    );
    check(chmod_as("/tmp/vfs-perm/file", root, 0o640).is_ok());
    check(
        read_file_as("/tmp/vfs-perm/file", group).is_ok()
            && write_file_as("/tmp/vfs-perm/file", b"no", group).is_err()
            && read_file_as("/tmp/vfs-perm/file", other).is_err(),
    );
    check(chmod_as("/tmp/vfs-perm/file", root, 0o604).is_ok());
    check(read_file_as("/tmp/vfs-perm/file", other).is_ok());
    check(chmod_as("/tmp/vfs-perm/file", root, 0o000).is_ok());
    check(
        read_file_as("/tmp/vfs-perm/file", owner).is_err()
            && read_file_as("/tmp/vfs-perm/file", root).is_ok()
            && write_file_as("/tmp/vfs-perm/file", b"root", root).is_ok(),
    );
    check(chmod_as("/tmp/vfs-perm/file", root, 0o040).is_ok());
    check(read_file_as("/tmp/vfs-perm/file", owner).is_err());
    check(chmod_as("/tmp/vfs-perm/file", root, 0o644).is_ok());
    check(
        chmod_as("/tmp/vfs-perm/file", owner, 0o600).is_ok()
            && stat("/tmp/vfs-perm/file")
                .map(|item| item.mode == 0o600)
                .unwrap_or(false),
    );
    check(
        chmod_as("/tmp/vfs-perm/file", other, 0o777)
            .err()
            .map(|error| error.code)
            == Some(EPERM),
    );
    check(
        chown_as("/tmp/vfs-perm/file", owner, Some(3000), None)
            .err()
            .map(|error| error.code)
            == Some(EPERM),
    );
    check(chown_as("/tmp/vfs-perm/file", root, Some(1000), Some(2000)).is_ok());
    check(
        chmod_as("/tmp/vfs-perm/file", root, 0o644).is_ok()
            && execute_file_as("/tmp/vfs-perm/file", owner).is_err(),
    );
    check(
        chmod_as("/tmp/vfs-perm/file", root, 0o611).is_ok()
            && execute_file_as("/tmp/vfs-perm/file", owner).is_err()
            && execute_file_as("/tmp/vfs-perm/file", group).is_ok()
            && execute_file_as("/tmp/vfs-perm/file", other).is_ok(),
    );
    check(
        chmod_as("/tmp/vfs-perm/file", root, 0o711).is_ok()
            && execute_file_as("/tmp/vfs-perm/file", owner).is_ok(),
    );
    check(
        mkdir_as("/tmp/vfs-perm/box", root).is_ok()
            && chown_as("/tmp/vfs-perm/box", root, Some(1000), Some(2000)).is_ok(),
    );
    check(chmod_as("/tmp/vfs-perm/box", root, 0o700).is_ok());
    check(
        list_as("/tmp/vfs-perm/box", owner).is_ok()
            && list_as("/tmp/vfs-perm/box", group).is_err(),
    );
    check(
        create_file_as("/tmp/vfs-perm/box/child", b"box", owner).is_ok()
            && chmod_as("/tmp/vfs-perm/box/child", root, 0o644).is_ok(),
    );
    check(chmod_as("/tmp/vfs-perm/box", root, 0o704).is_ok());
    check(list_as("/tmp/vfs-perm/box", other).is_ok());
    check(stat_as("/tmp/vfs-perm/box/child", other).is_err());
    check(chmod_as("/tmp/vfs-perm/box", root, 0o710).is_ok());
    check(list_as("/tmp/vfs-perm/box", group).is_err());
    check(stat_as("/tmp/vfs-perm/box/child", group).is_ok());
    check(create_file_as("/tmp/vfs-perm/box/group-file", b"g", group).is_err());
    check(chmod_as("/tmp/vfs-perm/box", root, 0o730).is_ok());
    check(create_file_as("/tmp/vfs-perm/box/group-file", b"g", group).is_ok());
    check(list_as("/tmp/vfs-perm/box", group).is_err());
    check(unlink_as("/tmp/vfs-perm/box/group-file", group).is_ok());
    let masked = owner.with_umask(0o077);
    check(
        create_file_as("/tmp/vfs-perm/umask-file", b"m", masked).is_ok()
            && stat("/tmp/vfs-perm/umask-file")
                .map(|item| item.mode == 0o600)
                .unwrap_or(false),
    );
    check(
        mkdir_as("/tmp/vfs-perm/umask-dir", masked).is_ok()
            && stat("/tmp/vfs-perm/umask-dir")
                .map(|item| item.mode == 0o700)
                .unwrap_or(false),
    );
    check(
        create_file_as("/tmp/vfs-perm/umask-file2", b"m", owner.with_umask(0o022)).is_ok()
            && stat("/tmp/vfs-perm/umask-file2")
                .map(|item| item.mode == 0o644)
                .unwrap_or(false),
    );
    check(
        chmod_as("/tmp/vfs-perm/box", root, 0o000).is_ok()
            && list_as("/tmp/vfs-perm/box", root).is_ok()
            && stat_as("/tmp/vfs-perm/box/child", root).is_ok(),
    );
    let _ = unlink_as("/tmp/vfs-perm/box/child", root);
    let _ = rmdir_as("/tmp/vfs-perm/box", root);
    let _ = unlink_as("/tmp/vfs-perm/file", root);
    let _ = unlink_as("/tmp/vfs-perm/umask-file", root);
    let _ = unlink_as("/tmp/vfs-perm/umask-file2", root);
    let _ = rmdir_as("/tmp/vfs-perm/umask-dir", root);
    let _ = rmdir_as("/tmp/vfs-perm", root);

    (checks, failures)
}
