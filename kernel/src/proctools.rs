//! ANGEL PROCTOOLS — `ps`, `top`, `kill` and `killall`.
//!
//! The user has to be able to see what runs on the machine and stop a program,
//! the way `ps`, `top` and `kill` work elsewhere. This module owns that: the
//! listing, the column widths, the permission rules and the wording of every
//! refusal.
//!
//! # Shape
//!
//! The part above the `bridge` module is pure: it takes rows of plain data and
//! writes text into a `core::fmt::Write` sink. It never reads the process
//! table, the scheduler or the screen, so `tests/process_tools.rs` compiles it
//! on the host with `rustc --test` and checks the table, the order, the
//! permission rules and the summary without a boot.
//!
//! The `bridge` module is the kernel side and exists only for the kernel
//! targets: it copies the process table and the scheduler threads into rows,
//! calls the shell's account for the caller identity, hands the kill request to
//! `process` and draws `top` through the terminal widget with a single-snapshot
//! fallback when there is no screen.
//!
//! # What a stop means
//!
//! `kill` records a request in the process table. The scheduler reaches the
//! target thread at its next timer tick, even if it was asleep, and the thread
//! leaves through the normal exit path. The process lands in state `stop`, its
//! address space is destroyed by the idle reaper, and `ps` shows the entry in
//! `stop` until the table needs the slot for a new process.

use alloc::string::String;
use core::fmt::{self, Write};

/// pid of the first process: the init service supervisor. It cannot be stopped.
pub const PID_INIT: u32 = 1;

/// uid of root, which may stop any process.
pub const UID_ROOT: u32 = 0;

/// One page of memory, in bytes. Used for the free-memory line.
pub const PAGE_BYTES: u64 = 4096;

/// Rows one listing may hold.
pub const MAX_ROWS: usize = 96;

/// Exit code of a stop request without `-9`.
pub const EXIT_STOP: i32 = -15;

/// Exit code of a forced stop (`kill -9`).
pub const EXIT_FORCED: i32 = -9;

// Process states, in the numbers `process` uses. The bridge checks the two sets
// against each other at compile time.
pub const PROC_RUNNING: u8 = 1;
pub const PROC_ZOMBIE: u8 = 2;
pub const PROC_STOPPED: u8 = 3;

// Scheduler thread states, in the numbers `sched` uses.
pub const THREAD_READY: u8 = 0;
pub const THREAD_RUNNING: u8 = 1;
pub const THREAD_DEAD: u8 = 2;

/// Column heading of the state of a process.
pub fn process_state_label(state: u8) -> &'static str {
    match state {
        PROC_RUNNING => "run",
        PROC_ZOMBIE => "zombie",
        PROC_STOPPED => "stop",
        _ => "free",
    }
}

/// Column heading of the state of a kernel thread.
pub fn thread_state_label(state: u8) -> &'static str {
    match state {
        THREAD_READY => "ready",
        THREAD_RUNNING => "run",
        THREAD_DEAD => "dead",
        _ => "block",
    }
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// Where a row comes from. Processes come first in every listing, because they
/// are the things a user may stop; kernel threads follow them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Process,
    KernelThread,
}

/// One line of the listing.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    /// Process pid, or the scheduler thread id for a kernel thread.
    pub pid: u32,
    /// Account name of the owner, or `kernel`.
    pub user: String,
    /// `run`, `stop`, `zombie`, `ready`, `block` or `dead`.
    pub state: &'static str,
    /// CPU time in milliseconds. Kernel threads are not measured, so they show
    /// a dash instead of a made-up number.
    pub cpu_ms: Option<u64>,
    /// Process name, or the kernel thread name.
    pub name: String,
    pub kind: Kind,
}

impl Row {
    /// A process row.
    pub fn process(pid: u32, user: &str, state: u8, cpu_ms: u64, name: &str) -> Row {
        Row {
            pid,
            user: String::from(user),
            state: process_state_label(state),
            cpu_ms: Some(cpu_ms),
            name: String::from(name),
            kind: Kind::Process,
        }
    }

