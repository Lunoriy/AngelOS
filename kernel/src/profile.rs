//! ANGEL PERFORMANCE — system profiles.
//!
//! A profile is a named kernel policy. Stage 1 owns the part that is already
//! enforceable without a scheduler: the timer tick rate, which directly sets the
//! preemption and interrupt-quantum granularity. The remaining fields describe
//! the policy that ANGEL SCHED and ANGEL ASYNC consume in the next stage; they
//! are declared here so profiles stay one coherent object with one source of
//! truth.

use crate::interrupts;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Max,
    UltraLowLatency,
    Network,
    Storage,
    Balanced,
}

pub struct Policy {
    /// Timer interrupt rate in Hz (enforced today).
    pub tick_hz: u32,
    /// Core placement policy (consumed by ANGEL SCHED).
    pub placement: &'static str,
    /// Load-balancing policy (consumed by ANGEL SCHED).
    pub migration: &'static str,
    /// Interrupt distribution policy (consumed by ANGEL PERFORMANCE).
    pub irq: &'static str,
    /// I/O queue policy (consumed by ANGEL ASYNC / ANGEL STORAGE / ANGEL NET).
    pub io: &'static str,
    /// NUMA policy (consumed by ANGEL MEMORY / ANGEL SCHED).
    pub numa: &'static str,
}

impl Profile {
    pub const ALL: [Profile; 5] = [
        Profile::Max,
        Profile::UltraLowLatency,
        Profile::Network,
        Profile::Storage,
        Profile::Balanced,
    ];

    pub fn from_name(name: &str) -> Option<Profile> {
        for profile in Profile::ALL {
            if profile.name().eq_ignore_ascii_case(name) || profile.short().eq_ignore_ascii_case(name) {
                return Some(profile);
            }
        }
        match name {
            "max" | "performance" => Some(Profile::Max),
            "latency" | "low-latency" | "ultra" => Some(Profile::UltraLowLatency),
            "network" | "net" => Some(Profile::Network),
            "storage" | "nvme" => Some(Profile::Storage),
            "balanced" | "default" => Some(Profile::Balanced),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Profile::Max => "ANGEL MAX PERFORMANCE",
            Profile::UltraLowLatency => "ANGEL ULTRA LOW LATENCY",
            Profile::Network => "ANGEL NETWORK",
            Profile::Storage => "ANGEL STORAGE",
            Profile::Balanced => "ANGEL BALANCED",
        }
    }

    pub fn short(&self) -> &'static str {
        match self {
            Profile::Max => "max",
            Profile::UltraLowLatency => "latency",
            Profile::Network => "network",
            Profile::Storage => "storage",
            Profile::Balanced => "balanced",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Profile::Max => "maximum throughput and parallel execution",
            Profile::UltraLowLatency => "minimum response time, finest preemption granularity",
            Profile::Network => "connection-heavy packet processing",
            Profile::Storage => "NVMe and database workloads, batched completions",
            Profile::Balanced => "general purpose, lowest idle cost",
        }
    }

    pub fn policy(&self) -> Policy {
        match self {
            Profile::Max => Policy {
                tick_hz: 250,
                placement: "cache-aware, pack to shared L3",
                migration: "aggressive balancing",
                irq: "spread across cores",
                io: "deep queues, batched completion",
                numa: "local-first, remote spill allowed",
            },
            Profile::UltraLowLatency => Policy {
                tick_hz: 1000,
                placement: "dedicated core, no sharing",
                migration: "never migrate a runnable task",
                irq: "affine to the owning core",
                io: "shallow queues, immediate completion",
                numa: "strictly local",
            },
            Profile::Network => Policy {
                tick_hz: 500,
                placement: "pack per CCX, keep flows together",
                migration: "balance only at flow boundaries",
                irq: "RSS-aligned, one queue per core",
                io: "deep RX/TX rings, deferred completion",
                numa: "local-first",
            },
            Profile::Storage => Policy {
                tick_hz: 100,
                placement: "keep submitter and completer on one core",
                migration: "pin under load",
                irq: "coalesce, one queue per device",
                io: "batched, high queue depth",
                numa: "local-first",
            },
            Profile::Balanced => Policy {
                tick_hz: 100,
                placement: "cache-aware",
                migration: "periodic balancing",
                irq: "spread",
                io: "adaptive",
                numa: "local-first",
            },
        }
    }
}

static mut CURRENT: Profile = Profile::Max;

pub fn current() -> Profile {
    unsafe { CURRENT }
}

/// Make a profile the active kernel policy and enforce what stage 1 can enforce.
pub fn apply(profile: Profile) -> Policy {
    let policy = profile.policy();
    interrupts::set_tick_hz(policy.tick_hz);
    unsafe { CURRENT = profile };
    policy
}
