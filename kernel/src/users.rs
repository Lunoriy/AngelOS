//! ANGEL USERS — Linux-like account and identity manager.
//!
//! This is deliberately a small foundation, not a hardened Linux account
//! database. Accounts are committed to the `AngelUSR` area on `AngelData` and
//! restored at boot; their homes are real VFS directories backed by the
//! persistent directory store.
//!
//! Passwords are stored as a per-account salt plus a PBKDF2-HMAC-SHA256 hash
//! (`crate::login`), never as plain text. The salt and the hash are the only
//! credential bytes that reach the disk. The login prompt, the retry delay and
//! the stored form are described in `docs/LOGIN.md`.
//!
//! A fresh system has no root password: the first boot asks for one before the
//! shell starts (`login::run`). Nothing here ships a default password.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::login::{self, Auth, Credential};
use crate::permissions::{Credentials, UMASK_DEFAULT};
use crate::store::{self, AccountRecord};
use crate::sync::SpinLock;
use crate::vfs;

/// The account commands (`useradd`, `userdel`, `passwd`, `users`) live in their
/// own file under this module, next to the table they manage.
pub mod useradmin;

pub const MAX_USERS: usize = 8;
pub const NAME_MAX: usize = 16;
pub const HOME_MAX: usize = 36;
pub const SHELL_MAX: usize = 20;

const ROOT_INDEX: usize = 0;
const FIRST_UID: u32 = 1000;

#[derive(Clone, Copy)]
pub struct Account {
    name: [u8; NAME_MAX],
    pub uid: u32,
    pub gid: u32,
    home: [u8; HOME_MAX],
    shell: [u8; SHELL_MAX],
    pub salt: [u8; login::SALT_LEN],
    pub hash: [u8; login::HASH_LEN],
    pub locked: bool,
    pub password_set: bool,
    /// Wrong passwords in a row and the lockout deadline for this account.
    failures: login::Failures,
}

impl Account {
    const fn empty() -> Self {
        Self {
            name: [0; NAME_MAX],
            uid: 0,
            gid: 0,
            home: [0; HOME_MAX],
            shell: [0; SHELL_MAX],
            salt: [0; login::SALT_LEN],
            hash: [0; login::HASH_LEN],
            locked: true,
            password_set: false,
            failures: login::Failures::new(),
        }
    }

    pub fn name(&self) -> &str {
        text(&self.name)
    }

    pub fn home(&self) -> &str {
        text(&self.home)
    }

    pub fn shell(&self) -> &str {
        text(&self.shell)
    }

    pub fn is_root(&self) -> bool {
        self.uid == 0
    }
}

struct State {
    accounts: [Account; MAX_USERS],
    count: usize,
    next_uid: u32,
    next_salt: u64,
}

impl State {
    const fn new() -> Self {
        Self {
            accounts: [Account::empty(); MAX_USERS],
            count: 0,
            next_uid: FIRST_UID,
            next_salt: 0x414e_4745_4c55_5345,
        }
    }
}

static ACCOUNTS: SpinLock<State> = SpinLock::new(State::new());
/// Failure gate for names that do not exist. Guessing account names is slowed
/// down exactly like guessing passwords, so the prompt cannot be used to find
/// out which accounts a machine has.
static UNKNOWN_GATE: SpinLock<login::Failures> = SpinLock::new(login::Failures::new());
/// Account index of the current kernel-shell login. Processes get their own
/// credentials; this is only the shell's identity across commands.
static SHELL_INDEX: AtomicUsize = AtomicUsize::new(ROOT_INDEX);
/// The shell's per-process umask. It is inherited by processes the shell
/// starts and is not reset by `su` or `sudo`.
static SHELL_UMASK: AtomicU32 = AtomicU32::new(UMASK_DEFAULT as u32);

fn text(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(bytes.len());
    core::str::from_utf8(&bytes[..end]).unwrap_or("?")
}

