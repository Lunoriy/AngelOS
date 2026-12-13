//! Host-side unit test for the AHCI PRDT plan in `kernel/src/ahci_prdt.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same planner source into a host binary:
//!
//!   rustc --edition 2021 --test tests/ahci_prdt.rs -o build/ahci_prdt_test
//!   ./build/ahci_prdt_test
//!
//! It needs no crate, no target and no device. `scripts/test-storage.sh` runs
//! it, then runs the QEMU sector test.

#![allow(dead_code)]

#[path = "../kernel/src/ahci_prdt.rs"]
mod prdt;

use prdt::{
    build, check_prdtl, fis_sector_count, rejects, Entry, PlanError, DMA_PAGE_BYTES,
    MAX_ENTRIES, MAX_PLAN_BYTES, MAX_SECTORS, PRD_BOUNDARY, PRDT_OFFSET, SECTOR_BYTES,
};

fn entries() -> [Entry; MAX_ENTRIES] {
    [Entry::ZERO; MAX_ENTRIES]
}

/// Smallest legal transfer: one 512-byte sector at a sector-aligned address.
#[test]
fn smallest_transfer_is_one_entry_of_one_sector() {
    let mut table = entries();
    let plan = build(0x1000, SECTOR_BYTES, DMA_PAGE_BYTES, &mut table).expect("512 bytes must plan");
    assert_eq!(plan.count, 1);
    assert_eq!(plan.prdtl(), 1);
    assert_eq!(plan.sectors, 1);
    assert_eq!(plan.sector_count(), 1);
    assert_eq!(table[0].address, 0x1000);
    assert_eq!(table[0].bytes as usize, SECTOR_BYTES);
    // DBC is zero-based and must stay odd, i.e. an even byte count.
    assert_eq!(table[0].dbc(), 511);
    assert_eq!(table[0].dbc() % 2, 1);
    assert_eq!(table[0].end(), 0x1200);
    assert_eq!(check_prdtl(plan, 1), Ok(()));
}

/// A whole DMA page: eight sectors, still one PRD, because one PRD never has
/// to describe more than the page the driver owns.
#[test]
fn full_dma_page_is_one_entry_of_eight_sectors() {
    let mut table = entries();
    let plan = build(0x2000, 8 * SECTOR_BYTES, DMA_PAGE_BYTES, &mut table).expect("4096 bytes must plan");
    assert_eq!(plan.count, 1);
    assert_eq!(plan.prdtl(), 1);
    assert_eq!(plan.sectors, 8);
    assert_eq!(table[0].bytes, 4096);
    assert_eq!(table[0].dbc(), 4095);
    assert_eq!(table[0].end(), 0x3000);
}

/// Largest legal transfer: the whole command-table page is filled with entries,
/// each describing one DMA page.
#[test]
fn largest_transfer_fills_the_descriptor_table() {
    let mut table = entries();
    let base = 4 * 1024 * 1024; // 4 MiB aligned, so no boundary crossing
    let plan = build(base, MAX_PLAN_BYTES, MAX_PLAN_BYTES, &mut table).expect("max plan must build");
    assert_eq!(MAX_ENTRIES, 248, "a 4 KiB table with PRDT at 0x80 holds 248 entries");
    assert_eq!(PRDT_OFFSET + MAX_ENTRIES * 16, 4096, "the last entry ends at the page end");
    assert_eq!(plan.count, MAX_ENTRIES);
    assert_eq!(plan.prdtl(), 248);
    assert_eq!(plan.sectors, (MAX_PLAN_BYTES / SECTOR_BYTES) as u16);
    assert_eq!(table[0].address, base);
    assert_eq!(table[MAX_ENTRIES - 1].end(), base + MAX_PLAN_BYTES as u64);
    let mut previous_end = base;
    for index in 0..plan.count {
        assert_eq!(table[index].address, previous_end, "entries stay contiguous");
        assert!(table[index].bytes as usize <= DMA_PAGE_BYTES);
        previous_end = table[index].end();
    }
    assert_eq!(check_prdtl(plan, 248), Ok(()));
}

/// One more page than the table can hold must be refused, not truncated.
#[test]
fn transfer_above_the_table_is_refused() {
    let mut table = entries();
    let bytes = MAX_PLAN_BYTES + DMA_PAGE_BYTES;
    assert_eq!(
        build(0x4000, bytes, bytes, &mut table),
        Err(PlanError::TooManyEntries)
    );
}

