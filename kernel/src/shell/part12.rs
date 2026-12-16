fn print_history() {
    let shell = shell_ref();
    if shell.history_count == 0 {
        crate::kprintln!("[angel] history is empty");
        return;
    }
    for slot in 0..shell.history_count {
        let text = core::str::from_utf8(&shell.history[slot][..shell.history_len[slot]]).unwrap_or("");
        crate::kprintln!("  {:>2}  {}", slot + 1, text);
    }
}

fn parse_usize(text: &str, fallback: usize) -> usize {
    let mut value = 0usize;
    let mut seen = false;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            return fallback;
        }
        value = value.saturating_mul(10).saturating_add((byte - b'0') as usize);
        seen = true;
    }
    if seen {
        value
    } else {
        fallback
    }
}

fn parse_hex(text: &str, fallback: u64) -> u64 {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let mut value = 0u64;
    let mut seen = false;
    for byte in digits.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return fallback,
        };
        value = value.saturating_mul(16).saturating_add(digit as u64);
        seen = true;
    }
    if seen {
        value
    } else {
        fallback
    }
}

fn command_date(args: &[&str]) {
    match args.first().copied() {
        None => print_clock_now(),
        Some("rtc") => print_rtc_reading(),
        Some("set") => command_date_set(&args[1..]),
        Some("offset") => command_date_offset(&args[1..]),
        Some(other) => crate::kprintln!(
            "[clock] usage      date | date rtc | date set <yyyy-mm-dd> <hh:mm:ss> | date offset <minutes> (got '{}')",
            other
        ),
    }
}

/// The steady clock: anchored to the boot reading and advanced by the timer
/// ticks. The printed UTC and local times come from the same timestamp, so the
/// offset never moves the stored clock.
fn print_clock_now() {
    if !clock::anchored() {
        crate::kprintln!("[clock] date       no clock: the CMOS real-time clock did not answer at boot");
        return;
    }
    let stamp = clock::now();
    let local = clock::format(stamp);
    let utc = clock::format_with_offset(stamp, 0);
    crate::kprintln!(
        "[clock] date       {} {} ({:+} min) | {} UTC",
        core::str::from_utf8(&local).unwrap_or("?"),
        clock::settings::zone_name(),
        clock::settings::offset_minutes(),
        core::str::from_utf8(&utc).unwrap_or("?")
    );
}

/// A fresh hardware reading, printed next to the tick clock so the two can be
/// compared without trusting either one.
fn print_rtc_reading() {
    match clock::read_rtc() {
        Some(stamp) => {
            let text = clock::format_with_offset(stamp, 0);
            let difference = stamp.unix().saturating_sub(clock::now().unix());
            crate::kprintln!(
                "[clock] rtc        {} UTC | tick clock differs by {:+} s",
                core::str::from_utf8(&text).unwrap_or("?"),
                difference
            );
        }
        None => crate::kprintln!("[clock] rtc        CMOS real-time clock did not answer"),
    }
}

/// `date set <yyyy-mm-dd> <hh:mm:ss>`: root only. The value is UTC, written to
/// the CMOS clock so the next boot keeps it, and the tick clock is re-anchored
/// to the same value.
fn command_date_set(args: &[&str]) {
    if !clock::may_set_clock(users::shell_uid()) {
        crate::kprintln!(
            "\x1b[38;5;203mangel: permission denied\x1b[0m: 'date set' requires root (try fly date set <yyyy-mm-dd> <hh:mm:ss>)"
        );
        return;
    }
    let (Some(date), Some(time)) = (args.first().copied(), args.get(1).copied()) else {
        crate::kprintln!("[clock] usage      date set <yyyy-mm-dd> <hh:mm:ss>   (UTC)");
        return;
    };
    let Some(fields) = clock::parse_date_time(date, time) else {
        crate::kprintln!(
            "[clock] error      {} {} is not a real UTC time in 2000..2099",
            date,
            time
        );
        return;
    };
    let wanted = clock::fields_to_unix(fields);
    match clock::set_rtc(fields) {
        Some(read_back) if clock::fields_to_unix(read_back) == wanted => {
            let text = clock::format_with_offset(wanted, 0);
            crate::kprintln!(
                "[clock] set        {} UTC written to the RTC and read back | tick clock re-anchored",
                core::str::from_utf8(&text).unwrap_or("?")
            );
        }
        Some(read_back) => {
            let text = clock::format_with_offset(clock::fields_to_unix(read_back), 0);
            crate::kprintln!(
                "[clock] error      the RTC read back {} UTC instead of the value written",
                core::str::from_utf8(&text).unwrap_or("?")
            );
        }
        None => crate::kprintln!("[clock] error      the RTC did not answer after the write"),
    }
}