    /// A kernel thread row. The id is the scheduler thread id.
    pub fn kernel(id: u64, state: u8, name: &str) -> Row {
        Row {
            pid: id as u32,
            user: String::from("kernel"),
            state: thread_state_label(state),
            cpu_ms: None,
            name: String::from(name),
            kind: Kind::KernelThread,
        }
    }
}

/// CPU time as `m:ss.mmm`, the shape `ps` prints.
pub struct CpuTime(pub u64);

impl fmt::Display for CpuTime {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        let minutes = self.0 / 60_000;
        let seconds = (self.0 / 1_000) % 60;
        let millis = self.0 % 1_000;
        write!(sink, "{}:{:02}.{:03}", minutes, seconds, millis)
    }
}

/// The CPU column: a time, or a dash for a thread the kernel does not measure.
struct CpuCell(Option<u64>);

impl fmt::Display for CpuCell {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(milliseconds) => write!(sink, "{}", CpuTime(milliseconds)),
            None => sink.write_char('-'),
        }
    }
}

/// Uptime as `h:mm:ss`.
pub struct Clock(pub u64);

impl fmt::Display for Clock {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hours = self.0 / 3_600_000;
        let minutes = (self.0 / 60_000) % 60;
        let seconds = (self.0 / 1_000) % 60;
        write!(sink, "{}:{:02}:{:02}", hours, minutes, seconds)
    }
}

fn digits(value: u32) -> usize {
    let mut value = value;
    let mut count = 1;
    while value >= 10 {
        value /= 10;
        count += 1;
    }
    count
}

fn cpu_cell_width(cpu_ms: Option<u64>) -> usize {
    match cpu_ms {
        Some(milliseconds) => digits((milliseconds / 60_000) as u32) + 7,
        None => 1,
    }
}

/// Account name for a uid: `root` for 0, `angel` for 1000, `uidN` otherwise.
/// The bridge asks the account store first and only falls back to this.
pub fn user_label<'a>(uid: u32, buffer: &'a mut [u8; 16]) -> &'a str {
    match uid {
        UID_ROOT => "root",
        1000 => "angel",
        _ => {
            let mut cursor = buffer.len();
            let mut value = uid;
            loop {
                cursor -= 1;
                buffer[cursor] = b'0' + (value % 10) as u8;
                value /= 10;
                if value == 0 {
                    break;
                }
            }
            cursor -= 3;
            buffer[cursor..cursor + 3].copy_from_slice(b"uid");
            core::str::from_utf8(&buffer[cursor..]).unwrap_or("?")
        }
    }
}

/// Order of two rows: processes before kernel threads, then by pid.
fn compare(left: &Row, right: &Row) -> core::cmp::Ordering {
    let left_group = match left.kind {
        Kind::Process => 0u8,
        Kind::KernelThread => 1,
    };
    let right_group = match right.kind {
        Kind::Process => 0u8,
        Kind::KernelThread => 1,
    };
    left_group.cmp(&right_group).then(left.pid.cmp(&right.pid))
}

/// How many rows a listing printed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Table {
    pub rows: usize,
    pub kernel_rows: usize,
}

impl Table {
    pub fn processes(&self) -> usize {
        self.rows - self.kernel_rows
    }
}

