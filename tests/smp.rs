//! Host-side tests for the SMP building blocks.
//!
//! These compile the same `no_std` modules the kernel uses:
//!
//!   rustc --edition 2021 --test tests/smp.rs -o build/smp_test
//!   ./build/smp_test
//!
//! Covered: MADT enabled-CPU list parsing, the AP trampoline byte layout
//! (`kernel/src/ap_tramp.bin`), the per-CPU run queue selection policy and the
//! test-and-test-and-set spinlock under real host threads.

#![allow(dead_code)]

#[path = "../kernel/src/sync.rs"]
mod sync;
#[path = "../kernel/src/madt.rs"]
mod madt;
#[path = "../kernel/src/smp_abi.rs"]
mod smp_abi;
#[path = "../kernel/src/runqueue.rs"]
mod runqueue;

use std::sync::atomic::{AtomicUsize, Ordering as HostOrdering};
use std::sync::Arc;
use std::thread;

const BLOB: &[u8] = include_bytes!("../kernel/src/ap_tramp.bin");

/// Build one MADT entry: kind, length, then the payload bytes after the 2-byte
/// header. The owned vector starts at the entry's first byte.
fn entry(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![kind, (payload.len() + 2) as u8];
    bytes.extend_from_slice(payload);
    bytes
}

/// Type 0 LAPIC entry: ACPI uid at +2, 8-bit APIC ID at +3, flags at +4.
fn lapic(id: u8, enabled: bool) -> Vec<u8> {
    let mut payload = vec![0u8, id];
    let flags: u32 = if enabled { 1 } else { 0 };
    payload.extend_from_slice(&flags.to_le_bytes());
    entry(0, &payload)
}

/// Type 9 x2APIC entry: reserved at +2, 32-bit APIC ID at +4, flags at +8,
/// ACPI uid at +12.
fn x2apic(id: u32, enabled: bool) -> Vec<u8> {
    let mut payload = vec![0u8, 0u8];
    payload.extend_from_slice(&id.to_le_bytes());
    let flags: u32 = if enabled { 1 } else { 0 };
    payload.extend_from_slice(&flags.to_le_bytes());
    payload.extend_from_slice(&0u32.to_le_bytes());
    entry(9, &payload)
}

/// Parse an entry stream as if it were placed at byte 44 of a MADT of the
/// given total length. Bytes before the entry area are zero.
fn parse(entries: &[u8]) -> madt::CpuList {
    let length = madt::ENTRY_OFFSET + entries.len();
    madt::parse_cpu_list(length, |offset| {
        if offset < madt::ENTRY_OFFSET {
            0
        } else {
            entries.get(offset - madt::ENTRY_OFFSET).copied().unwrap_or(0)
        }
    })
}

#[test]
fn madt_parses_enabled_lapic_and_x2apic_entries_in_order() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&lapic(0, true)); // BSP
    stream.extend_from_slice(&lapic(1, true)); // AP
    stream.extend_from_slice(&lapic(2, false)); // disabled, skipped
    stream.extend_from_slice(&x2apic(0x100, true)); // high x2APIC ID
    stream.extend_from_slice(&x2apic(0x101, false)); // disabled, skipped
    // Type 2 ISA override and type 1 IOAPIC are not CPUs.
    stream.extend_from_slice(&entry(2, &[0, 0, 4, 0x09, 0, 0, 0, 0]));
    stream.extend_from_slice(&entry(1, &[0, 0, 0x20, 0x00, 0x00, 0xF0, 0xFE, 0, 0, 0]));

    let list = parse(&stream);
    assert_eq!(list.len, 3);
    assert_eq!(list.enabled_total, 3);
    assert!(!list.overflow);
    assert_eq!(&list.ids[..3], &[0, 1, 0x100]);
    assert_eq!(list.end_offset, madt::ENTRY_OFFSET + stream.len());
    assert_eq!(list.first.0, 0);
    assert_eq!(list.first.1, 8);
    assert_eq!(list.first.2, 1);
}