fn parse_signed(text: &str) -> Option<i32> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value = 0i32;
    for byte in digits.bytes() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as i32)?;
    }
    Some(if negative { -value } else { value })
}

/// `date offset <minutes>`: root only. The value goes into /etc/settings.conf
/// and is applied to the printed time at once; the stored clock stays UTC.
fn command_date_offset(args: &[&str]) {
    if !clock::may_set_clock(users::shell_uid()) {
        crate::kprintln!(
            "\x1b[38;5;203mangel: permission denied\x1b[0m: 'date offset' requires root (try fly date offset <minutes>)"
        );
        return;
    }
    let Some(text) = args.first().copied() else {
        crate::kprintln!(
            "[clock] usage      date offset <minutes>   ({} is {:+} min in winter)",
            clock::settings::DEFAULT_ZONE,
            clock::settings::DEFAULT_OFFSET_MINUTES
        );
        return;
    };
    let Some(minutes) = parse_signed(text) else {
        crate::kprintln!("[clock] error      '{}' is not a whole number of minutes", text);
        return;
    };
    match clock::settings::set_offset_minutes(minutes) {
        Ok(applied) => {
            let local = clock::format(clock::now());
            crate::kprintln!(
                "[clock] offset     {:+} min written to {} | local time now {}",
                applied,
                clock::settings::PATH,
                core::str::from_utf8(&local).unwrap_or("?")
            );
        }
        Err(error) => crate::kprintln!("[clock] error      {}: {}", clock::settings::PATH, error),
    }
}

fn command_time() {
    if !clock::anchored() {
        crate::kprintln!("[clock] time       no clock: the CMOS real-time clock did not answer at boot");
        return;
    }
    let stamp = clock::now();
    let local = clock::format(stamp);
    let text = core::str::from_utf8(&local).unwrap_or("??????????????????");
    crate::kprintln!(
        "[clock] time       {} {} ({:+} min)",
        &text[11..19],
        clock::settings::zone_name(),
        clock::settings::offset_minutes()
    );
}

fn print_dns_cache() {
    let status = net::dns::cache_status();
    crate::kprintln!(
        "[dns] cache      {}/{} entries | hits {} misses {} inserts {} evictions {}",
        status.entries,
        status.capacity,
        status.hits,
        status.misses,
        status.inserts,
        status.evictions
    );
    let entries = net::dns::cache_entries();
    let mut shown = 0usize;
    for slot in entries.iter() {
        if let Some(entry) = slot {
            let seconds = entry.remaining_ms.saturating_add(999) / 1000;
            crate::kprintln!(
                "[dns] cache      {}  {}  ttl {} s remaining",
                net::dns::name_text(&entry.name),
                net::ip_text(entry.address),
                seconds
            );
            shown += 1;
        }
    }
    if shown == 0 {
        crate::kprintln!("[dns] cache      empty");
    }
}

fn command_dns(args: &[&str]) {
    let Some(argument) = args.first() else {
        crate::kprintln!("[dns] usage      dns <name> | dns cache   (e.g. dns example.com)");
        return;
    };
    if *argument == "cache" {
        print_dns_cache();
        return;
    }
    let name = *argument;
    let started = net::now_ms();
    match net::dns::resolve4(name) {
        Ok(address) => {
            let cache = net::dns::cache_status();
            crate::kprintln!(
                "[dns] {}    {} | {} ms | cache {}/{} | hits {} misses {}",
                name,
                net::ip_text(address),
                net::now_ms().saturating_sub(started),
                cache.entries,
                cache.capacity,
                cache.hits,
                cache.misses
            );
        }
        Err(error) => {
            let cache = net::dns::cache_status();
            crate::kprintln!(
                "[dns] {}    {} | {} ms | cache {}/{}",
                name,
                error.as_str(),
                net::now_ms().saturating_sub(started),
                cache.entries,
                cache.capacity
            );
        }
    }
}

