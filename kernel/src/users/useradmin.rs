//! ANGEL USERADMIN — the account commands: add, remove, change a password.
//!
//! `useradd`, `userdel`, `passwd` and `users` are policy, not storage. This
//! module owns who may run them, what they ask, what they refuse and what they
//! print. The account table is `users`, the hash is `login` and the home
//! directory is `vfs`; nothing of that is needed here, so `tests/useradmin.rs`
//! drives exactly this code on the host with a scripted console and a fake
//! account table.
//!
//! The commands, the file format and the gaps are in `docs/USERS.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::login::{self, Console};

/// Tries for one new-password pair before the command gives up. The first-boot
/// screen uses the same number, so a person meets one behaviour everywhere.
pub const PASSWORD_TRIES: usize = 3;
/// Longest password accepted here: the limit of the login prompt, so a password
/// set with these commands can also be typed at the boot prompt.
pub const PASSWORD_MAX: usize = login::PASSWORD_MAX;
/// Longest account name: the account record keeps 16 bytes with the zero.
pub const NAME_MAX: usize = login::NAME_MAX;

/// One account, as the commands show it. A copy, never a live slot: the account
/// table must not be locked while a password is derived.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: String,
    pub shell: String,
    pub password_set: bool,
    pub locked: bool,
}

impl Entry {
    pub fn is_root(&self) -> bool {
        self.uid == 0
    }
}

/// Why a command refused. [`Refusal::message`] is the only text the person sees,
/// so the shell prints one line per refusal and the host test asserts on both
/// the variant and the words.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The caller is not root and the command adds or removes an account.
    NotRoot,
    /// The caller is not root and the command changes somebody else's password.
    NotRootForPassword,
    InvalidName,
    Duplicate,
    TableFull,
    NoSuchUser,
    RemoveRoot,
    HasSession,
    EmptyPassword,
    PasswordTooLong,
    PasswordMismatch,
    WrongPassword,
    StoreFailed,
    Cancelled,
}

impl Refusal {
    /// One line, plain words, no code. A refusal says what was not allowed and
    /// what the caller can do instead.
    pub fn message(self) -> &'static str {
        match self {
            Refusal::NotRoot => "permission denied: only root can add or remove accounts",
            Refusal::NotRootForPassword => {
                "permission denied: only root can change another account's password"
            }
            Refusal::InvalidName => {
                "invalid name: 1 to 15 characters, a-z, 0-9, '_' or '-', not starting with '-'"
            }
            Refusal::Duplicate => "an account with that name already exists",
            Refusal::TableFull => "the account table is full",
            Refusal::NoSuchUser => "no such account",
            Refusal::RemoveRoot => "refusing to remove root: it is the account that can add others",
            Refusal::HasSession => "that account has a session; log it out first",
            Refusal::EmptyPassword => "an empty password is refused",
            Refusal::PasswordTooLong => "the password is longer than 64 characters",
            Refusal::PasswordMismatch => "the passwords do not match",
            Refusal::WrongPassword => "the old password is wrong",
            Refusal::StoreFailed => "the account table could not be saved",
            Refusal::Cancelled => "cancelled",
        }
    }
}

/// The name rule. It is the rule of the account record: lower-case letters,
/// digits, `_` and `-`, at most 15 bytes. A leading `-` is refused so a name can
/// never be read as an option.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < NAME_MAX
        && !name.starts_with('-')
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

/// What the commands need from the rest of the system. The kernel implements it
/// over `users`, `vfs` and `process`; the host test implements it over an array.
pub trait Directory {
    /// The account that called the command.
    fn caller(&self) -> Entry;
    fn lookup(&self, name: &str) -> Option<Entry>;
    /// Every account, in table order, so `users` lists root first.
    fn accounts(&self) -> Vec<Entry>;
    /// Add the account, give it its first password and create its home.
    fn create(&mut self, name: &str, password: &str) -> Result<Entry, Refusal>;
    /// Remove the account and an empty home.
    fn remove(&mut self, name: &str) -> Result<Entry, Refusal>;
    fn set_password(&mut self, name: &str, password: &str) -> bool;
    /// The same check the login prompt, `su` and `sudo` use.
    fn authenticate(&mut self, name: &str, password: &str) -> bool;
    /// True when the account is logged in or owns a running process.
    fn has_session(&self, name: &str) -> bool;
}

