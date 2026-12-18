// Job control for the kernel shell: job table, foreground wait, background
// reaping, and the jobs / fg / bg builtins.

use crate::jobctl::{self, JobState, JobTable, MAX_JOBS};

static mut JOB_TABLE: JobTable = JobTable::new();

fn job_table() -> &'static mut JobTable {
    // SAFETY: only the kernel shell thread touches the job table.
    unsafe { &mut *core::ptr::addr_of_mut!(JOB_TABLE) }
}

fn job_table_has_room() -> bool {
    if job_table().count() >= MAX_JOBS {
        crate::kprintln!("[angel] job table full ({} jobs)", MAX_JOBS);
        return false;
    }
    true
}

fn current_job_number() -> Option<usize> {
    job_table().iter().map(|job| job.number).max()
}

/// Register a freshly spawned program as a job and, for a background job,
/// print its job number and pid. The foreground group was already set by the
/// spawn path before the process could run.
fn track_job(pid: u32, foreground: bool, command_line: &str) -> Option<usize> {
    let pgid = process::index_for_pid(pid)
        .map(process::pgid)
        .unwrap_or(pid);
    let number = job_table().add(pid, pgid, command_line)?;
    if !foreground {
        crate::kprintln!("{}", jobctl::format_started(number, pid));
    }
    Some(number)
}

enum ForegroundResult {
    Exited(u32),
    Stopped,
}

/// Wait for a foreground job with WUNTRACED semantics. On a stop the job stays
/// in the table in Stopped state and the shell takes the terminal back; on an
/// exit the job is removed silently (a foreground shell does not print Done).
fn wait_foreground_job(number: usize, pid: u32) -> ForegroundResult {
    let (waited, status) = process::wait_job_status(pid, jobctl::WUNTRACED);
    if waited <= 0 {
        job_table().remove(number);
        process::set_foreground_pgid(jobctl::SHELL_PGID);
        return ForegroundResult::Exited(jobctl::wait_status_exited(-1, jobctl::SIGKILL));
    }
    if jobctl::wait_status_is_stopped(status) {
        let mut line = None;
        if let Some(job) = job_table().find_mut(number) {
            job.state = JobState::Stopped;
            line = Some(jobctl::format_event(job, "Stopped"));
        }
        process::set_foreground_pgid(jobctl::SHELL_PGID);
        if let Some(line) = line {
            crate::kprintln!("{}", line);
        }
        ForegroundResult::Stopped
    } else {
        job_table().remove(number);
        process::set_foreground_pgid(jobctl::SHELL_PGID);
        ForegroundResult::Exited(status)
    }
}

fn exit_code_text(status: u32) -> i32 {
    if jobctl::wait_status_is_exited(status) {
        jobctl::wait_status_exit_code(status)
    } else if jobctl::wait_status_is_signaled(status) {
        128 + jobctl::wait_status_signal(status) as i32
    } else {
        -1
    }
}

fn foreground_success(status: u32) -> bool {
    jobctl::wait_status_is_exited(status) && jobctl::wait_status_exit_code(status) == 0
}

fn report_exit(name: &str, status: u32) {
    if !foreground_success(status) {
        crate::kprintln!("  user        '{}' exited with status {}", name, exit_code_text(status));
    }
}

/// Reap background jobs and report finished or newly stopped ones. When
/// `with_newline` is set (called from the line editor) a newline is printed
/// before the first report so the current prompt line stays readable.
fn background_tick(with_newline: bool) -> bool {
    if job_table().is_empty() {
        return false;
    }
    let snapshot: alloc::vec::Vec<(usize, u32)> = job_table()
        .iter()
        .map(|job| (job.number, job.pid))
        .collect();
    let mut lines: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    let mut finished: alloc::vec::Vec<(usize, u32)> = alloc::vec::Vec::new();
    for (number, pid) in snapshot {
        let (waited, status) =
            process::wait4_call(0, pid as i64, jobctl::WNOHANG | jobctl::WUNTRACED);
        if waited <= 0 {
            continue;
        }
        if jobctl::wait_status_is_stopped(status) {
            if let Some(job) = job_table().find_mut(number) {
                let changed = job.state != JobState::Stopped;
                job.state = JobState::Stopped;
                if changed {
                    lines.push(jobctl::format_event(job, "Stopped"));
                }
            }
        } else {
            finished.push((number, status));
        }
    }
    for (number, status) in finished {
        if let Some(job) = job_table().remove(number) {
            lines.push(jobctl::format_event(&job, &jobctl::finish_event(status)));
        }
    }
    if lines.is_empty() {
        return false;
    }
    if with_newline {
        serial::write_str("\n");
    }
    for line in lines {
        crate::kprintln!("{}", line);
    }
    true
}