fn command_dhcp() {
    let report = net::dhcp::boot();
    crate::kprintln!(
        "[dhcp] command    {} attempt(s) | {} sent, {} received, {} ignored | {} ms | {}",
        report.attempts,
        report.sent,
        report.received,
        report.ignored,
        report.waited_ms,
        if report.error.is_empty() {
            "lease adopted"
        } else {
            report.error
        }
    );
}

/// `shutdown` needs the word `now`: a bare word at the prompt must not switch
/// the machine off by accident.
fn command_shutdown(args: &[&str]) {
    if args.first() != Some(&"now") {
        crate::kprintln!("[angel] shutdown needs the word 'now': shutdown now");
        return;
    }
    crate::kprintln!("[angel] shutting down through ACPI S5");
    crate::syscall::request_init_shutdown();
    let mut waited = 0u64;
    while !crate::syscall::init_shutdown_done() && waited < 4000 {
        sched::sleep_ms(50);
        waited += 50;
    }
    if crate::syscall::init_shutdown_done() {
        crate::kprintln!("[angel] shutdown   init stopped all services");
    } else {
        crate::kprintln!("[angel] shutdown   init stop timeout after {} ms", waited);
    }
    power::init();
    power::shutdown()
}

/// `init status`: show the state line published by the ring-3 supervisor.
fn command_init(args: &[&str]) {
    match args.first().copied().unwrap_or("status") {
        "status" => {
            let mut buffer = [0u8; 512];
            let count = crate::syscall::init_status(&mut buffer);
            if count == 0 {
                crate::kprintln!("[init] status     init has not published a status");
            } else {
                let text = core::str::from_utf8(&buffer[..count]).unwrap_or("?");
                crate::kprintln!("[init] status     {}", text);
            }
        }
        other => crate::kprintln!("[init] usage      init status  (got '{}')", other),
    }
}

/// Same guard for `reboot`.
fn command_reboot(args: &[&str]) {
    if args.first() != Some(&"now") {
        crate::kprintln!("[angel] reboot needs the word 'now': reboot now");
        return;
    }
    crate::kprintln!("[angel] resetting the machine");
    power::init();
    power::reboot()
}

