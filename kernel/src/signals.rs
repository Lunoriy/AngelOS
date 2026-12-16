//! ANGEL SIGNALS — pending masks, default actions, process groups and ring-3
//! delivery.
//!
//! Signals carry no user handlers in this slice. Every process has a pending
//! mask, a block mask and an ignore mask. A pending unblocked signal is handled
//! at the next return to ring 3: the syscall return path calls
//! [`deliver_current`], and the timer tick calls [`poll_tick`] when the
//! interrupted frame is ring 3. Default actions are terminate through the
//! normal exit path (SIGTERM, SIGINT, SIGQUIT, SIGKILL), stop through the
//! scheduler (SIGSTOP, SIGTSTP, SIGTTIN), continue (SIGCONT) and ignore
//! (SIGCHLD). SIGKILL can never be blocked or ignored.
//!
//! Terminal signals go only to the foreground process group stored in
//! `process.rs`; group 0 is the kernel shell and never receives them.

use crate::interrupts;
use crate::process;
use crate::sched;
use crate::sync::SpinLock;

pub use crate::jobctl::{SIGCHLD, SIGCONT, SIGINT, SIGKILL, SIGQUIT, SIGSTOP, SIGTERM, SIGTSTP, SIGTTIN};
const MAX_SIGNAL: u32 = 31;

const EPERM: i64 = -1;
const ESRCH: i64 = -3;
const EINVAL: i64 = -22;

static SIGNAL_LOCK: SpinLock<()> = SpinLock::new(());

pub enum TickAction {
    None,
    Exit(u32),
    Stopped,
}

fn signal_bit(signal: u32) -> u64 {
    1u64 << signal
}

fn fatal_mask() -> u64 {
    signal_bit(SIGKILL) | signal_bit(SIGTERM) | signal_bit(SIGINT) | signal_bit(SIGQUIT)
}

fn stop_mask() -> u64 {
    signal_bit(SIGSTOP) | signal_bit(SIGTSTP) | signal_bit(SIGTTIN)
}

fn deliverable_mask(index: usize) -> u64 {
    let pending = process::pending_mask(index);
    let blocked = process::blocked_mask(index);
    let ignored = process::ignored_mask(index);
    let kill = signal_bit(SIGKILL);
    // SIGKILL is forced through even if every mask bit was set.
    (pending & kill) | (pending & !blocked & !ignored & !kill)
}

fn fatal_pending_locked(index: usize) -> bool {
    let pending = process::pending_mask(index);
    let blocked = process::blocked_mask(index);
    let ignored = process::ignored_mask(index);
    let kill = signal_bit(SIGKILL);
    (pending & kill != 0)
        || (pending & fatal_mask() & !blocked & !ignored & !kill != 0)
}

/// True when the current process has a deliverable fatal or stop signal.
/// Reads only atomics so callers such as wait4 may hold WAIT_LOCK without
/// taking SIGNAL_LOCK in the opposite order.
pub fn interrupt_pending() -> bool {
    let Some(index) = process::current_index() else {
        return false;
    };
    let pending = deliverable_mask(index);
    pending & (fatal_mask() | stop_mask()) != 0
}

/// Set the signal block mask. SIGKILL is removed from every mask. Returns the
/// previous mask so a process can restore it.
pub fn set_blocked_mask(mask: u64) -> u64 {
    let Some(index) = process::current_index() else {
        return 0;
    };
    let clean = mask & !signal_bit(SIGKILL);
    let flags = interrupts::irq_save();
    let guard = SIGNAL_LOCK.lock();
    let old = process::blocked_mask(index);
    process::set_blocked_mask(index, clean);
    drop(guard);
    interrupts::irq_restore(flags);
    old
}

/// Change the ignore disposition for one signal. SIGKILL cannot be ignored.
pub fn set_ignore(signal: i64, ignore: bool) -> i64 {
    if signal < 1 || signal > MAX_SIGNAL as i64 {
        return EINVAL;
    }
    let signal = signal as u32;
    if signal == SIGKILL && ignore {
        return EINVAL;
    }
    let Some(index) = process::current_index() else {
        return EINVAL;
    };
    let flags = interrupts::irq_save();
    let guard = SIGNAL_LOCK.lock();
    let bit = signal_bit(signal);
    let ignored = process::ignored_mask(index);
    process::set_ignored_mask(index, if ignore { ignored | bit } else { ignored & !bit });
    drop(guard);
    interrupts::irq_restore(flags);
    0
}

