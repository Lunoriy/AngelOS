//! ANGEL VFS — a real directory tree with a persistent commit path.
//!
//! Every node is an owned directory object with a parent, children, owner,
//! group, mode and path resolution. Kernel code and the shell use the same
//! tree, so `/home/<user>` and `/root` are actual directories, not display
//! metadata. After every successful mutation the live directory list is written
//! to the `AngelData` partition through `store.rs`; without that partition the
//! tree remains RAM-only and reports that honestly.
//!
//! Files are real VFS nodes with owner/mode and up to 4 KiB of content. The
//! persistent file table is independent of the directory table; a general
//! block layer, extents and AngelFS are still later slices.

use alloc::string::String;
use alloc::vec::Vec;

use crate::store::{self, FileRecord, Record};
use crate::sync::SpinLock;

pub const NAME_MAX: usize = 32;
pub const PATH_MAX: usize = 160;
pub const MAX_NODES: usize = 64;
pub const FILE_CONTENT_MAX: usize = store::FILE_MAX;

const MODE_DIR: u16 = 0o755;
const MODE_PRIVATE: u16 = 0o700;
const MODE_WORLD: u16 = 0o777;
const MODE_FILE: u16 = 0o644;
const ACCESS_READ: u16 = 0o4;
const ACCESS_WRITE: u16 = 0o2;
const ACCESS_EXEC: u16 = 0o1;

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
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.is_dir
    }

    pub fn is_file(&self) -> bool {
        !self.is_dir
    }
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
    content: Vec<u8>,
}

struct State {
    nodes: Vec<Node>,
    cwd: usize,
}

impl State {
    const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            cwd: 0,
        }
    }
}

static TREE: SpinLock<State> = SpinLock::new(State::new());

fn live(state: &State, index: usize) -> bool {
    state.nodes.get(index).map(|node| node.alive).unwrap_or(false)
}