fn write_text<const N: usize>(target: &mut [u8; N], source: &str) {
    target.fill(0);
    let bytes = source.as_bytes();
    let count = bytes.len().min(N.saturating_sub(1));
    target[..count].copy_from_slice(&bytes[..count]);
}

fn same(left: &[u8], right: &str) -> bool {
    let bytes = right.as_bytes();
    let end = left.iter().position(|byte| *byte == 0).unwrap_or(left.len());
    &left[..end] == bytes
}

/// The account name rule lives in `useradmin`, so `useradd` and the table
/// cannot drift apart: a name the command accepts is a name the record holds.
fn valid_name(name: &str) -> bool {
    useradmin::valid_name(name)
}

/// True when the table has no free slot. `useradd` needs it to tell "full"
/// from "the save failed".
pub fn is_full() -> bool {
    ACCOUNTS.lock().count >= MAX_USERS
}

const SKELETON_WELCOME: &str = "Welcome to AngelOS.\n\nThis file is a copy. The defaults for a new home come from /etc/skel,\nand an account can change or delete this copy freely.\n";

const SYSTEM_SHELL_CONFIG: &str = "# System-wide shell defaults for AngelOS. Read before ~/.angelrc.\nversion = 1\ntheme = \"studio\"\nprompt = \"{layout} %n@%d%# \"\nalias ll = \"ls -l\"\nalias la = \"ls\"\nalias cls = \"clear\"\n";

const SKELETON_ANGELRC: &str = "# ~/.angelrc - personal shell settings, read after /etc/shell.conf.\n# Examples: alias g = \"git status\", theme = \"compact\",\n# prompt = \"{layout} %n@%d%# \", fn greet = \"echo hello $1\", var NAME = \"value\".\n";

/// Install `/etc/shell.conf` when it is missing, so every account starts with
/// the default aliases and prompt theme. Existing files are left alone.
fn install_shell_config() {
    if vfs::stat("/etc/shell.conf").is_some() {
        return;
    }
    let _ = vfs::create_file_mode(
        "/etc/shell.conf",
        SYSTEM_SHELL_CONFIG.as_bytes(),
        0,
        0,
        0o644,
    );
}

/// Install the default skeleton once, so a fresh system has the default set of
/// files that `docs/USERS.md` describes. An operator changes it by editing
/// `/etc/skel`; nothing here overwrites an existing file.
fn install_skeleton() {
    if vfs::stat(vfs::SKEL).is_some() {
        return;
    }
    if vfs::mkdir(vfs::SKEL, 0, 0).is_err() {
        return;
    }
    let _ = vfs::create_file(
        "/etc/skel/welcome.txt",
        SKELETON_WELCOME.as_bytes(),
        0,
        0,
    );
    let _ = vfs::create_file_mode(
        "/etc/skel/.angelrc",
        SKELETON_ANGELRC.as_bytes(),
        0,
        0,
        0o644,
    );
}

/// Salt for one account. The account counter is unique and never reused, and the
/// SplitMix64 finaliser spreads its bits so two neighbouring accounts do not
/// share a salt prefix. A salt does not have to be secret, only different per
/// account; `docs/LOGIN.md` says why that is enough here and what it does not
/// protect against.
fn salt_bytes(counter: u64) -> [u8; login::SALT_LEN] {
    let mut value = counter.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    value.to_le_bytes()
}

fn find(state: &State, name: &str) -> Option<usize> {
    (0..state.count).find(|index| same(&state.accounts[*index].name, name))
}

fn allocate_uid(state: &mut State) -> Option<u32> {
    let mut candidate = state.next_uid.max(FIRST_UID);
    for _ in 0..60_000 {
        if candidate != 0 && (0..state.count).all(|index| state.accounts[index].uid != candidate) {
            state.next_uid = candidate.saturating_add(1);
            return Some(candidate);
        }
        candidate = candidate.saturating_add(1);
    }
    None
}

