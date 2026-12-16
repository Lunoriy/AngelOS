import sys

text = open("/tmp/vfs_br.rs", encoding="utf-8").read()


def sub(old, new, count=1):
    global text
    found = text.count(old)
    if found != count:
        raise SystemExit(f"expected {count} got {found} for: {old[:70]!r}")
    text = text.replace(old, new, count)


sub("pub const NAME_MAX: usize = 32;", "pub const NAME_MAX: usize = 56;")

sub(
    """    pub children: usize,
    pub size: usize,
    pub is_dir: bool,
}

impl Entry {""",
    """    pub children: usize,
    pub size: usize,
    pub is_dir: bool,
    /// Creation (birth) time, seconds since the UNIX epoch.
    pub created: u64,
    /// Last modification time, seconds since the UNIX epoch.
    pub modified: u64,
    /// Last access time, seconds since the UNIX epoch.
    pub accessed: u64,
}

impl Entry {""",
)

sub(
    """    size: usize,
    content: Vec<u8>,
}

struct State {""",
    """    size: usize,
    content: Vec<u8>,
    created: u64,
    modified: u64,
    accessed: u64,
}

struct State {""",
)

sub(
    "static TREE: SpinLock<State> = SpinLock::new(State::new());\n",
    """static TREE: SpinLock<State> = SpinLock::new(State::new());

/// Seconds since the UNIX epoch from the kernel wall clock.
fn now_seconds() -> u64 {
    let unix = crate::clock::now().unix();
    if unix < 0 {
        0
    } else {
        unix as u64
    }
}
""",
)

sub(
    """        size: node.size,
        is_dir: node.is_dir,
    })
}""",
    """        size: node.size,
        is_dir: node.is_dir,
        created: node.created,
        modified: node.modified,
        accessed: node.accessed,
    })
}""",
)

i = text.index("fn push_node(")
j = text.index("\nfn live_file_count", i)
part = text[i:j]
part = part.replace(
    "    let index = state.nodes.len();\n    state.nodes.push(Node {",
    "    let index = state.nodes.len();\n    let now = now_seconds();\n    state.nodes.push(Node {",
    1,
)
part = part.replace(
    "        size: 0,\n        content: Vec::new(),\n    });",
    "        size: 0,\n        content: Vec::new(),\n        created: now,\n        modified: now,\n        accessed: now,\n    });",
    1,
)
if "created: now" not in part:
    raise SystemExit("push_node stamp missing")
text = text[:i] + part + text[j:]

i = text.index("fn push_file_node(")
j = text.index("\nfn push_file(", i)
part = text[i:j]
part = part.replace(
    "    let index = state.nodes.len();\n    state.nodes.push(Node {",
    "    let index = state.nodes.len();\n    let now = now_seconds();\n    state.nodes.push(Node {",
    1,
)
part = part.replace(
    "        content: if mirrored { Vec::new() } else { content.to_vec() },\n    });",
    "        content: if mirrored { Vec::new() } else { content.to_vec() },\n        created: now,\n        modified: now,\n        accessed: now,\n    });",
    1,
)
if "created: now" not in part:
    raise SystemExit("push_file_node stamp missing")
text = text[:i] + part + text[j:]

i = text.index("pub fn init() -> bool {")
j = text.index("\npub fn node_count", i)
part = text[i:j]
part = part.replace(
    '    state.nodes.push(Node {\n        name: String::from("/"),',
    '    let now = now_seconds();\n    state.nodes.push(Node {\n        name: String::from("/"),',
    1,
)
part = part.replace(
    "        size: 0,\n        content: Vec::new(),\n    });",
    "        size: 0,\n        content: Vec::new(),\n        created: now,\n        modified: now,\n        accessed: now,\n    });",
    1,
)
if "created: now" not in part:
    raise SystemExit("init stamp missing")
text = text[:i] + part + text[j:]

sub(
    """        let index = if mirrored {
            push_mirrored_file(""",
    """        let mirrored_info = if mirrored {
            match mount_relative(&state, path) {
                Some(relative) => fs_mount::stat(&relative).ok(),
                None => None,
            }
        } else {
            None
        };
        let index = if mirrored {
            push_mirrored_file(""",
)
sub(
    """            .map_err(storage_error)?
        };
        entry(&state, index).ok_or(storage_error("file disappeared"))
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

pub fn create_file_as(""",
    """            .map_err(storage_error)?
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

pub fn create_file_as(""",
)

i = text.index("pub fn write_file_as(")
j = text.index("\npub fn write_file(\n", i)
part = text[i:j]
part = part.replace(
    "    let mut mirrored = false;\n    let result = {",
    "    let mut mirrored = false;\n    let stamp = now_seconds();\n    let result = {",
    1,
)
part = part.replace(
    "            state.nodes[index].content.clear();\n            state.nodes[index].size = content.len();\n            mirrored = true;",
    "            state.nodes[index].content.clear();\n            state.nodes[index].size = content.len();\n            state.nodes[index].modified = stamp;\n            state.nodes[index].created = stamp;\n            mirrored = true;",
    1,
)
part = part.replace(
    "            state.nodes[index].content.clear();\n            state.nodes[index].content.extend_from_slice(content);\n            state.nodes[index].size = content.len();\n        }",
    """            state.nodes[index].content.clear();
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
        state.nodes[index].modified = modified;""",
    1,
)
if "let modified = if mirrored" not in part:
    raise SystemExit("write_file_as stamps missing")
