//! ANGEL SHELL FILES — the VFS and serial adapters behind the shell commands.
//!
//! `libs/angel-shell` holds the command engine: it parses a line, applies
//! redirections and runs the stages. It knows nothing about AngelFS or the
//! serial port. This module is the bridge, and it is the only place that
//! connects the engine to the kernel.
//!
//! File content goes through `angel_fd`: `Vfs` implements the `Files` trait on
//! the VFS, so a shell `open`, `read` or `write` obeys the same permissions,
//! offsets and errno values as a ring-3 process. The directory calls have no
//! descriptor form and go through `vfs` directly.
//!
//! The shell is a kernel service, not a process. It keeps no descriptor table
//! between lines: each command line builds its own, uses it and drops it.

use alloc::vec::Vec;

use angel_fd::{Errno, Files, Stat, KIND_DIR, KIND_FILE};
use angel_shell::{CommandError, Console, Entry, Outcome, ShellFs};

use crate::{serial, users, vfs};

/// The VFS behind the descriptor layer, with the credentials of the shell
/// account. This mirrors `process::fd::VfsFiles`; that one belongs to a
/// process slot and is not reachable from a kernel service.
pub struct Vfs {
    uid: u32,
    gid: u32,
}

impl Vfs {
    pub fn for_shell() -> Self {
        let account = users::shell_account();
        Self {
            uid: account.uid,
            gid: account.gid,
        }
    }
}

/// Reason text for a VFS message. The strings are the ones the VFS returns.
fn map(message: &'static str) -> Errno {
    match message {
        "file does not exist"
        | "file is gone"
        | "parent directory does not exist"
        | "directory does not exist" => Errno::NoEnt,
        "permission denied" => Errno::Access,
        "not a regular file" => Errno::IsDir,
        "parent is not a directory" => Errno::NotDir,
        "name already exists" => Errno::Exists,
        "file content exceeds 4096 bytes" | "file table full" | "VFS node table full" => {
            Errno::NoSpc
        }
        _ => Errno::Inval,
    }
}

impl Files for Vfs {
    fn stat(&mut self, path: &str) -> Result<Stat, Errno> {
        let entry = vfs::stat(path).ok_or(Errno::NoEnt)?;
        Ok(Stat {
            ino: entry.ino,
            size: entry.size as u64,
            mode: entry.mode as u32,
            uid: entry.uid,
            gid: entry.gid,
            kind: if entry.is_dir() { KIND_DIR } else { KIND_FILE },
        })
    }

    fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, Errno> {
        let content = vfs::read_file(path, self.uid, self.gid).map_err(map)?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= content.len() {
            return Ok(0);
        }
        let count = (content.len() - start).min(buffer.len());
        buffer[..count].copy_from_slice(&content[start..start + count]);
        Ok(count)
    }

    fn write_at(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        let mut content = vfs::read_file(path, self.uid, self.gid).map_err(map)?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        if start >= vfs::FILE_CONTENT_MAX {
            return Err(Errno::NoSpc);
        }
        let count = data.len().min(vfs::FILE_CONTENT_MAX - start);
        let end = start + count;
        if content.len() < end {
            content.resize(end, 0);
        }
        content[start..end].copy_from_slice(&data[..count]);
        vfs::write_file(path, &content, self.uid, self.gid).map_err(map)?;
        Ok(count)
    }

    fn create(&mut self, path: &str) -> Result<(), Errno> {
        vfs::create_file(path, &[], self.uid, self.gid)
            .map(|_| ())
            .map_err(map)
    }

    fn truncate(&mut self, path: &str) -> Result<(), Errno> {
        vfs::write_file(path, &[], self.uid, self.gid)
            .map(|_| ())
            .map_err(map)
    }
}

impl ShellFs for Vfs {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Errno> {
        let entries = vfs::list(path, self.uid, self.gid).map_err(map)?;
        let mut result = Vec::new();
        for entry in entries {
            let is_dir = entry.is_dir();
            result.push(Entry {
                name: entry.name,
                size: entry.size as u64,
                mode: entry.mode as u32,
                uid: entry.uid,
                gid: entry.gid,
                is_dir,
            });
        }
        Ok(result)
    }

    fn mkdir(&mut self, path: &str) -> Result<(), Errno> {
        vfs::mkdir(path, self.uid, self.gid)
            .map(|_| ())
            .map_err(map)
    }

    fn rmdir(&mut self, path: &str) -> Result<(), Errno> {
        vfs::rmdir(path, self.uid, self.gid).map_err(map)
    }

    fn unlink(&mut self, path: &str) -> Result<(), Errno> {
        vfs::unlink(path, self.uid, self.gid).map_err(map)
    }

