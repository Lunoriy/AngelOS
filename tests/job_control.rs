//! Host tests for `kernel/src/jobctl.rs`: process groups, foreground routing,
//! terminal control bytes, wait status encoding and the shell job table.
//!
//!   rustc --edition 2021 --test tests/job_control.rs -o build/job_control_test
//!   ./build/job_control_test

extern crate alloc;

#[path = "../kernel/src/jobctl.rs"]
mod jobctl;

use jobctl::*;

#[test]
fn shell_children_start_their_own_group_and_children_inherit_it() {
    assert_eq!(child_pgid(None, 7), 7);
    assert_eq!(child_pgid(Some(7), 8), 7);
    assert_eq!(child_pgid(Some(0), 9), 9);
    assert_eq!(SHELL_PGID, 0);
    assert_ne!(child_pgid(None, 7), SHELL_PGID);
}

#[test]
fn terminal_control_bytes_map_to_the_three_signals() {
    assert_eq!(control_signal(0x03), Some(SIGINT));
    assert_eq!(control_signal(0x1c), Some(SIGQUIT));
    assert_eq!(control_signal(0x1a), Some(SIGTSTP));
    assert_eq!(control_signal(b'a'), None);
    assert_eq!(control_signal(b'\r'), None);
    assert_eq!(control_signal(0x00), None);
}

#[test]
fn shell_group_never_receives_terminal_signals() {
    assert!(!foreground_signals_pgid(SHELL_PGID));
    assert!(foreground_signals_pgid(4));
}

#[test]
fn foreground_reads_are_allowed_and_background_reads_are_not() {
    assert!(terminal_read_allowed(5, 5));
    assert!(!terminal_read_allowed(5, 6));
    // A shell-prompt foreground (group 0) never lets a job read the terminal.
    assert!(!terminal_read_allowed(5, SHELL_PGID));
    assert!(!terminal_read_allowed(0, 0));
}

#[test]
fn wait_status_encodes_exit_and_terminating_signal() {
    assert_eq!(wait_status_exited(0, 0), 0);
    assert_eq!(wait_status_exited(42, 0), 42 << 8);
    assert_eq!(wait_status_exited(130, 0), 130 << 8);
    assert_eq!(wait_status_exited(0, SIGTERM), SIGTERM);
    assert_eq!(wait_status_exited(0, SIGKILL), SIGKILL);
    assert!(wait_status_is_exited(42 << 8));
    assert!(wait_status_is_signaled(SIGKILL));
    assert_eq!(wait_status_signal(SIGKILL), SIGKILL);
    assert_eq!(wait_status_exit_code(42 << 8), 42);
}

#[test]
fn wait_status_encodes_stopped_and_continued() {
    let stopped = wait_status_stopped(SIGTSTP);
    assert_eq!(stopped, (SIGTSTP << 8) | 0x7f);
    assert!(wait_status_is_stopped(stopped));
    assert!(wait_status_is_stopped(wait_status_stopped(SIGTTIN)));
    assert!(!wait_status_is_signaled(stopped));
    assert_eq!(wait_status_stop_signal(stopped), SIGTSTP);
    assert_eq!(wait_status_stop_signal(wait_status_stopped(SIGSTOP)), SIGSTOP);
    assert!(wait_status_is_continued(wait_status_continued()));
}

#[test]
fn wait_options_allow_wnohang_and_wuntraced_only() {
    assert!(wait_options_valid(0));
    assert!(wait_options_valid(WNOHANG));
    assert!(wait_options_valid(WUNTRACED));
    assert!(wait_options_valid(WNOHANG | WUNTRACED));
    assert!(!wait_options_valid(4));
    assert!(!wait_options_valid(8));
    assert!(!wait_options_valid(WUNTRACED | 16));
}

#[test]
fn stop_is_reported_once_with_wuntraced() {
    assert!(should_report_stop(true, true, false));
    assert!(!should_report_stop(true, true, true));
    assert!(!should_report_stop(true, false, false));
    assert!(!should_report_stop(false, true, false));
}