fn write_line<C: Console>(console: &mut C, text: &str) {
    console.write(text);
    console.write("\n");
}

/// Print the refusal and hand it back, so a caller reads the same words the
/// person saw.
fn refuse<C: Console>(console: &mut C, prefix: &str, refusal: Refusal) -> Refusal {
    write_line(console, &format!("{}{}", prefix, refusal.message()));
    refusal
}

/// Read one masked password line (one `*` per character). The bytes are copied
/// out of the console's own buffer at once, because the next read overwrites it.
fn read_password<C: Console>(console: &mut C, prompt: &str) -> Result<Vec<u8>, Refusal> {
    console.write(prompt);
    let length = console.read_line(false).ok_or(Refusal::Cancelled)?;
    let text = console.line(length);
    if text.len() > PASSWORD_MAX {
        return Err(Refusal::PasswordTooLong);
    }
    Ok(text.as_bytes().to_vec())
}

/// Ask for a new password twice. Both reads are masked, so the screen never
/// shows the password characters. An empty password and a mismatch are retried
/// up to [`PASSWORD_TRIES`] times and then refused.
fn ask_new_password<C: Console>(console: &mut C) -> Result<Vec<u8>, Refusal> {
    let mut last = Refusal::PasswordMismatch;
    for _ in 0..PASSWORD_TRIES {
        let first = read_password(console, "New password: ")?;
        if first.is_empty() {
            write_line(console, "  An empty password is refused.");
            last = Refusal::EmptyPassword;
            continue;
        }
        let second = read_password(console, "Retype new password: ")?;
        if first != second {
            write_line(console, "  The passwords do not match.");
            last = Refusal::PasswordMismatch;
            continue;
        }
        return Ok(first);
    }
    Err(last)
}

fn password_text(bytes: &[u8]) -> Option<&str> {
    core::str::from_utf8(bytes).ok()
}

const ADD_PREFIX: &str = "[users] useradd   ";
const DEL_PREFIX: &str = "[users] userdel   ";
const PASSWD_PREFIX: &str = "[users] passwd    ";

/// `useradd <name>`: root only. Asks for the password twice, then creates the
/// account, its hash and its home with the default files.
pub fn add<C: Console, D: Directory>(
    console: &mut C,
    directory: &mut D,
    name: &str,
) -> Result<Entry, Refusal> {
    if !directory.caller().is_root() {
        return Err(refuse(console, ADD_PREFIX, Refusal::NotRoot));
    }
    if !valid_name(name) {
        return Err(refuse(console, ADD_PREFIX, Refusal::InvalidName));
    }
    if directory.lookup(name).is_some() {
        return Err(refuse(console, ADD_PREFIX, Refusal::Duplicate));
    }
    let password = match ask_new_password(console) {
        Ok(password) => password,
        Err(refusal) => return Err(refuse(console, ADD_PREFIX, refusal)),
    };
    let Some(password) = password_text(&password) else {
        return Err(refuse(console, ADD_PREFIX, Refusal::EmptyPassword));
    };
    let entry = match directory.create(name, password) {
        Ok(entry) => entry,
        Err(refusal) => return Err(refuse(console, ADD_PREFIX, refusal)),
    };
    write_line(
        console,
        &format!(
            "{}{} uid={} gid={} home={} shell={} (password set)",
            ADD_PREFIX, entry.name, entry.uid, entry.gid, entry.home, entry.shell
        ),
    );
    Ok(entry)
}

