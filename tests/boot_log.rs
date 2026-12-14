//! Host tests for the boot log in `kernel/src/log.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same source into a host binary and plugs an
//! in-memory volume into the `Store` trait the sink writes through:
//!
//!   rustc --edition 2021 --test tests/boot_log.rs -o build/boot_log_test
//!   ./build/boot_log_test
//!
//! It needs no crate, no target and no device. `scripts/test-bootlog.sh` runs
//! it.

extern crate alloc;

#[path = "../kernel/src/log.rs"]
mod log;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use log::{compose, count_boots, Sink, Store, CAP_BYTES, FLUSH_AT, PATH, RING_BYTES};

/// The volume the tests hold on to after the sink took its own handle.
#[derive(Default)]
struct Disk {
    file: Vec<u8>,
    writes: usize,
    loads: usize,
}

/// In-memory AngelFS volume: one file, optional write fault.
#[derive(Clone)]
struct Mem {
    disk: Rc<RefCell<Disk>>,
    mounted: bool,
    fault: Option<&'static str>,
}

fn volume() -> (Mem, Rc<RefCell<Disk>>) {
    let disk = Rc::new(RefCell::new(Disk::default()));
    (
        Mem { disk: Rc::clone(&disk), mounted: true, fault: None },
        disk,
    )
}

fn without_volume() -> (Mem, Rc<RefCell<Disk>>) {
    let disk = Rc::new(RefCell::new(Disk::default()));
    (
        Mem { disk: Rc::clone(&disk), mounted: false, fault: None },
        disk,
    )
}

impl Store for Mem {
    fn mounted(&mut self) -> bool {
        self.mounted
    }

    fn load(&mut self) -> Result<Vec<u8>, &'static str> {
        self.disk.borrow_mut().loads += 1;
        Ok(self.disk.borrow().file.clone())
    }

    fn save(&mut self, data: &[u8]) -> Result<(), &'static str> {
        if let Some(reason) = self.fault {
            return Err(reason);
        }
        let mut disk = self.disk.borrow_mut();
        disk.file = data.to_vec();
        disk.writes += 1;
        Ok(())
    }
}

fn text(disk: &Rc<RefCell<Disk>>) -> String {
    String::from_utf8(disk.borrow().file.clone()).expect("the log file stays valid UTF-8")
}

#[test]
fn marker_starts_each_boot_and_the_lines_follow() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 4096);
    sink.capture("[ core ] loader       kernel entry reached\n");
    sink.capture("[ mem  ] allocator    2048 frames free\n");
    sink.flush(120).expect("a mounted volume takes the flush");

    let file = text(&disk);
    assert_eq!(sink.writes(), 1);
    assert_eq!(sink.pending(), 0, "written lines leave the ring");
    assert!(
        file.starts_with("=== boot 1, 120 ticks ===\n"),
        "the first boot marker starts the file: {:?}",
        file
    );
    assert!(file.contains("[ core ] loader"));
    assert!(file.contains("[ mem  ] allocator"));
    assert!(file.ends_with('\n'));
    assert_eq!(count_boots(&disk.borrow().file), 1);
}

#[test]
fn append_keeps_previous_content_below_the_cap() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 4096);
    sink.capture("[ core ] first boot line\n");
    sink.flush(10).expect("first flush");

    sink.capture("[ core ] second boot line\n");
    sink.flush(20).expect("second flush");

    let file = text(&disk);
    assert_eq!(sink.writes(), 2);
    assert!(file.contains("first boot line"));
    assert!(file.contains("second boot line"));
    let first = file.find("first boot line").unwrap();
    let second = file.find("second boot line").unwrap();
    assert!(first < second, "the file grows at the end");
    assert_eq!(
        count_boots(&disk.borrow().file),
        1,
        "one marker per boot, not one per flush"
    );
}

#[test]
fn ring_reports_half_full_at_the_mark() {
    let (store, _) = volume();
    let mut sink = Sink::new(store, 4096);
    let line = "[ ahci ] one sector read back from the disk\n";
    let mut asked = 0;
    let mut index = 0;
    while index < 200 {
        if sink.capture(line) {
            asked += 1;
            assert!(
                sink.pending() >= FLUSH_AT,
                "capture asks for a flush only at half full"
            );
        }
        index += 1;
    }
    assert!(asked > 0, "the ring asked for a flush");
    assert_eq!(FLUSH_AT, RING_BYTES / 2);
    assert_eq!(FLUSH_AT, 2048);
    assert!(sink.pending() >= FLUSH_AT);
}

#[test]
fn cap_drops_the_oldest_half_of_a_full_file() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 96);
    assert_eq!(sink.cap(), 96);
    let mut index = 0;
    while index < 12 {
        sink.capture(&alloc::format!("[ boot ] line {} of the boot log\n", index));
        index += 1;
    }
    sink.flush(1).expect("first flush");
    sink.capture("[ boot ] the newest line of this boot\n");
    sink.flush(2).expect("second flush");

    let file = text(&disk);
    assert!(file.len() <= 96, "the cap holds: {} bytes", file.len());
    assert!(file.contains("the newest line of this boot"));
    assert!(!file.contains("line 0 of the boot log"), "the oldest half is gone");
    assert!(file.starts_with("=== boot") || file.starts_with('['), "a line boundary starts the file");
    assert!(file.ends_with('\n'), "no half-written line at the end");
}

