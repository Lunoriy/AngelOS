//! Host tests for `kernel/src/login.rs` and the credential rules.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the crypto and login modules into a host binary:
//!
//!   rustc --edition 2021 --test tests/login.rs -o build/login_test
//!   ./build/login_test
//!
//! Covered here:
//!
//! - a correct password is accepted, a wrong one is rejected;
//! - an empty password is refused before any hash is compared;
//! - an unknown user is rejected and looks exactly like a wrong password;
//! - the lockout counter: three failures close the gate, the wait counts down,
//!   a lockout refuses even the correct password, and a success resets it;
//! - the prompt logic never shows the password, with the no-echo reads
//!   recorded by a scripted console;
//! - the first-boot screen sets the root password once, refuses an empty
//!   password and a mismatch, and gives up after its retries;
//! - the stored credential is the salted hash, not the password.

#![allow(dead_code)]

#[path = "../kernel/src/crypto.rs"]
mod crypto;
#[path = "../kernel/src/login.rs"]
mod login;

use std::cell::Cell;
use std::rc::Rc;

use login::{Auth, Console, Credential, Failures, Verifier};

const SALT: [u8; login::SALT_LEN] = [0x41, 0x4e, 0x47, 0x45, 0x4c, 0x4f, 0x53, 0x21];

fn credential(password: &str) -> Credential {
    Credential::from_password(SALT, password)
}

/// A console whose input is a script and whose output is kept for inspection.
/// It also records, per read, whether the read asked for echo.
struct FakeConsole {
    inputs: Vec<String>,
    position: usize,
    current: String,
    written: String,
    echo_flags: Vec<bool>,
}

impl FakeConsole {
    fn new(inputs: &[&str]) -> Self {
        Self {
            inputs: inputs.iter().map(|line| line.to_string()).collect(),
            position: 0,
            current: String::new(),
            written: String::new(),
            echo_flags: Vec::new(),
        }
    }
}

impl Console for FakeConsole {
    fn write(&mut self, text: &str) {
        self.written.push_str(text);
    }

    fn read_line(&mut self, echo: bool) -> Option<usize> {
        self.echo_flags.push(echo);
        let line = self.inputs.get(self.position)?.clone();
        self.position += 1;
        self.current = line;
        Some(self.current.len())
    }

    fn line(&self, length: usize) -> &str {
        &self.current[..length.min(self.current.len())]
    }
}

/// An account table with one optional credential, the same failure gate the
/// kernel keeps per account, and a record of every stored password.
struct FakeDirectory {
    credential: Option<Credential>,
    setup: Option<&'static str>,
    failures: Failures,
    stored: Vec<(String, String)>,
}

impl FakeDirectory {
    fn new(credential: Option<Credential>) -> Self {
        Self {
            credential,
            setup: None,
            failures: Failures::new(),
            stored: Vec::new(),
        }
    }
}

impl Verifier for FakeDirectory {
    fn setup_account(&mut self) -> Option<&'static str> {
        self.setup
    }

    fn authenticate(&mut self, name: &str, password: &str, now: u64) -> Auth {
        let credential = if name == "root" {
            self.credential.as_ref()
        } else {
            None
        };
        login::authenticate(credential, password, &mut self.failures, now)
    }

    fn set_password(&mut self, name: &str, password: &str) -> bool {
        self.credential = Some(credential(password));
        self.stored.push((name.to_string(), password.to_string()));
        self.setup = None;
        true
    }
}

#[test]
fn correct_password_is_accepted() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(Some(&stored), "angelos", &mut failures, 0),
        Auth::Ok
    );
    assert_eq!(failures.count(), 0);
}

#[test]
fn wrong_password_is_rejected() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(Some(&stored), "angelso", &mut failures, 0),
        Auth::WrongPassword
    );
    assert_eq!(failures.count(), 1);
}

#[test]
fn empty_password_is_refused_without_being_compared() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(Some(&stored), "", &mut failures, 0),
        Auth::EmptyPassword
    );
    // Even a credential derived from an empty password does not verify one.
    let empty_credential = Credential::from_password(SALT, "");
    assert!(!empty_credential.verify(""));
    assert!(!stored.verify(""));
}

#[test]
fn unknown_user_is_rejected() {
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(None, "anything", &mut failures, 0),
        Auth::UnknownUser
    );
    assert_eq!(failures.count(), 1, "an unknown name is a failure too");
}

#[test]
fn unknown_user_and_wrong_password_look_the_same() {
    assert_eq!(
        Auth::UnknownUser.failure_message(),
        Auth::WrongPassword.failure_message()
    );
    assert_eq!(
        Auth::EmptyPassword.failure_message(),
        Auth::WrongPassword.failure_message()
    );
}

#[test]
fn lockout_counter_closes_the_gate_after_three_failures() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(Some(&stored), "one", &mut failures, 100),
        Auth::WrongPassword
    );
    assert_eq!(
        login::authenticate(Some(&stored), "two", &mut failures, 101),
        Auth::WrongPassword
    );
    assert_eq!(
        login::authenticate(Some(&stored), "three", &mut failures, 102),
        Auth::WrongPassword
    );
    assert_eq!(failures.wait(103), Some(29));
    // The third failure itself is the one that closed the gate.
    assert_eq!(failures.wait(102), Some(login::LOCKOUT_SECS));
    assert_eq!(
        login::authenticate(Some(&stored), "angelos", &mut failures, 103),
        Auth::LockedOut { wait_secs: 29 },
        "a lockout refuses even the correct password"
    );
}

