//! ANGEL JOBCTL — process groups, wait status and shell jobs.
//!
//! The pure half of this module holds the rules shared by the process table,
//! the signal layer, the terminal input filter and the kernel shell: process
//! group inheritance, the terminal control characters, Linux-style wait status
//! encoding, job numbering and the text of the job lines. `tests/job_control.rs`
//! compiles it on the host without a boot.
//!
//! The kernel bridge (only on the kernel targets) turns one terminal byte into
//! a signal for the foreground group and refuses a terminal read from a
//! background group with SIGTTIN.

use alloc::format;
use alloc::string::String;
use core::fmt;

/// Process group of the kernel shell. Pids start at 1, so group 0 cannot
/// collide with any real process group. Terminal signals never target it.
pub const SHELL_PGID: u32 = 0;

pub const SIGINT: u32 = 2;
pub const SIGQUIT: u32 = 3;
pub const SIGKILL: u32 = 9;
pub const SIGTERM: u32 = 15;
pub const SIGCHLD: u32 = 17;
pub const SIGCONT: u32 = 18;
pub const SIGSTOP: u32 = 19;
pub const SIGTSTP: u32 = 20;
pub const SIGTTIN: u32 = 21;
pub const SIGTTOU: u32 = 22;

/// wait4 options supported by this kernel.
pub const WNOHANG: u64 = 1;
pub const WUNTRACED: u64 = 2;

/// Terminal control characters on an ASCII console.
pub const VINTR: u8 = 0x03;
pub const VQUIT: u8 = 0x1c;
pub const VSUSP: u8 = 0x1a;

pub const MAX_JOBS: usize = 16;

/// The signal a terminal control byte raises on the foreground group.
pub fn control_signal(byte: u8) -> Option<u32> {
    match byte {
        VINTR => Some(SIGINT),
        VQUIT => Some(SIGQUIT),
        VSUSP => Some(SIGTSTP),
        _ => None,
    }
}

/// True when a terminal control character must be routed to a process group.
/// The shell group keeps the bytes: Ctrl+C cancels the input line there.
pub fn foreground_signals_pgid(foreground_pgid: u32) -> bool {
    foreground_pgid != SHELL_PGID
}

/// A terminal read is allowed to the foreground group only. A background
/// process gets SIGTTIN instead and does not consume input.
pub fn terminal_read_allowed(pgid: u32, foreground_pgid: u32) -> bool {
    pgid != 0 && pgid == foreground_pgid
}

/// Process group of a new process: a child of a process inherits the parent's
/// group, and a program started by the kernel shell (no parent process) starts
/// its own group with its pid.
pub fn child_pgid(parent_pgid: Option<u32>, pid: u32) -> u32 {
    match parent_pgid {
        Some(pgid) if pgid != 0 => pgid,
        _ => pid,
    }
}

pub fn wait_options_valid(options: u64) -> bool {
    options & !(WNOHANG | WUNTRACED) == 0
}

/// True when a stopped child should produce a WUNTRACED wait result now.
pub fn should_report_stop(stopped: bool, wuntraced: bool, already_reported: bool) -> bool {
    stopped && wuntraced && !already_reported
}

/// Linux wait status for an exit or a terminating signal.
pub fn wait_status_exited(code: i32, term_signal: u32) -> u32 {
    if term_signal != 0 {
        term_signal & 0x7f
    } else {
        ((code as u32) & 0xff) << 8
    }
}

/// Linux wait status for a stopped child: stop signal in the high byte and
/// 0x7f in the low byte.
pub fn wait_status_stopped(signal: u32) -> u32 {
    ((signal & 0xff) << 8) | 0x7f
}

/// Linux wait status for a continued child.
pub fn wait_status_continued() -> u32 {
    0xffff
}

pub fn wait_status_is_stopped(status: u32) -> bool {
    status & 0xff == 0x7f
}

pub fn wait_status_is_continued(status: u32) -> bool {
    status == wait_status_continued()
}

pub fn wait_status_is_signaled(status: u32) -> bool {
    let signal = status & 0x7f;
    signal != 0 && signal != 0x7f
}

pub fn wait_status_is_exited(status: u32) -> bool {
    status & 0x7f == 0
}

pub fn wait_status_signal(status: u32) -> u32 {
    status & 0x7f
}

pub fn wait_status_stop_signal(status: u32) -> u32 {
    (status >> 8) & 0xff
}

pub fn wait_status_exit_code(status: u32) -> i32 {
    ((status >> 8) & 0xff) as i32
}