/// Write the header, the rule and every row, sorted by pid.
///
/// The header names every column. The widths come from the data, so a long user
/// name or a process that has run for an hour does not push the columns apart.
/// Kernel threads are left out unless `show_kernel` is set.
pub fn write_table(
    rows: &[Row],
    show_kernel: bool,
    sink: &mut dyn Write,
) -> Result<Table, fmt::Error> {
    let mut order = [0usize; MAX_ROWS];
    let mut count = 0usize;
    let mut kernel_rows = 0usize;
    for (index, row) in rows.iter().enumerate() {
        if row.kind == Kind::KernelThread {
            if !show_kernel {
                continue;
            }
            kernel_rows += 1;
        }
        if count == order.len() {
            break;
        }
        order[count] = index;
        count += 1;
    }
    let order = &mut order[..count];
    order.sort_unstable_by(|left, right| compare(&rows[*left], &rows[*right]));

    let mut pid_width = 3; // "PID"
    let mut user_width = 4; // "USER"
    let mut state_width = 5; // "STATE"
    let mut cpu_width = 3; // "CPU"
    for index in order.iter() {
        let row = &rows[*index];
        pid_width = pid_width.max(digits(row.pid));
        user_width = user_width.max(row.user.len());
        state_width = state_width.max(row.state.len());
        cpu_width = cpu_width.max(cpu_cell_width(row.cpu_ms));
    }

    writeln!(
        sink,
        "{:>pw$} {:<uw$} {:<sw$} {:<cw$} {}",
        "PID",
        "USER",
        "STATE",
        "CPU",
        "COMMAND",
        pw = pid_width,
        uw = user_width,
        sw = state_width,
        cw = cpu_width
    )?;
    let rule = pid_width + user_width + state_width + cpu_width + "COMMAND".len() + 4;
    for _ in 0..rule {
        sink.write_char('-')?;
    }
    sink.write_char('\n')?;

    for index in order.iter() {
        let row = &rows[*index];
        writeln!(
            sink,
            "{:>pw$} {:<uw$} {:<sw$} {:<cw$} {}",
            row.pid,
            row.user,
            row.state,
            CpuCell(row.cpu_ms),
            row.name,
            pw = pid_width,
            uw = user_width,
            sw = state_width,
            cw = cpu_width
        )?;
    }

    Ok(Table {
        rows: count,
        kernel_rows,
    })
}

// ---------------------------------------------------------------------------
// Kill policy
// ---------------------------------------------------------------------------

/// What a `kill` would act on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target<'a> {
    /// A process in the process table.
    Process {
        pid: u32,
        uid: u32,
        state: u8,
        name: &'a str,
    },
    /// A kernel thread, which has an id but no pid.
    KernelThread { id: u64, name: &'a str },
    /// No process and no kernel thread with that number.
    Missing,
}

/// Why a stop request was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal<'a> {
    /// Nothing with that number exists.
    NoSuchProcess,
    /// pid 1 is the init supervisor. Nobody stops it, root included.
    PidOne,
    /// Kernel threads cannot be stopped.
    KernelThread(&'a str),
    /// The process belongs to another account and the caller is not root.
    NotOwner {
        name: &'a str,
        owner: u32,
        caller: u32,
    },
    /// The process already exited and waits for its entry to be reused.
    AlreadyExited(&'a str),
}

/// The one answer a caller needs: the stop request may be recorded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Stop,
}

/// The permission rules of `kill`, in one place.
///
/// Root may stop any process; every other account only its own. pid 1 and every
/// kernel thread are refused for everybody.
pub fn decide<'a>(caller_uid: u32, target: &Target<'a>) -> Result<Verdict, Refusal<'a>> {
    match *target {
        Target::Missing => Err(Refusal::NoSuchProcess),
        Target::KernelThread { name, .. } => Err(Refusal::KernelThread(name)),
        Target::Process {
            pid,
            uid,
            state,
            name,
        } => {
            if state == PROC_STOPPED || state == PROC_ZOMBIE {
                Err(Refusal::AlreadyExited(name))
            } else if pid == PID_INIT {
                Err(Refusal::PidOne)
            } else if caller_uid != UID_ROOT && caller_uid != uid {
                Err(Refusal::NotOwner {
                    name,
                    owner: uid,
                    caller: caller_uid,
                })
            } else {
                Ok(Verdict::Stop)
            }
        }
    }
}

