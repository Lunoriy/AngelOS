//! AngelGit: native Git object store, index and commits for AngelOS.
//!
//! The crate is `no_std` and has no external dependencies. It writes a real
//! Git repository layout: `.git/HEAD`, `.git/refs/heads/<name>`,
//! `.git/objects/xx/yyyy...` (zlib stream with stored DEFLATE blocks around
//! `blob <size>\0` bytes) and `.git/index` version 2. All file I/O goes through
//! the [`FileSystem`] trait, so the kernel backs it with the VFS and the host
//! tests back it with AngelFS.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod index;
pub mod sha1;
pub mod zlib;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use index::IndexEntry;

/// Every failure AngelGit reports. No command panics on bad input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitError {
    NotFound,
    AlreadyExists,
    NotARepository,
    AlreadyRepository,
    NotADirectory,
    IsADirectory,
    InvalidPath,
    InvalidIndex,
    InvalidObject,
    InvalidArgument(&'static str),
    NothingToCommit,
    BranchNotFound,
    NoCommits,
    Io(&'static str),
}

impl GitError {
    pub const fn message(&self) -> &'static str {
        match self {
            Self::NotFound => "path does not exist",
            Self::AlreadyExists => "already exists",
            Self::NotARepository => "not a git repository (run git init)",
            Self::AlreadyRepository => "repository already exists",
            Self::NotADirectory => "path component is not a directory",
            Self::IsADirectory => "path is a directory",
            Self::InvalidPath => "invalid path",
            Self::InvalidIndex => "index is corrupt or has an unsupported format",
            Self::InvalidObject => "object is missing, corrupt or uses an unsupported compression",
            Self::InvalidArgument(reason) => reason,
            Self::NothingToCommit => "nothing to commit",
            Self::BranchNotFound => "branch not found",
            Self::NoCommits => "no commits yet",
            Self::Io(reason) => reason,
        }
    }
}

impl core::fmt::Display for GitError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.message())
    }
}

/// One directory entry returned by [`FileSystem::list_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
}

/// Metadata needed for index entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub is_dir: bool,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    pub ino: u32,
}

/// File operations AngelGit needs. Paths are absolute inside the backing
/// filesystem. `write_file` creates or replaces a regular file.
pub trait FileSystem {
    fn stat(&mut self, path: &str) -> Result<Option<FileInfo>, GitError>;
    fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, GitError>;
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, GitError>;
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), GitError>;
    fn mkdir(&mut self, path: &str) -> Result<(), GitError>;
    fn remove_file(&mut self, path: &str) -> Result<(), GitError>;
}

pub struct Repo<'a> {
    fs: &'a mut dyn FileSystem,
    root: String,
}

enum Head {
    Unborn(String),
    Branch(String, [u8; 20]),
    Detached([u8; 20]),
}

struct CommitData {
    tree: [u8; 20],
    parents: Vec<[u8; 20]>,
    author: String,
    message: String,
}

enum BuildTree {
    File([u8; 20]),
    Dir(BTreeMap<String, BuildTree>),
}

