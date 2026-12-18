//! One-time text setup after an authenticated root login. The login card and
//! text login both reach `after_login`; neither can bypass the pending wizard.

use alloc::string::{String, ToString};

use crate::login::{self, Console};
use crate::{clock, crypto, keymap, net, settings, store, users, vfs};

const DONE: &str = "/etc/first-boot.done";
const HOSTNAME: &str = "/etc/hostname";
const DONE_VALUE: &[u8] = b"v1\n";

enum TimeZone {
    Utc,
    Berlin,
    Offset(i32),
}

struct Secret {
    bytes: [u8; login::PASSWORD_MAX],
    len: usize,
}

impl Secret {
    fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn matches(&self, other: &Secret) -> bool {
        self.len == other.len
            && crypto::equal_constant_time(self.text().as_bytes(), other.text().as_bytes())
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        for byte in &mut self.bytes {
            // Keep the password out of a reusable stack slot.
            unsafe { core::ptr::write_volatile(byte, 0); }
        }
    }
}

fn read<C: Console>(console: &mut C, label: &str) -> Option<String> {
    console.write(label);
    let len = console.read_line(true)?;
    Some(console.line(len).trim().to_string())
}

fn secret<C: Console>(console: &mut C, label: &str) -> Option<Secret> {
    loop {
        console.write(label);
        let len = console.read_line(false)?;
        let value = console.line(len).as_bytes();
        if value.is_empty() || value.len() > login::PASSWORD_MAX {
            console.clear_line();
            console.write("  Use 1 to 64 password bytes.\n");
            continue;
        }
        let mut result = Secret { bytes: [0; login::PASSWORD_MAX], len: value.len() };
        result.bytes[..result.len].copy_from_slice(value);
        console.clear_line();
        return Some(result);
    }
}

fn question<C: Console>(console: &mut C, label: &str, valid: impl Fn(&str) -> bool) -> Option<String> {
    loop {
        let value = read(console, label)?;
        if valid(&value) { return Some(value); }
        console.write("  That value is not valid. Please try again.\n");
    }
}

fn password_pair<C: Console>(console: &mut C) -> Option<Secret> {
    loop {
        let first = secret(console, "  Password: ")?;
        let second = secret(console, "  Repeat password: ")?;
        if first.matches(&second) { return Some(first); }
        console.write("  Passwords differ; please try again.\n");
    }
}

fn valid_host(value: &str) -> bool {
    !value.is_empty() && value.len() <= 63
        && !value.starts_with('-') && !value.ends_with('-')
        && value.bytes().all(|byte| byte.is_ascii_lowercase()
            || byte.is_ascii_digit() || byte == b'-')
}