text = text[:i] + part + text[j:]

i = text.index("pub fn read_file_as(")
j = text.index("\npub fn read_file(", i)
part = text[i:j]
part = part.replace("    let state = TREE.lock();", "    let mut state = TREE.lock();", 1)
part = part.replace(
    """    if let Some(relative) = mount_relative(&state, path) {
        drop(state);
        return fs_mount::read_file(&relative).map_err(storage_error);
    }
    Ok(state.nodes[index].content.clone())""",
    """    if let Some(relative) = mount_relative(&state, path) {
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
    Ok(state.nodes[index].content.clone())""",
    1,
)
if "accessed = stamp" not in part:
    raise SystemExit("read_file_as stamps missing")
text = text[:i] + part + text[j:]

i = text.index("pub fn read_at_as(")
j = text.index("\npub fn read_at(", i)
part = text[i:j]
part = part.replace("    let state = TREE.lock();", "    let mut state = TREE.lock();", 1)
part = part.replace(
    """    if let Some(relative) = mount_relative(&state, path) {
        drop(state);
        return fs_mount::read_at(&relative, offset, out).map_err(storage_error);
    }
    let content = &state.nodes[index].content;
    if offset >= content.len() || out.is_empty() {
        return Ok(0);
    }
    let amount = out.len().min(content.len() - offset);
    out[..amount].copy_from_slice(&content[offset..offset + amount]);
    Ok(amount)""",
    """    if let Some(relative) = mount_relative(&state, path) {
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
    Ok(amount)""",
    1,
)
if part.count("accessed = stamp") != 1 or "state.nodes[index].accessed = now_seconds();" not in part:
    raise SystemExit("read_at_as stamps missing")
text = text[:i] + part + text[j:]

sub(
    """    let mut state = TREE.lock();
    if let Some(point) = state.mount.as_ref() {
        if under_path(point, from) || under_path(point, to) {
            return Err(VfsError::new(
                EINVAL,
                "rename is not supported inside a mounted volume",
            ));
        }
    }""",
    """    let mut state = TREE.lock();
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
    }""",
)
sub(
    """    state.nodes[source].name = String::from(to_name);
    drop(state);
    let _ = persist();
    let _ = persist_files();
    Ok(())
}""",
    """    state.nodes[source].name = String::from(to_name);
    drop(state);
    if !mirrored {
        let _ = persist();
        let _ = persist_files();
    }
    Ok(())
}""",
)

sub(
    """        state.nodes[index].alive = false;
        state.nodes[index].size = 0;
        state.nodes[index].content.clear();
        state.nodes[parent].children.retain(|child| *child != index);
        Ok(())
    };
    if result.is_ok() && !mirrored {
        let _ = persist_files();
    }
    result
}

pub fn unlink(""",
    """        let stamp = now_seconds();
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

pub fn unlink(""",
)

sub(
    """    if info.is_dir {
        push_node(state, parent, name, info.uid, info.gid, info.mode).is_ok()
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
        .is_ok()
    }
}""",
    """    let result = if info.is_dir {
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
}""",
)

sub(
    """pub fn mkdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
    mkdir_as(path, Credentials::from_uid_gid(uid, gid)).map_err(|error| error.message)
}
""",
    """pub fn mkdir(path: &str, uid: u32, gid: u32) -> Result<Entry, &'static str> {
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
""",
)

sub(
    """pub fn create_file(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
) -> Result<Entry, &'static str> {
    create_file_as(path, content, Credentials::from_uid_gid(uid, gid))
        .map_err(|error| error.message)
}
""",
    """pub fn create_file(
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
""",
)

sub(
    """pub fn write_file(
    path: &str,
    content: &[u8],
    uid: u32,
    gid: u32,
) -> Result<Entry, &'static str> {
    write_file_as(path, content, Credentials::from_uid_gid(uid, gid))
        .map_err(|error| error.message)
}
""",
    """pub fn write_file(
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
    let end = offset
        .checked_add(data.len())
        .ok_or_else(|| storage_error("file content exceeds 262144 bytes"))?;
    if end > FILE_CONTENT_MAX {
        return Err(storage_error("file content exceeds 262144 bytes"));
    }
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
            fs_mount::write_at(&relative, offset, data).map_err(storage_error)?;
            let node = &mut state.nodes[index];
            node.size = node.size.max(end);
            node.modified = stamp;
            node.created = stamp;
            mirrored = true;
        } else {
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
    if result.is_ok() && !mirrored {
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
    if length > FILE_CONTENT_MAX {
        return Err(storage_error("file content exceeds 262144 bytes"));
    }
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
            let mut content = fs_mount::read_file(&relative).map_err(storage_error)?;
            content.resize(length, 0);
            fs_mount::write_file(&relative, &content).map_err(storage_error)?;
            let node = &mut state.nodes[index];
            node.size = length;
            node.modified = stamp;
            node.created = stamp;
            mirrored = true;
        } else {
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
""",
)

if "<<<<<<<" in text or ">>>>>>>" in text:
    raise SystemExit("markers in output")
open("/tmp/vfs_final.rs", "w", encoding="utf-8").write(text)
print("vfs_final lines:", len(text.splitlines()))

open("kernel/src/vfs.rs", "w", encoding="utf-8").write(open("/tmp/vfs_final.rs", encoding="utf-8").read())