/// Run a static Linux x86-64 ELF through the kernel loader. OSABI 3 selects
/// the Linux syscall table; an OSABI 0 image is accepted only with the small
/// explicit `--osabi-none-linux` marker after the path. `/system/bin/linux-probe`
/// is a built-in system image embedded in the kernel.
fn command_linux_run(args: &[&str], background: bool, command_line: &str) {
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
            if !foregound_success(exit) {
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

/// `settings` and Ctrl+S: the settings window on the compositor.
fn command_settings() {
    match crate::settings::window::open() {
        Ok(summary) => crate::kprintln!(
            "[settings] window    closed after {} action(s)",
            summary.actions
        ),
        Err(reason) => crate::kprintln!("[settings] unavailable: {}", reason),
    }
}

/// The password prompt the login work already has. The Account page of the
/// settings window calls this, so there is one prompt, not two.
pub fn password_prompt() {
    command_passwd(&[]);
}

fn execute(text: &str) {
    let (line, background) = jobctl::split_background(text);
    if line.is_empty() {
        if background {
            crate::kprintln!("[angel] usage: place a command before '&'");
        }
        return;
    }
    let mut args = [""; 8];
    let mut count = 0usize;
    let mut words = line.split_whitespace();
    let command = words.next().unwrap_or("");
    for word in words {
        if count < args.len() {
            args[count] = word;
            count += 1;
        }
    }
    let args = &args[..count];

    // The shell is a kernel service, but its login identity still gates the
    // administrative commands. `fly` (with `sudo` as compatibility alias) is
    // the only elevation path here.
    let root_only = matches!(
        command,
        "useradd" | "userdel" | "reboot" | "shutdown" | "poweroff" | "halt" | "fault"
            | "install"
    );
    if root_only && !users::shell_is_root() {
        crate::kprintln!(
            "{denied}: '{}' requires root (try fly {})",
            command,
            command,
            denied = Ink(ERROR, "angel: permission denied")
        );
        return;
    }

    match command {
        "" => {}
        "help" | "?" => print_help(),
        "banner" => match args {
            [] => print_welcome(),
            ["on"] => {
                shell().show_banner = true;
                print_welcome();
            }
            ["off"] => {
                shell().show_banner = false;
                crate::kprintln!("{}", Ink(DIM, "Welcome disabled for this session."));
            }
            _ => crate::kprintln!("{}", Ink(ERROR, "usage: banner [on|off]")),
        },
        "sysinfo" | "info" => print_sysinfo(),
        "hw" | "cpu" => print_hardware(),
        "arch" => print_arch(),
        "splash" => command_splash(args),
        "acpi" => print_acpi(),
        "bootinfo" => print_bootinfo(),
        "bluetooth" => command_bluetooth(args),
        "manager" | "ports" => command_manager(args),
        "block" => command_block(args),
        "usb" => command_usb(args),
        "usbdev" => command_usbdev(args),
        "mount" => command_mount(args),
        "nvme" => command_nvme(args),
        "pci" => command_pci(args),
        "ahci" => command_ahci(args),
        "gpt" => command_gpt(args),
        "apic" => command_apic(args),
        "irq" => command_irq(args),
        "smp" => command_smp(args),
        "sched" => command_sched(args),
        "user" => command_user(args, background, line),
        "linux-run" => command_linux_run(args, background, line),
        "users" => command_users(args),
        "ps" => command_ps(background, line),
        "init" => command_init(args),
        "kill" => command_kill(args),
        "jobs" => command_jobs(),
        "fg" => command_fg(args),
        "bg" => command_bg(args),
        "pkg" => crate::pkg_shell::command(args),
        "vfs" => command_vfs(args),
        "angelfs" => command_angelfs(args),
        "git" => crate::git_cmd::command(line),
        "ls" => command_ls(args),
        "stat" => command_stat(args),
        "chmod" => command_chmod(args),
        "chown" => command_chown(args),
        "umask" => command_umask(args),
        "mkdir" => command_mkdir(args),
        "rmdir" => command_rmdir(args),
        "write" => command_write(args),
        "cat" => command_cat(args),
        "edit" => command_edit(args),
        "rm" => command_rm(args),
        "cd" => command_cd(args),
        "pwd" => command_pwd(),
        "whoami" => command_whoami(),
        "id" => command_id(),
        "home" => command_home(),
        "useradd" => command_useradd(args),
        "userdel" => command_userdel(args),
        "passwd" => command_passwd(args),
        "su" => command_su(args),
        "fly" => command_elevate(line, "fly"),
        "sudo" => command_elevate(line, "sudo"),
        "fault" => {
            crate::kprintln!(
                "[fault] triggering breakpoint to verify exception entry; stage 2 halts on faults by design"
            );
            unsafe {
                core::arch::asm!("int3", options(nostack));
            }
        }
        "mem" => command_mem(args),
        "heap" => command_heap(args),
        "vm" => command_vm(args),
        "layout" => command_layout(args),
        "profile" => command_profile(args),
        "bench" | "perf" => command_bench(args),
        "settings" => command_settings(),
        "uptime" => print_uptime(),
        "history" => print_history(),
        "version" => print_version(),
        "clear" => serial::write_str("\x1b[2J\x1b[1H"),
        "echo" => {
            for (index, argument) in args.iter().enumerate() {
                if index > 0 {
                    serial::write_str(" ");
                }
                serial::write_str(argument);
            }
            serial::write_str("\n");
        }
        "reboot" => command_reboot(args),
        "shutdown" | "halt" | "poweroff" => command_shutdown(args),
        "date" => command_date(args),
        "time" => command_time(),
        "dns" => command_dns(args),
        "dhcp" => command_dhcp(),
        "install" => installer::run(),
        other => match crate::pkg_shell::find_installed(other) {
            crate::pkg_shell::InstalledProgram::Found(path) => {
                command_installed_job(&path, other, args, background, line);
            }
            crate::pkg_shell::InstalledProgram::Error => {}
            crate::pkg_shell::InstalledProgram::NotFound => {
                crate::kprintln!("{}", Ink(ERROR, format_args!("angel: command not found: {}", other)));
                crate::kprintln!("{}", Ink(DIM, "       type 'help' for the command list"));
            }
        },
    }
}

pub fn run() -> ! {
    let _ = crate::keymap::restore();
    process::set_foreground_pgid(crate::jobctl::SHELL_PGID);
    if shell_ref().show_banner {
        print_welcome();
    }
    loop {
        settle_background_jobs();
        background_tick(false);
        print_prompt();
        let len = match shell().read_line() {
            Some(len) => len,
            None => continue,
        };
        if len == 0 {
            continue;
        }
        shell().history_add(len);
        execute(line_text(len));
    }
}