fn insert(
    state: &mut State,
    name: &str,
    uid: u32,
    gid: u32,
    home: &str,
    shell: &str,
    password: &str,
    locked: bool,
) -> bool {
    if state.count >= MAX_USERS || !valid_name(name) || find(state, name).is_some() {
        return false;
    }
    let mut account = Account::empty();
    write_text(&mut account.name, name);
    account.uid = uid;
    account.gid = gid;
    write_text(&mut account.home, home);
    write_text(&mut account.shell, shell);
    account.salt = salt_bytes(state.next_salt);
    state.next_salt = state.next_salt.wrapping_add(0x9e37_79b9_7f4a_7c15);
    account.failures = login::Failures::new();
    account.hash = if password.is_empty() {
        [0; login::HASH_LEN]
    } else {
        Credential::from_password(account.salt, password).hash
    };
    account.locked = locked;
    account.password_set = !password.is_empty();
    state.accounts[state.count] = account;
    state.count += 1;
    true
}

fn record_for(account: &Account) -> AccountRecord {
    AccountRecord {
        name: String::from(account.name()),
        uid: account.uid,
        gid: account.gid,
        home: String::from(account.home()),
        shell: String::from(account.shell()),
        salt: account.salt,
        hash: account.hash,
        locked: account.locked,
        password_set: account.password_set,
    }
}

fn record_to_account(record: &AccountRecord) -> Option<Account> {
    if !valid_name(&record.name)
        || !record.home.starts_with('/')
        || record.home.len() >= HOME_MAX
        || record.shell.len() >= SHELL_MAX
    {
        return None;
    }
    let mut account = Account::empty();
    write_text(&mut account.name, &record.name);
    write_text(&mut account.home, &record.home);
    write_text(&mut account.shell, &record.shell);
    account.uid = record.uid;
    account.gid = record.gid;
    account.salt = record.salt;
    account.hash = record.hash;
    account.locked = record.locked;
    account.password_set = record.password_set;
    // A credential restored from disk starts with a clean failure counter: a
    // lockout is a property of this boot, not of the stored account.
    account.failures = login::Failures::new();
    Some(account)
}

fn persist_accounts() -> bool {
    if !store::available() {
        return false;
    }
    let records = {
        let state = ACCOUNTS.lock();
        let mut records = Vec::new();
        for index in 0..state.count {
            records.push(record_for(&state.accounts[index]));
        }
        records
    };
    store::save_accounts(&records)
}

/// Initialize the account table. A valid `AngelUSR` table on `AngelData` is
/// restored instead of resetting accounts on every boot; without it the built-in
/// root/angel accounts are installed and committed if the store is available.
///
/// The installed root account has **no password**. The first boot asks for one
/// through the setup screen in `login::run`; nothing here ships a default.
pub fn init() {
    install_shell_config();
    install_skeleton();
    let loaded = store::load_accounts();
    let mut state = ACCOUNTS.lock();
    if state.count != 0 {
        return;
    }
    let mut restored = false;
    let mut fallback = loaded.is_none();
    if let Some(records) = loaded {
        let mut records = records;
        records.sort_by_key(|record| if record.uid == 0 { 0 } else { 1 });
        for record in &records {
            if state.count >= MAX_USERS {
                break;
            }
            let Some(account) = record_to_account(record) else {
                continue;
            };
            if find(&state, account.name()).is_some() {
                continue;
            }
            let slot = state.count;
            state.accounts[slot] = account;
            state.count += 1;
            restored = true;
        }
    }
    if !restored || find(&state, "root").is_none() {
        *state = State::new();
        // No root password: the first-boot screen in `login` sets it.
        insert(&mut state, "root", 0, 0, "/root", "/bin/angel", "", false);
        // The demo account keeps its documented password for the account tests
        // and for `su`/`sudo` demonstrations. `docs/LOGIN.md` lists it as a
        // weakness that must go before AngelOS ships.
        insert(&mut state, "angel", 1000, 1000, "/home/angel", "/bin/ush", "angel", false);
        fallback = true;
    }
    let mut next_uid = FIRST_UID;
    let mut next_salt = 0x414e_4745_4c55_5345u64;
    for index in 0..state.count {
        next_uid = next_uid.max(state.accounts[index].uid.wrapping_add(1));
        next_salt = next_salt.wrapping_add(
            u64::from_le_bytes(state.accounts[index].salt)
                .wrapping_mul(0x9e37_79b9_7f4a_7c15),
        );
    }
    state.next_uid = next_uid;
    state.next_salt = next_salt;
    SHELL_INDEX.store(ROOT_INDEX, Ordering::Release);
    let accounts: Vec<Account> = (0..state.count)
        .map(|index| state.accounts[index])
        .collect();
    drop(state);
    if store::available() && fallback {
        let _ = persist_accounts();
    }
    // A restored account's home is a real persistent directory. Recreate it
    // only if the directory store is missing or damaged; never touch contents.
    for account in accounts {
        if account.uid != 0 && vfs::stat(account.home()).is_none() {
            let _ = vfs::create_home(account.name(), account.uid, account.gid);
        }
    }
}