/// Write the one line the shell shows when a stop request is refused.
pub fn write_refusal(refusal: &Refusal<'_>, sink: &mut dyn Write) -> fmt::Result {
    match *refusal {
        Refusal::NoSuchProcess => writeln!(sink, "angel: no such process"),
        Refusal::PidOne => writeln!(
            sink,
            "angel: pid 1 is the init supervisor; it cannot be stopped"
        ),
        Refusal::KernelThread(name) => writeln!(
            sink,
            "angel: '{}' is a kernel thread; kernel threads cannot be stopped",
            name
        ),
        Refusal::NotOwner {
            name,
            owner,
            caller,
        } => writeln!(
            sink,
            "angel: not allowed: '{}' belongs to uid {}, you are uid {}; use fly to become root",
            name, owner, caller
        ),
        Refusal::AlreadyExited(name) => writeln!(sink, "angel: '{}' already exited", name),
    }
}

// ---------------------------------------------------------------------------
// The stop state machine
// ---------------------------------------------------------------------------

/// A stop may be recorded only for a process that still runs.
pub fn may_request(state: u8) -> bool {
    state == PROC_RUNNING
}

/// The exit code a stop request leaves behind.
pub fn stop_code(forced: bool) -> i32 {
    if forced {
        EXIT_FORCED
    } else {
        EXIT_STOP
    }
}

/// The state a process lands in when its thread reaches the stop point.
pub fn stopped_state() -> u8 {
    PROC_STOPPED
}

/// A child that reached `stop` is finished from the parent's point of view, so
/// a waiting parent gets its exit code back instead of waiting for a zombie.
pub fn wait_finished(state: u8) -> bool {
    state == PROC_ZOMBIE || state == PROC_STOPPED
}

/// Only a zombie frees its slot on the parent's wait. A stopped entry stays in
/// the table so `ps` can show it; a new process takes the slot only when the
/// table is full.
pub fn wait_releases(state: u8) -> bool {
    state == PROC_ZOMBIE
}

// ---------------------------------------------------------------------------
// killall
// ---------------------------------------------------------------------------

/// What one `killall` did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct KillAllReport {
    /// Processes with that name.
    pub matched: usize,
    /// Processes the request actually stopped.
    pub stopped: usize,
    /// Processes with that name the caller may not stop, and kernel threads.
    pub refused: usize,
}

/// Stop every process with this exact name that the caller may stop.
///
/// `stop` is the kernel's own request: it returns true when the request was
/// recorded. The report counts what happened, so the shell can say how many
/// processes it stopped.
pub fn killall(
    caller_uid: u32,
    name: &str,
    targets: &[Target<'_>],
    stop: &mut dyn FnMut(u32) -> bool,
) -> KillAllReport {
    let mut report = KillAllReport::default();
    for target in targets {
        let matches = match target {
            Target::Process {
                name: target_name, ..
            } => *target_name == name,
            Target::KernelThread {
                name: target_name, ..
            } => *target_name == name,
            Target::Missing => false,
        };
        if !matches {
            continue;
        }
        report.matched += 1;
        match decide(caller_uid, target) {
            Ok(_) => {
                let pid = match target {
                    Target::Process { pid, .. } => *pid,
                    _ => 0,
                };
                if stop(pid) {
                    report.stopped += 1;
                } else {
                    report.refused += 1;
                }
            }
            Err(_) => report.refused += 1,
        }
    }
    report
}

/// Write the result line of `killall`.
pub fn write_killall_report(
    name: &str,
    report: &KillAllReport,
    sink: &mut dyn Write,
) -> fmt::Result {
    if report.stopped > 0 {
        write!(
            sink,
            "[killall] stopped {} process(es) named '{}'",
            report.stopped, name
        )?;
        if report.refused > 0 {
            write!(sink, ", {} refused", report.refused)?;
        }
        sink.write_char('\n')
    } else if report.matched > 0 {
        writeln!(
            sink,
            "[killall] stopped 0 processes named '{}' ({} refused)",
            name, report.refused
        )
    } else {
        writeln!(
            sink,
            "[killall] stopped 0 processes: nothing is named '{}'",
            name
        )
    }
}

// ---------------------------------------------------------------------------
// top
// ---------------------------------------------------------------------------

/// The state `top` shows above the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Summary {
    pub uptime_ms: u64,
    pub processes: usize,
    /// Runnable threads, ready and running, as the scheduler counts them.
    pub load: u32,
    pub free_frames: u64,
}

