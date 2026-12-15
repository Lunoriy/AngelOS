//! Host tests for `kernel/src/useradmin.rs` and the account commands.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the crypto, login and account-command modules
//! into a host binary:
//!
//!   rustc -O --edition 2021 --test tests/useradmin.rs -o build/useradmin_test
//!   ./build/useradmin_test
//!
//! Covered here:
//!
//! - `useradd` creates the account with the password that was typed, asks
//!   twice, and never echoes either read;
//! - a duplicate name, an invalid name, an empty password and a mismatch are
//!   refused, and a refused command adds nothing;
//! - only root may add or remove an account, and the refusal says so;
//! - `userdel` removes an account, refuses root, and refuses an account that
//!   still has a session;
//! - `passwd` on your own account needs the old password; somebody else's
//!   password needs root; a mismatch changes nothing;
//! - `users` shows the name, the id, the home and whether a password is set.

extern crate alloc;

#[path = "../kernel/src/crypto.rs"]
mod crypto;
#[path = "../kernel/src/login.rs"]
mod login;
#[path = "../kernel/src/users/useradmin.rs"]
mod useradmin;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use login::{Console, Credential};
use useradmin::{Directory, Entry, Refusal};

fn salt_for(uid: u32) -> [u8; login::SALT_LEN] {
    let mut salt = [0u8; login::SALT_LEN];
    for (index, byte) in salt.iter_mut().enumerate() {
        *byte = (uid as usize).wrapping_add(index) as u8;
    }
    salt
}

/// A console whose input is a script and whose output is kept for inspection.
/// It records, per read, whether the read asked for echo.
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

/// An account table with real PBKDF2 credentials, a record of open sessions and
/// one caller. It has no redirection and no home: this test is about policy.
struct FakeDirectory {
    caller: String,
    accounts: Vec<Entry>,
    credentials: Vec<Option<Credential>>,
    sessions: Vec<String>,
    next_uid: u32,
}

impl FakeDirectory {
    /// root only, no password, which is what a fresh AngelOS has.
    fn new() -> Self {
        let mut directory = Self {
            caller: "root".to_string(),
            accounts: Vec::new(),
            credentials: Vec::new(),
            sessions: Vec::new(),
            next_uid: 1000,
        };
        directory.push("root", 0, None);
        directory
    }

    fn push(&mut self, name: &str, uid: u32, password: Option<&str>) {
        self.accounts.push(Entry {
            name: name.to_string(),
            uid,
            gid: uid,
            home: if uid == 0 {
                "/root".to_string()
            } else {
                format!("/home/{}", name)
            },
            shell: "/bin/ush".to_string(),
            password_set: password.is_some(),
            locked: password.is_none(),
        });
        self.credentials
            .push(password.map(|password| Credential::from_password(salt_for(uid), password)));
    }

    /// Add an account that already exists and has a password, then run as it.
    fn existing(&mut self, name: &str, password: &str) -> &mut Self {
        let uid = self.next_uid;
        self.next_uid += 1;
        self.push(name, uid, Some(password));
        self.caller = name.to_string();
        self
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.accounts.iter().position(|entry| entry.name == name)
    }

    fn names(&self) -> Vec<String> {
        self.accounts
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }
}

impl Directory for FakeDirectory {
    fn caller(&self) -> Entry {
        self.lookup(&self.caller).expect("the caller exists")
    }

    fn lookup(&self, name: &str) -> Option<Entry> {
        self.accounts
            .iter()
            .find(|entry| entry.name == name)
            .cloned()
    }

    fn accounts(&self) -> Vec<Entry> {
        self.accounts.clone()
    }

    fn create(&mut self, name: &str, password: &str) -> Result<Entry, Refusal> {
        if self.index_of(name).is_some() {
            return Err(Refusal::Duplicate);
        }
        let uid = self.next_uid;
        self.next_uid += 1;
        self.push(name, uid, Some(password));
        Ok(self.accounts[self.index_of(name).expect("just added")].clone())
    }

    fn remove(&mut self, name: &str) -> Result<Entry, Refusal> {
        let index = self.index_of(name).ok_or(Refusal::NoSuchUser)?;
        self.credentials.remove(index);
        Ok(self.accounts.remove(index))
    }

    fn set_password(&mut self, name: &str, password: &str) -> bool {
        match self.index_of(name) {
            Some(index) => {
                let uid = self.accounts[index].uid;
                self.accounts[index].password_set = true;
                self.accounts[index].locked = false;
                self.credentials[index] = Some(Credential::from_password(salt_for(uid), password));
                true
            }
            None => false,
        }
    }

    fn authenticate(&mut self, name: &str, password: &str) -> bool {
        match self.index_of(name) {
            Some(index) => self.credentials[index]
                .as_ref()
                .map(|credential| credential.verify(password))
                .unwrap_or(false),
            None => false,
        }
    }

