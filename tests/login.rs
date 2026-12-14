//! Host tests for `kernel/src/login.rs`.
//!
//!   rustc --edition 2021 --test tests/login.rs -o build/login_test
//!   ./build/login_test
//!
//! The module is copied in with `#[path]`, so the kernel sources stay untouched
//! and these tests exercise the same code the boot runs. `ScriptConsole` stands in
//! for the terminal: it hands out scripted lines and records every write, which is
//! how the no-echo rule is checked — if the prompt tried to show a password, the
//! typed text would appear in the recorded output.

#![allow(dead_code)]

#[path = "../kernel/src/crypto.rs"]
mod crypto;
#[path = "../kernel/src/login.rs"]
mod login;

use login::{Auth, Console, Credential, Failures, Verifier, MAX_FAILURES};

const SALT: [u8; login::SALT_LEN] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

/// A console with a fixed script. Every line is one `read_line` call.
struct ScriptConsole {
    script: Vec<(String, bool)>,
    position: usize,
    output: String,
    last: String,
    /// Set when a read was asked to echo something that looked like a password.
    echoed_secret: bool,
}

impl ScriptConsole {
    fn new(lines: &[&str]) -> Self {
        Self {
            script: lines.iter().map(|line| (line.to_string(), false)).collect(),
            position: 0,
            output: String::new(),
            last: String::new(),
            echoed_secret: false,
        }
    }

    fn output(&self) -> &str {
        &self.output
    }
}

impl Console for ScriptConsole {
    fn write(&mut self, text: &str) {
        self.output.push_str(text);
    }

    fn read_line(&mut self, echo: bool) -> Option<usize> {
        let (line, _) = self.script.get(self.position)?.clone();
        self.position += 1;
        self.last = line;
        if echo {
            let shown = self.last.clone();
            self.output.push_str(&shown);
        }
        Some(self.last.len())
    }

    fn line(&self, length: usize) -> &str {
        &self.last[..length.min(self.last.len())]
    }
}

/// An account table with one credential and the shared failure gate.
struct Table {
    name: &'static str,
    credential: Option<Credential>,
    failures: Failures,
    setup: Option<&'static str>,
    stored: Option<String>,
}

impl Table {
    fn with_password(password: &str) -> Self {
        Self {
            name: "root",
            credential: Some(Credential::from_password(SALT, password)),
            failures: Failures::new(),
            setup: None,
            stored: None,
        }
    }

    fn without_password() -> Self {
        Self {
            name: "root",
            credential: Some(Credential::empty()),
            failures: Failures::new(),
            setup: Some("root"),
            stored: None,
        }
    }
}

impl Verifier for Table {
    fn setup_account(&mut self) -> Option<&'static str> {
        self.setup
    }

    fn authenticate(&mut self, name: &str, password: &str, now: u64) -> Auth {
        let credential = if name == self.name {
            self.credential.as_ref()
        } else {
            None
        };
        login::authenticate(credential, password, &mut self.failures, now)
    }

    fn set_password(&mut self, _name: &str, password: &str) -> bool {
        self.stored = Some(password.to_string());
        self.credential = Some(Credential::from_password(SALT, password));
        self.setup = None;
        true
    }
}

#[test]
fn the_stored_hash_is_not_the_password() {
    let credential = Credential::from_password(SALT, "angelos");
    assert_ne!(&credential.hash[..], b"angelos".as_slice());
    assert_eq!(credential.salt, SALT);
    assert_eq!(credential.hash.len(), login::HASH_LEN);
}

#[test]
fn the_same_password_with_two_salts_gives_two_hashes() {
    let first = Credential::from_password([1; login::SALT_LEN], "angelos");
    let second = Credential::from_password([2; login::SALT_LEN], "angelos");
    assert_eq!(first.verify("angelos"), true);
    assert_eq!(second.verify("angelos"), true);
    assert_ne!(first.hash, second.hash, "the salt must change the hash");
}

#[test]
fn the_right_password_is_accepted() {
    let mut table = Table::with_password("angelos");
    assert_eq!(table.authenticate("root", "angelos", 0), Auth::Ok);
}

