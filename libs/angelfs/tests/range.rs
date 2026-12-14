//! Host test for the AngelFS range rule.
//!
//! `cargo test` runs this with the rest of the crate. It needs no disk: the
//! rule is arithmetic on the sector count the volume reports.

use angelfs::{check_range, Error};

/// Sixteen sectors, so the last one is 15 and the first one past the end is 16.
const CAPACITY: u64 = 16;

fn refused(lba: u64, count: u32, capacity: u64) -> Error {
    check_range(lba, count, capacity).expect_err("the request must be refused")
}

#[test]
fn in_range_request_passes() {
    assert_eq!(check_range(0, 1, CAPACITY), Ok(()));
    assert_eq!(check_range(4, 8, CAPACITY), Ok(()));
}

#[test]
fn last_sector_passes() {
    assert_eq!(check_range(CAPACITY - 1, 1, CAPACITY), Ok(()));
    assert_eq!(check_range(CAPACITY - 8, 8, CAPACITY), Ok(()));
}

#[test]
fn one_past_the_end_is_refused() {
    assert_eq!(
        refused(CAPACITY, 1, CAPACITY),
        Error::OutOfRange {
            lba: CAPACITY,
            count: 1,
            capacity: CAPACITY
        }
    );
}

#[test]
fn count_past_the_end_is_refused() {
    assert_eq!(
        refused(CAPACITY - 4, 8, CAPACITY),
        Error::OutOfRange {
            lba: CAPACITY - 4,
            count: 8,
            capacity: CAPACITY
        }
    );
    assert!(check_range(u64::MAX - 1, 8, u64::MAX).is_err(), "a wrapping end is refused");
}

#[test]
fn zero_capacity_is_refused() {
    assert_eq!(
        refused(0, 1, 0),
        Error::OutOfRange {
            lba: 0,
            count: 1,
            capacity: 0
        }
    );
}

/// The text the shell shows for a refused address, not the controller text.
#[test]
fn range_error_reads_as_a_range_error() {
    let text = format!(
        "{}",
        Error::OutOfRange {
            lba: 4194304,
            count: 8,
            capacity: 4096
        }
    );
    assert_eq!(text, "out of range (lba 4194304, 8 sectors, capacity 4096)");
    assert_ne!(Error::Io.to_string(), text);
}