/// Give ready background jobs a few timer ticks to run and deliver pending
/// signals before the next prompt is printed.
fn settle_background_jobs() {
    if job_table().is_empty() {
        return;
    }
    for _ in 0..6 {
        interrupts::idle();
    }
}

fn command_user_run(args: &[&str], background: bool, command_line: &str) {
    if !job_table_has_room() {
        crate::kprintln!("[user] {} FAIL", args.get(1).copied().unwrap_or("hello"));
        return;
    }
    let name = args.get(1).copied().unwrap_or("hello");
    let account = users::shell_account();
    let foreground = !background;
    let spawned = if matches!(name, "ush" | "shell") {
        // ush has no chdir or account lookup. Pass the login prompt as text.
        let line = alloc::format!("{}", prompt(&account, &mut [0; vfs::PATH_MAX], true));
        if shell_ref().show_banner {
            crate::kprint!("{}", ui::Banner(VERSION, "angel-ush: ring 3"));
        }
        let argv: [&[u8]; 3] = [name.as_bytes(), line.as_bytes(), VERSION.as_bytes()];
        user::spawn_job_as(name, account.uid, account.gid, &argv, &[], foreground)
    } else {
        user::spawn_job_as(name, account.uid, account.gid, &[], &[], foreground)
    };
    let Some(pid) = spawned else {
        crate::kprintln!(
            "  user        '{}' rejected (unknown name, malformed ELF or out of memory)",
            name
        );
        crate::kprintln!("[user] {} {}", name, status(false));
        return;
    };
    let Some(number) = track_job(pid, foreground, command_line) else {
        return;
    };
    if background {
        return;
    }
    match wait_foreground_job(number, pid) {
        ForegroundResult::Stopped => {}
        ForegroundResult::Exited(exit) => {
            report_exit(name, exit);
            crate::kprintln!("[user] {} {}", name, status(foreground_success(exit)));
        }
    }
}

fn command_run_job(args: &[&str], background: bool, command_line: &str) -> Option<i64> {
    let name = args.first().copied().unwrap_or("");
    if name.is_empty() {
        crate::kprintln!("[run] usage      run <name> [args...]  (boot-volume ELF, built-in image or VFS path)");
        return None;
    }
    if !job_table_has_room() {
        return None;
    }
    let account = users::shell_account();
    let foreground = !background;
    let pid = match user::spawn_command_job(name, &args[1..], account.uid, account.gid, foreground) {
        Ok(pid) => pid,
        Err(code) => return Some(code),
    };
    let Some(number) = track_job(pid, foreground, command_line) else {
        return None;
    };
    if background {
        return None;
    }
    match wait_foreground_job(number, pid) {
        ForegroundResult::Stopped => None,
        ForegroundResult::Exited(exit) => {
            let code = exit_code_text(exit);
            crate::kprintln!("[run] {} pid {} exit status {}", name, pid, code);
            Some(i64::from(code))
        }
    }
}

