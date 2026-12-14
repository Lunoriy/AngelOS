//! ANGEL SHELL — the command engine behind the file commands of the shell.
//!
//! The engine owns the three parts of a command line: the words, the
//! redirections and the pipe that joins two stages. It performs no I/O of its
//! own. File content goes through `angel-fd`, so every descriptor the engine
//! opens follows the same offset, append and errno rules as a ring-3 process.
//! Directory operations (`list`, `mkdir`, `rmdir`, `unlink`, `rename`) go
//! through `ShellFs`, because a descriptor cannot name a directory entry.
//!
//! Descriptors 0, 1 and 2 are the slots the engine rebinds. Redirection
//! replaces one of them with a file; a pipe replaces slot 1 of the left stage
//! and slot 0 of the right stage. The command never sees the difference.
//!
//! Pipes run between two command contexts in one process. The stages run one
//! after the other, so a full buffer must not block the writer. The first
//! `PIPE_CAPACITY` bytes wait in the buffer and the rest wait in the same
//! buffer after the cap, counted as a spill. A reader gets EOF once the writer
//! closed. A real blocking pipe needs two processes and comes later.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_code)]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use angel_fd::Errno;

mod exec;
mod parse;

pub use exec::run_line;
pub use parse::{has_operators, parse};

/// Bytes a pipe buffers before it starts to spill. Small on purpose: it is the
/// value the tests use to prove that more data than the buffer still arrives.
pub const PIPE_CAPACITY: usize = 64;

/// One directory entry as the shell sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub is_dir: bool,
}

/// File storage plus the directory calls a descriptor cannot express.
pub trait ShellFs: angel_fd::Files {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Errno>;
    fn mkdir(&mut self, path: &str) -> Result<(), Errno>;
    fn rmdir(&mut self, path: &str) -> Result<(), Errno>;
    fn unlink(&mut self, path: &str) -> Result<(), Errno>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), Errno>;
}

/// The terminal behind descriptors 0 and 1 when they are not redirected.
pub trait Console {
    fn write(&mut self, data: &[u8]);
    fn read(&mut self, buffer: &mut [u8]) -> usize;
}

/// One token of a command line, after redirections were taken out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stage {
    pub words: Vec<String>,
    pub stdin: Option<String>,
    /// Destination and whether the open uses `O_APPEND`.
    pub stdout: Option<(String, bool)>,
    pub stderr: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipeline {
    pub stages: Vec<Stage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    MissingCommand,
    MissingTarget,
    DuplicateRedirect,
    TooManyStages,
}

impl ParseError {
    pub fn text(self) -> &'static str {
        match self {
            ParseError::Empty => "empty command line",
            ParseError::MissingCommand => "missing command",
            ParseError::MissingTarget => "missing file name after a redirection",
            ParseError::DuplicateRedirect => "the same redirection appears twice",
            ParseError::TooManyStages => "too many pipe stages",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    Unknown(String),
    Usage(&'static str),
    Failed { errno: Errno, subject: String },
    Parse(ParseError),
}

impl CommandError {
    /// Text a user can read.
    pub fn text(&self) -> String {
        match self {
            CommandError::Unknown(name) => format!("command not found: {}", name),
            CommandError::Usage(text) => text.to_string(),
            CommandError::Failed { errno, subject } => {
                format!("{}: {}", subject, reason(*errno))
            }
            CommandError::Parse(error) => error.text().to_string(),
        }
    }
}

/// Reason for an errno, in words. These strings are the ones the kernel VFS
/// already uses, so a shell error reads the same everywhere.
pub fn reason(errno: Errno) -> &'static str {
    match errno {
        Errno::NoEnt => "file does not exist",
        Errno::Io => "input/output error",
        Errno::BadF => "bad file descriptor",
        Errno::NoMem => "out of memory",
        Errno::Access => "permission denied",
        Errno::Fault => "bad address",
        Errno::Exists => "name already exists",
        Errno::NotDir => "parent is not a directory",
        Errno::IsDir => "not a regular file",
        Errno::Inval => "invalid argument",
        Errno::MFile => "file table full",
        Errno::NoSpc => "file content exceeds 4096 bytes",
        Errno::SPipe => "pipe closed",
        Errno::Range => "offset out of range",
    }
}

/// What one stage did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageOutcome {
    pub command: String,
    pub argument: String,
    /// Every word of the stage, so a caller can format its own summary.
    pub words: Vec<String>,
    /// Bytes the command wrote through descriptor 1 (or into its own target).
    pub bytes: usize,
    pub error: Option<CommandError>,
}

/// What one command line did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub stages: Vec<StageOutcome>,
    pub error: Option<CommandError>,
    /// Bytes that passed the cap of a pipe during this line.
    pub spilled: usize,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn failed(errno: Errno, subject: &str) -> CommandError {
    CommandError::Failed {
        errno,
        subject: subject.to_string(),
    }
}