#[test]
fn cap_holds_at_the_requested_256_kib() {
    assert_eq!(CAP_BYTES, 256 * 1024);
    let mut old = Vec::new();
    let mut new = Vec::new();
    let mut index = 0;
    while old.len() < 200 * 1024 {
        old.extend_from_slice(
            alloc::format!("[ boot ] line {:05} of the previous boot\n", index).as_bytes(),
        );
        index += 1;
    }
    index = 0;
    while new.len() < 100 * 1024 {
        new.extend_from_slice(
            alloc::format!("[ boot ] line {:05} of this boot\n", index).as_bytes(),
        );
        index += 1;
    }
    let out = compose(&old, b"=== boot 7, 900 ticks ===\n", &new, CAP_BYTES);
    assert!(out.len() <= CAP_BYTES, "the file never grows past the cap");
    assert!(out.len() > CAP_BYTES / 2, "the newest content is still there");
    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("of this boot"), "new content survives");
    assert!(
        !text.contains("line 00000 of the previous boot"),
        "the oldest half of the previous content is dropped"
    );
    assert!(text.ends_with("of this boot\n"), "the newest line comes last");
    assert_eq!(out[0], b'[' as u8, "the cut lands on a line boundary");
}

#[test]
fn write_error_switches_the_sink_off_after_one_message() {
    let (mut store, disk) = volume();
    store.fault = Some("device I/O failed");
    let mut sink = Sink::new(store, 4096);
    sink.capture("[ net ] link up\n");

    let error = sink.flush(3).expect_err("a failed write is reported");
    assert_eq!(error, "device I/O failed");
    assert!(sink.off(), "the sink switches itself off");
    assert_eq!(sink.take_error(), Some("device I/O failed"), "one report");
    assert_eq!(sink.take_error(), None, "and only one");

    // No retry loop: every later flush returns the stored reason, writes nothing
    // and prints nothing.
    assert_eq!(sink.flush(4), Err("device I/O failed"));
    assert_eq!(sink.take_error(), None);
    assert_eq!(sink.writes(), 0);
    assert_eq!(disk.borrow().writes, 0);
    assert_eq!(sink.pending(), 0);
    assert!(!sink.capture("text after the fault\n"), "no buffering after the fault");
    assert_eq!(sink.pending(), 0);
}

#[test]
fn unmounted_volume_writes_nothing() {
    let (store, disk) = without_volume();
    let mut sink = Sink::new(store, 4096);
    sink.capture("[ core ] loader       kernel entry reached\n");
    assert!(sink.pending() > 0);

    assert_eq!(sink.flush(1), Err(log::NOT_MOUNTED));
    assert_eq!(sink.writes(), 0, "no write without a mounted volume");
    assert_eq!(disk.borrow().writes, 0);
    assert_eq!(disk.borrow().loads, 0);
    assert!(disk.borrow().file.is_empty());
    assert!(!sink.off(), "an unmounted volume is not a fault");
    assert_eq!(sink.take_error(), None, "and it stays silent");
    assert!(sink.pending() > 0, "the lines stay buffered for a later mount");
}

#[test]
fn ring_keeps_the_newest_lines_when_it_overflows() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 8192);
    let mut index = 0;
    while index < 400 {
        sink.capture(&alloc::format!("[ smp ] line {:04}: the ring wraps here\n", index));
        index += 1;
    }
    assert!(sink.dropped() > 0, "the ring dropped its oldest half");
    sink.flush(9).expect("flush");

    let file = text(&disk);
    assert!(file.contains("line 0399"), "the newest line is in the file");
    assert!(!file.contains("line 0000"), "the oldest line is gone");
    assert!(file.len() <= 8192);
}

#[test]
fn partial_line_waits_for_its_newline() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 4096);
    sink.capture("[ user ] half a line");
    sink.flush(1).expect("flush");
    assert_eq!(
        text(&disk),
        "=== boot 1, 1 ticks ===\n",
        "a partial line is not written"
    );

    sink.capture(" and the rest\n");
    sink.flush(2).expect("flush");
    let file = text(&disk);
    assert!(file.contains("[ user ] half a line and the rest\n"), "whole line: {:?}", file);
    assert_eq!(sink.pending(), 0);
}

#[test]
fn ansi_escapes_do_not_reach_the_file() {
    let (store, disk) = volume();
    let mut sink = Sink::new(store, 4096);
    sink.capture("\x1b[38;5;51m\x1b[1mAngelOS!\x1b[0m\n");
    sink.flush(1).expect("flush");
    let file = text(&disk);
    assert!(file.contains("AngelOS!"), "{:?}", file);
    assert!(!file.contains('\u{1b}'), "no escape bytes in the log file");
}

#[test]
fn boot_numbers_count_previous_markers() {
    assert_eq!(PATH, "/var/log/boot.log");
    let file = b"=== boot 1, 10 ticks ===\nline\n=== boot 2, 20 ticks ===\nline\n";
    assert_eq!(count_boots(file), 2);
    assert_eq!(count_boots(b""), 0);
    assert_eq!(count_boots(b"no marker here\n"), 0);

    // Two boots over one volume: the second marker carries number two and the
    // previous boot stays above it.
    let (store, disk) = volume();
    let mut first = Sink::new(store, 4096);
    first.capture("[ core ] boot one\n");
    first.flush(1).expect("first boot");

    let store = Mem { disk: Rc::clone(&disk), mounted: true, fault: None };
    let mut second = Sink::new(store, 4096);
    second.capture("[ core ] boot two\n");
    second.flush(2).expect("second boot");

    let file = text(&disk);
    assert_eq!(second.boots(), 2, "the marker counts the previous boot");
    assert!(file.contains("=== boot 2, 2 ticks ===\n[ core ] boot two\n"), "{:?}", file);
    assert!(file.find("boot one").unwrap() < file.find("boot two").unwrap());
    assert_eq!(count_boots(&disk.borrow().file), 2);
}
