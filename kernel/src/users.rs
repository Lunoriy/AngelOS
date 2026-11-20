//! ANGEL USERS — Linux-like account and identity manager.
//!
//! This is deliberately a small foundation, not a hardened Linux account
//! database. Accounts are committed to the `AngelUSR` area on `AngelData` and
//! restored at boot; their homes are real VFS directories backed by the
//! persistent directory store. Passwords are kept as a salted tag and are a
//! prototype credential check, not a hardened password hash.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::store::{self, AccountRecord};
use crate::sync::SpinLock;
use crate::vfs;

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
    salt: u64,
    tag: u64,
    pub locked: bool,
    pub password_set: bool,
}

impl Account {
    const fn empty() -> Self {
        Self {
            name: [0; NAME_MAX],
            uid: 0,
            gid: 0,
            home: [0; HOME_MAX],
            shell: [0; SHELL_MAX],
            salt: 0,
            tag: 0,
            locked: true,
            password_set: false,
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
/// Account index of the current kernel-shell login. Processes get their own
/// credentials; this is only the shell's identity across commands.
static SHELL_INDEX: AtomicUsize = AtomicUsize::new(ROOT_INDEX);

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

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < NAME_MAX
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

/// Prototype credential tag: salted FNV-1a. It avoids storing plaintext but is
/// not a memory-hard password hash and must not be presented as production
/// authentication.
fn credential_tag(salt: u64, password: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in salt.to_le_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    for byte in password.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn tag_equal(left: u64, right: u64) -> bool {
    let mut difference = left ^ right;
    difference |= difference >> 32;
    difference |= difference >> 16;
    difference |= difference >> 8;
    difference |= difference >> 4;
    difference |= difference >> 2;
    difference |= difference >> 1;
    difference & 1 == 0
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
    account.salt = state.next_salt;
    state.next_salt = state.next_salt.wrapping_add(0x9e37_79b9_7f4a_7c15);
    account.tag = credential_tag(account.salt, password);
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
        tag: account.tag,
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
    account.tag = record.tag;
    account.locked = record.locked;
    account.password_set = record.password_set;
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
pub fn init() {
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
        insert(&mut state, "root", 0, 0, "/root", "/bin/angel", "angelos", false);
        insert(&mut state, "angel", 1000, 1000, "/home/angel", "/bin/ush", "angel", false);
        fallback = true;
    }
    let mut next_uid = FIRST_UID;
    let mut next_salt = 0x414e_4745_4c55_5345u64;
    for index in 0..state.count {
        next_uid = next_uid.max(state.accounts[index].uid.wrapping_add(1));
        next_salt = next_salt.wrapping_add(
            state.accounts[index]
                .salt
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

pub fn root() -> Option<Account> {
    let state = ACCOUNTS.lock();
    (0..state.count)
        .find(|index| state.accounts[*index].uid == 0)
        .map(|index| state.accounts[index])
}

/// Verify a password. Locked accounts never authenticate, including root if a
/// future account policy locks it.
pub fn authenticate(name: &str, password: &str) -> bool {
    let state = ACCOUNTS.lock();
    let Some(index) = find(&state, name) else {
        return false;
    };
    let account = &state.accounts[index];
    !account.locked
        && account.password_set
        && tag_equal(account.tag, credential_tag(account.salt, password))
}

/// Set a password and unlock the account. Returns false for unknown accounts.
pub fn set_password(name: &str, password: &str) -> bool {
    if password.is_empty() {
        return false;
    }
    let changed = {
        let mut state = ACCOUNTS.lock();
        let Some(index) = find(&state, name) else {
            return false;
        };
        let salt = state.next_salt;
        state.next_salt = salt.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let account = &mut state.accounts[index];
        account.salt = salt;
        account.tag = credential_tag(salt, password);
        account.locked = false;
        account.password_set = true;
        true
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

/// Add a locked account and create its real VFS home. The caller must set a
/// password before the account can log in.
pub fn add_user(name: &str) -> Option<Account> {
    if !valid_name(name) {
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
        "",
        true,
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