impl Summary {
    pub fn free_bytes(&self) -> u64 {
        self.free_frames.saturating_mul(PAGE_BYTES)
    }

    pub fn free_mib(&self) -> u64 {
        self.free_bytes() / (1024 * 1024)
    }
}

/// The summary line: uptime, process count, load and free memory.
pub fn write_summary(summary: &Summary, sink: &mut dyn Write) -> fmt::Result {
    writeln!(
        sink,
        "[top] uptime {} | processes {} | load {} | free memory {} MiB",
        Clock(summary.uptime_ms),
        summary.processes,
        summary.load,
        summary.free_mib()
    )
}

/// One full `top` frame: the summary, the table and the hint.
pub fn write_frame(
    rows: &[Row],
    show_kernel: bool,
    summary: &Summary,
    sink: &mut dyn Write,
) -> Result<Table, fmt::Error> {
    write_summary(summary, sink)?;
    sink.write_char('\n')?;
    let table = write_table(rows, show_kernel, sink)?;
    sink.write_char('\n')?;
    sink.write_str("[top] press any key to stop\n")?;
    Ok(table)
}

/// The frame `top` prints when the screen cannot be redrawn: one snapshot, and
/// a line that says why it is only one.
pub fn write_top_fallback(
    reason: &str,
    rows: &[Row],
    show_kernel: bool,
    summary: &Summary,
    sink: &mut dyn Write,
) -> Result<Table, fmt::Error> {
    writeln!(
        sink,
        "[top] no screen to redraw on ({}); one snapshot follows",
        reason
    )?;
    write_frame(rows, show_kernel, summary, sink)
}

// ---------------------------------------------------------------------------
// Kernel side
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "none", target_os = "uefi"))]
mod bridge {
    use super::*;
    use alloc::string::String;
    use alloc::vec::Vec;
    use core::fmt::Write;

    use crate::{input, interrupts, memmap, process, sched, users};

    // The two modules keep their own state numbers; a change in either one has
    // to be a compile error here, not a wrong label in `ps`.
    const _: () = assert!(PROC_RUNNING == process::RUNNING);
    const _: () = assert!(PROC_ZOMBIE == process::ZOMBIE);
    const _: () = assert!(PROC_STOPPED == process::STOPPED);
    const _: () = assert!(THREAD_READY == sched::STATE_READY);
    const _: () = assert!(THREAD_RUNNING == sched::STATE_RUNNING);
    const _: () = assert!(THREAD_DEAD == sched::STATE_DEAD);

    /// One `top` frame per second.
    const TOP_INTERVAL_MS: u64 = 1000;

    /// Upper bound on frames without a key, so a machine whose input is dead
    /// still reaches a prompt again. Ten minutes at one frame a second.
    const TOP_MAX_FRAMES: u32 = 600;

    struct Console;

