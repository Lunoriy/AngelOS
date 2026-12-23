//! File access of the window apps: the VFS with the rights of the session user.

use alloc::string::String;
use alloc::vec::Vec;

use files_view::{Entry, FileSystem, Node};

use crate::{users, vfs};

/// Largest file an app loads into memory.
pub const MAX_LOAD: usize = 12 * 1024 * 1024;

fn text(error: vfs::VfsError) -> String { String::from(error.message) }

/// Write the changed tree and its files to the data partition.
fn commit() {
    vfs::persist();
    vfs::persist_files();
}

/// The session's view of the file tree for `files-view` and the dialogs.
pub struct SessionFs;

impl FileSystem for SessionFs {
    fn stat(&mut self, path: &str) -> Result<Node, String> {
        vfs::stat_as(path, users::shell_credentials()).map(|entry| Node {
            is_dir: entry.is_dir, size: entry.size as u64, uid: entry.uid, gid: entry.gid, mode: entry.mode,
        }).map_err(text)
    }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
        Ok(list(path)?.into_iter()
            .map(|entry| Entry::new(&entry.name, entry.is_dir, entry.size as u64)).collect())
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> { load(path) }

    fn create_file(&mut self, path: &str, _node: &Node, data: &[u8]) -> Result<(), String> {
        save(path, data)
    }

    fn mkdir(&mut self, path: &str, _node: &Node) -> Result<(), String> { make_directory(path) }

    fn remove(&mut self, path: &str, is_dir: bool) -> Result<(), String> {
        let user = users::shell_credentials();
        if is_dir { vfs::rmdir_as(path, user) } else { vfs::unlink_as(path, user) }.map(|_| ()).map_err(text)?;
        commit();
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        vfs::rename_as(from, to, users::shell_credentials()).map(|_| ()).map_err(text)?;
        commit();
        Ok(())
    }
}

pub fn list(path: &str) -> Result<Vec<vfs::Entry>, String> {
    vfs::list_as(path, users::shell_credentials()).map_err(text)
}

pub fn load(path: &str) -> Result<Vec<u8>, String> {
    let user = users::shell_credentials();
    let entry = vfs::stat_as(path, user).map_err(text)?;
    if entry.is_dir { return Err(String::from("this is a folder")); }
    if entry.size > MAX_LOAD { return Err(String::from("the file is too large")); }
    vfs::read_file_as(path, user).map_err(text)
}

/// Write a whole file, creating it when it does not exist yet.
pub fn save(path: &str, data: &[u8]) -> Result<(), String> {
    let user = users::shell_credentials();
    if vfs::stat_as(path, user).is_err() {
        vfs::create_file_as(path, &[], user).map_err(text)?;
    }
    vfs::write_file_as(path, data, user).map_err(text)?;
    commit();
    Ok(())
}

pub fn make_directory(path: &str) -> Result<(), String> {
    vfs::mkdir_as(path, users::shell_credentials()).map(|_| ()).map_err(text)?;
    commit();
    Ok(())
}

/// Home folder of the session user.
pub fn home() -> String { String::from(users::shell_account().home()) }