/// `kill(2)`-style signal send with same-user permission. A signal number of
/// zero only checks that the process exists and is reachable.
pub fn send_signal(caller_uid: u32, pid: u32, signal: i64) -> i64 {
    if signal < 0 || signal > MAX_SIGNAL as i64 {
        return EINVAL;
    }
    let Some(index) = process::index_for_pid(pid) else {
        return ESRCH;
    };
    let target_uid = process::credentials(index).map(|(uid, _)| uid).unwrap_or(0);
    if caller_uid != 0 && caller_uid != target_uid {
        return EPERM;
    }
    if signal == 0 {
        return 0;
    }
    send_to_index(index, signal as u32);
    0
}

/// Send a signal to every process in a process group. Used by the terminal
/// input layer for SIGINT, SIGQUIT and SIGTSTP and by the shell for `kill %n`.
pub fn send_group_signal(pgid: u32, signal: u32) {
    if pgid == 0 || pgid == crate::jobctl::SHELL_PGID {
        return;
    }
    let mut index = 0usize;
    while index < process::MAX_PROCESSES {
        let state = process::state(index);
        if state != process::FREE && state != process::ZOMBIE && process::pgid(index) == pgid {
            send_to_index(index, signal);
        }
        index += 1;
    }
}

/// Group send with the same-user permission rule as `send_signal`. Returns 0
/// when at least one process in the group was signalled, ESRCH when the group
/// has no live process, or EPERM when every member belongs to another user.
pub fn send_group_signal_as(caller_uid: u32, pgid: u32, signal: i64) -> i64 {
    if signal < 0 || signal > MAX_SIGNAL as i64 {
        return EINVAL;
    }
    if pgid == 0 || pgid == crate::jobctl::SHELL_PGID {
        return ESRCH;
    }
    let mut found = false;
    let mut sent = false;
    let mut denied = false;
    let mut index = 0usize;
    while index < process::MAX_PROCESSES {
        let state = process::state(index);
        if state == process::FREE
            || state == process::ZOMBIE
            || process::pgid(index) != pgid
        {
            index += 1;
            continue;
        }
        found = true;
        let target_uid = process::credentials(index).map(|(uid, _)| uid).unwrap_or(0);
        if caller_uid != 0 && caller_uid != target_uid {
            denied = true;
        } else {
            if signal != 0 {
                send_to_index(index, signal as u32);
            }
            sent = true;
        }
        index += 1;
    }
    if !found {
        ESRCH
    } else if !sent && denied {
        EPERM
    } else {
        0
    }
}

fn send_to_index(index: usize, signal: u32) {
    if index >= process::MAX_PROCESSES {
        return;
    }
    let state = process::state(index);
    if state == process::FREE || state == process::ZOMBIE {
        return;
    }
    let flags = interrupts::irq_save();
    let guard = SIGNAL_LOCK.lock();
    let bit = signal_bit(signal);
    let ignored = process::ignored_mask(index) & bit != 0;
    let blocked = process::blocked_mask(index) & bit != 0;
    let mut wake = 0u64;
    match signal {
        SIGKILL => {
            // Never blockable and never ignorable.
            process::set_pending(index, bit);
            wake = process::thread_id(index);
        }
        SIGCONT => {
            process::clear_pending(index, stop_mask());
            if !ignored {
                process::set_pending(index, bit);
            }
            if process::continue_process(index) {
                wake = process::thread_id(index);
            }
        }
        SIGSTOP | SIGTSTP | SIGTTIN => {
            if !ignored {
                process::set_pending(index, bit);
                if !blocked {
                    wake = process::thread_id(index);
                }
            }
        }
        SIGCHLD => {
            if !ignored {
                process::set_pending(index, bit);
            }
            wake = process::thread_id(index);
        }
        _ => {
            if !ignored {
                process::set_pending(index, bit);
                if !blocked && (bit & (fatal_mask() | stop_mask()) != 0) {
                    wake = process::thread_id(index);
                }
            }
        }
    }
    drop(guard);
    interrupts::irq_restore(flags);
    if wake != 0 && state != process::ZOMBIE {
        sched::wake_by_id(wake);
    }
}