    impl fmt::Write for Console {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            crate::serial::write_str(text);
            Ok(())
        }
    }

    fn text(bytes: &[u8; 16]) -> String {
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(bytes.len());
        match core::str::from_utf8(&bytes[..end]) {
            Ok(name) => String::from(name),
            Err(_) => String::from("?"),
        }
    }

    fn user_text(uid: u32) -> String {
        if let Some(account) = users::lookup_uid(uid) {
            return String::from(account.name());
        }
        let mut buffer = [0u8; 16];
        String::from(user_label(uid, &mut buffer))
    }

    /// The process table and, with `show_kernel`, the scheduler threads.
    fn snapshot(show_kernel: bool) -> (Vec<Row>, usize) {
        let hz = interrupts::tick_hz().max(1) as u64;
        let mut rows = Vec::new();
        let mut infos = [process::ToolInfo::EMPTY; process::MAX_PROCESSES];
        let count = process::tool_snapshot(&mut infos);
        for info in &infos[..count] {
            let cpu_ms = info.cpu_ticks.saturating_mul(1000) / hz;
            rows.push(Row {
                pid: info.pid,
                user: user_text(info.uid),
                state: process_state_label(info.state),
                cpu_ms: Some(cpu_ms),
                name: text(&info.name),
                kind: Kind::Process,
            });
        }
        let processes = count;
        if show_kernel {
            let mut threads = [sched::ThreadInfo::EMPTY; 64];
            let threads_count = sched::thread_info(&mut threads);
            for thread in &threads[..threads_count] {
                if thread.user {
                    // A user thread is already in the list as its process.
                    continue;
                }
                rows.push(Row {
                    pid: thread.id as u32,
                    user: String::from("kernel"),
                    state: thread_state_label(thread.state),
                    cpu_ms: None,
                    name: String::from(thread.name),
                    kind: Kind::KernelThread,
                });
            }
        }
        (rows, processes)
    }

    fn summary(processes: usize) -> Summary {
        let hz = interrupts::tick_hz().max(1) as u64;
        let memory = memmap::stats();
        Summary {
            uptime_ms: (interrupts::ticks() as u128 * 1000 / hz as u128) as u64,
            processes,
            load: sched::load(),
            free_frames: memory.frame_free as u64,
        }
    }

    /// `ps [-a]`: the process table, with kernel threads when `-a` is given.
    pub fn cmd_ps(args: &[&str]) {
        let show_kernel = args.iter().any(|arg| *arg == "-a" || *arg == "--all");
        let (rows, _processes) = snapshot(show_kernel);
        let memory = memmap::stats();
        let mut sink = Console;
        match write_table(&rows, show_kernel, &mut sink) {
            Ok(table) => {
                let _ = writeln!(
                    sink,
                    "[ps] {} process(es), {} kernel thread(s) | frames free {} of {}",
                    table.processes(),
                    table.kernel_rows,
                    memory.frame_free,
                    memory.frame_total
                );
                let _ = writeln!(
                    sink,
                    "[ps] kill <pid> stops a process; kill -9 <pid> forces it; ps -a adds kernel threads"
                );
            }
            Err(_) => {
                let _ = writeln!(sink, "[ps] the listing could not be written");
            }
        }
    }

    /// `top [-a]`: redraw the list every second until a key arrives.
    pub fn cmd_top(args: &[&str]) {
        let show_kernel = args.iter().any(|arg| *arg == "-a" || *arg == "--all");
        let mut frames = 0u32;
        loop {
            let (rows, processes) = snapshot(show_kernel);
            let summary = summary(processes);
            let mut text = String::new();
            if write_frame(&rows, show_kernel, &summary, &mut text).is_err() {
                let mut sink = Console;
                let _ = writeln!(sink, "[top] the frame could not be built");
                return;
            }
            match crate::terminal::platform::terminal() {
                Some(widget) => {
                    // Clear the grid, then write the frame into it: the widget
                    // paints only the damaged cells and presents one frame.
                    widget.feed(0x0C);
                    widget.write_str(&text);
                    crate::terminal::platform::flush();
                }
                None => {
                    let mut sink = Console;
                    let _ = write_top_fallback(
                        crate::terminal::platform::last_error(),
                        &rows,
                        show_kernel,
                        &summary,
                        &mut sink,
                    );
                    return;
                }
            }
            let mut waited = 0u64;
            while waited < TOP_INTERVAL_MS {
                if crate::serial::try_read().is_some() || input::try_read().is_some() {
                    return;
                }
                sched::sleep_ms(100);
                waited += 100;
            }
            frames += 1;
            if frames >= TOP_MAX_FRAMES {
                let mut sink = Console;
                let _ = writeln!(sink, "[top] stopped after {} frames without a key", frames);
                return;
            }
        }
    }

    fn target_of(pid: u32) -> (Target<'static>, Option<usize>) {
        if let Some(index) = process::index_for_pid(pid) {
            let uid = process::credentials(index)
                .map(|(uid, _)| uid)
                .unwrap_or(u32::MAX);
            return (
                Target::Process {
                    pid,
                    uid,
                    state: process::state(index),
                    name: process::name_of(index),
                },
                Some(index),
            );
        }
        if let Some(name) = sched::thread_name(pid as u64) {
            return (
                Target::KernelThread {
                    id: pid as u64,
                    name,
                },
                None,
            );
        }
        (Target::Missing, None)
    }

    /// `kill [-9] <pid>`: record a stop request for one process.
    pub fn cmd_kill(args: &[&str]) {
        let mut forced = false;
        let mut number: Option<u32> = None;
        for arg in args {
            if *arg == "-9" || *arg == "-KILL" || *arg == "--force" {
                forced = true;
            } else if let Ok(value) = arg.parse::<u32>() {
                number = Some(value);
            }
        }
        let mut sink = Console;
        let Some(pid) = number else {
            let _ = writeln!(
                sink,
                "[kill] usage      kill [-9] <pid>  (see ps for the pids)"
            );
            return;
        };
        let (target, index) = target_of(pid);
        match decide(users::shell_uid(), &target) {
            Err(refusal) => {
                let _ = write_refusal(&refusal, &mut sink);
            }
            Ok(_) => {
                let Some(index) = index else {
                    let _ = writeln!(sink, "[kill] pid {} is not a process", pid);
                    return;
                };
                if process::request_kill(index, forced) {
                    let _ = writeln!(
                        sink,
                        "[kill] pid {} '{}' stop requested (exit {}); it lands in state stop and its memory is released",
                        pid,
                        process::name_of(index),
                        stop_code(forced)
                    );
                } else {
                    let _ = writeln!(sink, "[kill] pid {} is no longer running", pid);
                }
            }
        }
    }

    /// `killall [-9] <name>`: stop every process of that name the caller may stop.
    pub fn cmd_killall(args: &[&str]) {
        let mut forced = false;
        let mut name: Option<&str> = None;
        for arg in args {
            if *arg == "-9" || *arg == "-KILL" || *arg == "--force" {
                forced = true;
            } else if name.is_none() {
                name = Some(*arg);
            }
        }
        let mut sink = Console;
        let Some(name) = name else {
            let _ = writeln!(
                sink,
                "[killall] usage   killall [-9] <name>  (see ps for the names)"
            );
            return;
        };

        let mut targets: Vec<Target<'_>> = Vec::new();
        let mut infos = [process::ToolInfo::EMPTY; process::MAX_PROCESSES];
        let count = process::tool_snapshot(&mut infos);
        for info in &infos[..count] {
            let process_name = match process::index_for_pid(info.pid) {
                Some(index) => process::name_of(index),
                None => "?",
            };
            targets.push(Target::Process {
                pid: info.pid,
                uid: info.uid,
                state: info.state,
                name: process_name,
            });
        }
        let mut threads = [sched::ThreadInfo::EMPTY; 64];
        let threads_count = sched::thread_info(&mut threads);
        for thread in &threads[..threads_count] {
            targets.push(Target::KernelThread {
                id: thread.id,
                name: thread.name,
            });
        }

        let mut stopped_now: Vec<u32> = Vec::new();
        let report = killall(users::shell_uid(), name, &targets, &mut |pid| {
            let stopped = process::request_kill_by_pid(pid, forced);
            if stopped {
                stopped_now.push(pid);
            }
            stopped
        });
        let _ = write_killall_report(name, &report, &mut sink);
        for pid in &stopped_now {
            let _ = writeln!(
                sink,
                "[killall] pid {} '{}' stop requested (exit {})",
                pid,
                name,
                stop_code(forced)
            );
        }
    }
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub use bridge::{cmd_kill, cmd_killall, cmd_ps, cmd_top};
