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

fn command_date() {
    match clock::read_rtc() {
        Some(stamp) => {
            let text = clock::format(stamp);
            crate::kprintln!(
                "[clock] date       {} UTC",
                core::str::from_utf8(&text).unwrap_or("?")
            );
        }
        None => crate::kprintln!("[clock] date       CMOS real-time clock did not answer"),
    }
}

fn command_time() {
    match clock::read_rtc() {
        Some(stamp) => {
            let text = clock::format(stamp);
            let text = core::str::from_utf8(&text).unwrap_or("??????????????????");
            crate::kprintln!("[clock] time       {} UTC", &text[11..19]);
        }
        None => crate::kprintln!("[clock] time        CMOS real-time clock did not answer"),
    }
}

fn command_dns(args: &[&str]) {
    let Some(name) = args.first() else {
        crate::kprintln!("[dns] usage      dns <name>   (fully qualified, e.g. dns example.com)");
        return;
    };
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
    power::init();
    power::shutdown()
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
fn command_linux_run(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[linux] usage     linux-run <path> [--osabi-none-linux] [args...]");
        crate::kprintln!("[linux] note      OSABI 3 is Linux; ELFOSABI_NONE needs --osabi-none-linux");
        return;
    };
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
    let ok = crate::user::run_linux_file(
        path,
        account.uid,
        account.gid,
        &argv,
        &[],
        osabi_none_linux,
    );
    crate::kprintln!("[linux] {} {}", path, status(ok));
}

fn execute(text: &str) {
    let mut args = [""; 8];
    let mut count = 0usize;
    let mut words = text.split_whitespace();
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
        "user" => command_user(args),
        "linux-run" => command_linux_run(args),
        "users" => command_users(args),
        "ps" => command_ps(),
        "pkg" => crate::pkg_shell::command(args),
        "vfs" => command_vfs(args),
        "angelfs" => command_angelfs(args),
        "ls" => command_ls(args),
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
        "fly" => command_elevate(text, "fly"),
        "sudo" => command_elevate(text, "sudo"),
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
        "profile" => command_profile(args),
        "bench" | "perf" => command_bench(args),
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
        "date" => command_date(),
        "time" => command_time(),
        "dns" => command_dns(args),
        "dhcp" => command_dhcp(),
        "install" => installer::run(),
        other => {
            if crate::pkg_shell::run_if_installed(other, args) {
                return;
            }
            crate::kprintln!("{}", Ink(ERROR, format_args!("angel: command not found: {}", other)));
            crate::kprintln!("{}", Ink(DIM, "       type 'help' for the command list"));
        }
    }
}

pub fn run() -> ! {
    if shell_ref().show_banner {
        print_welcome();
    }
    loop {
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
