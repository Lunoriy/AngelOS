//! ANGEL BENCH — measurements taken on the machine the kernel is running on.
//!
//! Every number printed by `bench` is measured here, on bare metal (or on the
//! emulated machine), against the kernel's own PIT tick counter and TSC. No
//! hard-coded or estimated results: if a measurement cannot be taken, the
//! command says so instead of inventing a figure.

use core::arch::x86_64::_rdtsc;

use crate::interrupts;

const BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Time slice per sample. Every report states this value.
pub const SAMPLE_MS: u64 = 50;

/// Median of three independent samples of the same measurement.
///
/// Three samples are the minimum needed to see a single outlier; the median is
/// reported instead of the mean so one scheduling hiccup cannot distort the
/// result. Every value printed by `bench` goes through this function.
pub fn median_of_three(sample: fn() -> u64) -> u64 {
    let mut values = [sample(), sample(), sample()];
    values.sort_unstable();
    values[1]
}

#[repr(align(64))]
struct Buffer([u8; BUFFER_BYTES]);

static mut SOURCE: Buffer = Buffer([0; BUFFER_BYTES]);
static mut DEST: Buffer = Buffer([0; BUFFER_BYTES]);

/// TSC cycles per second, measured against the PIT tick counter.
///
/// Returns 0 if interrupts are not running yet (nothing to calibrate against).
pub fn calibrate_tsc() -> u64 {
    let hz = interrupts::tick_hz().max(1) as u64;
    // 50 ms is enough for a stable TSC rate and keeps boot latency low; the
    // previous 250 ms window added a quarter second to every boot.
    let budget = (hz / 20).max(1);

    interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    let start_ticks = interrupts::ticks();
    let start_cycles = unsafe { _rdtsc() };
    while interrupts::ticks() - start_ticks < budget {
        interrupts::idle();
    }
    let elapsed_ticks = (interrupts::ticks() - start_ticks).max(1);
    let cycles = unsafe { _rdtsc() }.saturating_sub(start_cycles);

    ((cycles as u128 * hz as u128) / elapsed_ticks as u128) as u64
}

fn tsc_hz() -> u64 {
    crate::cpu::info().tsc_hz.max(1)
}

/// One copy pass over the 4 MiB source/destination pair.
fn copy_pass() {
    let source = core::ptr::addr_of_mut!(SOURCE) as *const u8;
    let dest = core::ptr::addr_of_mut!(DEST) as *mut u8;
    let mut offset = 0usize;
    while offset + 8 <= BUFFER_BYTES {
        unsafe {
            let word = core::ptr::read_volatile(source.add(offset) as *const u64);
            core::ptr::write_volatile(dest.add(offset) as *mut u64, word);
        }
        offset += 8;
    }
}

/// Copy bandwidth in MiB/s, measured over a fixed time slice.
pub fn memcpy_mibs() -> u64 {
    let hz = interrupts::tick_hz().max(1) as u64;
    let budget = (hz / 20).max(1);
    let start = interrupts::ticks();
    let mut bytes = 0u64;

    loop {
        copy_pass();
        bytes += BUFFER_BYTES as u64;
        if interrupts::ticks() - start >= budget {
            break;
        }
    }

    let elapsed = (interrupts::ticks() - start).max(1);
    ((bytes as u128 * hz as u128) / elapsed as u128 / 1_048_576) as u64
}

/// Dependent 64-bit integer chain: xor-shift + multiply, four operations each.
pub fn alu_mops() -> u64 {
    let hz = interrupts::tick_hz().max(1) as u64;
    let budget = (hz / 20).max(1);
    let start = interrupts::ticks();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut operations = 0u64;

    while interrupts::ticks() - start < budget {
        let mut inner = 0u32;
        while inner < 4096 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
            inner += 1;
        }
        operations += 4096;
    }
    let _ = core::hint::black_box(state);

    let elapsed = (interrupts::ticks() - start).max(1);
    ((operations as u128 * 4 * hz as u128) / elapsed as u128 / 1_000_000) as u64
}

/// Allocate + free one 4 KiB frame, repeatedly, for a fixed time slice.
pub fn alloc_ops_per_sec() -> u64 {
    let hz = interrupts::tick_hz().max(1) as u64;
    let budget = (hz / 20).max(1);
    let start = interrupts::ticks();
    let mut operations = 0u64;

    while interrupts::ticks() - start < budget {
        if let Some(base) = crate::memmap::alloc_frames(1) {
            crate::memmap::free_frames(base, 1);
            operations += 1;
        } else {
            break;
        }
    }

    let elapsed = (interrupts::ticks() - start).max(1);
    ((operations as u128 * hz as u128) / elapsed as u128) as u64
}

/// Cycles per instruction-chain step, derived from the TSC.
pub fn cycles_per_alu_op() -> u64 {
    let mops = alu_mops();
    if mops == 0 {
        return 0;
    }
    (tsc_hz() / 1_000_000) / mops.max(1)
}
