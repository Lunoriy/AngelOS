//! Kernel shell bridge to the native Git crate (`angelgit`).
//!
//! The repository root is the shell's current VFS directory. File work goes
//! through the existing VFS permission checks and persistence; commit and index
//! timestamps come from the kernel wall clock.

use alloc::string::String;
use alloc::vec::Vec;

use angelgit::{DirEntry, FileInfo, FileSystem, GitError, Repo};

struct VfsFs {
    uid: u32,
    gid: u32,
}

fn vfs_error(error: &'static str) -> GitError {
    match error {
        "file does not exist" | "directory does not exist" | "no such file or directory" => {
            GitError::NotFound
        }
        "name already exists" | "destination already exists" => GitError::AlreadyExists,
        "not a directory" => GitError::NotADirectory,
        "not a regular file" | "target is a directory" => GitError::IsADirectory,
        "permission denied" => GitError::Io("permission denied"),
        "file content exceeds the AngelFS size limit"
        | "file content exceeds 262144 bytes"
        | "file exceeds the size limit" => {
            GitError::InvalidArgument("file is too large for AngelFS")
        }
        other => GitError::Io(other),
    }
}

impl FileSystem for VfsFs {
    fn stat(&mut self, path: &str) -> Result<Option<FileInfo>, GitError> {
        Ok(crate::vfs::stat(path).map(|entry| FileInfo {
            is_dir: entry.is_dir,
            size: entry.size as u64,
            uid: entry.uid,
            gid: entry.gid,
            ino: entry.ino as u32,
        }))
    }

    fn list_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, GitError> {
        let entries = crate::vfs::list(path, self.uid, self.gid).map_err(vfs_error)?;
        Ok(entries
            .into_iter()
            .map(|entry| DirEntry {
                name: entry.name,
                is_dir: entry.is_dir,
            })
            .collect())
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, GitError> {
        crate::vfs::read_file(path, self.uid, self.gid).map_err(vfs_error)
    }

    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), GitError> {
        if crate::vfs::stat(path).is_some() {
            crate::vfs::write_file(path, data, self.uid, self.gid)
                .map(|_| ())
                .map_err(vfs_error)
        } else {
            crate::vfs::create_file(path, data, self.uid, self.gid)
                .map(|_| ())
                .map_err(vfs_error)
        }
    }

    fn mkdir(&mut self, path: &str) -> Result<(), GitError> {
        crate::vfs::mkdir(path, self.uid, self.gid)
            .map(|_| ())
            .map_err(vfs_error)
    }

    fn remove_file(&mut self, path: &str) -> Result<(), GitError> {
        crate::vfs::unlink(path, self.uid, self.gid).map_err(vfs_error)
    }
}

const USAGE: &str = "git <init|status|add <path>|commit -m \"message\"|log|diff|checkout <branch>|branch [name]|rev-parse HEAD>";

pub fn command(text: &str) -> (i64, Option<bool>) {
    let args = match angelgit::split_args(text) {
        Ok(args) => args,
        Err(error) => {
            crate::kprintln!("[git] error     {}", error);
            return (2, None);
        }
    };
    if args.len() < 2 {
        crate::kprintln!("[git] usage     {}", USAGE);
        return (2, None);
    }
    let mut cwd = [0u8; crate::vfs::PATH_MAX];
    let cwd_len = match crate::vfs::cwd_into(&mut cwd) {
        Some(len) => len,
        None => {
            crate::kprintln!("[git] error     current directory has no path");
            return (1, None);
        }
    };
    let root = match core::str::from_utf8(&cwd[..cwd_len]) {
        Ok(root) => root,
        Err(_) => {
            crate::kprintln!("[git] error     current directory is not UTF-8");
            return (1, None);
        }
    };
    let account = crate::users::shell_account();
    let now = crate::clock::now().unix();
    let now = if now < 0 { 0 } else { now as u64 };
    let email = alloc::format!("{}@angelos.local", account.name());
    let mut fs = VfsFs {
        uid: account.uid,
        gid: account.gid,
    };
    let mut repo = Repo::new(&mut fs, root);
    match repo.run(&args[1..], now, account.name(), &email) {
        Ok(output) => {
            let dirty = if args[1] == "status" {
                Some(output.lines().nth(1) != Some("nothing to commit, working tree clean"))
            } else { None };
            if !output.is_empty() {
                crate::kprint!("{}", output);
            }
            (0, dirty)
        }
        Err(error) => {
            let message = error.message();
            if message.starts_with("usage:") || message == "missing git subcommand" {
                crate::kprintln!("[git] usage     {}", message);
            } else {
                crate::kprintln!("[git] error     {}: {}", args[1], message);
                if message == "unknown git subcommand" {
                    crate::kprintln!("[git] usage     {}", USAGE);
                }
            }
            (1, None)
        }
    }
}