impl<'a> Repo<'a> {
    pub fn new(fs: &'a mut dyn FileSystem, root: &str) -> Self {
        let mut trimmed = root.trim_end_matches('/');
        if trimmed.is_empty() {
            trimmed = "/";
        }
        Self {
            fs,
            root: String::from(trimmed),
        }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    fn path(&self, rel: &str) -> String {
        if rel.is_empty() {
            return String::from(self.root.as_str());
        }
        if self.root == "/" {
            format!("/{}", rel)
        } else {
            format!("{}/{}", self.root, rel)
        }
    }

    fn require_repo(&mut self) -> Result<(), GitError> {
        let head = self.path(".git/HEAD");
        match self.fs.stat(&head)? {
            Some(info) if !info.is_dir => Ok(()),
            _ => Err(GitError::NotARepository),
        }
    }

    fn ensure_dir_all(&mut self, rel: &str) -> Result<(), GitError> {
        let mut prefix = String::new();
        for component in rel.split('/') {
            if component.is_empty() {
                continue;
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            let abs = self.path(&prefix);
            match self.fs.stat(&abs)? {
                Some(info) if info.is_dir => {}
                Some(_) => return Err(GitError::NotADirectory),
                None => match self.fs.mkdir(&abs) {
                    Ok(()) | Err(GitError::AlreadyExists) => {}
                    Err(error) => return Err(error),
                },
            }
        }
        Ok(())
    }

    fn read_head(&mut self) -> Result<Head, GitError> {
        let abs = self.path(".git/HEAD");
        let data = match self.fs.read_file(&abs) {
            Ok(data) => data,
            Err(GitError::NotFound) => return Err(GitError::NotARepository),
            Err(error) => return Err(error),
        };
        let text = core::str::from_utf8(&data)
            .map_err(|_| GitError::InvalidObject)?
            .trim();
        if let Some(rest) = text.strip_prefix("ref: ") {
            let reference = rest.trim();
            let branch = reference
                .strip_prefix("refs/heads/")
                .ok_or(GitError::InvalidObject)?;
            if !valid_branch(branch) {
                return Err(GitError::InvalidObject);
            }
            return match self.read_ref(reference)? {
                Some(oid) => Ok(Head::Branch(String::from(branch), oid)),
                None => Ok(Head::Unborn(String::from(branch))),
            };
        }
        let oid = sha1::parse_hex(text).ok_or(GitError::InvalidObject)?;
        Ok(Head::Detached(oid))
    }

    fn read_ref(&mut self, reference: &str) -> Result<Option<[u8; 20]>, GitError> {
        let rel = format!(".git/{}", reference);
        let abs = self.path(&rel);
        match self.fs.stat(&abs)? {
            None => Ok(None),
            Some(info) if info.is_dir => Err(GitError::InvalidObject),
            Some(_) => {
                let data = self.fs.read_file(&abs)?;
                let text = core::str::from_utf8(&data)
                    .map_err(|_| GitError::InvalidObject)?
                    .trim();
                let oid = sha1::parse_hex(text).ok_or(GitError::InvalidObject)?;
                Ok(Some(oid))
            }
        }
    }

    fn write_ref(&mut self, reference: &str, oid: [u8; 20]) -> Result<(), GitError> {
        let rel = format!(".git/{}", reference);
        if let Some(position) = rel.rfind('/') {
            self.ensure_dir_all(&rel[..position])?;
        }
        let abs = self.path(&rel);
        let text = format!("{}\n", sha1::hex(&oid));
        self.fs.write_file(&abs, text.as_bytes())
    }

    fn resolve_head(&mut self) -> Result<Option<[u8; 20]>, GitError> {
        match self.read_head()? {
            Head::Unborn(_) => Ok(None),
            Head::Branch(_, oid) | Head::Detached(oid) => Ok(Some(oid)),
        }
    }

    fn object_bytes(kind: &str, content: &[u8]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(kind.len() + 24 + content.len());
        raw.extend_from_slice(kind.as_bytes());
        raw.push(b' ');
        raw.extend_from_slice(format!("{}", content.len()).as_bytes());
        raw.push(0);
        raw.extend_from_slice(content);
        raw
    }

    fn blob_oid(content: &[u8]) -> [u8; 20] {
        sha1::sha1(&Self::object_bytes("blob", content))
    }

    fn write_object(&mut self, kind: &str, content: &[u8]) -> Result<[u8; 20], GitError> {
        let raw = Self::object_bytes(kind, content);
        let oid = sha1::sha1(&raw);
        let hex = sha1::hex(&oid);
        let fanout = format!(".git/objects/{}", &hex[..2]);
        let rel = format!("{}/{}", fanout, &hex[2..]);
        let abs = self.path(&rel);
        if self.fs.stat(&abs)?.is_none() {
            self.ensure_dir_all(&fanout)?;
            let compressed = zlib::compress_stored(&raw);
            self.fs.write_file(&abs, &compressed)?;
        }
        Ok(oid)
    }

    fn read_object(&mut self, oid: &[u8; 20]) -> Result<(String, Vec<u8>), GitError> {
        let hex = sha1::hex(oid);
        let rel = format!(".git/objects/{}/{}", &hex[..2], &hex[2..]);
        let abs = self.path(&rel);
        let compressed = match self.fs.read_file(&abs) {
            Ok(data) => data,
            Err(GitError::NotFound) => return Err(GitError::InvalidObject),
            Err(error) => return Err(error),
        };
        let raw = zlib::decompress_stored(&compressed)?;
        if sha1::sha1(&raw) != *oid {
            return Err(GitError::InvalidObject);
        }
        let nul = raw
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(GitError::InvalidObject)?;
        let header = core::str::from_utf8(&raw[..nul]).map_err(|_| GitError::InvalidObject)?;
        let mut parts = header.split(' ');
        let kind = parts.next().ok_or(GitError::InvalidObject)?;
        let size_text = parts.next().ok_or(GitError::InvalidObject)?;
        if parts.next().is_some() || !matches!(kind, "blob" | "tree" | "commit") {
            return Err(GitError::InvalidObject);
        }
        let size: usize = size_text.parse().map_err(|_| GitError::InvalidObject)?;
        let content = raw[nul + 1..].to_vec();
        if content.len() != size {
            return Err(GitError::InvalidObject);
        }
        Ok((String::from(kind), content))
    }

    fn read_index(&mut self) -> Result<Vec<IndexEntry>, GitError> {
        let abs = self.path(".git/index");
        match self.fs.stat(&abs)? {
            None => Ok(Vec::new()),
            Some(info) if info.is_dir => Err(GitError::InvalidIndex),
            Some(_) => {
                let data = self.fs.read_file(&abs)?;
                index::parse(&data)
            }
        }
    }

    fn write_index(&mut self, mut entries: Vec<IndexEntry>) -> Result<(), GitError> {
        entries.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
        let bytes = index::encode(&entries)?;
        let abs = self.path(".git/index");
        self.fs.write_file(&abs, &bytes)
    }

    /// Create `.git` with HEAD on `main`, empty object/ref directories and a
    /// minimal config.
    pub fn init(&mut self) -> Result<String, GitError> {
        match self.fs.stat(&self.path(""))? {
            Some(info) if info.is_dir => {}
            Some(_) => return Err(GitError::NotADirectory),
            None => return Err(GitError::NotFound),
        }
        if self.fs.stat(&self.path(".git"))?.is_some() {
            return Err(GitError::AlreadyRepository);
        }
        self.ensure_dir_all(".git/objects")?;
        self.ensure_dir_all(".git/refs/heads")?;
        let head = self.path(".git/HEAD");
        self.fs.write_file(&head, b"ref: refs/heads/main\n")?;
        let config = self.path(".git/config");
        self.fs.write_file(
            &config,
            b"[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
        )?;
        Ok(String::from(
            "Initialized empty Git repository on branch 'main'\n",
        ))
    }

    pub fn rev_parse_head(&mut self) -> Result<String, GitError> {
        self.require_repo()?;
        let oid = self.resolve_head()?.ok_or(GitError::NoCommits)?;
        Ok(format!("{}\n", sha1::hex(&oid)))
    }

    fn walk_dir(&mut self, rel: &str, out: &mut Vec<String>) -> Result<(), GitError> {
        let abs = self.path(rel);
        let mut entries = self.fs.list_dir(&abs)?;
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        for item in entries {
            if item.name == ".git" || item.name == "." || item.name == ".." {
                continue;
            }
            let child = if rel.is_empty() {
                item.name.clone()
            } else {
                format!("{}/{}", rel, item.name)
            };
            if item.is_dir {
                self.walk_dir(&child, out)?;
            } else {
                out.push(child);
            }
        }
        Ok(())
    }

    fn collect_worktree(&mut self) -> Result<Vec<String>, GitError> {
        let mut out = Vec::new();
        self.walk_dir("", &mut out)?;
        out.sort();
        Ok(out)
    }

    fn collect_add_paths(&mut self, cleaned: &str) -> Result<Vec<String>, GitError> {
        if cleaned == "." {
            return self.collect_worktree();
        }
        let abs = self.path(cleaned);
        match self.fs.stat(&abs)? {
            None => Err(GitError::NotFound),
            Some(info) if info.is_dir => {
                let mut out = Vec::new();
                self.walk_dir(cleaned, &mut out)?;
                out.sort();
                Ok(out)
            }
            Some(_) => Ok(vec![String::from(cleaned)]),
        }
    }

    /// Stage one file or a directory tree in the index.
    pub fn add(&mut self, path: &str, now: u64) -> Result<String, GitError> {
        self.add_paths(&[path], now)
    }

    /// Stage one or more files or directory trees in a single index write.
    pub fn add_paths(&mut self, paths: &[&str], now: u64) -> Result<String, GitError> {
        self.require_repo()?;
        if paths.is_empty() {
            return Err(GitError::InvalidArgument("usage: git add <path>"));
        }
        let mut entries = self.read_index()?;
        let mut map: BTreeMap<String, IndexEntry> = entries
            .drain(..)
            .map(|entry| (entry.path.clone(), entry))
            .collect();
        let mut files: Vec<String> = Vec::new();
        for path in paths {
            let cleaned = normalize_repo_path(path)?;
            let collected = self.collect_add_paths(&cleaned)?;
            if collected.is_empty() {
                return Err(GitError::NotFound);
            }
            files.extend(collected);
        }
        files.sort();
        files.dedup();
        let count = files.len();
        for rel in files {
            let abs = self.path(&rel);
            let info = self.fs.stat(&abs)?.ok_or(GitError::NotFound)?;
            if info.is_dir {
                return Err(GitError::IsADirectory);
            }
            let content = self.fs.read_file(&abs)?;
            let oid = self.write_object("blob", &content)?;
            let timestamp = clamp_time(now);
            map.insert(
                rel.clone(),
                IndexEntry {
                    path: rel,
                    oid,
                    ctime_seconds: timestamp,
                    ctime_nanos: 0,
                    mtime_seconds: timestamp,
                    mtime_nanos: 0,
                    dev: 0,
                    ino: info.ino,
                    mode: 0o100644,
                    uid: info.uid,
                    gid: info.gid,
                    size: content.len() as u32,
                },
            );
        }
        self.write_index(map.into_values().collect())?;
        Ok(format!(
            "Added {} path(s) from {}\n",
            count,
            paths.join(" ")
        ))
    }

    fn parse_commit(data: &[u8]) -> Result<CommitData, GitError> {
        let text = core::str::from_utf8(data).map_err(|_| GitError::InvalidObject)?;
        let split = text.find("\n\n").ok_or(GitError::InvalidObject)?;
        let headers = &text[..split];
        let message = String::from(&text[split + 2..]);
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = String::new();
        for line in headers.split('\n') {
            if let Some(value) = line.strip_prefix("tree ") {
                tree = Some(sha1::parse_hex(value.trim()).ok_or(GitError::InvalidObject)?);
            } else if let Some(value) = line.strip_prefix("parent ") {
                parents.push(sha1::parse_hex(value.trim()).ok_or(GitError::InvalidObject)?);
            } else if let Some(value) = line.strip_prefix("author ") {
                author = String::from(value);
            }
        }
        Ok(CommitData {
            tree: tree.ok_or(GitError::InvalidObject)?,
            parents,
            author,
            message,
        })
    }

    fn read_commit(&mut self, oid: &[u8; 20]) -> Result<CommitData, GitError> {
        let (kind, data) = self.read_object(oid)?;
        if kind != "commit" {
            return Err(GitError::InvalidObject);
        }
        Self::parse_commit(&data)
    }

    fn read_build_tree(
        &mut self,
        node: &BTreeMap<String, BuildTree>,
    ) -> Result<[u8; 20], GitError> {
        let mut items: Vec<(String, bool, [u8; 20])> = Vec::new();
        for (name, child) in node {
            match child {
                BuildTree::File(oid) => items.push((name.clone(), false, *oid)),
                BuildTree::Dir(children) => {
                    let oid = self.read_build_tree(children)?;
                    items.push((name.clone(), true, oid));
                }
            }
        }
        items.sort_by(|left, right| {
            tree_sort_key(&left.0, left.1).cmp(&tree_sort_key(&right.0, right.1))
        });
        let mut body = Vec::new();
        for (name, is_dir, oid) in items {
            if is_dir {
                body.extend_from_slice(b"40000 ");
            } else {
                body.extend_from_slice(b"100644 ");
            }
            body.extend_from_slice(name.as_bytes());
            body.push(0);
            body.extend_from_slice(&oid);
        }
        self.write_object("tree", &body)
    }

    fn build_tree_object(&mut self, entries: &[IndexEntry]) -> Result<Option<[u8; 20]>, GitError> {
        if entries.is_empty() {
            return Ok(None);
        }
        let mut root: BTreeMap<String, BuildTree> = BTreeMap::new();
        for entry in entries {
            let parts: Vec<&str> = entry.path.split('/').collect();
            if parts.is_empty()
                || parts
                    .iter()
                    .any(|part| part.is_empty() || *part == "." || *part == ".." || *part == ".git")
            {
                return Err(GitError::InvalidPath);
            }
            insert_build(&mut root, &parts, entry.oid)?;
        }
        Ok(Some(self.read_build_tree(&root)?))
    }

    fn collect_tree(
        &mut self,
        oid: &[u8; 20],
        prefix: &str,
        out: &mut Vec<(String, [u8; 20], u32)>,
    ) -> Result<(), GitError> {
        let (kind, data) = self.read_object(oid)?;
        if kind != "tree" {
            return Err(GitError::InvalidObject);
        }
        let mut pos = 0usize;
        while pos < data.len() {
            let space = data[pos..]
                .iter()
                .position(|byte| *byte == b' ')
                .map(|at| at + pos)
                .ok_or(GitError::InvalidObject)?;
            let mode_text =
                core::str::from_utf8(&data[pos..space]).map_err(|_| GitError::InvalidObject)?;
            let mode = u32::from_str_radix(mode_text, 8).map_err(|_| GitError::InvalidObject)?;
            let nul = data[space + 1..]
                .iter()
                .position(|byte| *byte == 0)
                .map(|at| at + space + 1)
                .ok_or(GitError::InvalidObject)?;
            let name =
                core::str::from_utf8(&data[space + 1..nul]).map_err(|_| GitError::InvalidObject)?;
            if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                return Err(GitError::InvalidObject);
            }
            if nul + 21 > data.len() {
                return Err(GitError::InvalidObject);
            }
            let mut child = [0u8; 20];
            child.copy_from_slice(&data[nul + 1..nul + 21]);
            let path = if prefix.is_empty() {
                String::from(name)
            } else {
                format!("{}/{}", prefix, name)
            };
            if mode == 0o40000 {
                self.collect_tree(&child, &path, out)?;
            } else if mode == 0o100644 || mode == 0o100755 {
                out.push((path, child, mode));
            } else {
                return Err(GitError::InvalidObject);
            }
            pos = nul + 21;
        }
        Ok(())
    }

    fn head_tree_map(&mut self) -> Result<BTreeMap<String, [u8; 20]>, GitError> {
        let head = self.read_head()?;
        let commit_oid = match head {
            Head::Unborn(_) => return Ok(BTreeMap::new()),
            Head::Branch(_, oid) | Head::Detached(oid) => oid,
        };
        let commit = self.read_commit(&commit_oid)?;
        let mut files = Vec::new();
        self.collect_tree(&commit.tree, "", &mut files)?;
        Ok(files
            .into_iter()
            .map(|(path, oid, _)| (path, oid))
            .collect())
    }

    /// Create a commit from the staged index and move the current branch.
    pub fn commit(
        &mut self,
        message: &str,
        author_name: &str,
        author_email: &str,
        now: u64,
    ) -> Result<String, GitError> {
        self.require_repo()?;
        if message.trim().is_empty() {
            return Err(GitError::InvalidArgument("empty commit message"));
        }
        if message.as_bytes().contains(&0) {
            return Err(GitError::InvalidArgument("invalid commit message"));
        }
        let signature = format_signature(author_name, author_email, now)?;
        let (branch, parent) = match self.read_head()? {
            Head::Unborn(branch) => (branch, None),
            Head::Branch(branch, oid) => (branch, Some(oid)),
            Head::Detached(_) => {
                return Err(GitError::InvalidArgument("detached HEAD is not supported"))
            }
        };
        let entries = self.read_index()?;
        for entry in &entries {
            let (kind, _) = self.read_object(&entry.oid)?;
            if kind != "blob" {
                return Err(GitError::InvalidObject);
            }
        }
        let tree = self
            .build_tree_object(&entries)?
            .ok_or(GitError::NothingToCommit)?;
        if let Some(parent_oid) = parent {
            let parent_commit = self.read_commit(&parent_oid)?;
            if parent_commit.tree == tree {
                return Err(GitError::NothingToCommit);
            }
        }
        let mut body = String::new();
        body.push_str(&format!("tree {}\n", sha1::hex(&tree)));
        if let Some(parent_oid) = parent {
            body.push_str(&format!("parent {}\n", sha1::hex(&parent_oid)));
        }
        body.push_str(&format!(
            "author {}\ncommitter {}\n\n",
            signature, signature
        ));
        body.push_str(message);
        if !message.ends_with('\n') {
            body.push('\n');
        }
        let oid = self.write_object("commit", body.as_bytes())?;
        self.write_ref(&format!("refs/heads/{}", branch), oid)?;
        Ok(sha1::hex(&oid))
    }

    /// Human-readable status for the working tree, index and HEAD.
    pub fn status(&mut self) -> Result<String, GitError> {
        self.require_repo()?;
        let head = self.read_head()?;
        let (branch_line, branch_name) = match &head {
            Head::Unborn(branch) | Head::Branch(branch, _) => {
                (format!("On branch {}\n", branch), Some(branch.clone()))
            }
            Head::Detached(oid) => (format!("HEAD detached at {}\n", &sha1::hex(oid)[..7]), None),
        };
        let _ = branch_name;
        let head_map = self.head_tree_map()?;
        let entries = self.read_index()?;
        let mut index_map: BTreeMap<String, [u8; 20]> = BTreeMap::new();
        for entry in &entries {
            index_map.insert(entry.path.clone(), entry.oid);
        }

        let mut staged: Vec<String> = Vec::new();
        let mut paths: BTreeMap<String, ()> = BTreeMap::new();
        for path in head_map.keys() {
            paths.insert(path.clone(), ());
        }
        for path in index_map.keys() {
            paths.insert(path.clone(), ());
        }
        for path in paths.keys() {
            match (head_map.get(path), index_map.get(path)) {
                (None, Some(_)) => staged.push(format!("  added:    {}\n", path)),
                (Some(_), None) => staged.push(format!("  deleted:  {}\n", path)),
                (Some(old), Some(new)) if old != new => {
                    staged.push(format!("  modified: {}\n", path))
                }
                _ => {}
            }
        }

        let mut unstaged: Vec<String> = Vec::new();
        for entry in &entries {
            let abs = self.path(&entry.path);
            match self.fs.stat(&abs)? {
                None => unstaged.push(format!("  deleted:  {}\n", entry.path)),
                Some(info) if info.is_dir => unstaged.push(format!("  deleted:  {}\n", entry.path)),
                Some(_) => {
                    let content = self.fs.read_file(&abs)?;
                    if Self::blob_oid(&content) != entry.oid {
                        unstaged.push(format!("  modified: {}\n", entry.path));
                    }
                }
            }
        }

        let worktree = self.collect_worktree()?;
        let mut untracked: Vec<String> = Vec::new();
        for path in worktree {
            if !index_map.contains_key(&path) {
                untracked.push(format!("  {}\n", path));
            }
        }

        let mut out = branch_line;
        if !staged.is_empty() {
            out.push_str("Changes to be committed:\n");
            for line in staged {
                out.push_str(&line);
            }
        }
        if !unstaged.is_empty() {
            out.push_str("Changes not staged for commit:\n");
            for line in unstaged {
                out.push_str(&line);
            }
        }
        if !untracked.is_empty() {
            out.push_str("Untracked files:\n");
            for line in untracked {
                out.push_str(&line);
            }
        }
        if out.lines().count() == 1 {
            out.push_str("nothing to commit, working tree clean\n");
        }
        Ok(out)
    }

    /// Unified-style diff of the working tree against the HEAD tree.
    pub fn diff(&mut self) -> Result<String, GitError> {
        self.require_repo()?;
        let head_map = self.head_tree_map()?;
        let worktree = self.collect_worktree()?;
        let mut paths: BTreeMap<String, ()> = BTreeMap::new();
        for path in head_map.keys() {
            paths.insert(path.clone(), ());
        }
        for path in &worktree {
            paths.insert(path.clone(), ());
        }
        let mut out = String::new();
        for path in paths.keys() {
            let old = match head_map.get(path) {
                Some(oid) => {
                    let (kind, data) = self.read_object(oid)?;
                    if kind != "blob" {
                        return Err(GitError::InvalidObject);
                    }
                    Some(data)
                }
                None => None,
            };
            let abs = self.path(path);
            let new = match self.fs.stat(&abs)? {
                Some(info) if !info.is_dir => Some(self.fs.read_file(&abs)?),
                _ => None,
            };
            if let (Some(old_bytes), Some(new_bytes)) = (&old, &new) {
                if old_bytes == new_bytes {
                    continue;
                }
            }
            if old.is_none() && new.is_none() {
                continue;
            }
            out.push_str(&unified_diff(path, old.as_deref(), new.as_deref()));
        }
        Ok(out)
    }

    pub fn log(&mut self) -> Result<String, GitError> {
        self.require_repo()?;
        let mut oid = self.resolve_head()?.ok_or(GitError::NoCommits)?;
        let mut out = String::new();
        let mut count = 0usize;
        loop {
            let commit = self.read_commit(&oid)?;
            if count > 0 {
                out.push('\n');
            }
            out.push_str(&format!("commit {}\n", sha1::hex(&oid)));
            out.push_str(&format!("Author: {}\n", commit.author));
            out.push_str(&format!(
                "Date:   {}\n\n",
                format_author_date(&commit.author)
            ));
            for line in commit.message.trim_end_matches('\n').split('\n') {
                out.push_str(&format!("    {}\n", line));
            }
            count += 1;
            match commit.parents.first() {
                Some(parent) => oid = *parent,
                None => break,
            }
            if count > 1024 {
                return Err(GitError::InvalidObject);
            }
        }
        Ok(out)
    }

    fn collect_branches(
        &mut self,
        rel_dir: &str,
        prefix: &str,
        out: &mut Vec<String>,
    ) -> Result<(), GitError> {
        let abs = self.path(rel_dir);
        let entries = match self.fs.list_dir(&abs) {
            Ok(entries) => entries,
            Err(GitError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        for item in entries {
            let name = if prefix.is_empty() {
                item.name.clone()
            } else {
                format!("{}/{}", prefix, item.name)
            };
            let child_rel = format!("{}/{}", rel_dir, item.name);
            if item.is_dir {
                self.collect_branches(&child_rel, &name, out)?;
            } else {
                out.push(name);
            }
        }
        Ok(())
    }

    fn current_branch(&mut self) -> Result<Option<String>, GitError> {
        match self.read_head()? {
            Head::Unborn(branch) | Head::Branch(branch, _) => Ok(Some(branch)),
            Head::Detached(_) => Ok(None),
        }
    }

    pub fn branches(&mut self) -> Result<String, GitError> {
        self.require_repo()?;
        let current = self.current_branch()?;
        let mut names = Vec::new();
        self.collect_branches(".git/refs/heads", "", &mut names)?;
        names.sort();
        let mut out = String::new();
        for name in names {
            let marker = if current.as_deref() == Some(name.as_str()) {
                "* "
            } else {
                "  "
            };
            out.push_str(&format!("{}{}\n", marker, name));
        }
        Ok(out)
    }

    pub fn create_branch(&mut self, name: &str) -> Result<String, GitError> {
        self.require_repo()?;
        if !valid_branch(name) {
            return Err(GitError::InvalidArgument("invalid branch name"));
        }
        let oid = self.resolve_head()?.ok_or(GitError::NoCommits)?;
        let reference = format!("refs/heads/{}", name);
        if self.read_ref(&reference)?.is_some() {
            return Err(GitError::AlreadyExists);
        }
        self.write_ref(&reference, oid)?;
        Ok(format!("Created branch '{}'\n", name))
    }

    pub fn checkout(&mut self, branch: &str, now: u64) -> Result<String, GitError> {
        self.require_repo()?;
        if !valid_branch(branch) {
            return Err(GitError::InvalidArgument("invalid branch name"));
        }
        let reference = format!("refs/heads/{}", branch);
        let commit_oid = self.read_ref(&reference)?.ok_or(GitError::BranchNotFound)?;
        let commit = self.read_commit(&commit_oid)?;
        let mut files = Vec::new();
        self.collect_tree(&commit.tree, "", &mut files)?;
        let mut target: BTreeMap<String, [u8; 20]> = BTreeMap::new();
        for (path, oid, _) in &files {
            target.insert(path.clone(), *oid);
        }

        let current_entries = self.read_index()?;
        for entry in &current_entries {
            if !target.contains_key(&entry.path) {
                let abs = self.path(&entry.path);
                match self.fs.remove_file(&abs) {
                    Ok(()) | Err(GitError::NotFound) => {}
                    Err(error) => return Err(error),
                }
            }
        }

        let timestamp = clamp_time(now);
        let mut new_entries = Vec::new();
        for (path, oid) in &target {
            let (kind, content) = self.read_object(oid)?;
            if kind != "blob" {
                return Err(GitError::InvalidObject);
            }
            if let Some(position) = path.rfind('/') {
                self.ensure_dir_all(&path[..position])?;
            }
            let abs = self.path(path);
            if let Some(info) = self.fs.stat(&abs)? {
                if info.is_dir {
                    return Err(GitError::IsADirectory);
                }
            }
            self.fs.write_file(&abs, &content)?;
            let info = self.fs.stat(&abs)?;
            let (ino, uid, gid) = info
                .map(|info| (info.ino, info.uid, info.gid))
                .unwrap_or((0, 0, 0));
            new_entries.push(IndexEntry {
                path: path.clone(),
                oid: *oid,
                ctime_seconds: timestamp,
                ctime_nanos: 0,
                mtime_seconds: timestamp,
                mtime_nanos: 0,
                dev: 0,
                ino,
                mode: 0o100644,
                uid,
                gid,
                size: content.len() as u32,
            });
        }
        self.write_index(new_entries)?;
        let head = self.path(".git/HEAD");
        let text = format!("ref: refs/heads/{}\n", branch);
        self.fs.write_file(&head, text.as_bytes())?;
        Ok(format!("Switched to branch '{}'\n", branch))
    }

    /// Dispatch a parsed command line (`args[0]` is the subcommand).
    pub fn run<S: AsRef<str>>(
        &mut self,
        args: &[S],
        now: u64,
        author: &str,
        email: &str,
    ) -> Result<String, GitError> {
        let words: Vec<&str> = args.iter().map(|arg| arg.as_ref()).collect();
        let command = words.first().copied().unwrap_or("");
        match command {
            "" => Err(GitError::InvalidArgument("missing git subcommand")),
            "init" => {
                if words.len() != 1 {
                    return Err(GitError::InvalidArgument("usage: git init"));
                }
                self.init()
            }
            "status" => {
                if words.len() != 1 {
                    return Err(GitError::InvalidArgument("usage: git status"));
                }
                self.status()
            }
            "add" => {
                if words.len() < 2 {
                    return Err(GitError::InvalidArgument("usage: git add <path>"));
                }
                self.add_paths(&words[1..], now)
            }
            "commit" => {
                if words.get(1) != Some(&"-m") {
                    return Err(GitError::InvalidArgument(
                        "usage: git commit -m \"message\"",
                    ));
                }
                if words.len() < 3 {
                    return Err(GitError::InvalidArgument(
                        "usage: git commit -m \"message\"",
                    ));
                }
                let message = words[2..].join(" ");
                let hash = self.commit(&message, author, email, now)?;
                let branch = self
                    .current_branch()?
                    .unwrap_or_else(|| String::from("HEAD"));
                let subject = message.lines().next().unwrap_or("");
                Ok(format!("[{} {}] {}\n", branch, &hash[..7], subject))
            }
            "log" => {
                if words.len() != 1 {
                    return Err(GitError::InvalidArgument("usage: git log"));
                }
                self.log()
            }
            "diff" => {
                if words.len() != 1 {
                    return Err(GitError::InvalidArgument("usage: git diff"));
                }
                self.diff()
            }
            "checkout" => {
                let branch = words
                    .get(1)
                    .copied()
                    .ok_or(GitError::InvalidArgument("usage: git checkout <branch>"))?;
                if words.len() > 2 {
                    return Err(GitError::InvalidArgument("usage: git checkout <branch>"));
                }
                self.checkout(branch, now)
            }
            "branch" => match words.len() {
                1 => self.branches(),
                2 => self.create_branch(words[1]),
                _ => Err(GitError::InvalidArgument("usage: git branch [name]")),
            },
            "rev-parse" => {
                if words.get(1) != Some(&"HEAD") || words.len() > 2 {
                    return Err(GitError::InvalidArgument("usage: git rev-parse HEAD"));
                }
                self.rev_parse_head()
            }
            _ => Err(GitError::InvalidArgument("unknown git subcommand")),
        }
    }
}

/// Split a shell command line into words. Single and double quotes group
/// whitespace into one argument; an unterminated quote is an error.
pub fn split_args(text: &str) -> Result<Vec<String>, &'static str> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut single = false;
    let mut double = false;
    for character in text.chars() {
        if single {
            if character == '\'' {
                single = false;
            } else {
                current.push(character);
            }
            has_token = true;
        } else if double {
            if character == '"' {
                double = false;
            } else {
                current.push(character);
            }
            has_token = true;
        } else {
            match character {
                '\'' => {
                    single = true;
                    has_token = true;
                }
                '"' => {
                    double = true;
                    has_token = true;
                }
                value if value.is_whitespace() => {
                    if has_token {
                        args.push(core::mem::take(&mut current));
                        has_token = false;
                    }
                }
                value => {
                    current.push(value);
                    has_token = true;
                }
            }
        }
    }
    if single || double {
        return Err("unterminated quote");
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

fn clamp_time(now: u64) -> u32 {
    if now > u32::MAX as u64 {
        u32::MAX
    } else {
        now as u32
    }
}

fn normalize_repo_path(path: &str) -> Result<String, GitError> {
    if path.is_empty() {
        return Err(GitError::InvalidPath);
    }
    if path.starts_with('/') {
        return Err(GitError::InvalidPath);
    }
    let mut parts: Vec<&str> = Vec::new();
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." || component == ".git" || component.bytes().any(|byte| byte == 0) {
            return Err(GitError::InvalidPath);
        }
        parts.push(component);
    }
    if parts.is_empty() {
        Ok(String::from("."))
    } else {
        Ok(parts.join("/"))
    }
}

fn valid_branch(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 64
        || name == "HEAD"
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.contains("//")
        || name.contains("..")
    {
        return false;
    }
    name.split('/').all(|component| {
        !component.is_empty()
            && component != "."
            && component != ".."
            && component
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    })
}

fn format_signature(name: &str, email: &str, now: u64) -> Result<String, GitError> {
    if name.is_empty()
        || email.is_empty()
        || name
            .bytes()
            .any(|byte| byte == b'\n' || byte == b'<' || byte == b'>' || byte == 0)
        || email
            .bytes()
            .any(|byte| byte == b'\n' || byte == b'<' || byte == b'>' || byte == 0)
    {
        return Err(GitError::InvalidArgument("invalid author name or email"));
    }
    Ok(format!("{} <{}> {} +0000", name, email, now))
}

fn insert_build(
    node: &mut BTreeMap<String, BuildTree>,
    parts: &[&str],
    oid: [u8; 20],
) -> Result<(), GitError> {
    let first = parts[0];
    if parts.len() == 1 {
        if node.contains_key(first) {
            return Err(GitError::InvalidPath);
        }
        node.insert(String::from(first), BuildTree::File(oid));
        return Ok(());
    }
    let child = node
        .entry(String::from(first))
        .or_insert_with(|| BuildTree::Dir(BTreeMap::new()));
    match child {
        BuildTree::Dir(map) => insert_build(map, &parts[1..], oid),
        BuildTree::File(_) => Err(GitError::InvalidPath),
    }
}

fn tree_sort_key(name: &str, is_dir: bool) -> Vec<u8> {
    let mut key = Vec::with_capacity(name.len() + 1);
    key.extend_from_slice(name.as_bytes());
    key.push(if is_dir { b'/' } else { 0 });
    key
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split_inclusive('\n').collect()
    }
}

#[derive(Clone, Copy)]
enum DiffOp {
    Same(usize),
    Delete(usize),
    Insert(usize),
}

fn diff_ops(old: &[&str], new: &[&str]) -> Vec<DiffOp> {
    let n = old.len();
    let m = new.len();
    if (n + 1).saturating_mul(m + 1) > 4_000_000 {
        let mut ops = Vec::with_capacity(n + m);
        for index in 0..n {
            ops.push(DiffOp::Delete(index));
        }
        for index in 0..m {
            ops.push(DiffOp::Insert(index));
        }
        return ops;
    }
    let width = m + 1;
    let mut table = vec![0usize; (n + 1) * width];
    let mut i = n;
    while i > 0 {
        i -= 1;
        let mut j = m;
        while j > 0 {
            j -= 1;
            table[i * width + j] = if old[i] == new[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                let down = table[(i + 1) * width + j];
                let right = table[i * width + j + 1];
                if down >= right {
                    down
                } else {
                    right
                }
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            ops.push(DiffOp::Same(i));
            i += 1;
            j += 1;
        } else if j == m || (i < n && table[(i + 1) * width + j] >= table[i * width + j + 1]) {
            ops.push(DiffOp::Delete(i));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(j));
            j += 1;
        }
    }
    ops
}

fn push_diff_line(out: &mut String, prefix: char, line: &str) {
    out.push(prefix);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
        out.push_str("\\ No newline at end of file\n");
    }
}