#[test]
fn lockout_expires_after_the_wait() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    for attempt in 0..login::MAX_FAILURES {
        let outcome = login::authenticate(Some(&stored), "wrong", &mut failures, attempt as u64);
        assert_eq!(outcome, Auth::WrongPassword);
    }
    let locked_at = login::MAX_FAILURES as u64 - 1;
    assert_eq!(
        failures.wait(locked_at + login::LOCKOUT_SECS),
        None,
        "the gate opens again exactly at the deadline"
    );
    assert_eq!(
        login::authenticate(
            Some(&stored),
            "angelos",
            &mut failures,
            locked_at + login::LOCKOUT_SECS
        ),
        Auth::Ok
    );
    assert_eq!(failures.count(), 0);
}

#[test]
fn a_success_resets_the_consecutive_counter() {
    let stored = credential("angelos");
    let mut failures = Failures::new();
    assert_eq!(
        login::authenticate(Some(&stored), "wrong", &mut failures, 0),
        Auth::WrongPassword
    );
    assert_eq!(failures.count(), 1);
    assert_eq!(
        login::authenticate(Some(&stored), "angelos", &mut failures, 1),
        Auth::Ok
    );
    assert_eq!(failures.count(), 0);
    assert_eq!(failures.wait(2), None);
}

#[test]
fn credential_is_a_salted_hash_not_the_password() {
    let first = credential("angelos");
    let mut other_salt = SALT;
    other_salt[0] ^= 0xff;
    let second = Credential::from_password(other_salt, "angelos");
    assert_ne!(
        first.hash, second.hash,
        "the same password hashes differently"
    );
    assert!(!first.hash.windows(7).any(|window| window == b"angelos"));
    // A one-bit change in the password changes the whole hash.
    let typo = credential("angelp");
    let mut distance = 0;
    for (left, right) in first.hash.iter().zip(typo.hash.iter()) {
        distance += (left ^ right).count_ones();
    }
    assert!(distance > 64, "avalanche: {} bits differ", distance);
}

#[test]
fn prompt_never_echoes_the_password() {
    let directory_credential = credential("letmein");
    let mut directory = FakeDirectory::new(Some(directory_credential));
    let mut console = FakeConsole::new(&["root", "wrong-password", "root", "letmein"]);
    let accepted = login::run(&mut console, &mut directory, || 0, |_| {});
    assert!(accepted, "the second pair was correct");
    assert_eq!(
        console.echo_flags,
        vec![true, false, true, false],
        "the user name is shown, the password is not"
    );
    assert!(!console.written.contains("letmein"));
    assert!(!console.written.contains("wrong-password"));
    assert!(console.written.contains("Login incorrect."));
    assert!(console.written.contains("Welcome, root."));
    assert!(console.written.contains("angelos login: "));
}

#[test]
fn prompt_waits_after_the_lockout_and_logs_the_wait() {
    let directory_credential = credential("angelos");
    let mut directory = FakeDirectory::new(Some(directory_credential));
    let mut console = FakeConsole::new(&[
        "root", "one", "root", "two", "root", "three",
        // The gate is closed now: this correct password is still refused.
        "root", "angelos", // After the wait the answer is accepted.
        "root", "angelos",
    ]);
    let clock = Rc::new(Cell::new(0u64));
    let read_clock = Rc::clone(&clock);
    let wait_clock = Rc::clone(&clock);
    let mut waited = Vec::new();
    let accepted = {
        let waited = &mut waited;
        login::run(
            &mut console,
            &mut directory,
            move || read_clock.get(),
            move |seconds: u64| {
                waited.push(seconds);
                wait_clock.set(wait_clock.get() + seconds);
            },
        )
    };
    assert_eq!(waited, vec![login::LOCKOUT_SECS]);
    assert!(console.written.contains("Too many failed attempts."));
    assert!(console.written.contains("Login incorrect."));
    assert!(accepted, "after the wait the correct password works");
    assert_eq!(
        console.written.matches("Welcome, root.").count(),
        1,
        "only the attempt after the wait logs in"
    );
}

#[test]
fn first_boot_sets_the_password_once() {
    let mut directory = FakeDirectory::new(None);
    directory.setup = Some("root");
    let mut console = FakeConsole::new(&["first", "first", "root", "first"]);
    let accepted = login::run(&mut console, &mut directory, || 0, |_| {});
    assert!(accepted);
    assert_eq!(
        directory.stored,
        vec![("root".to_string(), "first".to_string())],
        "exactly one password was stored, for root"
    );
    assert!(console.written.contains("first boot"));
    assert!(console.written.contains("Password set for root."));
    assert_eq!(console.echo_flags, vec![false, false, true, false]);

    // The second boot has no setup screen any more.
    let mut console = FakeConsole::new(&["root", "first"]);
    assert!(login::run(&mut console, &mut directory, || 0, |_| {}));
    assert!(!console.written.contains("first boot"));
    assert_eq!(directory.stored.len(), 1);
}

#[test]
fn first_boot_refuses_an_empty_password_and_a_mismatch() {
    let mut directory = FakeDirectory::new(None);
    directory.setup = Some("root");
    // attempt 1: empty, attempt 2: mismatch, attempt 3: empty again.
    let mut console = FakeConsole::new(&["", "one", "two", ""]);
    let accepted = login::run(&mut console, &mut directory, || 0, |_| {});
    assert!(!accepted, "no password was set, so no shell");
    assert!(console.written.contains("Empty passwords are refused."));
    assert!(console.written.contains("Passwords do not match."));
    assert!(console.written.contains("First-boot setup failed"));
    assert!(directory.stored.is_empty());
}