    /// AngelFS has no rename record yet. `mv` creates the destination, copies
    /// the bytes and unlinks the source, so a move across directories works but
    /// is not atomic. A failure after the create leaves both names behind; the
    /// guide says so.
    fn rename(&mut self, from: &str, to: &str) -> Result<(), Errno> {
        if vfs::stat(to).is_some() {
            return Err(Errno::Exists);
        }
        let content = vfs::read_file(from, self.uid, self.gid).map_err(map)?;
        vfs::create_file(to, &content, self.uid, self.gid).map_err(map)?;
        vfs::unlink(from, self.uid, self.gid).map_err(map)?;
        Ok(())
    }
}

/// Descriptors 0 and 1 when they are not redirected.
pub struct SerialConsole;

impl Console for SerialConsole {
    fn write(&mut self, data: &[u8]) {
        for byte in data {
            serial::write_byte(*byte);
        }
    }

    fn read(&mut self, buffer: &mut [u8]) -> usize {
        let mut count = 0usize;
        while count < buffer.len() {
            match serial::try_read() {
                Some(byte) => {
                    buffer[count] = byte;
                    count += 1;
                }
                None => break,
            }
        }
        count
    }
}

/// True for a command the engine owns.
pub fn handles(command: &str) -> bool {
    matches!(
        command,
        "ls" | "list" | "cat" | "cp" | "mv" | "rm" | "mkdir" | "rmdir" | "write" | "echo"
    )
}

pub fn has_operators(line: &str) -> bool {
    angel_shell::has_operators(line)
}

/// Entry point for the shell. One line, one engine run. A line without an
/// operator keeps the `[vfs]` lines the shell printed before the engine
/// existed; a redirected or piped line stays quiet, so the console only shows
/// what the command really wrote to descriptor 1.
pub fn command(name: &str, line: &str) {
    let legacy = !has_operators(line);
    if legacy && name == "cat" {
        announce_cat(line);
    }
    run_and_report(line, legacy);
}

fn run_and_report(line: &str, legacy: bool) {
    let mut files = Vfs::for_shell();
    let mut console = SerialConsole;
    let outcome = angel_shell::run_line(line, &mut files, &mut console);
    report(&outcome, legacy);
}

/// Print the result of one line.
fn report(outcome: &Outcome, legacy: bool) {
    if let Some(error) = &outcome.error {
        match error {
            CommandError::Failed { errno, subject } => {
                let command = outcome
                    .stages
                    .last()
                    .map(|stage| stage.command.as_str())
                    .unwrap_or("");
                crate::kprintln!(
                    "[vfs] error     {} {}: {}",
                    command,
                    subject,
                    angel_shell::reason(*errno)
                );
            }
            CommandError::Parse(_) => {
                crate::kprintln!("angel: {}", error.text());
            }
            CommandError::Unknown(name) => {
                crate::kprintln!("angel: command not found: {}", name);
            }
            CommandError::Usage(text) => {
                crate::kprintln!("[vfs] usage     {}", text);
            }
        }
        return;
    }
    if !legacy {
        return;
    }
    let account = users::shell_account();
    for stage in &outcome.stages {
        let path = stage.argument.as_str();
        match stage.command.as_str() {
            "write" => {
                let mode = vfs::stat(path).map(|entry| entry.mode).unwrap_or(0o644);
                crate::kprintln!(
                    "[vfs] write     {} ({} bytes, mode={:#o})",
                    path,
                    stage.bytes,
                    mode
                );
            }
            "mkdir" => {
                let (mode, uid, gid) = vfs::stat(path)
                    .map(|entry| (entry.mode, entry.uid, entry.gid))
                    .unwrap_or((0o755, account.uid, account.gid));
                crate::kprintln!(
                    "[vfs] mkdir     {} owner={}:{} mode={:#o}",
                    path,
                    uid,
                    gid,
                    mode
                );
            }
            "rmdir" => crate::kprintln!("[vfs] rmdir     {}", path),
            "rm" => crate::kprintln!("[vfs] rm        {}", path),
            "cp" => crate::kprintln!(
                "[vfs] cp        {} -> {} ({} bytes)",
                path,
                stage.words.get(2).map(|word| word.as_str()).unwrap_or(""),
                stage.bytes
            ),
            "mv" => crate::kprintln!(
                "[vfs] mv        {} -> {}",
                path,
                stage.words.get(2).map(|word| word.as_str()).unwrap_or("")
            ),
            _ => {}
        }
        store_warning();
    }
}

/// Prefix for `cat`. It goes to the console before the content so the output
/// keeps the shape it had before the engine existed.
fn announce_cat(line: &str) {
    let mut words = line.split_whitespace();
    let _ = words.next();
    let Some(path) = words.next() else {
        return;
    };
    let account = users::shell_account();
    if let Ok(content) = vfs::read_file(path, account.uid, account.gid) {
        crate::kprintln!("[vfs] cat       {} ({} bytes)", path, content.len());
    }
}

fn store_warning() {
    let (directory_ready, _, _, directory_error) = crate::store::status();
    let (file_ready, _, file_error) = crate::store::file_status();
    if directory_ready && directory_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   tree changed in RAM but not on disk: {}",
            directory_error
        );
    }
    if file_ready && file_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   files changed in RAM but not on disk: {}",
            file_error
        );
    }
}