fn unified_diff(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> String {
    let mut out = String::new();
    out.push_str(&format!("diff --git a/{0} b/{0}\n", path));
    if old.is_some() {
        out.push_str(&format!("--- a/{}\n", path));
    } else {
        out.push_str("--- /dev/null\n");
    }
    if new.is_some() {
        out.push_str(&format!("+++ b/{}\n", path));
    } else {
        out.push_str("+++ /dev/null\n");
    }
    let binary = old
        .unwrap_or(&[])
        .iter()
        .chain(new.unwrap_or(&[]).iter())
        .any(|byte| *byte == 0);
    if binary {
        out.push_str(&format!("Binary files differ\n"));
        return out;
    }
    let old_text = match old {
        Some(bytes) => match core::str::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                out.push_str("Binary files differ\n");
                return out;
            }
        },
        None => "",
    };
    let new_text = match new {
        Some(bytes) => match core::str::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                out.push_str("Binary files differ\n");
                return out;
            }
        },
        None => "",
    };
    let old_lines = split_lines(old_text);
    let new_lines = split_lines(new_text);
    let ops = diff_ops(&old_lines, &new_lines);
    let changes: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, DiffOp::Same(_)))
        .map(|(index, _)| index)
        .collect();
    if changes.is_empty() {
        return out;
    }
    let mut cursor = 0usize;
    while cursor < changes.len() {
        let start = changes[cursor].saturating_sub(3);
        let mut end = (changes[cursor] + 4).min(ops.len());
        let mut next = cursor + 1;
        while next < changes.len() && changes[next] <= end + 3 {
            end = (changes[next] + 4).min(ops.len());
            next += 1;
        }
        let mut old_before = 0usize;
        let mut new_before = 0usize;
        for op in &ops[..start] {
            match op {
                DiffOp::Same(_) => {
                    old_before += 1;
                    new_before += 1;
                }
                DiffOp::Delete(_) => old_before += 1,
                DiffOp::Insert(_) => new_before += 1,
            }
        }
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in &ops[start..end] {
            match op {
                DiffOp::Same(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(_) => old_count += 1,
                DiffOp::Insert(_) => new_count += 1,
            }
        }
        let old_start = if old_count == 0 {
            old_before
        } else {
            old_before + 1
        };
        let new_start = if new_count == 0 {
            new_before
        } else {
            new_before + 1
        };
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            old_start, old_count, new_start, new_count
        ));
        for op in &ops[start..end] {
            match op {
                DiffOp::Same(old_index) => push_diff_line(&mut out, ' ', old_lines[*old_index]),
                DiffOp::Delete(old_index) => push_diff_line(&mut out, '-', old_lines[*old_index]),
                DiffOp::Insert(new_index) => push_diff_line(&mut out, '+', new_lines[*new_index]),
            }
        }
        cursor = next;
    }
    out
}

fn format_author_date(author: &str) -> String {
    let mut parts = author.rsplitn(3, ' ');
    let zone = parts.next().unwrap_or("+0000");
    let timestamp = parts.next().and_then(|value| value.parse::<i64>().ok());
    let seconds = match timestamp {
        Some(seconds) => seconds,
        None => return String::from("1970-01-01 00:00:00 +0000"),
    };
    format!("{} {}", format_unix(seconds), zone)
}

fn format_unix(seconds: i64) -> String {
    let days = seconds.div_euclid(86400);
    let in_day = seconds.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let hour = in_day / 3600;
    let minute = (in_day % 3600) / 60;
    let second = in_day % 60;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year, month, day, hour, minute, second
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}
