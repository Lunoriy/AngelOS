//! Host-side unit test for the block layer's range rule in
//! `kernel/src/storage_range.rs`.
//!
//! Like `tests/ahci_prdt.rs`, this compiles the kernel source into a host
//! binary because the kernel is `no_std` and bare metal:
//!
//!   rustc --edition 2021 --test tests/storage_range.rs -o build/storage_range_test
//!   ./build/storage_range_test
//!
//! `scripts/test-storage.sh` runs it before the QEMU sector test.

#![allow(dead_code)]

#[path = "../kernel/src/storage_range.rs"]
mod range;

use range::{check, RangeError};

/// Sixteen sectors, so the last one is 15 and the first one past the end is 16.
const CAPACITY: u64 = 16;

fn refused(lba: u64, count: u32, capacity: u64) -> RangeError {
    check(lba, count, capacity).expect_err("the request must be refused")
}

#[test]
fn in_range_request_passes() {
    assert_eq!(check(0, 1, CAPACITY), Ok(()));
    assert_eq!(check(4, 8, CAPACITY), Ok(()));
}

/// The last sector alone is inside the device, and so is a request that ends
/// exactly on its last sector.
#[test]
fn last_sector_passes() {
    assert_eq!(check(CAPACITY - 1, 1, CAPACITY), Ok(()));
    assert_eq!(check(CAPACITY - 8, 8, CAPACITY), Ok(()));
}

/// One sector past the end is outside, and the error carries the numbers the
/// shell line needs.
#[test]
fn one_past_the_end_is_refused() {
    assert_eq!(
        refused(CAPACITY, 1, CAPACITY),
        RangeError {
            lba: CAPACITY,
            count: 1,
            capacity: CAPACITY
        }
    );
}

/// A request that starts inside and ends outside is refused as a whole.
#[test]
fn count_past_the_end_is_refused() {
    assert_eq!(
        refused(CAPACITY - 4, 8, CAPACITY),
        RangeError {
            lba: CAPACITY - 4,
            count: 8,
            capacity: CAPACITY
        }
    );
    // An address plus a count that would wrap is refused, not wrapped.
    assert_eq!(refused(u64::MAX - 1, 8, u64::MAX), RangeError {
        lba: u64::MAX - 1,
        count: 8,
        capacity: u64::MAX
    });
}

/// A device whose capacity is unknown is refused, not trusted: the old rule
/// accepted every address when `sectors` was zero.
#[test]
fn zero_capacity_is_refused() {
    assert_eq!(
        refused(0, 1, 0),
        RangeError {
            lba: 0,
            count: 1,
            capacity: 0
        }
    );
    assert!(check(0, 0, CAPACITY).is_err(), "a zero-sector request is not a request");
}