fn command_linux_job(args: &[&str], background: bool, command_line: &str) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[linux] usage     linux-run <path> [--osabi-none-linux] [args...]");
        crate::kprintln!("[linux] note      OSABI 3 is Linux; ELFOSABI_NONE needs --osabi-none-linux");
        return;
    };
    if !job_table_has_room() {
        crate::kprintln!("[linux] {} {}", path, status(false));
        return;
    }
    let mut osabi_none_linux = false;
    let mut argv: Vec<&[u8]> = Vec::with_capacity(args.len());
    argv.push(path.as_bytes());
    for argument in args.iter().skip(1) {
        if *argument == crate::elf::OSABI_NONE_LINUX_MARKER {
            osabi_none_linux = true;
        } else {
            argv.push(argument.as_bytes());
        }
    }
    let account = users::shell_account();
    let foreground = !background;
    let pid = match crate::user::spawn_linux_job(
        path,
        account.uid,
        account.gid,
        &argv,
        &[],
        osabi_none_linux,
        foreground,
    ) {
        Ok(pid) => pid,
        Err(message) => {
            crate::kprintln!("{}", message);
            crate::kprintln!("[linux] {} non-zero exit", path);
            return;
        }
    };
    let Some(number) = track_job(pid, foreground, command_line) else {
        return;
    };
    if background {
        return;
    }
    match wait_foreground_job(number, pid) {
        ForegroundResult::Stopped => {}
        ForegroundResult::Exited(exit) => {
            if !foreground_success(exit) {
                crate::kprintln!(
                    "[linux] '{}' exited with status {}",
                    path,
                    exit_code_text(exit)
                );
                crate::kprintln!("[linux] {} non-zero exit", path);
            } else {
                crate::kprintln!("[linux] {} PASS", path);
            }
        }
    }
}

fn command_installed_job(
    path: &str,
    name: &str,
    args: &[&str],
    background: bool,
    command_line: &str,
) {
    if !job_table_has_room() {
        return;
    }
    let mut argv: Vec<&[u8]> = Vec::with_capacity(args.len() + 1);
    argv.push(name.as_bytes());
    for argument in args {
        argv.push(argument.as_bytes());
    }
    let foreground = !background;
    let pid = match user::spawn_file_job(
        path,
        name,
        users::shell_uid(),
        users::shell_gid(),
        &argv,
        &[],
        foreground,
    ) {
        Ok(pid) => pid,
        Err(message) => {
            crate::kprintln!("{}", message);
            return;
        }
    };
    let Some(number) = track_job(pid, foreground, command_line) else {
        return;
    };
    if background {
        return;
    }
    match wait_foreground_job(number, pid) {
        ForegroundResult::Stopped => {}
        ForegroundResult::Exited(exit) => report_exit(name, exit),
    }
}

fn command_jobs() {
    let current = current_job_number();
    let mut numbers: Vec<usize> = job_table().iter().map(|job| job.number).collect();
    numbers.sort_unstable();
    for number in numbers {
        if let Some(job) = job_table().find(number) {
            crate::kprintln!("{}", jobctl::format_job(job, current));
        }
    }
}

fn command_fg(args: &[&str]) {
    let Some(spec) = args.first().copied() else {
        crate::kprintln!("[fg] usage       fg %n");
        return;
    };
    let Some(number) = jobctl::parse_job_spec(spec) else {
        crate::kprintln!("[fg] error       invalid job spec '{}'", spec);
        return;
    };
    let Some(job) = job_table().find(number) else {
        crate::kprintln!("[fg] no such job %{}", number);
        return;
    };
    let (pid, pgid) = (job.pid, job.pgid);
    process::set_foreground_pgid(pgid);
    if let Some(job) = job_table().find_mut(number) {
        job.state = JobState::Running;
    }
    crate::signals::send_group_signal(pgid, jobctl::SIGCONT);
    let _ = wait_foreground_job(number, pid);
}

fn command_bg(args: &[&str]) {
    let Some(spec) = args.first().copied() else {
        crate::kprintln!("[bg] usage       bg %n");
        return;
    };
    let Some(number) = jobctl::parse_job_spec(spec) else {
        crate::kprintln!("[bg] error       invalid job spec '{}'", spec);
        return;
    };
    let Some(job) = job_table().find_mut(number) else {
        crate::kprintln!("[bg] no such job %{}", number);
        return;
    };
    let pgid = job.pgid;
    let command = job.command.clone();
    job.state = JobState::Running;
    crate::signals::send_group_signal(pgid, jobctl::SIGCONT);
    crate::kprintln!("[{}]+ {} &", number, command);
}