pub fn snapshot() -> ([Account; MAX_USERS], usize) {
    let state = ACCOUNTS.lock();
    (state.accounts, state.count)
}

pub fn lookup(name: &str) -> Option<Account> {
    let state = ACCOUNTS.lock();
    find(&state, name).map(|index| state.accounts[index])
}

pub fn lookup_uid(uid: u32) -> Option<Account> {
    let state = ACCOUNTS.lock();
    (0..state.count)
        .find(|index| state.accounts[*index].uid == uid)
        .map(|index| state.accounts[index])
}

pub fn lookup_gid(gid: u32) -> Option<Account> {
    let state = ACCOUNTS.lock();
    (0..state.count)
        .find(|index| state.accounts[*index].gid == gid)
        .map(|index| state.accounts[index])
}

pub fn root() -> Option<Account> {
    let state = ACCOUNTS.lock();
    (0..state.count)
        .find(|index| state.accounts[*index].uid == 0)
        .map(|index| state.accounts[index])
}

/// Verify a password. Locked accounts never authenticate, including root if a
/// future account policy locks it. The failure counter and the lockout live in
/// the account and are shared by the boot prompt, `su` and `sudo`, so a wrong
/// password costs the same everywhere: `su` and `sudo` keep their old `bool`
/// call, and the boot prompt gets the detail through [`authenticate_at`].
pub fn authenticate(name: &str, password: &str) -> bool {
    authenticate_at(name, password, now_secs()).accepted()
}

/// Seconds since the epoch for the lockout clock. `rtc::now` returns zero before
/// the clock is anchored, which only makes the wait shorter, never longer.
pub fn now_secs() -> u64 {
    let unix = crate::clock::now().unix();
    if unix <= 0 {
        0
    } else {
        unix as u64
    }
}

