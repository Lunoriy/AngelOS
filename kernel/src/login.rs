//! ANGEL LOGIN — the question the system asks before it gives a shell.
//!
//! This module owns the parts that are easy to get wrong and easy to test on the
//! host: how a password becomes a stored hash, how a wrong password is counted
//! and slowed down, and what the prompt writes and reads. It has no dependency
//! on the account table, the VFS or the store. The kernel implements
//! [`Verifier`] over `users` and [`Console`] over the serial and keyboard path
//! ([`TerminalConsole`]); `tests/login.rs`
//! implements both around a scripted console, which is how the no-echo rule is
//! checked without a screen.
//!
//! The storage side is documented in `docs/LOGIN.md`.

use crate::crypto;

/// Bytes of salt per account. The salt is not secret; it makes two equal
/// passwords hash to two different values and defeats one precomputed table for
/// every machine.
pub const SALT_LEN: usize = 8;
/// PBKDF2 output length in bytes.
pub const HASH_LEN: usize = 32;
/// Longest password the prompt accepts. A longer line is truncated, and a
/// truncated password is a wrong password, so it fails instead of matching.
pub const PASSWORD_MAX: usize = 64;
/// Longest user name the prompt accepts.
pub const NAME_MAX: usize = 16;
/// PBKDF2-HMAC-SHA256 iterations for a new password.
///
/// The number is a budget decision, not a security claim. OWASP's current
/// guidance for PBKDF2-HMAC-SHA256 is 600 000 iterations; this value is twelve
/// times smaller on purpose, because a login that freezes the boot for several
/// seconds inside QEMU or on an old laptop is worse for the user than the same
/// delay for an offline attacker. `docs/LOGIN.md` records the measured cost of
/// one derivation and what raising the number would need.
pub const PBKDF2_ITERATIONS: u32 = 50_000;
/// Wrong passwords in a row before the next attempt has to wait.
pub const MAX_FAILURES: u32 = 3;
/// How long the account is locked after [`MAX_FAILURES`] wrong passwords.
pub const LOCKOUT_SECS: u64 = 30;
/// How many times the first-boot screen asks for the new password.
pub const SETUP_TRIES: usize = 3;

/// A salted password hash. There is no plain text in this type and no way to
/// recover the password from it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Credential {
    pub salt: [u8; SALT_LEN],
    pub hash: [u8; HASH_LEN],
}

impl Credential {
    /// An empty credential. It never verifies: `verify` refuses an empty
    /// password before it touches the hash.
    pub const fn empty() -> Self {
        Self {
            salt: [0; SALT_LEN],
            hash: [0; HASH_LEN],
        }
    }

    /// Derive the stored form of `password` with the given salt.
    pub fn from_password(salt: [u8; SALT_LEN], password: &str) -> Self {
        let mut hash = [0u8; HASH_LEN];
        crypto::pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut hash);
        Self { salt, hash }
    }

    /// Check a password against this credential. An empty password is always
    /// refused, and the comparison does not exit at the first different byte.
    pub fn verify(&self, password: &str) -> bool {
        if password.is_empty() {
            return false;
        }
        let mut candidate = [0u8; HASH_LEN];
        crypto::pbkdf2_hmac_sha256(
            password.as_bytes(),
            &self.salt,
            PBKDF2_ITERATIONS,
            &mut candidate,
        );
        crypto::equal_constant_time(&candidate, &self.hash)
    }
}

/// Result of one authentication attempt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Auth {
    /// The password matched and the account may start a shell.
    Ok,
    /// The account exists, the password did not match.
    WrongPassword,
    /// The account exists, but an empty password was offered.
    EmptyPassword,
    /// No such account. The prompt says the same thing as a wrong password.
    UnknownUser,
    /// The account exists but has no password yet; first-boot setup owns it.
    NoPassword,
    /// An administrator locked the account.
    Disabled,
    /// Too many failures: the next attempt is refused until the wait is over.
    LockedOut { wait_secs: u64 },
}