#[test]
fn madt_overflow_sets_flag_and_keeps_the_first_max_cpus() {
    let mut stream = Vec::new();
    for id in 0..(madt::MAX_CPUS as u32 + 2) {
        stream.extend_from_slice(&x2apic(id, true));
    }
    let list = parse(&stream);
    assert_eq!(list.len, madt::MAX_CPUS);
    assert_eq!(list.enabled_total, madt::MAX_CPUS + 2);
    assert!(list.overflow);
    assert_eq!(list.ids[madt::MAX_CPUS - 1], (madt::MAX_CPUS - 1) as u32);
}

#[test]
fn madt_stops_at_truncated_or_malformed_entry() {
    let mut stream = Vec::new();
    stream.extend_from_slice(&lapic(0, true));
    stream.extend_from_slice(&lapic(3, true));
    // Declared length runs past the table end: the walk stops before it.
    stream.extend_from_slice(&[0, 8, 0, 7, 1, 0, 0, 0, 0]);
    let list = parse(&stream[..stream.len() - 3]);
    assert_eq!(list.len, 2);
    assert_eq!(list.ids[0], 0);
    assert_eq!(list.ids[1], 3);

    // Entry length below 2 must not loop forever.
    let zero = [0u8, 0, 0, 0];
    let list = parse(&zero);
    assert_eq!(list.len, 0);
    assert_eq!(list.end_offset, madt::ENTRY_OFFSET);

    // Wrong-sized LAPIC entry is skipped, not read past its fields.
    let short = entry(0, &[0, 5]);
    let list = parse(&short);
    assert_eq!(list.len, 0);
}

#[test]
fn trampoline_constants_match_sipi_page() {
    assert_eq!(smp_abi::SIPI_VECTOR, 0x08);
    assert_eq!(smp_abi::TRAMPOLINE_PAGE, (smp_abi::SIPI_VECTOR as u64) << 12);
    assert_eq!(smp_abi::TRAMPOLINE_PAGE, 0x8000);
    assert!(smp_abi::PML4_OFFSET + 4 <= smp_abi::ENTRY_OFFSET);
    assert!(smp_abi::STACK_OFFSET + 8 <= smp_abi::GDT_OFFSET);
    assert!(smp_abi::BSP_GDT_OFFSET + 6 <= smp_abi::REAL_MODE_OFFSET);
}

#[test]
fn trampoline_binary_matches_patch_abi() {
    smp_abi::validate(BLOB).expect("committed ap_tramp.bin must validate");
    assert!(BLOB.len() <= smp_abi::PAGE_BYTES);
    assert_eq!(&BLOB[..5], &[0xEA, 0x80, 0x80, 0x00, 0x00]);
    assert_eq!(BLOB[0x80], 0xFA); // cli
    assert_eq!(&BLOB[BLOB.len() - 3..], &[0xF4, 0xEB, 0xFD]); // hlt; jmp -3
    // The BSP patches these slots before SIPI; the template stays zero.
    assert!(BLOB[0x10..0x30].iter().all(|&byte| byte == 0));
    assert!(BLOB[0x60..0x66].iter().all(|&byte| byte == 0));
    // Local GDT descriptor and pointer bytes as assembled from ap_tramp.S.
    assert_eq!(BLOB[0x38..0x40], 0x00CF_9A00_0000_FFFFu64.to_le_bytes());
    assert_eq!(BLOB[0x40..0x48], 0x00CF_9200_0000_FFFFu64.to_le_bytes());
    assert_eq!(&BLOB[0x58..0x5E], &[0x27, 0x00, 0x30, 0x80, 0x00, 0x00]);
}

