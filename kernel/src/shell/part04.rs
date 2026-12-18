fn command_splash(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => {
            let screen = splash::info();
            if screen.valid {
                crate::kprintln!(
                    "[splash] framebuffer  {:#x} {}x{} stride {} format {} ({})",
                    screen.base,
                    screen.width,
                    screen.height,
                    screen.stride,
                    screen.format,
                    screen.format_name()
                );
            } else {
                crate::kprintln!("[splash] framebuffer  unavailable");
            }
            match splash::asset_dimensions() {
                Some((width, height)) => crate::kprintln!("[splash] banner       {}x{} RGBA8, white-on-black, live console below", width, height),
                None => crate::kprintln!("[splash] banner       missing (place docs/images/banner-light.jpg or assets/boot/angelos.png)"),
            }
        }
        "test" => {
            let (checks, failures) = splash::self_test();
            crate::kprintln!(
                "[splash] self-test    {} checks, {} failures: {}",
                checks,
                failures,
                status(failures == 0)
            );
        }
        other => crate::kprintln!("[splash] usage       splash [info|test]  (got '{}')", other),
    }
}

fn command_user(args: &[&str], background: bool, command_line: &str) {
    match args.first().copied().unwrap_or("") {
        "run" => command_user_run(args, background, command_line),
        "test" => {
            let mut failures = 0usize;
            let checks = [
                "hello",
                "info",
                "memtest",
                "syscall_test",
                "spawn_test",
                "multi",
                "isolation",
                "sysbench",
                "ring",
                "sleepyield",
                "exitstatus",
                "id",
                "hello_cpp",
                "hello_rust",
                "python",
            ];
            for name in checks {
                if user::run_as(name, users::shell_uid(), users::shell_gid()) {
                    crate::kprintln!("[user] {} PASS", name);
                } else {
                    crate::kprintln!("[user] {} FAIL", name);
                    failures += 1;
                }
            }
            crate::kprintln!(
                "[user] summary {} checks, {} failures: {}",
                checks.len(),
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        "security" => {
            let _ = user::security();
        }
        "cleanup" => {
            let before = memmap::stats().frame_free;
            let reaped_before = sched::info().reaped;
            let mut failures = 0usize;
            for _ in 0..8 {
                if !user::run("hello") {
                    failures += 1;
                }
            }
            // The last exited child is reaped by the idle thread, not by the
            // shell. Wait for that deferred frame release before measuring; the
            // tolerance below is only for allocator metadata, not for zombies.
            for _ in 0..1024 {
                let reaped = sched::info().reaped.saturating_sub(reaped_before);
                if reaped >= 8 && memmap::stats().frame_free + 2 >= before {
                    break;
                }
                interrupts::idle();
            }
            let after = memmap::stats().frame_free;
            let reaped = sched::info().reaped.saturating_sub(reaped_before);
            crate::kprintln!(
                "[user] cleanup    8 processes, {} reaped, frames {} -> {} (delta {}), {} failures: {}",
                reaped,
                before,
                after,
                after as i64 - before as i64,
                failures,
                if failures == 0 && after + 2 >= before { "PASS" } else { "FAIL" }
            );
        }
        "smp" => {
            if smp::online_aps() == 0 {
                crate::kprintln!("[user] smp        no online AP: FAIL");
            } else if user::run_on("info", 1) {
                crate::kprintln!("[user] smp        Ring-3 process on AP 1: PASS");
            } else {
                crate::kprintln!("[user] smp        Ring-3 process on AP 1: FAIL");
            }
        }
        "parallel" => {
            let mut cpus = [0usize; smp::MAX_CPUS];
            let mut count = 0usize;
            for index in 0..smp::MAX_CPUS {
                let state = smp::state_of(index);
                if state == smp::STATE_BSP || state == smp::STATE_ONLINE {
                    cpus[count] = index;
                    count += 1;
                }
            }
            if count < 2 {
                crate::kprintln!("[user] parallel  needs at least 2 CPUs: FAIL");
            } else {
                sched::reset_user_parallelism();
                let start = unsafe { core::arch::x86_64::_rdtsc() };
                let mut pids = [0u32; smp::MAX_CPUS];
                let mut spawned = 0usize;
                let mut failures = 0usize;
                for slot in 0..count {
                    match user::spawn_on("sleepyield", 0, cpus[slot]) {
                        Some(pid) => {
                            pids[spawned] = pid;
                            spawned += 1;
                        }
                        None => failures += 1,
                    }
                }
                // Wait for the peak with a bounded deadline (10 s): the IPI and
                // the timer tick race with the spawn, so sample no longer once.
                let limit = cpu::info().tsc_hz.saturating_mul(10);
                while (sched::user_parallelism() as usize) < count
                    && unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start) < limit
                {
                    core::hint::spin_loop();
                }
                for slot in 0..spawned {
                    if process::wait(0, pids[slot]) != 0 {
                        failures += 1;
                    }
                }
                let elapsed = unsafe { core::arch::x86_64::_rdtsc() }.saturating_sub(start);
                let ms = elapsed.saturating_mul(1000) / cpu::info().tsc_hz.max(1);
                let peak = sched::user_parallelism() as usize;
                let pass = failures == 0 && spawned == count && peak >= count;
                crate::kprintln!(
                    "[user] parallel  {} CPUs, {}/{} exited, peak {} users, {} ms: {}",
                    count,
                    spawned,
                    count,
                    peak,
                    ms,
                    if pass { "PASS" } else { "FAIL" }
                );
            }
        }
        "bench" => {
            let _ = user::run("sysbench");
        }
        "badelf" => {
            let _ = user::run_bad_elf();
        }
        other => crate::kprintln!("[user] usage     user [run <name>|test|security|smp|parallel|bench|badelf]  (got '{}')", other),
    }
}

fn print_users() {
    useradmin::list(&mut ShellConsole, &mut KernelDirectory);
}

fn command_users(args: &[&str]) {
    match args.first().copied().unwrap_or("list") {
        "list" | "info" => print_users(),
        "test" => {
            let (checks, failures) = users::self_test();
            crate::kprintln!(
                "[users] self-test {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        other => crate::kprintln!("[users] usage      users [list|test]  (got '{}')", other),
    }
}

fn command_ps(background: bool, command_line: &str) {
    if !job_table_has_room() {
        crate::kprintln!("[ps] command FAIL");
        return;
    }
    let foreground = !background;
    let Some(pid) = user::spawn_job_as(
        "ps",
        users::shell_uid(),
        users::shell_gid(),
        &[],
        &[],
        foreground,
    ) else {
        crate::kprintln!("[ps] command FAIL");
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
            if !foreground_success(exit) {
                crate::kprintln!("[ps] command FAIL");
            }
        }
    }
}

fn command_kill(args: &[&str]) {
    let Some(first) = args.first().copied() else {
        crate::kprintln!("[kill] usage       kill <pid> <sig> | kill %n [sig]");
        return;
    };
    let uid = users::shell_uid();
    if first.starts_with('%') {
        let Some(number) = jobctl::parse_job_spec(first) else {
            crate::kprintln!("[kill] error       invalid job spec '{}'", first);
            return;
        };
        let signal = match args.get(1).copied() {
            Some(text) => parse_usize(text, usize::MAX),
            None => jobctl::SIGTERM as usize,
        };
        if signal == usize::MAX || signal > jobctl::SIGTTIN as usize {
            crate::kprintln!("[kill] error       invalid signal (got '{}')", args.get(1).copied().unwrap_or(""));
            return;
        }
        let Some(job) = job_table().find(number) else {
            crate::kprintln!("[kill] {}: no such job", first);
            return;
        };
        let pgid = job.pgid;
        let result = crate::signals::send_group_signal_as(uid, pgid, signal as i64);
        if result == 0 {
            crate::kprintln!("[kill] {} sig={}: sent", first, signal);
        } else {
            let reason = match result {
                -1 => "permission denied",
                -3 => "no such process",
                -22 => "invalid signal",
                _ => "send failed",
            };
            crate::kprintln!("[kill] {} sig={}: {}", first, signal, reason);
        }
        return;
    }
    let pid_text = first;
    let Some(sig_text) = args.get(1).copied() else {
        crate::kprintln!("[kill] usage       kill <pid> <sig> | kill %n [sig]");
        return;
    };
    let pid = parse_usize(pid_text, usize::MAX);
    let signal = parse_usize(sig_text, usize::MAX);
    if pid == usize::MAX || signal == usize::MAX || pid == 0 || pid > u32::MAX as usize {
        crate::kprintln!("[kill] error       invalid pid or signal (got '{}' '{}')", pid_text, sig_text);
        return;
    }
    let result = crate::signals::send_signal(uid, pid as u32, signal as i64);
    if result == 0 {
        crate::kprintln!("[kill] pid={} sig={}: sent", pid, signal);
    } else {
        let reason = match result {
            -1 => "permission denied",
            -3 => "no such process",
            -22 => "invalid signal",
            _ => "send failed",
        };
        crate::kprintln!("[kill] pid={} sig={}: {}", pid, signal, reason);
    }
}

fn command_whoami() {
    crate::kprintln!("[users] whoami    {}", users::shell_account().name());
}

fn command_id() {
    let account = users::shell_account();
    crate::kprintln!(
        "[users] id        uid={}({}) gid={}({})",
        account.uid,
        account.name(),
        account.gid,
        account.name()
    );
}

fn command_home() {
    let account = users::shell_account();
    crate::kprintln!("[users] home      {}", account.home());
    match vfs::stat(account.home()) {
        Some(entry) => crate::kprintln!(
            "[users] home-dir  directory owner={}:{} mode={:#o} entries={}",
            entry.uid, entry.gid, entry.mode, entry.children
        ),
        None => crate::kprintln!("[users] home-dir  MISSING from the VFS"),
    }
}

