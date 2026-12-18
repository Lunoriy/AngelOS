struct CommandHelp {
    name: &'static str,
    argument: Option<&'static str>,
    description: &'static str,
}

const COMMANDS: &[CommandHelp] = &[
    CommandHelp { name: "help", argument: None, description: "this command list" },
    CommandHelp { name: "banner", argument: Some("[on|off]"), description: "show or hide the session welcome" },
    CommandHelp { name: "reload", argument: None, description: "reload shell.conf and .angelrc" },
    CommandHelp { name: "theme", argument: Some("[name|next]"), description: "show, cycle or select a prompt theme" },
    CommandHelp { name: "alias", argument: Some("[name=command]"), description: "list or define session aliases" },
    CommandHelp { name: "unalias", argument: Some("<name>"), description: "remove a session alias" },
    CommandHelp { name: "set", argument: Some("[name [value]]"), description: "list or set a shell variable" },
    CommandHelp { name: "unset", argument: Some("<name>"), description: "remove a shell variable" },
    CommandHelp { name: "source", argument: Some("<file|~/.angelrc>"), description: "run a script file or reload the shell configuration" },
    CommandHelp { name: "sysinfo", argument: None, description: "system summary" },
    CommandHelp { name: "hw", argument: None, description: "CPU, topology, caches, ISA features" },
    CommandHelp { name: "arch", argument: None, description: "GDT, TSS, kernel entry stack, double-fault IST" },
    CommandHelp { name: "splash", argument: Some("[info|test]"), description: "GOP banner, framebuffer boot console, renderer self-test" },
    CommandHelp { name: "vm", argument: Some("[info|test|fault]"), description: "paging state, map/unmap self-test" },
    CommandHelp { name: "acpi", argument: None, description: "RSDP, MADT topology, MCFG ECAM, table list" },
    CommandHelp { name: "bootinfo", argument: None, description: "versioned BootInfo handoff and validation" },
    CommandHelp { name: "tone", argument: Some("<hz> <ms>"), description: "play a sine tone through Intel HD Audio" },
    CommandHelp { name: "play", argument: Some("<file.wav>"), description: "play a 44.1 kHz 16-bit PCM WAV (mono or stereo) through Intel HD Audio" },
    CommandHelp { name: "volume", argument: Some("[0..100|mute|unmute]"), description: "show or set the HDA output volume and mute state" },
    CommandHelp { name: "bluetooth", argument: Some("[info|init|test]"), description: "HCI over COM2 (H4), controller bring-up" },
    CommandHelp { name: "manager", argument: Some("[info|network|bluetooth|disk|nvme|usb|display|hdmi|displayport]"), description: "port/device inventory and driver boundaries" },
    CommandHelp { name: "block", argument: Some("[info|stats|queue|test]"), description: "synchronous AHCI/NVMe sector layer, DMA cache and diagnostics" },
    CommandHelp { name: "nvme", argument: Some("[info|test|write]"), description: "NVMe controller, namespace, LBA-0 read and explicit write/readback" },
    CommandHelp { name: "gpu", argument: None, description: "PCI display devices and active GPU scanout" },
    CommandHelp { name: "pci", argument: Some("[info|list]"), description: "PCIe ECAM devices, BARs, MSI/MSI-X capabilities" },
    CommandHelp { name: "ahci", argument: Some("[info|read]"), description: "AHCI disk port, read sector and persistent write/flush path" },
    CommandHelp { name: "gpt", argument: Some("[info|list]"), description: "read-only GPT header, CRC and partitions" },
    CommandHelp { name: "apic", argument: Some("[info|test|route|oneshot]"), description: "LAPIC, IOAPIC, timer delivery, ISA IRQ0 route, one-shot" },
    CommandHelp { name: "irq", argument: Some("[info|test [cpu]|alloc]"), description: "device IRQ routing, PCI INTx/PIRQ, vector allocation, IRQ affinity" },
    CommandHelp { name: "smp", argument: Some("[test]"), description: "MADT CPUs, AP states, parallel execution" },
    CommandHelp { name: "cpus", argument: None, description: "online CPUs, APIC IDs and processes run per CPU" },
    CommandHelp { name: "user", argument: Some("[run <name>|test|badelf]"), description: "Ring-3 ELF processes and syscalls" },
    CommandHelp { name: "run", argument: Some("<name>"), description: "run a Ring-3 ELF from the boot volume, built-in set or VFS and print its exit status" },
    CommandHelp { name: "video", argument: Some("[demo|bad|malformed|drop|lowmem|crash|attack|pause|resume|stat|mp4 <path|boot>|stop]"), description: "ring-3 wallpaper transport fixture, counters, and MP4/H.264 wallpaper playback" },
    CommandHelp { name: "linux-run", argument: Some("<path> [--osabi-none-linux] [args...]"), description: "run a static Linux x86-64 ELF in Linux ABI mode" },
    CommandHelp { name: "users", argument: Some("[list|test]"), description: "accounts: name, uid, home, password set" },
    CommandHelp { name: "ps", argument: None, description: "user-space process listing (M5 coreutil)" },
    CommandHelp { name: "init", argument: Some("[status]"), description: "service supervisor state from /etc/init.conf" },
    CommandHelp { name: "kill", argument: Some("<pid> <sig> | %n [sig]"), description: "send a signal to a process or a job (15 TERM, 9 KILL, 19 STOP, 18 CONT)" },
    CommandHelp { name: "jobs", argument: None, description: "list background and stopped jobs" },
    CommandHelp { name: "fg", argument: Some("%n"), description: "continue a stopped or background job in the foreground" },
    CommandHelp { name: "bg", argument: Some("%n"), description: "continue a stopped job in the background" },
    CommandHelp { name: "pkg", argument: Some("[list|available|update|install|remove|info] [name] [version]"), description: "packages: list, install from disk or mirror, run, remove" },
    CommandHelp { name: "vfs", argument: Some("[info|test|mount|unmount|fsck]"), description: "real persistent directory tree, permissions and self-test" },
    CommandHelp { name: "angelfs", argument: Some("[info|format|mount|unmount|fsck|test]"), description: "AngelFS volume: mount, unmount, offline checker, RAM self-test" },
    CommandHelp { name: "cache", argument: None, description: "AngelFS page cache: pages used, dirty pages, hits, misses" },
    CommandHelp { name: "git", argument: Some("<init|status|add <path>|commit -m \"msg\"|log|diff|checkout <branch>|branch [name]|rev-parse HEAD>"), description: "native Git repository in the current VFS directory (AngelFS)" },
    CommandHelp { name: "ls", argument: Some("[-l] [path]"), description: "list a directory in the VFS (long: mode, owner, group)" },
    CommandHelp { name: "chmod", argument: Some("<mode> <path>"), description: "change permission bits (owner or root)" },
    CommandHelp { name: "chown", argument: Some("<owner>[:<group>] <path>"), description: "change owner and group (root only)" },
    CommandHelp { name: "umask", argument: Some("[mode]"), description: "show or set the shell creation mask" },
    CommandHelp { name: "mkdir", argument: Some("<path>"), description: "create a directory with the current identity" },
    CommandHelp { name: "rmdir", argument: Some("<path>"), description: "remove an empty directory" },
    CommandHelp { name: "write", argument: Some("<path> [text...]"), description: "create or overwrite a persistent VFS file (16 MiB in RAM, larger on AngelFS)" },
    CommandHelp { name: "cat", argument: Some("<path>"), description: "print a persistent VFS file" },
    CommandHelp { name: "browser", argument: None, description: "local browser (Ctrl+W closes a tab)" },
    CommandHelp { name: "wget", argument: Some("<https://url> [-O path|-]"), description: "stream a file over verified TLS 1.3 (-O - prints to stdout)" },
    CommandHelp { name: "edit", argument: Some("<path>"), description: "full-screen text editor (^S save, ^Q quit)" },
    CommandHelp { name: "rm", argument: Some("<path>"), description: "remove a persistent VFS file" },
    CommandHelp { name: "cd", argument: Some("[path]"), description: "change the shell working directory" },
    CommandHelp { name: "pwd", argument: None, description: "print the current working directory" },
    CommandHelp { name: "whoami", argument: None, description: "current shell account" },
    CommandHelp { name: "id", argument: None, description: "UID/GID of the current shell account" },
    CommandHelp { name: "home", argument: None, description: "home path and real directory for the current account" },
    CommandHelp { name: "useradd", argument: Some("<name>"), description: "create an account, asks for the password twice (root only)" },
    CommandHelp { name: "userdel", argument: Some("<name>"), description: "remove an account and an empty home (root only)" },
    CommandHelp { name: "passwd", argument: Some("[user|-l user|-u user|-s [user]]"), description: "change, lock, unlock or show a password" },
    CommandHelp { name: "su", argument: Some("[user]"), description: "switch the shell login identity" },
    CommandHelp { name: "fly", argument: Some("<command>"), description: "authenticate and run one command as root (sudo)" },
    CommandHelp { name: "sudo", argument: Some("<command>"), description: "alias for fly" },
    CommandHelp { name: "fault", argument: None, description: "trigger #BP to verify exception entry (halts by design)" },
    CommandHelp { name: "mem", argument: Some("[map|alloc|free|test]"), description: "physical memory and frame allocator" },
    CommandHelp { name: "heap", argument: Some("[info|test|trim|audit]"), description: "slab heap, GlobalAlloc (Box, Vec), invariants" },
    CommandHelp { name: "layout", argument: Some("[us|de]"), description: "keyboard layout: show or switch US/German" },
    CommandHelp { name: "profile", argument: Some("[max|latency|network|storage|balanced]"), description: "switch performance profile" },
    CommandHelp { name: "bench", argument: Some("[tsc|mem|alu|alloc|all]"), description: "live measurements" },
    CommandHelp { name: "date", argument: None, description: "calendar date from the CMOS real-time clock (UTC)" },
    CommandHelp { name: "time", argument: None, description: "clock time from the CMOS real-time clock (UTC)" },
    CommandHelp { name: "ip", argument: Some("[renew]"), description: "address, netmask, gateway, lease time; renew asks again" },
    CommandHelp { name: "ping", argument: Some("<ipv4>"), description: "send three ICMP echo requests through the active NIC" },
    CommandHelp { name: "dns", argument: Some("<name>|cache|set <ipv4>"), description: "list or set DNS servers, resolve a name, list the cache" },
    CommandHelp { name: "dhcp", argument: None, description: "request an address over DHCP now (alias for ip renew)" },
    #[cfg(feature = "desktop-pet")]
    CommandHelp { name: "mai", argument: Some("[on|off|status|gesture]"), description: "local desktop pet" },
    CommandHelp { name: "install", argument: Some("[list|<n> [ERASE]]"), description: "install AngelOS to another AHCI disk: GPT, FAT32 ESP, AngelFS (root)" },
    CommandHelp { name: "update", argument: Some("[check|status|apply <url>]"), description: "verified system update: stage a signed kernel image and reboot (root)" },
    CommandHelp { name: "settings", argument: None, description: "settings window: appearance, display, network, account, about" },
    CommandHelp { name: "uptime", argument: None, description: "time since boot" },
    CommandHelp { name: "history", argument: None, description: "command history" },
    CommandHelp { name: "version", argument: None, description: "kernel identification" },
    CommandHelp { name: "clear", argument: None, description: "clear the terminal" },
    CommandHelp { name: "reboot", argument: Some("[-y]"), description: "reset the machine (confirms unless -y or now)" },
    CommandHelp { name: "shutdown", argument: Some("[-y|now]"), description: "power off through ACPI S5; poweroff confirms unless -y" },
];