#[test]
fn trampoline_validation_rejects_broken_layouts() {
    let mut bad_header = BLOB.to_vec();
    bad_header[0] = 0x90;
    assert!(smp_abi::validate(&bad_header).is_err());

    let mut dirty_patch = BLOB.to_vec();
    dirty_patch[0x18] = 1;
    assert!(smp_abi::validate(&dirty_patch).is_err());

    let mut bad_gdt = BLOB.to_vec();
    bad_gdt[0x38] ^= 0x01;
    assert!(smp_abi::validate(&bad_gdt).is_err());

    let truncated = &BLOB[..0x90];
    assert!(smp_abi::validate(truncated).is_err());

    let oversized = vec![0u8; smp_abi::PAGE_BYTES + 1];
    assert!(smp_abi::validate(&oversized).is_err());
}

#[test]
fn runqueue_caps_at_fixed_capacity() {
    let mut queue: runqueue::Queue<u64> = runqueue::Queue::new();
    assert_eq!(queue.len(), 0);
    for value in 0..runqueue::MAX_QUEUE as u64 {
        assert!(queue.push(value));
    }
    assert_eq!(queue.len(), runqueue::MAX_QUEUE);
    assert!(!queue.push(999));
    assert_eq!(queue.len(), runqueue::MAX_QUEUE);
    assert_eq!(queue.get(0), Some(&0));
    assert_eq!(queue.get(runqueue::MAX_QUEUE), None);
}

#[test]
fn runqueue_selects_highest_priority_and_skips_ineligible() {
    let mut queue: runqueue::Queue<(u64, u8, bool)> = runqueue::Queue::new();
    queue.push((10, 2, true));
    queue.push((11, 0, false)); // ineligible
    queue.push((12, 1, true));
    queue.push((13, 1, true)); // tie: first wins
    queue.push((14, 3, true));

    let score = |entry: &(u64, u8, bool)| if entry.2 { Some(entry.1) } else { None };
    assert_eq!(runqueue::best_score(&queue, score), Some(1));
    assert_eq!(runqueue::select_best(&queue, score), Some(2));
    let picked = queue.remove(2).expect("index 2 exists");
    assert_eq!(picked.0, 12);
    assert_eq!(queue.len(), 4);
    // Order stays stable after remove: 10, 11, 13, 14.
    assert_eq!(queue.get(0).map(|e| e.0), Some(10));
    assert_eq!(queue.get(1).map(|e| e.0), Some(11));
    assert_eq!(queue.get(2).map(|e| e.0), Some(13));
    assert_eq!(queue.get(3).map(|e| e.0), Some(14));
    assert_eq!(runqueue::select_best(&queue, score), Some(2));

    // Pinned-only selection sees every entry when the filter allows it.
    let all = |entry: &(u64, u8, bool)| Some(entry.1);
    assert_eq!(runqueue::select_best(&queue, all), Some(1));
    assert_eq!(runqueue::best_score(&queue, all), Some(0));
    // Removing the last entry and draining the queue returns None.
    assert_eq!(queue.remove(2).map(|e| e.0), Some(13));
    assert_eq!(queue.remove(3), None);
    while queue.len() != 0 {
        assert!(queue.remove(0).is_some());
    }
    assert_eq!(runqueue::select_best(&queue, all), None);
    assert_eq!(runqueue::best_score(&queue, all), None);
}

#[test]
fn spinlock_is_exclusive_across_host_threads() {
    let lock = Arc::new(sync::SpinLock::new(0u64));
    let inside = Arc::new(AtomicUsize::new(0));
    let max_inside = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let lock = Arc::clone(&lock);
        let inside = Arc::clone(&inside);
        let max_inside = Arc::clone(&max_inside);
        handles.push(thread::spawn(move || {
            for _ in 0..10_000 {
                let mut counter = lock.lock();
                let now = inside.fetch_add(1, HostOrdering::SeqCst) + 1;
                max_inside.fetch_max(now, HostOrdering::SeqCst);
                *counter += 1;
                inside.fetch_sub(1, HostOrdering::SeqCst);
                drop(counter);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("worker thread must not panic");
    }
    assert_eq!(*lock.lock(), 40_000);
    assert_eq!(max_inside.load(HostOrdering::SeqCst), 1);
}