/// Text a shell shows when a job finishes from a wait status.
pub fn finish_event(status: u32) -> String {
    if wait_status_is_stopped(status) {
        return String::from("Stopped");
    }
    if wait_status_is_continued(status) {
        return String::from("Running");
    }
    if wait_status_is_signaled(status) {
        return format!("Terminated (signal {})", wait_status_signal(status));
    }
    let code = wait_status_exit_code(status);
    if code == 0 {
        String::from("Done")
    } else {
        format!("Done (exit {})", code)
    }
}

/// Split a trailing shell `&` from a command line. A trailing `&` is the
/// background operator with or without a space before it; `a&b` stays part of
/// the command because the marker is not at the end.
pub fn split_background(text: &str) -> (&str, bool) {
    let trimmed = text.trim();
    if let Some(body) = trimmed.strip_suffix('&') {
        return (body.trim_end(), true);
    }
    (trimmed, false)
}

/// Parse `%n` into a job number. Job numbers start at 1.
pub fn parse_job_spec(spec: &str) -> Option<usize> {
    let digits = spec.strip_prefix('%')?;
    if digits.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for byte in digits.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as usize)?;
    }
    (value > 0).then_some(value)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobState {
    Running,
    Stopped,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Running => "Running",
            JobState::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub number: usize,
    pub pid: u32,
    pub pgid: u32,
    pub state: JobState,
    pub command: String,
}

pub struct JobTable {
    jobs: [Option<Job>; MAX_JOBS],
}

impl JobTable {
    pub const fn new() -> Self {
        Self {
            jobs: [const { None }; MAX_JOBS],
        }
    }

    /// Add a job with the lowest free positive job number.
    pub fn add(&mut self, pid: u32, pgid: u32, command: &str) -> Option<usize> {
        let number = (1..=MAX_JOBS).find(|number| {
            self.jobs
                .iter()
                .all(|slot| slot.as_ref().map(|job| job.number) != Some(*number))
        })?;
        let slot = self.jobs.iter_mut().find(|slot| slot.is_none())?;
        *slot = Some(Job {
            number,
            pid,
            pgid,
            state: JobState::Running,
            command: String::from(command),
        });
        Some(number)
    }

    pub fn remove(&mut self, number: usize) -> Option<Job> {
        let slot = self
            .jobs
            .iter_mut()
            .find(|slot| slot.as_ref().map(|job| job.number) == Some(number))?;
        slot.take()
    }

    pub fn find(&self, number: usize) -> Option<&Job> {
        self.jobs
            .iter()
            .filter_map(|slot| slot.as_ref())
            .find(|job| job.number == number)
    }

    pub fn find_mut(&mut self, number: usize) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .filter_map(|slot| slot.as_mut())
            .find(|job| job.number == number)
    }

    pub fn find_pid_mut(&mut self, pid: u32) -> Option<&mut Job> {
        self.jobs
            .iter_mut()
            .filter_map(|slot| slot.as_mut())
            .find(|job| job.pid == pid)
    }

    pub fn count(&self) -> usize {
        self.jobs.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter_map(|slot| slot.as_ref())
    }
}

/// Line printed when a background job starts: job number, then pid.
pub fn format_started(number: usize, pid: u32) -> String {
    format!("[{}] {}", number, pid)
}

/// One `jobs` line. The current job (the most recent one) gets a `+`.
pub fn format_job(job: &Job, current: Option<usize>) -> String {
    let mark = if current == Some(job.number) { '+' } else { ' ' };
    format!(
        "[{}]{} {:<7} pid={} pgid={}  {}",
        job.number, mark, job.state.label(), job.pid, job.pgid, job.command
    )
}

/// Report line for a job that stopped, finished or was terminated.
pub fn format_event(job: &Job, event: &str) -> String {
    format!("[{}]+ {}  {}", job.number, event, job.command)
}

impl fmt::Debug for JobTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobTable").field("count", &self.count()).finish()
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
mod bridge {
    use super::*;
    use crate::{process, signals};

    /// Route a terminal control byte to the foreground process group. Returns
    /// `None` when the byte was consumed as a signal, or the byte itself when
    /// it should reach the reader (including Ctrl+C at the shell prompt).
    pub fn filter_byte(byte: u8) -> Option<u8> {
        if let Some(signal) = control_signal(byte) {
            let foreground = process::foreground_pgid();
            if foreground_signals_pgid(foreground) {
                signals::send_group_signal(foreground, signal);
                return None;
            }
        }
        Some(byte)
    }

    /// Check a terminal read for the process at `index`. A background process
    /// receives SIGTTIN for its group and must not consume input.
    pub fn terminal_read_allowed_for(index: usize) -> bool {
        let pgid = process::pgid(index);
        let foreground = process::foreground_pgid();
        if terminal_read_allowed(pgid, foreground) {
            return true;
        }
        signals::send_group_signal(pgid, SIGTTIN);
        false
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub use bridge::{filter_byte, terminal_read_allowed_for};
