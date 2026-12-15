//! Host-side unit test for the process tools in `kernel/src/proctools.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the pure half of the module — listing, order,
//! permission rules, the stop state machine and the `top` text — into a host
//! binary:
//!
//!   rustc --edition 2021 --test tests/process_tools.rs -o build/process_tools_test
//!   ./build/process_tools_test
//!
//! It needs no crate, no target and no device. The kernel half (`mod bridge`)
//! is compiled only for the kernel targets, so nothing here needs a scheduler,
//! a screen or a boot.

extern crate alloc;

#[path = "../kernel/src/proctools.rs"]
mod proctools;

use proctools::*;

fn rows() -> Vec<Row> {
    vec![
        Row::process(9, "angel", PROC_RUNNING, 1_500, "python"),
        Row::process(2, "root", PROC_RUNNING, 250, "init"),
        Row::process(5, "root", PROC_STOPPED, 0, "service"),
    ]
}

fn render(rows: &[Row], show_kernel: bool) -> String {
    let mut text = String::new();
    write_table(rows, show_kernel, &mut text).expect("a listing must be writable");
    text
}

#[test]
fn header_names_every_column() {
    let text = render(&rows(), false);
    let header = text.lines().next().expect("a header line");
    for column in ["PID", "USER", "STATE", "CPU", "COMMAND"] {
        assert!(
            header.contains(column),
            "header is missing {}: {}",
            column,
            header
        );
    }
    let rule = text.lines().nth(1).expect("a rule line");
    assert!(
        rule.chars().all(|c| c == '-'),
        "the rule line is dashes: {:?}",
        rule
    );
}