impl Auth {
    /// True only for a completed, correct login.
    pub fn accepted(self) -> bool {
        matches!(self, Auth::Ok)
    }

    /// The line the login prompt shows. Every failure looks the same on purpose:
    /// a stranger at the console must not learn from the screen whether a user
    /// name exists.
    pub fn failure_message(self) -> &'static str {
        match self {
            Auth::Ok => "",
            Auth::LockedOut { .. } => "Too many failed attempts. Wait before the next try.",
            _ => "Login incorrect.",
        }
    }
}

/// Consecutive failure counter with a time based lockout. The caller supplies the
/// current time in seconds, so a host test can move the clock without sleeping.
#[derive(Clone, Copy)]
pub struct Failures {
    count: u32,
    until: u64,
}

impl Failures {
    pub const fn new() -> Self {
        Self { count: 0, until: 0 }
    }

    /// Consecutive failures since the last success or lockout.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Seconds the caller still has to wait, if the gate is closed now.
    pub fn wait(&self, now: u64) -> Option<u64> {
        if self.until == 0 || now >= self.until {
            return None;
        }
        Some(self.until - now)
    }

    /// Record one attempt. Returns the wait in seconds when this attempt closed
    /// the gate, which is the moment to log it.
    pub fn record(&mut self, accepted: bool, now: u64) -> Option<u64> {
        if accepted {
            self.count = 0;
            self.until = 0;
            return None;
        }
        self.count = self.count.saturating_add(1);
        if self.count >= MAX_FAILURES {
            self.count = 0;
            self.until = now.saturating_add(LOCKOUT_SECS);
            return Some(LOCKOUT_SECS);
        }
        None
    }

    /// Drop any lockout. Called after a successful password change.
    pub fn reset(&mut self) {
        self.count = 0;
        self.until = 0;
    }
}

impl Default for Failures {
    fn default() -> Self {
        Self::new()
    }
}

/// One authentication attempt against an optional credential.
///
/// `None` means "no such account", which is counted and delayed exactly like a
/// wrong password so that guessing account names is not cheaper than guessing
/// passwords. The caller owns where the credential and the gate live.
pub fn authenticate(
    credential: Option<&Credential>,
    password: &str,
    failures: &mut Failures,
    now: u64,
) -> Auth {
    if let Some(wait_secs) = failures.wait(now) {
        return Auth::LockedOut { wait_secs };
    }
    let Some(credential) = credential else {
        failures.record(false, now);
        return Auth::UnknownUser;
    };
    if password.is_empty() {
        failures.record(false, now);
        return Auth::EmptyPassword;
    }
    if credential.verify(password) {
        failures.record(true, now);
        return Auth::Ok;
    }
    failures.record(false, now);
    Auth::WrongPassword
}

/// The console the prompt talks to. The kernel implements this over the serial
/// line and the keyboards; the host test implements it with scripted input.
pub trait Console {
    /// Write text to the terminal. Newlines are the caller's business.
    fn write(&mut self, text: &str);
    /// Read one line. `echo` true shows the typed characters; `echo` false is
    /// the masked password read: one `*` per character and Backspace erases
    /// one. Returns the number of bytes, or `None` when the read was cancelled.
    fn read_line(&mut self, echo: bool) -> Option<usize>;
    /// The bytes of the last line that `read_line` returned.
    fn line(&self, length: usize) -> &str;
    /// Forget a secret after the caller has copied it. Scripted consoles may
    /// keep their input; the kernel console erases its reusable line buffer.
    fn clear_line(&mut self) {}
}

/// What the prompt needs from the account table.
pub trait Verifier {
    /// The account that still needs a first password, if any.
    fn setup_account(&mut self) -> Option<&'static str>;
    /// One attempt. The implementation owns the failure counter and the log.
    fn authenticate(&mut self, name: &str, password: &str, now: u64) -> Auth;
    /// Store a new password for `name`.
    fn set_password(&mut self, name: &str, password: &str) -> bool;
}