fn print_help() {
    crate::kprintln!("ANGEL SHELL  (angel)");
    for command in COMMANDS {
        let group = match command.name {
            "help" => "Shell",
            "sysinfo" => "System and hardware",
            "user" => "Processes and packages",
            "vfs" | "angelfs" | "cache" => "Files and storage",
            "git" => "Files and storage",
            "whoami" => "Accounts",
            "fault" => "Diagnostics and performance",
            "date" => "Clock and network",
            "install" | "update" => "Administration and session",
            _ => "",
        };
        if !group.is_empty() {
            crate::kprintln!("{}", Ink(ACCENT, group));
        }
        let mut usage = String::from(command.name);
        if let Some(argument) = command.argument {
            usage.push(' ');
            usage.push_str(argument);
        }
        if usage.len() > 30 {
            crate::kprintln!("  {}", usage);
            usage.clear();
        }
        let mut rest = command.description;
        while rest.len() > 46 {
            let end = rest[..46].rfind(' ').unwrap_or(46);
            crate::kprintln!("  {:30}  {}", usage, Ink(DIM, &rest[..end]));
            usage.clear();
            rest = rest[end..].trim_start();
        }
        crate::kprintln!("  {:30}  {}", usage, Ink(DIM, rest));
    }
}

fn yes(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn print_version() {
    crate::kprintln!("{} {}", CODENAME, VERSION);
    crate::kprintln!("  target      {}", crate::TARGET);
    crate::kprintln!("  build       {} / no_std / panic=abort", if cfg!(debug_assertions) { "debug" } else { "release" });
    crate::kprintln!("  ownership   firmware released; no firmware services after handoff");
}

fn print_uptime() {
    let ticks = interrupts::ticks();
    let hz = interrupts::tick_hz().max(1) as u64;
    let milliseconds = (ticks as u128 * 1000 / hz as u128) as u64;
    crate::kprintln!("[time] uptime    {}.{:03} s", milliseconds / 1000, milliseconds % 1000);
    crate::kprintln!("[time] tsc       {} MHz", cpu::info().tsc_hz / 1_000_000);
    crate::kprintln!("[time] timer     {} Hz, {} ticks | source {}", hz, ticks, interrupts::clock_source_name());
}

fn print_sysinfo() {
    let cpu = cpu::info();
    let memory = memmap::stats();
    let profile = profile::current();
    let hz = interrupts::tick_hz().max(1) as u64;
    let milliseconds = (interrupts::ticks() as u128 * 1000 / hz as u128) as u64;
    let boot = crate::boot_time_ms();

    crate::kprintln!("\x1b[1m{} {}\x1b[0m  ({} build, {})", CODENAME, VERSION, if cfg!(debug_assertions) { "debug" } else { "release" }, crate::TARGET);
    crate::kprintln!("  kernel      AngelOS! {}", VERSION);
    crate::kprintln!("  profile     {} ({} Hz tick)", profile.name(), hz);
    crate::kprintln!("  uptime      {}.{:03} s  ({} ticks)", milliseconds / 1000, milliseconds % 1000, interrupts::ticks());
    crate::kprintln!("  boot        {} ms from firmware entry to shell prompt", boot);
    crate::kprintln!("  cpu         {}  {}C/{}T", cpu.brand_str(), cpu.cores, cpu.logical);
    crate::kprintln!("  memory      {} MiB usable | {} / {} frames free | bitmap {} KiB",
        memory.usable_bytes / (1024 * 1024), memory.frame_free, memory.frame_total, memory.bitmap_kib);
    crate::kprintln!("  interrupts  own IDT, PIC remapped to 0x20, clock {}, idle path sti;hlt",
        interrupts::clock_source_name());
    crate::kprintln!("  cpus        {} online AP(s), {} failed, BSP + AP workers",
        smp::online_aps(), smp::failed_aps());
}