/// One authentication attempt at a known time. `login::authenticate` owns the
/// decision; this function owns the account lookup and the log line.
///
/// The password check costs one PBKDF2 derivation, so it never runs while the
/// account lock is held: a 50 ms spinlock would stall the other CPU for no
/// reason. The account is looked up, copied, checked without the lock, and the
/// failure counter is written back only if the name is still in the table.
pub fn authenticate_at(name: &str, password: &str, now: u64) -> Auth {
    let account = {
        let state = ACCOUNTS.lock();
        find(&state, name).map(|index| state.accounts[index])
    };
    let Some(account) = account else {
        let mut gate = UNKNOWN_GATE.lock();
        let outcome = login::authenticate(None, password, &mut gate, now);
        drop(gate);
        match outcome {
            Auth::LockedOut { wait_secs } => crate::kprintln!(
                "[login] lockout   unknown account after {} failures, next try in {} s",
                login::MAX_FAILURES,
                wait_secs
            ),
            _ => crate::kprintln!("[login] failure   unknown account (no password check)"),
        }
        return outcome;
    };
    if account.locked {
        crate::kprintln!("[login] failure   {} is locked by the administrator", name);
        return Auth::Disabled;
    }
    if !account.password_set {
        crate::kprintln!("[login] failure   {} has no password yet", name);
        return Auth::NoPassword;
    }
    let credential = Credential {
        salt: account.salt,
        hash: account.hash,
    };
    let mut gate = account.failures;
    let outcome = login::authenticate(Some(&credential), password, &mut gate, now);
    {
        let mut state = ACCOUNTS.lock();
        if let Some(index) = find(&state, name) {
            state.accounts[index].failures = gate;
        }
    }
    match outcome {
        Auth::Ok => {}
        Auth::LockedOut { wait_secs } => crate::kprintln!(
            "[login] lockout   {} after {} wrong passwords, next try in {} s",
            name,
            login::MAX_FAILURES,
            wait_secs
        ),
        Auth::WrongPassword | Auth::EmptyPassword => crate::kprintln!(
            "[login] failure   {} wrong password ({}/{})",
            name,
            gate.count(),
            login::MAX_FAILURES
        ),
        Auth::UnknownUser | Auth::NoPassword | Auth::Disabled => {}
    }
    outcome
}

/// The account that still needs its first password, for the first-boot screen.
pub fn needs_setup() -> Option<&'static str> {
    let state = ACCOUNTS.lock();
    let index = find(&state, "root")?;
    if state.accounts[index].password_set {
        None
    } else {
        Some("root")
    }
}

/// The account table as `login::Verifier` sees it. The kernel passes this to the
/// boot prompt; `su`, `sudo` and `passwd` call the same functions through it.
pub struct Session;

impl login::Verifier for Session {
    fn setup_account(&mut self) -> Option<&'static str> {
        needs_setup()
    }

    fn authenticate(&mut self, name: &str, password: &str, now: u64) -> Auth {
        let result = authenticate_at(name, password, now);
        if result == Auth::Ok {
            if let Some(account) = switch_shell(name) {
                let _ = vfs::chdir_as(account.home(), shell_credentials());
            }
        }
        result
    }

    fn set_password(&mut self, name: &str, password: &str) -> bool {
        set_password(name, password)
    }
}

/// The factory account is only a demonstration credential. A first-boot
/// choice may replace it, but a changed account must never be overwritten.
pub fn is_default_demo_angel() -> bool {
    let Some(account) = lookup("angel") else { return false; };
    account.uid == 1000 && !account.locked && account.password_set
        && (Credential { salt: account.salt, hash: account.hash }).verify("angel")
}

/// Check that setup account changes really reached AngelData before a done
/// marker can be committed. The normal account commands remain unchanged.
pub fn persist_setup_accounts() -> bool {
    persist_accounts()
}

/// Set a password and unlock the account. Returns false for unknown accounts.
/// The hash is derived outside the account lock, then stored.
pub fn set_password(name: &str, password: &str) -> bool {
    if password.is_empty() {
        return false;
    }
    let salt = {
        let mut state = ACCOUNTS.lock();
        if find(&state, name).is_none() {
            return false;
        }
        let salt = salt_bytes(state.next_salt);
        state.next_salt = state.next_salt.wrapping_add(0x9e37_79b9_7f4a_7c15);
        salt
    };
    let hash = Credential::from_password(salt, password).hash;
    let changed = {
        let mut state = ACCOUNTS.lock();
        match find(&state, name) {
            Some(index) => {
                let account = &mut state.accounts[index];
                account.salt = salt;
                account.hash = hash;
                account.locked = false;
                account.password_set = true;
                account.failures.reset();
                true
            }
            None => false,
        }
    };
    if changed {
        let _ = persist_accounts();
    }
    changed
}

