//! Host tests for the pre-auth gate in `kernel/src/auth_gate.rs` and for the
//! serial path beside it.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the gate and the real `kernel/src/serial.rs`
//! into a host binary:
//!
//!   rustc --edition 2021 --test tests/auth_gate.rs -o build/auth_gate_test
//!   ./build/auth_gate_test
//!
//! Covered here:
//!
//! - before login a user file listing is refused and its closure never runs;
//! - before login a user file read is refused and the content is unreachable;
//! - before login creating a desktop surface is refused;
//! - installer and recovery operations still run before login;
//! - after login the same listing, read and surface calls work;
//! - serial and panic output still writes while the gate is locked.

#![allow(dead_code)]

use std::sync::Mutex;

#[path = "../kernel/src/auth_gate.rs"]
mod auth_gate;

#[path = "../kernel/src/serial.rs"]
mod serial;

use auth_gate::{Denied, Gate, Scope};

// The serial module mirrors every byte to the framebuffer console and captures
// every text into the boot log. These stubs replace those kernel sinks and keep
// the bytes in memory, so the real formatting path runs on the host.
static SERIAL_OUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn capture_byte(byte: u8) {
    if let Ok(mut out) = SERIAL_OUT.lock() {
        out.push(byte);
    }
}

fn serial_text() -> String {
    match SERIAL_OUT.lock() {
        Ok(out) => String::from_utf8_lossy(&out).into_owned(),
        Err(_) => String::new(),
    }
}

mod terminal {
    pub mod platform {
        pub fn console_byte(byte: u8) -> bool {
            crate::capture_byte(byte);
            true
        }

        pub fn flush() -> bool {
            true
        }
    }
}

mod splash {
    pub fn console_byte(byte: u8) {
        crate::capture_byte(byte);
    }

    pub fn panic_takeover() {}

    pub fn orbital_tick() {}
}

mod log {
    pub fn capture(_text: &str) {}
}

mod interrupts {
    pub fn idle() {}
}

#[test]
fn locked_gate_refuses_user_file_listing() {
    let gate = Gate::new();
    assert!(!gate.is_unlocked());
    let mut listed = 0usize;
    let result = gate.run(Scope::UserFiles, || {
        listed += 1;
        vec!["notes.txt", "secret.key"]
    });
    assert_eq!(result, Err(Denied::LoginRequired));
    assert_eq!(listed, 0, "no directory listing happened before login");
}

#[test]
fn locked_gate_refuses_user_file_content() {
    let gate = Gate::new();
    let secret = String::from("private user data");
    let mut opened = 0usize;
    let result = gate.run(Scope::UserFiles, || {
        opened += 1;
        secret.clone()
    });
    assert_eq!(result, Err(Denied::LoginRequired));
    assert_eq!(opened, 0, "no user file content was opened before login");
}

#[test]
fn locked_gate_refuses_desktop_surface_creation() {
    let gate = Gate::new();
    let mut surfaces = 0usize;
    let result = gate.run(Scope::DesktopSurface, || {
        surfaces += 1;
        1u32
    });
    assert_eq!(result, Err(Denied::LoginRequired));
    assert_eq!(surfaces, 0, "no desktop surface was created before login");
}

#[test]
fn recovery_stays_allowed_before_login() {
    let gate = Gate::new();
    let result = gate.run(Scope::Recovery, || "installer ready");
    assert_eq!(result, Ok("installer ready"));
    assert!(!gate.is_unlocked(), "recovery does not unlock the gate");
    assert_eq!(gate.authorize(Scope::UserFiles), Err(Denied::LoginRequired));
}

#[test]
fn after_login_listing_reading_and_surfaces_work() {
    let gate = Gate::new();
    gate.unlock();
    assert!(gate.is_unlocked());
    let listing = gate.run(Scope::UserFiles, || vec!["notes.txt"]);
    assert_eq!(listing, Ok(vec!["notes.txt"]));
    let content = gate.run(Scope::UserFiles, || String::from("hello from the user file"));
    assert_eq!(content, Ok(String::from("hello from the user file")));
    let surface = gate.run(Scope::DesktopSurface, || 7u32);
    assert_eq!(surface, Ok(7));
}

#[test]
fn serial_and_panic_output_work_with_the_gate_locked() {
    let gate = Gate::new();
    assert_eq!(gate.authorize(Scope::UserFiles), Err(Denied::LoginRequired));
    if let Ok(mut out) = SERIAL_OUT.lock() {
        out.clear();
    }

    // The exact line shape the kernel panic handler writes through serial.
    serial::print_fmt(format_args!(
        "\n\x1b[38;5;203m[kernel] panic\x1b[0m {}\n",
        "host test panic"
    ));
    // A refused user operation must not stop later serial output either.
    let refused = gate.run(Scope::UserFiles, || "must not run");
    assert_eq!(refused, Err(Denied::LoginRequired));
    serial::write_str("[login] gate still closed\n");

    let output = serial_text();
    assert!(output.contains("[kernel] panic"), "panic line missing: {:?}", output);
    assert!(output.contains("host test panic"), "panic text missing: {:?}", output);
    assert!(output.contains("gate still closed"), "serial text missing: {:?}", output);
    assert!(!output.contains("must not run"), "refused closure ran");
}