/// `userdel <name>`: root only. Refuses root itself and an account that still
/// has a session.
pub fn remove<C: Console, D: Directory>(
    console: &mut C,
    directory: &mut D,
    name: &str,
) -> Result<Entry, Refusal> {
    if !directory.caller().is_root() {
        return Err(refuse(console, DEL_PREFIX, Refusal::NotRoot));
    }
    // root is checked before the session test: root is always the caller's
    // session when this command runs, and "you cannot remove root" is the
    // answer a person needs to read.
    let root = name == "root"
        || directory
            .lookup(name)
            .map(|entry| entry.is_root())
            .unwrap_or(false);
    if root {
        return Err(refuse(console, DEL_PREFIX, Refusal::RemoveRoot));
    }
    if directory.lookup(name).is_none() {
        return Err(refuse(console, DEL_PREFIX, Refusal::NoSuchUser));
    }
    if directory.has_session(name) {
        return Err(refuse(console, DEL_PREFIX, Refusal::HasSession));
    }
    let removed = match directory.remove(name) {
        Ok(removed) => removed,
        Err(refusal) => return Err(refuse(console, DEL_PREFIX, refusal)),
    };
    write_line(
        console,
        &format!("{}{} uid={} removed", DEL_PREFIX, removed.name, removed.uid),
    );
    Ok(removed)
}

/// `passwd [name]`: own password needs the old one, another account's password
/// needs root. The new password is asked twice and is never echoed.
pub fn passwd<C: Console, D: Directory>(
    console: &mut C,
    directory: &mut D,
    target: Option<&str>,
) -> Result<Entry, Refusal> {
    let caller = directory.caller();
    let name = match target {
        Some(name) => name,
        None => caller.name.as_str(),
    };
    let Some(entry) = directory.lookup(name) else {
        return Err(refuse(console, PASSWD_PREFIX, Refusal::NoSuchUser));
    };
    let own = entry.uid == caller.uid;
    if !own && !caller.is_root() {
        return Err(refuse(console, PASSWD_PREFIX, Refusal::NotRootForPassword));
    }
    // The old password proves the caller is the account and not somebody who
    // found an unlocked terminal. root is the account that may set any
    // password, so root changing root is not asked for it.
    if own && !caller.is_root() {
        let old = match read_password(console, "Current password: ") {
            Ok(old) => old,
            Err(refusal) => return Err(refuse(console, PASSWD_PREFIX, refusal)),
        };
        let accepted = password_text(&old)
            .map(|text| !text.is_empty() && directory.authenticate(&caller.name, text))
            .unwrap_or(false);
        if !accepted {
            return Err(refuse(console, PASSWD_PREFIX, Refusal::WrongPassword));
        }
    }
    let password = match ask_new_password(console) {
        Ok(password) => password,
        Err(refusal) => return Err(refuse(console, PASSWD_PREFIX, refusal)),
    };
    let Some(password) = password_text(&password) else {
        return Err(refuse(console, PASSWD_PREFIX, Refusal::EmptyPassword));
    };
    if !directory.set_password(name, password) {
        return Err(refuse(console, PASSWD_PREFIX, Refusal::StoreFailed));
    }
    write_line(console, &format!("{}{} updated", PASSWD_PREFIX, entry.name));
    Ok(entry)
}

/// `users`: name, id, home and whether a password is set. Any caller, because
/// the list holds no secret; it is what `whoami` cannot tell you.
pub fn list<C: Console, D: Directory>(console: &mut C, directory: &mut D) -> usize {
    let accounts = directory.accounts();
    write_line(
        console,
        "ANGEL USER MANAGER  persistent account store; real VFS home directories",
    );
    for entry in &accounts {
        let state = if entry.is_root() {
            "root"
        } else if entry.locked {
            "locked"
        } else {
            "user"
        };
        write_line(
            console,
            &format!(
                "[users] account   {} uid={} gid={} home={} shell={} state={} password={}",
                entry.name,
                entry.uid,
                entry.gid,
                entry.home,
                entry.shell,
                state,
                if entry.password_set { "set" } else { "not set" }
            ),
        );
    }
    accounts.len()
}