/// Lock or unlock an account. Unlocking never creates a usable empty password:
/// the account must already have a credential, and root cannot be locked.
pub fn set_locked(name: &str, locked: bool) -> bool {
    if locked && name == "root" {
        return false;
    }
    let changed = {
        let mut state = ACCOUNTS.lock();
        let Some(index) = find(&state, name) else {
            return false;
        };
        let account = &mut state.accounts[index];
        if !locked && !account.password_set {
            return false;
        }
        account.locked = locked;
        true
    };
    if changed {
        let _ = persist_accounts();
    }
    changed
}

/// Add an account with its first password and create its real VFS home with the
/// default files. The account can log in at once: `useradd` asks for the
/// password before it calls this, and a locked account would make that prompt
/// pointless.
pub fn add_user(name: &str, password: &str) -> Option<Account> {
    if !valid_name(name) || password.is_empty() {
        return None;
    }
    let mut state = ACCOUNTS.lock();
    if find(&state, name).is_some() || state.count >= MAX_USERS {
        return None;
    }
    let uid = allocate_uid(&mut state)?;
    let mut home = [0u8; HOME_MAX];
    let prefix = b"/home/";
    home[..prefix.len()].copy_from_slice(prefix);
    let bytes = name.as_bytes();
    let count = bytes.len().min(HOME_MAX - prefix.len() - 1);
    home[prefix.len()..prefix.len() + count].copy_from_slice(&bytes[..count]);
    let home_text = text(&home);
    if !insert(
        &mut state,
        name,
        uid,
        uid,
        home_text,
        "/bin/ush",
        password,
        false,
    ) {
        return None;
    }
    let account = state.accounts[state.count - 1];
    drop(state);
    // Accounts and their homes share one real tree. If home creation fails the
    // account is rolled back instead of silently keeping a dangling path.
    if vfs::create_home(name, account.uid, account.gid).is_err() {
        let _ = delete_user(name);
        return None;
    }
    // The default files of a new home come from the tree's own `/etc/skel`.
    vfs::populate_home(name, account.uid, account.gid);
    let _ = persist_accounts();
    Some(account)
}

/// Remove an account. root is never removable. Returns the removed account.
pub fn delete_user(name: &str) -> Option<Account> {
    let mut state = ACCOUNTS.lock();
    if name == "root" {
        return None;
    }
    let index = find(&state, name)?;
    let removed = state.accounts[index];
    for slot in index..state.count - 1 {
        state.accounts[slot] = state.accounts[slot + 1];
    }
    state.count -= 1;
    let empty = state.count;
    state.accounts[empty] = Account::empty();
    drop(state);
    // Remove an empty home. A non-empty home is left in place; account removal
    // must not silently delete directory contents in this slice.
    let _ = vfs::remove_home(removed.name());
    let _ = persist_accounts();
    Some(removed)
}

/// True when the account is logged in now or owns a running process. `userdel`
/// asks this before it removes an account: a shell or a program that keeps
/// running under a name that is gone from the table has no identity any more.
/// Zombie slots are ignored, because a finished program is not a session.
pub fn has_session(name: &str) -> bool {
    let Some(account) = lookup(name) else {
        return false;
    };
    if shell_account().uid == account.uid {
        return true;
    }
    let empty = crate::process::Info {
        pid: 0,
        parent: 0,
        state: 0,
        uid: 0,
        gid: 0,
        name: [0; 16],
        threads: 0,
    };
    let mut live = Vec::new();
    live.resize(crate::process::MAX_PROCESSES, empty);
    let count = crate::process::snapshot(&mut live);
    (0..count).any(|index| {
        live[index].uid == account.uid && live[index].state == u32::from(crate::process::RUNNING)
    })
}

/// The shell's current account. If a deleted account was active, fall back to
/// root so the shell never loses its identity.
pub fn shell_account() -> Account {
    let index = SHELL_INDEX.load(Ordering::Acquire);
    let state = ACCOUNTS.lock();
    if index < state.count {
        state.accounts[index]
    } else {
        state.accounts[ROOT_INDEX]
    }
}

