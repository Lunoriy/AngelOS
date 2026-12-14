//! ADDRESS RANGE — the one rule the block layer applies to every request.
//!
//! A request is inside the device only when the first sector and the last
//! sector it needs both exist. The rule is pure arithmetic: no MMIO, no
//! `unsafe` and no kernel calls, so `tests/storage_range.rs` compiles this
//! same source into a host binary and checks it without a disk.

/// A request the device cannot hold. `lba` and `capacity` are device sectors,
/// `count` is the number of sectors the request asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeError {
    pub lba: u64,
    pub count: u32,
    pub capacity: u64,
}

/// Refuse a request that starts outside the device, that runs past its end or
/// that asks for no sector at all.
///
/// A capacity of zero means the driver could not learn the size of the device.
/// It used to accept every address; it is a refusal now, because an address
/// that nothing can be checked against is not a known good address.
pub fn check(lba: u64, count: u32, capacity: u64) -> Result<(), RangeError> {
    let error = RangeError { lba, count, capacity };
    if count == 0 || capacity == 0 {
        return Err(error);
    }
    match lba.checked_add(count as u64) {
        Some(end) if end <= capacity => Ok(()),
        _ => Err(error),
    }
}