    fn has_session(&self, name: &str) -> bool {
        self.sessions.iter().any(|session| session == name)
    }
}

#[test]
fn useradd_creates_the_account_with_the_typed_password() {
    let mut console = FakeConsole::new(&["hunter2", "hunter2"]);
    let mut directory = FakeDirectory::new();

    let entry = useradmin::add(&mut console, &mut directory, "bob").expect("added");

    assert_eq!(entry.name, "bob");
    assert_eq!(entry.uid, 1000);
    assert_eq!(entry.gid, 1000);
    assert_eq!(entry.home, "/home/bob");
    assert!(entry.password_set);
    assert!(!entry.locked, "the account can log in at once");
    assert!(directory.authenticate("bob", "hunter2"));
    assert!(!directory.authenticate("bob", "hunter3"));
    assert_eq!(
        console.echo_flags,
        vec![false, false],
        "both password reads are silent"
    );
    assert!(
        !console.written.contains("hunter2"),
        "the password never reaches the screen"
    );
    assert!(console.written.contains("[users] useradd   bob uid=1000"));
    assert!(console.written.contains("home=/home/bob"));
}

#[test]
fn useradd_refuses_a_duplicate_name() {
    let mut console = FakeConsole::new(&["hunter2", "hunter2"]);
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");
    directory.caller = "root".to_string();

    let refusal = useradmin::add(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::Duplicate);
    assert_eq!(
        directory.names(),
        vec!["root".to_string(), "bob".to_string()]
    );
    assert!(
        console.echo_flags.is_empty(),
        "a duplicate name is refused before any password is asked"
    );
    assert!(console.written.contains("already exists"));
}

#[test]
fn useradd_refuses_an_invalid_name() {
    for name in ["", "Bob", "bob!", "with space", "-rf", "a2345678901234567"] {
        let mut console = FakeConsole::new(&[]);
        let mut directory = FakeDirectory::new();
        let refusal = match useradmin::add(&mut console, &mut directory, name) {
            Ok(_) => panic!("'{}' must be refused", name),
            Err(refusal) => refusal,
        };
        assert_eq!(refusal, Refusal::InvalidName, "name '{}'", name);
        assert_eq!(directory.names(), vec!["root".to_string()]);
    }
}

#[test]
fn useradd_refuses_a_mismatch_and_gives_up() {
    let mut console = FakeConsole::new(&["one", "two", "three", "four", "five", "six"]);
    let mut directory = FakeDirectory::new();

    let refusal = useradmin::add(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::PasswordMismatch);
    assert!(directory.lookup("bob").is_none());
    assert_eq!(
        console.echo_flags.len(),
        useradmin::PASSWORD_TRIES * 2,
        "one pair per try, then the command stops"
    );
    assert!(console.written.contains("The passwords do not match."));
}

#[test]
fn useradd_refuses_an_empty_password() {
    let mut console = FakeConsole::new(&["", "", "", "", "", ""]);
    let mut directory = FakeDirectory::new();

    let refusal = useradmin::add(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::EmptyPassword);
    assert!(directory.lookup("bob").is_none());
    assert!(console.written.contains("An empty password is refused."));
}

#[test]
fn useradd_requires_root() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();
    directory.existing("angel", "angel");

    let refusal = useradmin::add(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::NotRoot);
    assert!(directory.lookup("bob").is_none());
    assert!(console.echo_flags.is_empty(), "no password is asked");
    assert!(console.written.contains("permission denied"));
    assert!(console.written.contains("only root"));
}

#[test]
fn userdel_removes_the_account() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");
    directory.caller = "root".to_string();

    let removed = useradmin::remove(&mut console, &mut directory, "bob").expect("removed");

    assert_eq!(removed.name, "bob");
    assert_eq!(removed.uid, 1000);
    assert!(directory.lookup("bob").is_none());
    assert_eq!(directory.names(), vec!["root".to_string()]);
    assert!(console
        .written
        .contains("[users] userdel   bob uid=1000 removed"));
}

#[test]
fn userdel_refuses_root_even_from_the_root_session() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();
    // The caller is root, so root has the only session; "you cannot remove
    // root" is still the answer, not "root has a session".
    directory.sessions.push("root".to_string());

    let refusal = useradmin::remove(&mut console, &mut directory, "root").unwrap_err();

    assert_eq!(refusal, Refusal::RemoveRoot);
    assert!(directory.lookup("root").is_some());
    assert!(console.written.contains("refusing to remove root"));
}

#[test]
fn userdel_refuses_an_account_with_a_session() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");
    directory.caller = "root".to_string();
    directory.sessions.push("bob".to_string());

    let refusal = useradmin::remove(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::HasSession);
    assert!(directory.lookup("bob").is_some(), "nothing was removed");
    assert!(console.written.contains("has a session"));
}