/// Notify a parent that a child exited or stopped: mark SIGCHLD pending and
/// wake it if it is blocked in wait4 or a sleep.
pub fn notify_parent_event(parent_pid: u32) {
    let Some(parent) = process::index_for_pid(parent_pid) else {
        return;
    };
    let state = process::state(parent);
    if state == process::FREE || state == process::ZOMBIE {
        return;
    }
    let flags = interrupts::irq_save();
    let guard = SIGNAL_LOCK.lock();
    if process::ignored_mask(parent) & signal_bit(SIGCHLD) == 0 {
        process::set_pending(parent, signal_bit(SIGCHLD));
    }
    let thread = process::thread_id(parent);
    drop(guard);
    interrupts::irq_restore(flags);
    if thread != 0 {
        sched::wake_by_id(thread);
    }
}

/// Exit path notification: mark SIGCHLD pending on the parent and wake it.
pub fn notify_child_exit(parent_pid: u32) {
    notify_parent_event(parent_pid);
}

/// Handle pending unblocked signals at the syscall return to ring 3. Fatal
/// signals leave through the common exit path; stop signals block the thread
/// in the scheduler until SIGCONT.
pub fn deliver_current() {
    loop {
        let Some(index) = process::current_index() else {
            return;
        };
        let flags = interrupts::irq_save();
        let guard = SIGNAL_LOCK.lock();
        let deliverable = deliverable_mask(index);
        if deliverable == 0 {
            drop(guard);
            interrupts::irq_restore(flags);
            return;
        }
        let signal = deliverable.trailing_zeros();
        process::clear_pending(index, signal_bit(signal));
        match signal {
            SIGKILL | SIGTERM | SIGINT | SIGQUIT => {
                drop(guard);
                interrupts::irq_restore(flags);
                sched::exit_signal(signal);
            }
            SIGSTOP | SIGTSTP | SIGTTIN => {
                if process::state(index) == process::STOPPED {
                    drop(guard);
                    interrupts::irq_restore(flags);
                    continue;
                }
                let parent = process::mark_stopped(index, signal);
                sched::block_current();
                drop(guard);
                interrupts::irq_restore(flags);
                if parent != 0 {
                    notify_parent_event(parent);
                }
                stop_wait(index);
            }
            SIGCHLD | SIGCONT => {
                drop(guard);
                interrupts::irq_restore(flags);
            }
            _ => {
                drop(guard);
                interrupts::irq_restore(flags);
            }
        }
    }
}

fn stop_wait(index: usize) {
    loop {
        let flags = interrupts::irq_save();
        let guard = SIGNAL_LOCK.lock();
        let still_stopped = process::state(index) == process::STOPPED;
        let fatal = fatal_pending_locked(index);
        if !still_stopped || fatal {
            drop(guard);
            interrupts::irq_restore(flags);
            return;
        }
        sched::block_current();
        drop(guard);
        interrupts::irq_restore(flags);
        sched::wait_blocked();
    }
}

/// Timer-tick delivery for an interrupted ring-3 frame. Returns Exit for a
/// fatal default action; Stop already set the process state to stopped and
/// marked the thread blocked so the scheduler switches away.
pub fn poll_tick() -> TickAction {
    let Some(index) = process::current_index() else {
        return TickAction::None;
    };
    loop {
        let flags = interrupts::irq_save();
        let guard = SIGNAL_LOCK.lock();
        let deliverable = deliverable_mask(index);
        if deliverable == 0 {
            drop(guard);
            interrupts::irq_restore(flags);
            return TickAction::None;
        }
        let signal = deliverable.trailing_zeros();
        process::clear_pending(index, signal_bit(signal));
        match signal {
            SIGKILL | SIGTERM | SIGINT | SIGQUIT => {
                drop(guard);
                interrupts::irq_restore(flags);
                return TickAction::Exit(signal);
            }
            SIGSTOP | SIGTSTP | SIGTTIN => {
                if process::state(index) == process::STOPPED {
                    drop(guard);
                    interrupts::irq_restore(flags);
                    continue;
                }
                let parent = process::mark_stopped(index, signal);
                sched::block_current();
                drop(guard);
                interrupts::irq_restore(flags);
                if parent != 0 {
                    notify_parent_event(parent);
                }
                return TickAction::Stopped;
            }
            SIGCHLD | SIGCONT => {
                drop(guard);
                interrupts::irq_restore(flags);
            }
            _ => {
                drop(guard);
                interrupts::irq_restore(flags);
            }
        }
    }
}
