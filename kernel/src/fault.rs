//! ANGEL FAULT — ring-3 fault policy, reasons and console report.
//!
//! This module is pure: it has no hardware, allocator or scheduler
//! dependencies, so `tests/fault_recovery.rs` compiles it on the host. The
//! kernel uses the same classification for the real IDT exception path.

use core::fmt::{self, Write};

/// Exceptions that stop only the faulting ring-3 process when they arrive from
/// ring 3: #DE, #OF, #BR, #UD, #NM, #GP, #PF and #AC.
pub const HANDLED_VECTORS: [u64; 8] = [0, 4, 5, 6, 7, 13, 14, 17];

/// A process that faults this many times in one process slot becomes
/// "not responding" instead of being retried forever.
pub const FAULT_LIMIT: u32 = 2;

/// Process state for a slot that faulted again after an earlier crash.
pub const NOT_RESPONDING_STATE: u8 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaultRoute {
    KillProcess,
    Panic,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaultOutcome {
    Killed,
    NotResponding,
}

impl FaultOutcome {
    pub fn state_text(self) -> &'static str {
        match self {
            FaultOutcome::Killed => "killed",
            FaultOutcome::NotResponding => "not responding",
        }
    }
}

/// True for a vector that is recoverable when it arrives from ring 3.
pub fn is_handled_vector(vector: u64) -> bool {
    HANDLED_VECTORS.contains(&vector)
}

/// Choose between killing the current process and the fatal kernel path.
///
/// A double fault is always fatal. Ring-0 exceptions are always fatal. Any
/// other exception from ring 3 stops only the current process, with the listed
/// vectors getting their specific readable reason.
pub fn classify(cs: u64, vector: u64) -> FaultRoute {
    if vector == 8 {
        return FaultRoute::Panic;
    }
    if cs & 3 == 3 {
        FaultRoute::KillProcess
    } else {
        FaultRoute::Panic
    }
}

/// First fault kills the process; a fault again in the same slot gives the
/// clean "not responding" state.
pub fn fault_outcome(fault_count: u32) -> FaultOutcome {
    if fault_count >= FAULT_LIMIT {
        FaultOutcome::NotResponding
    } else {
        FaultOutcome::Killed
    }
}

/// Short readable reason for a handled ring-3 exception.
pub fn reason(vector: u64, error: u64) -> &'static str {
    match vector {
        0 => "divide error",
        4 => "overflow",
        5 => "bound range exceeded",
        6 => "invalid opcode",
        7 => "device not available",
        13 => "general protection fault",
        14 => {
            if error & 8 != 0 {
                "page fault: reserved-bit violation"
            } else if error & 1 == 0 {
                if error & 2 != 0 {
                    "page fault: not-present write"
                } else if error & 16 != 0 {
                    "page fault: not-present instruction fetch"
                } else {
                    "page fault: not-present read"
                }
            } else if error & 2 != 0 {
                "page fault: protection write"
            } else if error & 16 != 0 {
                "page fault: protection instruction fetch"
            } else {
                "page fault: protection read"
            }
        }
        17 => "alignment check",
        _ => "unhandled user exception",
    }
}

/// One compact user-fault report line. Addresses use hexadecimal without
/// padding so even a wild pointer value prints as one readable token.
pub struct FaultReport {
    pub cpu: usize,
    pub pid: u32,
    pub vector: u64,
    pub error: u64,
    pub rip: u64,
    pub cr2: u64,
    pub faults: u32,
}

pub fn write_report<W: Write>(out: &mut W, report: &FaultReport) -> fmt::Result {
    write!(
        out,
        "[user] fault     cpu={} vector {} error={:#x} rip={:#x} cr2={:#x} pid={} reason={} state={}",
        report.cpu,
        report.vector,
        report.error,
        report.rip,
        report.cr2,
        report.pid,
        reason(report.vector, report.error),
        fault_outcome(report.faults).state_text()
    )
}