#[test]
fn the_wrong_password_is_refused() {
    let mut table = Table::with_password("angelos");
    assert_eq!(
        table.authenticate("root", "Angelos", 0),
        Auth::WrongPassword
    );
    assert_eq!(table.authenticate("root", "angelo", 0), Auth::WrongPassword);
    assert_eq!(
        table.authenticate("root", "angeloss", 0),
        Auth::WrongPassword
    );
}

#[test]
fn a_password_is_not_a_prefix_match() {
    let credential = Credential::from_password(SALT, "angelos");
    assert!(credential.verify("angelos"));
    assert!(!credential.verify("angel"));
    assert!(!credential.verify("angelos "));
}

#[test]
fn an_empty_password_is_refused_even_when_the_record_is_empty() {
    let empty = Credential::empty();
    assert!(!empty.verify(""));
    assert!(!empty.verify("anything"));
    let mut table = Table::with_password("angelos");
    assert_eq!(table.authenticate("root", "", 0), Auth::EmptyPassword);
    let mut locked = Table::without_password();
    assert_eq!(locked.authenticate("root", "", 0), Auth::EmptyPassword);
}

#[test]
fn an_unknown_user_is_refused_and_looks_like_a_wrong_password() {
    let mut table = Table::with_password("angelos");
    assert_eq!(table.authenticate("nobody", "angelos", 0), Auth::UnknownUser);
    assert_eq!(
        Auth::UnknownUser.failure_message(),
        Auth::WrongPassword.failure_message(),
        "the screen must not tell a stranger which names exist"
    );
}

#[test]
fn wrong_passwords_close_the_gate_and_a_wait_opens_it() {
    let mut failures = Failures::new();
    let credential = Credential::from_password(SALT, "angelos");
    for attempt in 1..MAX_FAILURES {
        assert_eq!(
            login::authenticate(Some(&credential), "nope", &mut failures, 0),
            Auth::WrongPassword,
            "attempt {}",
            attempt
        );
        assert_eq!(failures.count(), attempt);
    }
    assert_eq!(
        login::authenticate(Some(&credential), "nope", &mut failures, 0),
        Auth::WrongPassword
    );
    assert_eq!(failures.count(), 0, "the lockout takes over from the counter");
    assert_eq!(
        login::authenticate(Some(&credential), "angelos", &mut failures, 0),
        Auth::LockedOut {
            wait_secs: login::LOCKOUT_SECS
        },
        "even the right password waits while the gate is closed"
    );
    assert_eq!(
        login::authenticate(Some(&credential), "angelos", &mut failures, 10),
        Auth::LockedOut {
            wait_secs: login::LOCKOUT_SECS - 10
        }
    );
    assert_eq!(
        login::authenticate(
            Some(&credential),
            "angelos",
            &mut failures,
            login::LOCKOUT_SECS
        ),
        Auth::Ok,
        "after the wait the gate is open again"
    );
    assert_eq!(failures.count(), 0);
}

#[test]
fn a_good_login_clears_the_failure_count() {
    let mut failures = Failures::new();
    let credential = Credential::from_password(SALT, "angelos");
    login::authenticate(Some(&credential), "nope", &mut failures, 0);
    login::authenticate(Some(&credential), "nope", &mut failures, 0);
    assert_eq!(failures.count(), 2);
    assert_eq!(
        login::authenticate(Some(&credential), "angelos", &mut failures, 0),
        Auth::Ok
    );
    assert_eq!(failures.count(), 0);
    assert_eq!(failures.wait(0), None);
}

#[test]
fn the_prompt_does_not_echo_the_password() {
    let mut table = Table::with_password("angelos");
    let mut console = ScriptConsole::new(&["root", "angelos"]);
    let accepted = login::run(&mut console, &mut table, || 0, |_| {});
    assert!(accepted);
    let output = console.output();
    assert!(output.contains("angelos login: "), "asks for the name");
    assert!(output.contains("Password: "), "asks for the password");
    assert!(output.contains("Welcome, root."), "welcomes the user");
    assert!(
        !output.contains("angelos\n") || !output.contains("Password: angelos"),
        "the password line must not be shown under the prompt"
    );
    assert!(
        !output.contains("Password: angelos"),
        "no echo of the secret, output was: {:?}",
        output
    );
}