#[test]
fn userdel_requires_root() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();
    directory.existing("angel", "angel-pass");
    directory.push("bob", 1001, Some("bob-pass"));
    directory.caller = "angel".to_string();

    let refusal = useradmin::remove(&mut console, &mut directory, "bob").unwrap_err();

    assert_eq!(refusal, Refusal::NotRoot);
    assert!(directory.lookup("bob").is_some());
    assert!(console
        .written
        .contains("only root can add or remove accounts"));
}

#[test]
fn userdel_refuses_an_unknown_account() {
    let mut console = FakeConsole::new(&[]);
    let mut directory = FakeDirectory::new();

    let refusal = useradmin::remove(&mut console, &mut directory, "nobody").unwrap_err();

    assert_eq!(refusal, Refusal::NoSuchUser);
    assert!(console.written.contains("no such account"));
}

#[test]
fn passwd_on_your_own_account_needs_the_old_password() {
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");

    let mut console = FakeConsole::new(&["wrong", "new-pass", "new-pass"]);
    let refusal = useradmin::passwd(&mut console, &mut directory, None).unwrap_err();
    assert_eq!(refusal, Refusal::WrongPassword);
    assert!(
        directory.authenticate("bob", "bob-pass"),
        "a wrong old password changes nothing"
    );
    assert!(!directory.authenticate("bob", "new-pass"));
    assert!(console.written.contains("the old password is wrong"));

    let mut console = FakeConsole::new(&["bob-pass", "new-pass", "new-pass"]);
    let entry = useradmin::passwd(&mut console, &mut directory, None).expect("changed");
    assert_eq!(entry.name, "bob");
    assert!(directory.authenticate("bob", "new-pass"));
    assert!(!directory.authenticate("bob", "bob-pass"));
    assert!(console.written.contains("[users] passwd    bob updated"));
    assert_eq!(
        console.echo_flags,
        vec![false, false, false],
        "old password and both new ones are silent"
    );
}

#[test]
fn passwd_on_another_account_needs_root() {
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");
    directory.push("carol", 1001, Some("carol-pass"));
    directory.caller = "bob".to_string();

    let mut console = FakeConsole::new(&["guess", "guess"]);
    let refusal = useradmin::passwd(&mut console, &mut directory, Some("carol")).unwrap_err();
    assert_eq!(refusal, Refusal::NotRootForPassword);
    assert!(directory.authenticate("carol", "carol-pass"));
    assert!(
        console.echo_flags.is_empty(),
        "not even the new password is asked"
    );
    assert!(console
        .written
        .contains("only root can change another account's password"));

    // root may change carol's password without knowing the old one.
    directory.caller = "root".to_string();
    let mut console = FakeConsole::new(&["carol-new", "carol-new"]);
    useradmin::passwd(&mut console, &mut directory, Some("carol")).expect("changed by root");
    assert!(directory.authenticate("carol", "carol-new"));
    assert!(!directory.authenticate("carol", "carol-pass"));
}

#[test]
fn passwd_refuses_a_mismatch_and_keeps_the_old_password() {
    let mut directory = FakeDirectory::new();
    directory.existing("bob", "bob-pass");
    let mut console = FakeConsole::new(&["bob-pass", "one", "two", "three", "four", "five", "six"]);

    let refusal = useradmin::passwd(&mut console, &mut directory, None).unwrap_err();

    assert_eq!(refusal, Refusal::PasswordMismatch);
    assert!(directory.authenticate("bob", "bob-pass"));
    assert!(console.written.contains("The passwords do not match."));
}

#[test]
fn users_lists_name_id_home_and_whether_a_password_is_set() {
    let mut directory = FakeDirectory::new();
    directory.push("angel", 1000, Some("angel"));
    let mut console = FakeConsole::new(&[]);

    let count = useradmin::list(&mut console, &mut directory);

    assert_eq!(count, 2);
    assert!(console.written.contains(
        "account   root uid=0 gid=0 home=/root shell=/bin/ush state=root password=not set"
    ));
    assert!(console.written.contains(
        "account   angel uid=1000 gid=1000 home=/home/angel shell=/bin/ush state=user password=set"
    ));
}

#[test]
fn the_name_rule_is_what_the_record_can_hold() {
    for name in [
        "root",
        "bob",
        "a",
        "user_1",
        "first-last",
        "a23456789012345",
    ] {
        assert!(useradmin::valid_name(name), "'{}' is a name", name);
    }
    for name in [
        "",
        "Bob",
        "bob!",
        "bob bob",
        "_ok_",
        "-rf",
        "a234567890123456",
        "bob\n",
    ] {
        let ok = useradmin::valid_name(name);
        // "_ok_" is legal; everything else in this list must be refused.
        assert_eq!(ok, name == "_ok_", "name '{}'", name);
    }
}