fn parse_offset(value: &str) -> Option<i32> {
    let (sign, digits) = if let Some(rest) = value.strip_prefix('-') {
        (-1, rest)
    } else {
        (1, value.strip_prefix('+').unwrap_or(value))
    };
    let (hours, minutes) = digits.split_once(':')?;
    if hours.is_empty() || hours.len() > 2 || minutes.len() != 2
        || !hours.bytes().all(|byte| byte.is_ascii_digit())
        || !minutes.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let hours = hours.parse::<i32>().ok()?;
    let minutes = minutes.parse::<i32>().ok()?;
    if hours > 24 || minutes > 59 || (hours == 24 && minutes != 0) {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

fn parse_zone(value: &str) -> Option<TimeZone> {
    match value.to_ascii_lowercase().as_str() {
        "" | "utc" | "1" => Some(TimeZone::Utc),
        "berlin" | "europe/berlin" | "2" => Some(TimeZone::Berlin),
        _ => parse_offset(value).map(TimeZone::Offset),
    }
}

fn put_file(path: &str, content: &[u8], mode: u16) -> bool {
    let result = if vfs::stat(path).is_some() {
        vfs::write_file(path, content, 0, 0)
    } else {
        vfs::create_file_mode(path, content, 0, 0, mode)
    };
    result.is_ok() && vfs::persist_files()
}

fn pending() -> bool {
    !matches!(vfs::read_file(DONE, 0, 0), Ok(bytes) if bytes.as_slice() == DONE_VALUE)
}

/// Called only after the normal password verifier accepted a login. `false`
/// keeps the desktop and shell closed and sends the user back to login.
pub fn after_login(console: &mut login::TerminalConsole) -> bool {
    if !pending() { return true; }
    crate::splash::release_surface();
    if !users::shell_is_root() {
        console.write("\n  Initial setup needs a root login. Please sign in as root.\n");
        return false;
    }
    if !store::available() {
        console.write("\n  AngelData is unavailable. Setup cannot be saved and will be offered next boot.\n");
        return true;
    }
    let previous_layout = keymap::current();
    let complete = run(console);
    if !complete { keymap::set_current(previous_layout); }
    complete
}

fn run<C: Console>(console: &mut C) -> bool {
    console.write("\n\x1b[1;36m  ANGEL OS  /  FIRST START\x1b[0m\n");
    console.write("  ------------------------------------------------------\n");
    console.write("  Your root login is ready. Set up a daily account and\n");
    console.write("  the essentials. Ctrl-C returns to login at any prompt.\n\n");

    console.write("  1 / 5  LANGUAGE AND KEYBOARD\n");
    console.write("  English / US = en; Deutsch / DE = de.\n");
    let default_language = if keymap::current() == keymap::Layout::De { "de" } else { "en" };
    let language_label = alloc::format!("  Choice [{}]: ", default_language);
    let Some(language) = question(console, &language_label, |value| {
        matches!(value, "" | "en" | "de")
    }) else { return false; };
    let language = if language.is_empty() { default_language } else { language.as_str() };
    let layout = if language == "de" { keymap::Layout::De } else { keymap::Layout::Us };
    keymap::set_current(layout);

    console.write("\n  2 / 5  YOUR ACCOUNT\n");
    let Some(name) = question(console, "  Username (a-z, 0-9, _ or -): ", |value| {
        users::useradmin::valid_name(value) && value != "root"
            && users::lookup(value).is_none_or(|account| !account.locked)
    }) else { return false; };
    let existing = users::lookup(&name).is_some();
    let replace_demo = name == "angel" && users::is_default_demo_angel();
    if existing && !replace_demo {
        console.write("  This account exists. Enter its current password to use it.\n");
    } else {
        console.write("  Choose a password for this account. Input is masked.\n");
    }
    let password = if existing && !replace_demo {
        let Some(value) = secret(console, "  Current password: ") else { return false; };
        value
    } else {
        let Some(value) = password_pair(console) else { return false; };
        value
    };

    console.write("\n  3 / 5  LOCAL TIME\n");
    console.write("  RTC is kept in UTC. Choose UTC, Europe/Berlin, or\n");
    console.write("  a fixed offset such as +05:30 or -04:00.\n");
    let _ = clock::settings::load();
    let default_zone = match clock::zone() {
        clock::Zone::Utc => String::from("UTC"),
        clock::Zone::EuropeBerlin => String::from("Europe/Berlin"),
        clock::Zone::Fixed => {
            let minutes = clock::offset_minutes();
            let sign = if minutes < 0 { '-' } else { '+' };
            let absolute = minutes.abs();
            alloc::format!("{}{:02}:{:02}", sign, absolute / 60, absolute % 60)
        }
    };
    let zone_label = alloc::format!("  Time zone [{}]: ", default_zone);
    let Some(zone_text) = question(console, &zone_label, |value| {
        parse_zone(value).is_some()
    }) else { return false; };
    let zone = parse_zone(if zone_text.is_empty() { &default_zone } else { &zone_text })
        .unwrap_or(TimeZone::Utc);

    console.write("\n  4 / 5  NETWORK\n");
    let has_static = vfs::stat(net::config::PATH).is_some();
    let use_dhcp = if has_static {
        console.write("  A static network configuration exists.\n");
        let Some(choice) = question(console, "  Replace it with automatic DHCP? [y/N]: ", |value| {
            matches!(value, "" | "y" | "Y" | "n" | "N")
        }) else { return false; };
        matches!(choice.as_str(), "y" | "Y")
    } else {
        console.write("  DHCP is automatic when a network adapter is available.\n");
        true
    };

    console.write("\n  5 / 5  DEVICE NAME\n");
    let default_host = vfs::read_file(HOSTNAME, 0, 0).ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| valid_host(value))
        .unwrap_or_else(|| String::from("angelos"));
    let host_label = alloc::format!("  Hostname [{}]: ", default_host);
    let Some(host_input) = question(console, &host_label, |value| {
        value.is_empty() || valid_host(value)
    }) else { return false; };
    let hostname = if host_input.is_empty() { default_host } else { host_input };

    console.write("\n  Saving your choices...\n");
    let account_ok = if existing && !replace_demo {
        users::authenticate(&name, password.text())
    } else if replace_demo {
        users::set_password(&name, password.text())
    } else {
        users::add_user(&name, password.text()).is_some()
    };
    drop(password);
    if !account_ok || !users::persist_setup_accounts() || !vfs::persist() {
        console.write("  Account could not be verified or saved. Setup is still open.\n");
        return false;
    }

    // Retire only the unchanged factory credential. Existing owners who have
    // changed angel's password keep their account untouched.
    if name != "angel" && users::is_default_demo_angel() {
        if !users::set_locked("angel", true) || !users::persist_setup_accounts() {
            console.write("  Factory account could not be disabled. Setup is still open.\n");
            return false;
        }
    }

    let time_ok = match zone {
        TimeZone::Utc => clock::settings::set_named_zone("UTC").is_ok(),
        TimeZone::Berlin => clock::settings::set_named_zone("Europe/Berlin").is_ok(),
        TimeZone::Offset(minutes) => clock::settings::set_offset_minutes(minutes).is_ok(),
    };
    if !time_ok {
        console.write("  Time zone could not be saved. Setup is still open.\n");
        return false;
    }
    let existing_settings = vfs::read_file(settings::PATH, 0, 0).ok()
        .and_then(|bytes| String::from_utf8(bytes).ok()).unwrap_or_default();
    let with_layout = keymap::with_layout(&existing_settings, layout);
    let replacement = alloc::format!("language={}\n", language);
    let merged = settings::merge_preserving(&with_layout, &["language"], &replacement);
    if !put_file(settings::PATH, merged.as_bytes(), 0o644) {
        console.write("  Language and keyboard could not be saved. Setup is still open.\n");
        return false;
    }
    if has_static && use_dhcp {
        if vfs::unlink(net::config::PATH, 0, 0).is_err() || !vfs::persist_files() {
            console.write("  DHCP choice could not be saved. Setup is still open.\n");
            return false;
        }
        net::reload();
        let _ = net::dhcp::start();
    }
    if !put_file(HOSTNAME, hostname.as_bytes(), 0o644) {
        console.write("  Hostname could not be saved. Setup is still open.\n");
        return false;
    }
    if !put_file(DONE, DONE_VALUE, 0o600) {
        let _ = vfs::unlink(DONE, 0, 0);
        console.write("  Completion could not be saved. Setup will return.\n");
        return false;
    }
    if users::switch_shell(&name).is_some() {
        let _ = vfs::chdir_as(users::shell_account().home(), users::shell_credentials());
    }
    console.write("\n  Setup complete. Welcome to AngelOS!\n\n");
    true
}