#[test]
fn rows_are_sorted_by_pid() {
    let text = render(&rows(), false);
    let pids: Vec<u32> = text
        .lines()
        .skip(2)
        .map(|line| line.split_whitespace().next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(pids, vec![2, 5, 9]);
}

#[test]
fn columns_are_padded_to_the_widest_value() {
    let listing = vec![
        Row::process(2, "root", PROC_RUNNING, 250, "init"),
        Row::process(12, "angel", PROC_STOPPED, 0, "service"),
    ];
    let text = render(&listing, false);
    let lines: Vec<&str> = text.lines().collect();
    // PID is 3 wide, USER takes the longest name, STATE 5, CPU 8 ("0:00.250").
    assert_eq!(lines[0], "PID USER  STATE CPU      COMMAND");
    assert_eq!(lines[2], "  2 root  run   0:00.250 init");
    assert_eq!(lines[3], " 12 angel stop  0:00.000 service");
}

#[test]
fn cpu_time_is_minutes_seconds_millis() {
    let listing = vec![
        Row::process(3, "root", PROC_RUNNING, 0, "idle-ish"),
        Row::process(4, "root", PROC_RUNNING, 59_999, "one-minute"),
        Row::process(6, "root", PROC_RUNNING, 3_723_004, "long"),
    ];
    let text = render(&listing, false);
    assert!(text.contains("0:00.000 idle-ish"), "{}", text);
    assert!(text.contains("0:59.999 one-minute"), "{}", text);
    assert!(text.contains("62:03.004 long"), "{}", text);
}

#[test]
fn kernel_threads_need_dash_a() {
    let mut listing = rows();
    listing.push(Row::kernel(4, THREAD_READY, "idle"));
    listing.push(Row::kernel(7, THREAD_RUNNING, "ap-worker"));

    let default = render(&listing, false);
    assert!(!default.contains("kernel"), "{}", default);
    assert!(!default.contains("idle"), "{}", default);

    let all = render(&listing, true);
    assert!(all.contains("kernel"));
    assert!(all.contains("idle"));
    assert!(all.contains("ap-worker"));
    // A kernel thread is not measured, so its CPU column is a dash.
    let line = all.lines().find(|line| line.contains("ap-worker")).unwrap();
    assert_eq!(line.split_whitespace().nth(3), Some("-"));
}

#[test]
fn kernel_threads_come_after_the_processes() {
    let mut listing = vec![Row::kernel(2, THREAD_READY, "idle")];
    listing.push(Row::process(9, "root", PROC_RUNNING, 0, "late"));
    let mut table_text = String::new();
    let table = write_table(&listing, true, &mut table_text).unwrap();
    assert_eq!(table.rows, 2);
    assert_eq!(table.kernel_rows, 1);
    assert_eq!(table.processes(), 1);
    let body: Vec<&str> = table_text.lines().skip(2).collect();
    assert!(body[0].contains("late"), "{:?}", body);
    assert!(body[1].contains("idle"), "{:?}", body);
}

#[test]
fn an_account_may_stop_its_own_process() {
    let mine = Target::Process {
        pid: 7,
        uid: 1000,
        state: PROC_RUNNING,
        name: "editor",
    };
    assert_eq!(decide(1000, &mine), Ok(Verdict::Stop));
    // Root may stop anything.
    assert_eq!(decide(0, &mine), Ok(Verdict::Stop));
}

#[test]
fn an_account_may_not_stop_another_accounts_process() {
    let theirs = Target::Process {
        pid: 8,
        uid: 0,
        state: PROC_RUNNING,
        name: "service",
    };
    match decide(1000, &theirs) {
        Err(Refusal::NotOwner {
            name,
            owner,
            caller,
        }) => {
            assert_eq!(name, "service");
            assert_eq!(owner, 0);
            assert_eq!(caller, 1000);
        }
        other => panic!("expected a refusal, got {:?}", other),
    }
    let mut message = String::new();
    write_refusal(
        &Refusal::NotOwner {
            name: "service",
            owner: 0,
            caller: 1000,
        },
        &mut message,
    )
    .unwrap();
    assert!(message.contains("not allowed"), "{}", message);
    assert!(message.contains("service"), "{}", message);
}

#[test]
fn pid_one_cannot_be_stopped_by_anybody() {
    let init = Target::Process {
        pid: PID_INIT,
        uid: 0,
        state: PROC_RUNNING,
        name: "init",
    };
    assert_eq!(decide(0, &init), Err(Refusal::PidOne));
    assert_eq!(decide(1000, &init), Err(Refusal::PidOne));
    let mut message = String::new();
    write_refusal(&Refusal::PidOne, &mut message).unwrap();
    assert!(message.contains("pid 1"), "{}", message);
}

#[test]
fn kernel_threads_cannot_be_stopped_by_anybody() {
    let idle = Target::KernelThread {
        id: 4,
        name: "idle",
    };
    assert_eq!(decide(0, &idle), Err(Refusal::KernelThread("idle")));
    assert_eq!(decide(1000, &idle), Err(Refusal::KernelThread("idle")));
    let mut message = String::new();
    write_refusal(&Refusal::KernelThread("idle"), &mut message).unwrap();
    assert!(message.contains("kernel thread"), "{}", message);
    assert!(message.contains("idle"), "{}", message);
}

#[test]
fn an_unknown_number_and_an_exited_process_are_refused() {
    assert_eq!(decide(0, &Target::Missing), Err(Refusal::NoSuchProcess));
    let exited = Target::Process {
        pid: 6,
        uid: 1000,
        state: PROC_STOPPED,
        name: "editor",
    };
    assert_eq!(decide(1000, &exited), Err(Refusal::AlreadyExited("editor")));
    let mut message = String::new();
    write_refusal(&Refusal::NoSuchProcess, &mut message).unwrap();
    assert!(message.contains("no such process"), "{}", message);
}

#[test]
fn a_stop_reaches_a_waiting_process_and_frees_it() {
    // A user thread that sleeps is still `run` in the process table: the stop
    // request has to be accepted for it, not only for a thread on a CPU.
    let mut state = PROC_RUNNING;
    assert!(may_request(state));
    assert!(
        !may_request(PROC_STOPPED),
        "a stopped process takes no second request"
    );
    assert!(!may_request(PROC_ZOMBIE), "a zombie takes no request");

    // The request carries the exit code the parent will read.
    assert_eq!(stop_code(false), EXIT_STOP);
    assert_eq!(stop_code(true), EXIT_FORCED);

    // The thread reaches the stop point, the process lands in `stop`.
    state = stopped_state();
    assert_eq!(process_state_label(state), "stop");
    // A waiting parent stops waiting and gets the code back ...
    assert!(wait_finished(state));
    // ... while the entry stays in the table for `ps`.
    assert!(!wait_releases(state));
    assert!(wait_releases(PROC_ZOMBIE));
    assert!(wait_finished(PROC_ZOMBIE));

    // A second kill says the process is gone instead of pretending it worked.
    let stopped = Target::Process {
        pid: 7,
        uid: 1000,
        state,
        name: "editor",
    };
    assert_eq!(
        decide(1000, &stopped),
        Err(Refusal::AlreadyExited("editor"))
    );
}

#[test]
fn killall_stops_only_what_the_caller_may_stop() {
    let targets = [
        Target::Process {
            pid: 4,
            uid: 1000,
            state: PROC_RUNNING,
            name: "hello",
        },
        Target::Process {
            pid: 5,
            uid: 1000,
            state: PROC_RUNNING,
            name: "hello",
        },
        Target::Process {
            pid: 6,
            uid: 0,
            state: PROC_RUNNING,
            name: "hello",
        },
        Target::Process {
            pid: 7,
            uid: 1000,
            state: PROC_RUNNING,
            name: "other",
        },
        Target::KernelThread {
            id: 9,
            name: "hello",
        },
    ];
    let mut asked: Vec<u32> = Vec::new();
    let report = killall(1000, "hello", &targets, &mut |pid| {
        asked.push(pid);
        true
    });
    assert_eq!(report.matched, 4, "three processes and one kernel thread");
    assert_eq!(report.stopped, 2);
    assert_eq!(report.refused, 2);
    assert_eq!(asked, vec![4, 5]);

    let mut message = String::new();
    write_killall_report("hello", &report, &mut message).unwrap();
    assert!(message.contains("stopped 2"), "{}", message);
    assert!(message.contains("'hello'"), "{}", message);

    // Root stops all three processes with that name, the kernel thread stays.
    let mut asked_root: Vec<u32> = Vec::new();
    let root_report = killall(0, "hello", &targets, &mut |pid| {
        asked_root.push(pid);
        true
    });
    assert_eq!(root_report.stopped, 3);
    assert_eq!(root_report.refused, 1);
    assert_eq!(asked_root, vec![4, 5, 6]);
}

#[test]
fn killall_counts_a_refusal_without_stopping_anything() {
    let targets = [Target::Process {
        pid: 6,
        uid: 0,
        state: PROC_RUNNING,
        name: "service",
    }];
    let report = killall(1000, "service", &targets, &mut |_| true);
    assert_eq!(report.stopped, 0);
    assert_eq!(report.refused, 1);
    let mut message = String::new();
    write_killall_report("service", &report, &mut message).unwrap();
    assert!(message.contains("stopped 0"), "{}", message);

    let none = killall(1000, "nothing", &targets, &mut |_| true);
    assert_eq!(none, KillAllReport::default());
    let mut message = String::new();
    write_killall_report("nothing", &none, &mut message).unwrap();
    assert!(message.contains("nothing is named"), "{}", message);
}

#[test]
fn top_summary_reports_a_known_state() {
    let summary = Summary {
        uptime_ms: 72_500,
        processes: 4,
        load: 2,
        free_frames: 101_376,
    };
    // 101_376 frames of 4 KiB are 396 MiB.
    assert_eq!(summary.free_mib(), 396);
    let mut text = String::new();
    write_summary(&summary, &mut text).unwrap();
    assert_eq!(
        text,
        "[top] uptime 0:01:12 | processes 4 | load 2 | free memory 396 MiB\n"
    );
}

#[test]
fn top_frame_has_the_summary_the_table_and_the_hint() {
    let summary = Summary {
        uptime_ms: 3_600_000,
        processes: 2,
        load: 1,
        free_frames: 256,
    };
    let mut text = String::new();
    let table = write_frame(&rows(), false, &summary, &mut text).unwrap();
    assert_eq!(table.rows, 3);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "[top] uptime 1:00:00 | processes 2 | load 1 | free memory 1 MiB"
    );
    assert!(text.contains("COMMAND"), "{}", text);
    assert!(text.contains("press any key to stop"), "{}", text);
}