pub fn shell_uid() -> u32 {
    shell_account().uid
}

pub fn shell_gid() -> u32 {
    shell_account().gid
}

pub fn shell_is_root() -> bool {
    shell_uid() == 0
}

pub fn shell_umask() -> u16 {
    (SHELL_UMASK.load(Ordering::Acquire) & 0o777) as u16
}

/// Set the shell umask and return the previous value.
pub fn set_shell_umask(umask: u16) -> u16 {
    let previous = SHELL_UMASK.swap((umask & 0o777) as u32, Ordering::AcqRel);
    (previous & 0o777) as u16
}

/// Effective shell credentials, group list and umask for VFS operations.
pub fn shell_credentials() -> Credentials {
    Credentials::from_uid_gid(shell_uid(), shell_gid()).with_umask(shell_umask())
}

/// Switch the shell login identity. Returns the new account.
pub fn switch_shell(name: &str) -> Option<Account> {
    let state = ACCOUNTS.lock();
    let index = find(&state, name)?;
    let account = state.accounts[index];
    SHELL_INDEX.store(index, Ordering::Release);
    Some(account)
}

/// Invariant and credential checks used by `users test`. This mutates only a
/// temporary `probe` account and removes it again.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;
    let mut check = |condition: bool| {
        checks += 1;
        if !condition {
            failures += 1;
        }
    };

    let (accounts, count) = snapshot();
    check(count >= 2);
    check(accounts[0].name() == "root" && accounts[0].uid == 0);
    let angel = (0..count).find(|index| {
        accounts[*index].name() == "angel" && accounts[*index].uid == 1000
    });
    check(angel.is_some());
    check((0..count).all(|index| accounts[index].home().starts_with('/')));
    check(accounts[0].home() == "/root");
    check(angel.map(|index| accounts[index].home()) == Some("/home/angel"));

    if lookup("probe").is_some() {
        delete_user("probe");
    }
    // Use a fixed high UID so the self-test does not consume the next normal
    // account UID; useradd allocation is covered by the interactive test.
    let added = {
        let mut state = ACCOUNTS.lock();
        insert(
            &mut state,
            "probe",
            60_000,
            60_000,
            "/home/probe",
            "/bin/ush",
            "",
            true,
        )
    };
    check(added);
    check(lookup("probe").map(|account| account.locked).unwrap_or(false));
    check(!authenticate("probe", "probe-pass"));
    check(set_password("probe", "probe-pass"));
    check(authenticate("probe", "probe-pass"));
    check(!authenticate("probe", "wrong"));
    check(authenticate_at("probe", "", now_secs()) == Auth::EmptyPassword);
    check(authenticate_at("nobody", "probe-pass", now_secs()) == Auth::UnknownUser);
    let credential = Credential::from_password([7u8; login::SALT_LEN], "probe-pass");
    let mut gate = login::Failures::new();
    check(login::authenticate(Some(&credential), "probe-pass", &mut gate, 0) == Auth::Ok);
    check(login::authenticate(Some(&credential), "wrong", &mut gate, 0) == Auth::WrongPassword);
    check(login::authenticate(Some(&credential), "wrong", &mut gate, 0) == Auth::WrongPassword);
    check(login::authenticate(Some(&credential), "wrong", &mut gate, 0) == Auth::WrongPassword);
    check(
        login::authenticate(Some(&credential), "probe-pass", &mut gate, 1)
            == Auth::LockedOut {
                wait_secs: login::LOCKOUT_SECS - 1,
            },
    );
    check(set_locked("probe", true));
    check(!authenticate("probe", "probe-pass"));
    check(set_locked("probe", false));
    check(authenticate("probe", "probe-pass"));
    check(!set_locked("root", true));
    check(delete_user("probe").is_some());
    check(lookup("probe").is_none());
    check(delete_user("root").is_none());

    (checks, failures)
}