fn permitted(node: &Node, uid: u32, gid: u32, bits: u16) -> bool {
    if uid == 0 {
        return true;
    }
    let allowed = if uid == node.uid {
        (node.mode >> 6) & 0o7
    } else if gid == node.gid {
        (node.mode >> 3) & 0o7
    } else {
        node.mode & 0o7
    };
    allowed & bits == bits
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
        size: node.content.len(),
        is_dir: node.is_dir,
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
    state.nodes.push(Node {
        name: String::from(name),
        parent,
        children: Vec::new(),
        uid,
        gid,
        mode,
        alive: true,
        is_dir: true,
        content: Vec::new(),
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

fn push_file(
    state: &mut State,
    parent: usize,
    name: &str,
    uid: u32,
    gid: u32,
    mode: u16,
    content: &[u8],
) -> Result<usize, &'static str> {
    if state.nodes.len() >= MAX_NODES {
        return Err("VFS node table full");
    }
    if live_file_count(state) >= store::MAX_FILES {
        return Err("file table full");
    }
    if content.len() > FILE_CONTENT_MAX {
        return Err("file content exceeds 4096 bytes");
    }
    let index = state.nodes.len();
    state.nodes.push(Node {
        name: String::from(name),
        parent,
        children: Vec::new(),
        uid,
        gid,
        mode,
        alive: true,
        is_dir: false,
        content: content.to_vec(),
    });
    state.nodes[parent].children.push(index);
    Ok(index)
}

fn mkdir_at(
    state: &mut State,
    path: &str,
    uid: u32,
    gid: u32,
    mode: u16,
) -> Result<usize, &'static str> {
    let (parent_path, name) = split_parent(path)?;
    let parent = resolve_in(state, parent_path).ok_or("parent directory does not exist")?;
    if !live(state, parent) {
        return Err("parent directory is gone");
    }
    if !permitted(&state.nodes[parent], uid, gid, ACCESS_WRITE | ACCESS_EXEC) {
        return Err("permission denied");
    }
    if state.nodes[parent]
        .children
        .iter()
        .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
    {
        return Err("name already exists");
    }
    push_node(state, parent, name, uid, gid, mode)
}

fn remove_at(state: &mut State, path: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    let (parent_path, _name) = split_parent(path)?;
    let parent = resolve_in(state, parent_path).ok_or("parent directory does not exist")?;
    let node = resolve_in(state, path).ok_or("directory does not exist")?;
    if node == 0 {
        return Err("cannot remove the root directory");
    }
    if !permitted(&state.nodes[parent], uid, gid, ACCESS_WRITE | ACCESS_EXEC) {
        return Err("permission denied");
    }
    if !state.nodes[node].is_dir {
        return Err("not a directory");
    }
    if !state.nodes[node].children.iter().all(|child| !live(state, *child)) {
        return Err("directory is not empty");
    }
    let mut cursor = state.cwd;
    while cursor != 0 {
        if cursor == node {
            return Err("directory contains the current working directory");
        }
        cursor = state.nodes[cursor].parent;
    }
    if cursor == node {
        return Err("directory contains the current working directory");
    }
    state.nodes[node].alive = false;
    state.nodes[parent].children.retain(|child| *child != node);
    Ok(())
}

/// Create the base tree. Idempotent; returns false only if the initial tree
/// could not be created (which is a kernel-initialization failure).
fn ensure_dir(state: &mut State, path: &str, uid: u32, gid: u32, mode: u16) -> bool {
    if resolve_in(state, path).is_some() {
        return true;
    }
    let Ok(index) = mkdir_at(state, path, 0, 0, mode) else {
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
    state.nodes.push(Node {
        name: String::from("/"),
        parent: 0,
        children: Vec::new(),
        uid: 0,
        gid: 0,
        mode: MODE_DIR,
        alive: true,
        is_dir: true,
        content: Vec::new(),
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
        && ensure_dir(&mut state, "/dev", 0, 0, MODE_DIR);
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
            node.content.len(),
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
    let state = TREE.lock();
    let index = resolve_in(&state, path)?;
    entry(&state, index)
}

pub fn list(path: &str, uid: u32, gid: u32) -> Result<Vec<Entry>, &'static str> {
    let state = TREE.lock();
    let index = resolve_in(&state, path).ok_or("directory does not exist")?;
    if !permitted(&state.nodes[index], uid, gid, ACCESS_READ | ACCESS_EXEC) {
        return Err("permission denied");
    }
    let mut result = Vec::new();
    for child in &state.nodes[index].children {
        if let Some(item) = entry(&state, *child) {
            result.push(item);
        }
    }
    result.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(result)
}

pub fn mkdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    let result = {
        let mut state = TREE.lock();
        let index = mkdir_at(&mut state, path, uid, gid, MODE_DIR)?;
        entry(&state, index).ok_or("directory disappeared")
    };
    if result.is_ok() {
        let _ = persist();
    }
    result
}

pub fn rmdir(path: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    let result = {
        let mut state = TREE.lock();
        remove_at(&mut state, path, uid, gid)
    };
    if result.is_ok() {
        let _ = persist();
    }
    result
}

pub fn create_file(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
) -> Result<Entry, &'static str> {
    let result = {
        let mut state = TREE.lock();
        let (parent_path, name) = split_parent(path)?;
        let parent = resolve_in(&state, parent_path).ok_or("parent directory does not exist")?;
        if !live(&state, parent) || !state.nodes[parent].is_dir {
            return Err("parent is not a directory");
        }
        if !permitted(&state.nodes[parent], uid, gid, ACCESS_WRITE | ACCESS_EXEC) {
            return Err("permission denied");
        }
        if state.nodes[parent]
            .children
            .iter()
            .any(|child| state.nodes[*child].alive && state.nodes[*child].name == name)
        {
            return Err("name already exists");
        }
        let index = push_file(&mut state, parent, name, uid, gid, MODE_FILE, content)?;
        entry(&state, index).ok_or("file disappeared")
    };
    if result.is_ok() {
        let _ = persist_files();
    }
    result
}

pub fn write_file(path: &str, content: &[u8], uid: u32, gid: u32) -> Result<Entry, &'static str> {
    if content.len() > FILE_CONTENT_MAX {
        return Err("file content exceeds 4096 bytes");
    }
    let result = {
        let mut state = TREE.lock();
        let index = resolve_in(&state, path).ok_or("file does not exist")?;
        if !live(&state, index) {
            return Err("file is gone");
        }
        if state.nodes[index].is_dir {
            return Err("not a regular file");
        }
        if !permitted(&state.nodes[index], uid, gid, ACCESS_WRITE) {
            return Err("permission denied");
        }
        state.nodes[index].content.clear();
        state.nodes[index].content.extend_from_slice(content);
        entry(&state, index).ok_or("file disappeared")
    };
    if result.is_ok() {
        let _ = persist_files();
    }
    result
}

pub fn read_file(path: &str, uid: u32, gid: u32) -> Result<Vec<u8>, &'static str> {
    let state = TREE.lock();
    let index = resolve_in(&state, path).ok_or("file does not exist")?;
    if !live(&state, index) || state.nodes[index].is_dir {
        return Err("not a regular file");
    }
    if !permitted(&state.nodes[index], uid, gid, ACCESS_READ) {
        return Err("permission denied");
    }
    Ok(state.nodes[index].content.clone())
}

pub fn unlink(path: &str, uid: u32, gid: u32) -> Result<(), &'static str> {
    let result = {
        let mut state = TREE.lock();
        let (parent_path, _name) = split_parent(path)?;
        let parent = resolve_in(&state, parent_path).ok_or("parent directory does not exist")?;
        let index = resolve_in(&state, path).ok_or("file does not exist")?;
        if state.nodes[index].is_dir {
            return Err("not a regular file");
        }
        if !permitted(&state.nodes[parent], uid, gid, ACCESS_WRITE | ACCESS_EXEC) {
            return Err("permission denied");
        }
        state.nodes[index].alive = false;
        state.nodes[index].content.clear();
        state.nodes[parent].children.retain(|child| *child != index);
        Ok(())
    };
    if result.is_ok() {
        let _ = persist_files();
    }
    result
}

pub fn chdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    let mut state = TREE.lock();
    let index = resolve_in(&state, path).ok_or("directory does not exist")?;
    if !permitted(&state.nodes[index], uid, gid, ACCESS_EXEC) {
        return Err("permission denied");
    }
    state.cwd = index;
    entry(&state, index).ok_or("directory disappeared")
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
    let index = mkdir_at(&mut state, &path, 0, 0, MODE_DIR)?;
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

    (checks, failures)
}