#[test]
fn top_without_a_screen_prints_one_snapshot_and_says_so() {
    let summary = Summary {
        uptime_ms: 1_000,
        processes: 1,
        load: 0,
        free_frames: 0,
    };
    let mut text = String::new();
    write_top_fallback(
        "no compositor to draw on",
        &rows(),
        false,
        &summary,
        &mut text,
    )
    .unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "[top] no screen to redraw on (no compositor to draw on); one snapshot follows"
    );
    // Exactly one snapshot follows: the summary, the table, the hint.
    assert!(text.contains("[top] uptime 0:00:01"), "{}", text);
    assert!(text.contains("PID"), "{}", text);
    assert_eq!(
        text.matches("uptime").count(),
        1,
        "one snapshot only: {}",
        text
    );
    assert_eq!(text.matches("press any key").count(), 1, "{}", text);
}

#[test]
fn account_labels_name_the_known_accounts() {
    let mut buffer = [0u8; 16];
    assert_eq!(user_label(0, &mut buffer), "root");
    assert_eq!(user_label(1000, &mut buffer), "angel");
    assert_eq!(user_label(1001, &mut buffer), "uid1001");
    assert_eq!(user_label(4_294_967_295, &mut buffer), "uid4294967295");
}

#[test]
fn an_empty_table_still_prints_its_header() {
    let mut text = String::new();
    let table = write_table(&[], true, &mut text).unwrap();
    assert_eq!(table.rows, 0);
    assert_eq!(table.kernel_rows, 0);
    assert_eq!(text.lines().count(), 2, "header and rule only: {}", text);
    assert!(text.starts_with("PID"), "{}", text);
}