/// Longest line the terminal reader accepts.
const TERMINAL_LINE: usize = 96;

/// The kernel console under the prompt: the same `input` path the shell uses
/// (serial first, then the PS/2 and USB keyboards) and the same serial/terminal
/// sink for output. The user name is echoed with a backspace editor. The password
/// uses the shared masked editor: one `*` per character and Backspace erases
/// one mark, the same as the shell prompts.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub struct TerminalConsole {
    line: [u8; TERMINAL_LINE],
    len: usize,
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl TerminalConsole {
    pub const fn new() -> Self {
        Self {
            line: [0; TERMINAL_LINE],
            len: 0,
        }
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl Default for TerminalConsole {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl Console for TerminalConsole {
    fn write(&mut self, text: &str) {
        crate::serial::write_str(text);
    }

    // The user name path accepts ASCII 0x20..=0x7E; every byte above 0x7E is
    // dropped, so a user name with German characters cannot be typed there.
    // The password path uses `MaskedEditor`, which decodes UTF-8 and masks
    // each code point with one `*`.
    fn read_line(&mut self, echo: bool) -> Option<usize> {
        self.line.fill(0);
        self.len = 0;
        if !echo {
            use crate::mask::{MaskedEditor, MaskResult, ERASE, MASK};

            let mut editor = MaskedEditor::<TERMINAL_LINE>::new();
            loop {
                let byte = crate::input::read_byte();
                match editor.handle_byte(byte) {
                    MaskResult::Mask => crate::serial::write_str(MASK),
                    MaskResult::Erase => crate::serial::write_str(ERASE),
                    MaskResult::Submit => {
                        crate::serial::write_str("\n");
                        let line = editor.line();
                        self.len = line.len();
                        self.line[..self.len].copy_from_slice(line);
                        return Some(self.len);
                    }
                    MaskResult::Cancel => {
                        crate::serial::write_str("^C\n");
                        return None;
                    }
                    MaskResult::None => {}
                }
            }
        }
        loop {
            let byte = crate::input::read_byte();
            match byte {
                b'\r' | b'\n' => {
                    crate::serial::write_str("\n");
                    return Some(self.len);
                }
                0x7F | 0x08 => {
                    if self.len > 0 {
                        self.len -= 1;
                        crate::serial::write_str("\x08 \x08");
                    }
                }
                0x03 => {
                    crate::serial::write_str("^C\n");
                    return None;
                }
                0x20..=0x7E => {
                    if self.len < TERMINAL_LINE {
                        self.line[self.len] = byte;
                        self.len += 1;
                        crate::serial::write_byte(byte);
                    }
                }
                _ => {}
            }
        }
    }

    fn line(&self, length: usize) -> &str {
        let limit = length.min(self.len);
        core::str::from_utf8(&self.line[..limit]).unwrap_or("")
    }

    fn clear_line(&mut self) {
        self.line.fill(0);
        self.len = 0;
    }
}

/// A password that was typed. The bytes live in this buffer and nowhere else.
struct Secret {
    bytes: [u8; PASSWORD_MAX],
    len: usize,
}

impl Secret {
    fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn matches(&self, other: &Secret) -> bool {
        self.len == other.len
            && crypto::equal_constant_time(&self.bytes[..self.len], &other.bytes[..other.len])
    }
}

fn read_secret<C: Console>(console: &mut C, prompt: &str) -> Option<Secret> {
    console.write(prompt);
    let length = console.read_line(false)?;
    let text = console.line(length);
    let mut secret = Secret {
        bytes: [0; PASSWORD_MAX],
        len: text.len().min(PASSWORD_MAX),
    };
    secret.bytes[..secret.len].copy_from_slice(&text.as_bytes()[..secret.len]);
    console.clear_line();
    Some(secret)
}

fn write_number<C: Console>(console: &mut C, value: u64) {
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    let mut left = value;
    loop {
        index -= 1;
        digits[index] = b'0' + (left % 10) as u8;
        left /= 10;
        if left == 0 {
            break;
        }
    }
    console.write(core::str::from_utf8(&digits[index..]).unwrap_or("0"));
}

/// The one-time screen that gives a fresh system its root password.
///
/// This is choice one of the two first-boot options in `docs/LOGIN.md`: the
/// system ships no default password at all, and the first boot asks for one
/// before any shell exists. A machine with no account table therefore has no
/// account that can log in until somebody at the console sets the password.
fn first_boot<C: Console, V: Verifier>(console: &mut C, verifier: &mut V, account: &str) -> bool {
    console.write("\n  AngelOS! first boot. No password is set for ");
    console.write(account);
    console.write(".\n  Set one now; the shell starts after the next login.\n");
    for _ in 0..SETUP_TRIES {
        let Some(first) = read_secret(console, "New password: ") else {
            return false;
        };
        if first.len == 0 {
            console.write("  Empty passwords are refused.\n");
            continue;
        }
        let Some(second) = read_secret(console, "Retype new password: ") else {
            return false;
        };
        if !first.matches(&second) {
            console.write("  Passwords do not match.\n");
            continue;
        }
        if verifier.set_password(account, first.text()) {
            console.write("  Password set for ");
            console.write(account);
            console.write(".\n");
            return true;
        }
        console.write("  The password could not be stored.\n");
        return false;
    }
    console.write("  First-boot setup failed; reboot and try again.\n");
    false
}

/// Ask for a user name and a password until one is right. Returns true only
/// after a completed login; the caller must not start a shell otherwise.
///
/// `now` returns seconds, `wait` blocks for that many seconds. The host test
/// replaces both, so the lockout path runs in milliseconds while it still
/// exercises the real code.
pub fn run<C, V, N, W>(console: &mut C, verifier: &mut V, now: N, mut wait: W) -> bool
where
    C: Console,
    V: Verifier,
    N: Fn() -> u64,
    W: FnMut(u64),
{
    // The shell gate is the last boot milestone: clear the splash and hand the
    // screen to the normal boot console before the first prompt is written.
    #[cfg(any(target_os = "none", target_os = "uefi"))]
    crate::splash::finish_boot_splash();
    if let Some(account) = verifier.setup_account() {
        if !first_boot(console, verifier, account) {
            return false;
        }
    }

    loop {
        console.write("\nangelos login: ");
        let Some(name_len) = console.read_line(true) else {
            // A cancelled read (Ctrl-C) ends this attempt. The caller asks again,
            // and until it gets a real login no shell starts.
            console.write("\n");
            return false;
        };
        let mut name = [0u8; NAME_MAX];
        let len = name_len.min(NAME_MAX);
        let typed = console.line(name_len);
        if typed.len() < len {
            continue;
        }
        name[..len].copy_from_slice(&typed.as_bytes()[..len]);
        let user = core::str::from_utf8(&name[..len]).unwrap_or("").trim();
        if user.is_empty() {
            continue;
        }
        let Some(secret) = read_secret(console, "Password: ") else {
            console.write("\n");
            return false;
        };
        match verifier.authenticate(user, secret.text(), now()) {
            Auth::Ok => {
                console.write("Welcome, ");
                console.write(user);
                console.write(".\n");
                return true;
            }
            Auth::LockedOut { wait_secs } => {
                console.write(Auth::LockedOut { wait_secs }.failure_message());
                console.write(" Waiting ");
                write_number(console, wait_secs);
                console.write(" s.\n");
                wait(wait_secs);
            }
            other => {
                console.write(other.failure_message());
                console.write("\n");
            }
        }
    }
}
