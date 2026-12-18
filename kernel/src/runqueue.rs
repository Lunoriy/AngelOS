//! Fixed-capacity per-CPU run queue core shared with the host tests.
//!
//! The scheduler owns one `SpinLock<Queue<u64>>` per CPU. Entries are thread
//! pointers; priority and eligibility are read through the closure passed to
//! `select_best` / `best_score`, so this module stays independent of `Thread`
//! and can be compiled and tested on the host.

/// Maximum runnable threads per CPU queue. Pushing past this fails and the
/// caller keeps the current thread running.
pub const MAX_QUEUE: usize = 256;

pub struct Queue<T: Copy> {
    entries: [Option<T>; MAX_QUEUE],
    len: usize,
}

impl<T: Copy> Queue<T> {
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_QUEUE],
            len: 0,
        }
    }

    /// Append one entry. Returns false when the fixed capacity is full.
    pub fn push(&mut self, value: T) -> bool {
        if self.len >= MAX_QUEUE {
            return false;
        }
        self.entries[self.len] = Some(value);
        self.len += 1;
        true
    }

    pub fn len(&self) -> usize {
        self.len
    }

    #[allow(dead_code)]
    pub fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        self.entries[index].as_ref()
    }

    /// Remove and return entry `index`, keeping the remaining order stable.
    pub fn remove(&mut self, index: usize) -> Option<T> {
        if index >= self.len {
            return None;
        }
        let value = self.entries[index]?;
        let mut slot = index;
        while slot + 1 < self.len {
            self.entries[slot] = self.entries[slot + 1];
            slot += 1;
        }
        self.entries[self.len - 1] = None;
        self.len -= 1;
        Some(value)
    }
}

/// Return the first index whose score is the smallest `Some` score. `None`
/// means the entry is not eligible for this selection (for example pinned or
/// still marked `on_cpu` when stealing). Equal scores keep the first entry.
pub fn select_best<T: Copy>(
    queue: &Queue<T>,
    mut score: impl FnMut(&T) -> Option<u8>,
) -> Option<usize> {
    let mut best = None;
    let mut best_score = u8::MAX;
    for index in 0..queue.len {
        let Some(entry) = queue.entries[index].as_ref() else {
            continue;
        };
        if let Some(value) = score(entry) {
            if best.is_none() || value < best_score {
                best = Some(index);
                best_score = value;
            }
        }
    }
    best
}

/// Smallest eligible score in the queue without removing anything.
pub fn best_score<T: Copy>(
    queue: &Queue<T>,
    mut score: impl FnMut(&T) -> Option<u8>,
) -> Option<u8> {
    let mut best: Option<u8> = None;
    for index in 0..queue.len {
        let Some(entry) = queue.entries[index].as_ref() else {
            continue;
        };
        if let Some(value) = score(entry) {
            if best.is_none() || value < best.unwrap_or(u8::MAX) {
                best = Some(value);
            }
        }
    }
    best
}