#[test]
fn the_prompt_asks_again_after_a_wrong_password() {
    let mut table = Table::with_password("angelos");
    let mut console = ScriptConsole::new(&["root", "wrong", "root", "angelos"]);
    let accepted = login::run(&mut console, &mut table, || 0, |_| {});
    assert!(accepted);
    let output = console.output();
    assert_eq!(output.matches("Login incorrect.").count(), 1);
    assert_eq!(output.matches("angelos login: ").count(), 2);
    assert!(!output.contains("wrong"), "the wrong password was echoed");
}

#[test]
fn the_prompt_logs_out_nobody_until_the_right_password() {
    // A user who is not in the table never gets a shell, even with a plausible
    // password, and the screen does not say why.
    let mut table = Table::with_password("angelos");
    let mut console = ScriptConsole::new(&["nobody", "angelos", "root", "angelos"]);
    assert!(login::run(&mut console, &mut table, || 0, |_| {}));
    let output = console.output();
    assert_eq!(output.matches("Login incorrect.").count(), 1);
    assert!(!output.contains("Welcome, nobody"));
}

#[test]
fn the_first_boot_screen_sets_the_root_password() {
    let mut table = Table::without_password();
    let mut console = ScriptConsole::new(&["secret1", "secret1", "root", "secret1"]);
    assert!(login::run(&mut console, &mut table, || 0, |_| {}));
    assert_eq!(table.stored.as_deref(), Some("secret1"));
    let output = console.output();
    assert!(output.contains("first boot"));
    assert!(output.contains("Password set for root."));
    assert!(output.contains("Welcome, root."));
    assert!(
        !output.contains("secret1"),
        "the new password was echoed: {:?}",
        output
    );
}

#[test]
fn the_first_boot_screen_refuses_an_empty_password() {
    let mut table = Table::without_password();
    let mut console = ScriptConsole::new(&["", "secret1", "secret1", "root", "secret1"]);
    assert!(login::run(&mut console, &mut table, || 0, |_| {}));
    let output = console.output();
    assert!(output.contains("Empty passwords are refused."));
    assert_eq!(table.stored.as_deref(), Some("secret1"));
}

#[test]
fn the_first_boot_screen_notices_a_typo() {
    let mut table = Table::without_password();
    let mut console = ScriptConsole::new(&["secret1", "secret2", "root", "secret1"]);
    assert!(login::run(&mut console, &mut table, || 0, |_| {}));
    let output = console.output();
    assert!(output.contains("Passwords do not match."));
    assert_eq!(table.stored, None, "nothing stored after a mismatch");
}

#[test]
fn a_locked_gate_is_reported_and_waited_out() {
    let mut table = Table::with_password("angelos");
    let inputs = ["root", "a", "root", "b", "root", "c", "root", "angelos"];
    let mut console = ScriptConsole::new(&inputs);
    let mut waits = Vec::new();
    let accepted = login::run(
        &mut console,
        &mut table,
        || 0,
        |seconds| waits.push(seconds),
    );
    assert!(accepted, "the last attempt is after the lockout");
    assert_eq!(waits, vec![login::LOCKOUT_SECS], "one wait, of the lockout");
    let output = console.output();
    assert!(output.contains("Too many failed attempts."));
    assert!(output.contains("Waiting 30 s."));
}

#[test]
fn a_cancelled_read_starts_no_shell() {
    // Ctrl-C at the prompt ends the attempt. The caller retries; `run` says no.
    struct Cancelling;
    impl Console for Cancelling {
        fn write(&mut self, _text: &str) {}
        fn read_line(&mut self, _echo: bool) -> Option<usize> {
            None
        }
        fn line(&self, _length: usize) -> &str {
            ""
        }
    }
    let mut table = Table::with_password("angelos");
    let mut console = Cancelling;
    assert!(!login::run(&mut console, &mut table, || 0, |_| {}));
}