#[test]
fn job_numbers_start_at_one_and_reuse_the_lowest_free() {
    let mut table = JobTable::new();
    assert_eq!(table.count(), 0);
    assert_eq!(table.add(10, 10, "user run hello"), Some(1));
    assert_eq!(table.add(11, 11, "linux-run /system/bin/linux-probe"), Some(2));
    assert_eq!(table.count(), 2);
    let removed = table.remove(1).expect("job 1 must exist");
    assert_eq!(removed.pid, 10);
    assert_eq!(table.count(), 1);
    assert_eq!(table.add(12, 12, "user run info"), Some(1));
    assert_eq!(table.find(1).map(|job| job.pid), Some(12));
    assert_eq!(table.find(2).map(|job| job.pid), Some(11));
    assert!(table.find(3).is_none());
}

#[test]
fn job_table_tracks_state_and_lookup_by_pid() {
    let mut table = JobTable::new();
    let number = table.add(21, 21, "user run sleepyield").unwrap();
    {
        let job = table.find_mut(number).unwrap();
        assert_eq!(job.state, JobState::Running);
        job.state = JobState::Stopped;
    }
    assert_eq!(table.find(number).unwrap().state, JobState::Stopped);
    {
        let job = table.find_pid_mut(21).unwrap();
        job.state = JobState::Running;
    }
    assert_eq!(table.iter().next().unwrap().state, JobState::Running);
    assert_eq!(table.iter().count(), 1);
}

#[test]
fn job_table_is_bounded() {
    let mut table = JobTable::new();
    for index in 0..MAX_JOBS {
        assert_eq!(
            table.add(index as u32 + 1, index as u32 + 1, "job"),
            Some(index + 1)
        );
    }
    assert_eq!(table.count(), MAX_JOBS);
    assert_eq!(table.add(99, 99, "overflow"), None);
}

#[test]
fn job_spec_parser_accepts_percent_number_only() {
    assert_eq!(parse_job_spec("%1"), Some(1));
    assert_eq!(parse_job_spec("%12"), Some(12));
    assert_eq!(parse_job_spec("%0"), None);
    assert_eq!(parse_job_spec("%"), None);
    assert_eq!(parse_job_spec("1"), None);
    assert_eq!(parse_job_spec("%x"), None);
    assert_eq!(parse_job_spec("%-1"), None);
}

#[test]
fn job_lines_show_number_state_pid_and_group() {
    let mut table = JobTable::new();
    let number = table.add(42, 42, "user run hello").unwrap();
    assert_eq!(format_started(number, 42), "[1] 42");
    let job = table.find(number).unwrap();
    let line = format_job(job, Some(1));
    assert!(line.starts_with("[1]+ Running"), "line: {}", line);
    assert!(line.contains("pid=42"));
    assert!(line.contains("pgid=42"));
    assert!(line.contains("user run hello"));
    let other = format_job(job, None);
    assert!(other.starts_with("[1]  Running"), "line: {}", other);
    table.find_mut(number).unwrap().state = JobState::Stopped;
    let stopped = format_job(table.find(number).unwrap(), Some(1));
    assert!(stopped.contains("Stopped"), "line: {}", stopped);
}

#[test]
fn finish_event_names_exit_signal_and_stop() {
    assert_eq!(finish_event(0), "Done");
    assert_eq!(finish_event(3 << 8), "Done (exit 3)");
    assert_eq!(finish_event(SIGTERM), "Terminated (signal 15)");
    assert_eq!(finish_event(SIGINT), "Terminated (signal 2)");
    assert_eq!(finish_event(wait_status_stopped(SIGTSTP)), "Stopped");
}

#[test]
fn event_line_names_the_job_and_command() {
    let job = Job {
        number: 2,
        pid: 9,
        pgid: 9,
        state: JobState::Stopped,
        command: alloc::string::String::from("user run sleepyield"),
    };
    let line = format_event(&job, "Stopped");
    assert_eq!(line, "[2]+ Stopped  user run sleepyield");
}

#[test]
fn trailing_ampersand_marks_a_background_command() {
    assert_eq!(split_background("user run hello &"), ("user run hello", true));
    assert_eq!(split_background("  user run hello &  "), ("user run hello", true));
    assert_eq!(split_background("user run hello&"), ("user run hello", true));
    assert_eq!(split_background("&"), ("", true));
    assert_eq!(split_background("user run hello"), ("user run hello", false));
    assert_eq!(split_background("echo a & b"), ("echo a & b", false));
    assert_eq!(split_background("echo a&b"), ("echo a&b", false));
    assert_eq!(split_background(""), ("", false));
}