/// The 4 MiB boundary rule: one PRD may not describe a region that crosses it,
/// so a transfer that straddles it becomes two entries.
#[test]
fn transfer_across_4mib_boundary_becomes_two_entries() {
    let mut table = entries();
    let base = PRD_BOUNDARY - DMA_PAGE_BYTES as u64 / 2; // 2048 bytes before the boundary
    let plan = build(base, DMA_PAGE_BYTES, DMA_PAGE_BYTES, &mut table).expect("2 KiB + 2 KiB must plan");
    assert_eq!(plan.count, 2);
    assert_eq!(plan.prdtl(), 2);
    assert_eq!(table[0].address, base);
    assert_eq!(table[0].bytes, 2048);
    assert_eq!(table[0].end(), PRD_BOUNDARY);
    assert_eq!(table[1].address, PRD_BOUNDARY);
    assert_eq!(table[1].bytes, 2048);
    assert_eq!(table[1].end(), PRD_BOUNDARY + 2048);
    assert!(table[0].end() <= PRD_BOUNDARY && table[1].address >= PRD_BOUNDARY);
}

/// The defect this branch fixes: a length longer than the buffer it describes.
/// `bytes` is what the caller wants, `buffer_bytes` is what it owns.
#[test]
fn overlong_request_is_refused() {
    let before = rejects();
    let mut table = entries();

    // Nine sectors do not fit one 4 KiB DMA page.
    assert_eq!(
        build(0x1000, 9 * SECTOR_BYTES, DMA_PAGE_BYTES, &mut table),
        Err(PlanError::Overlong)
    );
    // Two sectors do not fit a one-sector buffer.
    assert_eq!(
        build(0x1000, 2 * SECTOR_BYTES, SECTOR_BYTES, &mut table),
        Err(PlanError::Overlong)
    );
    // One byte above the maximum plan.
    assert_eq!(
        build(0x1000, MAX_PLAN_BYTES + SECTOR_BYTES, MAX_PLAN_BYTES, &mut table),
        Err(PlanError::Overlong)
    );

    let after = rejects();
    assert_eq!(after.overlong - before.overlong, 3, "each refusal is counted");
    assert_eq!(after.total - before.total, 3);
    assert!(after.total > 0);
}

/// The old driver value: PRDTL 512 for a one-entry table. The new check refuses
/// it, so this defect cannot come back unnoticed.
#[test]
fn old_prdtl_512_is_refused() {
    let mut table = entries();
    let plan = build(0x1000, SECTOR_BYTES, DMA_PAGE_BYTES, &mut table).expect("512 bytes must plan");
    assert_eq!(plan.count, 1);
    assert_eq!(plan.prdtl(), 1);
    let before = rejects();
    assert_eq!(check_prdtl(plan, 512), Err(PlanError::PrdtlMismatch));
    assert_eq!(check_prdtl(plan, 0), Err(PlanError::PrdtlMismatch));
    assert_eq!(check_prdtl(plan, 2), Err(PlanError::PrdtlMismatch));
    let after = rejects();
    assert_eq!(after.prdtl_mismatch - before.prdtl_mismatch, 3);
}

/// Lengths that are not whole sectors, zero length and unaligned addresses are
/// refused before any descriptor is written.
#[test]
fn other_bad_lengths_are_refused() {
    let mut table = entries();
    assert_eq!(build(0x1000, 0, DMA_PAGE_BYTES, &mut table), Err(PlanError::ZeroLength));
    assert_eq!(
        build(0x1000, 700, DMA_PAGE_BYTES, &mut table),
        Err(PlanError::LengthNotSectorMultiple)
    );
    assert_eq!(
        build(0x1001, SECTOR_BYTES, DMA_PAGE_BYTES, &mut table),
        Err(PlanError::UnalignedAddress)
    );
    // Sector aligned, and the last byte of the transfer would land at 2^64.
    assert_eq!(
        build(0xFFFF_FFFF_FFFF_FE00, SECTOR_BYTES, DMA_PAGE_BYTES, &mut table),
        Err(PlanError::AddressOverflow)
    );
}

/// The FIS sector-count field is 16 bits and zero would mean 65,536 sectors.
#[test]
fn fis_sector_count_is_bounded() {
    assert_eq!(fis_sector_count(1), Ok(1));
    assert_eq!(fis_sector_count(MAX_SECTORS), Ok(65535));
    assert_eq!(fis_sector_count(0), Err(PlanError::BadSectorCount));
    assert_eq!(fis_sector_count(MAX_SECTORS + 1), Err(PlanError::BadSectorCount));
}

/// A plan that needs more entries than the caller's slice is refused instead of
/// writing past it.
#[test]
fn short_entry_slice_is_refused() {
    let mut one = [Entry::ZERO; 1];
    let base = PRD_BOUNDARY - DMA_PAGE_BYTES as u64 / 2;
    assert_eq!(
        build(base, DMA_PAGE_BYTES, DMA_PAGE_BYTES, &mut one),
        Err(PlanError::TooManyEntries)
    );
}
