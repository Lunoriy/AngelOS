//! Host tests for the settings model in `kernel/src/settings/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the same source into a host binary:
//!
//!   rustc --edition 2021 --test tests/settings.rs -o build/settings_test
//!   ./build/settings_test
//!
//! It needs no crate, no target and no display. `settings/pages.rs` covers the
//! page list, every control and the cursor; `settings/values.rs` covers the
//! clamping, the persistence round trip and what the About, Display and Network
//! pages report for a known state.

#![allow(dead_code)]
#![allow(unused_imports)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

#[path = "../kernel/src/settings/mod.rs"]
mod settings;

#[path = "settings/pages.rs"]
mod pages;

#[path = "settings/values.rs"]
mod values_tests;

use settings::{AboutFacts, Settings, Snapshot, Store};

/// A store in one `Vec`, so the round trip runs without a disk.
struct Memory {
    text: Option<Vec<u8>>,
    writes: usize,
}

impl Memory {
    fn empty() -> Memory {
        Memory { text: None, writes: 0 }
    }
}

impl Store for Memory {
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        assert_eq!(path, settings::PATH, "the settings live in one file");
        self.text.clone()
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> bool {
        assert_eq!(path, settings::PATH, "the settings live in one file");
        self.writes += 1;
        self.text = Some(bytes.to_vec());
        true
    }
}

/// A snapshot of a machine whose every value is known.
fn snapshot(chosen: Settings) -> Snapshot {
    Snapshot {
        settings: chosen,
        screen_width: 1280,
        screen_height: 800,
        format_name: "BGRx 32 bpp",
        display_from_firmware: true,
        link: true,
        ipv4: [10, 0, 2, 15],
        prefix: 24,
        gateway: [10, 0, 2, 2],
        dns: [10, 0, 2, 3],
        lease_age_ms: Some(65_000),
        config_source: "dhcp",
        user: String::from("angel"),
        about: AboutFacts {
            version: "0.1.0",
            build_date: "2026-12-15",
            memory_bytes: 2 * 1024 * 1024 * 1024,
            disk_bytes: 512 * 1024 * 1024,
            boot_ms: 1234,
        },
    }
}
