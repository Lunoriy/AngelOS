fn command_su(args: &[&str]) {
    let current = users::shell_account();
    let target_name = args.first().copied().unwrap_or("root");
    let Some(target) = users::lookup(target_name) else {
        crate::kprintln!("[users] su        unknown account '{}'", target_name);
        return;
    };
    if target.uid == current.uid {
        crate::kprintln!("[users] su        already {}", current.name());
        return;
    }
    if target.locked {
        crate::kprintln!("[users] su        {} is locked; set a password first", target.name());
        return;
    }
    if !current.is_root() {
        let Some(len) = ask_secret("Password: ") else {
            return;
        };
        if !users::authenticate(target.name(), line_text(len)) {
            crate::kprintln!("[users] su        authentication failed for {}", target.name());
            return;
        }
    }
    if let Some(account) = users::switch_shell(target.name()) {
        crate::kprintln!(
            "[users] switch    {} -> {} uid={} gid={} home={}",
            current.name(),
            account.name(),
            account.uid,
            account.gid,
            account.home()
        );
        match vfs::chdir(account.home(), account.uid, account.gid) {
            Ok(_) => print_cwd(),
            Err(error) => crate::kprintln!("[vfs] error     home: {}", error),
        }
    }
}

fn command_elevate(text: &str, name: &str) {
    let command = text.strip_prefix(name).unwrap_or("").trim_start();
    if command.is_empty() {
        crate::kprintln!("[users] usage     {} <command>", name);
        return;
    }
    // `read_secret` reuses the shell line buffer. Copy the command before the
    // prompt, otherwise a password can overwrite its first bytes; a short
    // prefix such as `fly` makes that immediately visible (`id` -> `ld`).
    let mut command_buf = [0u8; LINE_MAX];
    let command_len = command.len().min(LINE_MAX - 1);
    command_buf[..command_len].copy_from_slice(&command.as_bytes()[..command_len]);
    let command = core::str::from_utf8(&command_buf[..command_len]).unwrap_or("");
    let current = users::shell_account();
    if !current.is_root() {
        let prompt = if name == "fly" { "[fly] password: " } else { "[sudo] password: " };
        let Some(len) = ask_secret(prompt) else {
            return;
        };
        if !users::authenticate(current.name(), line_text(len)) {
            crate::kprintln!("[users] {:<9} authentication failed for {}", name, current.name());
            return;
        }
        crate::kprintln!(
            "[users] {:<9} authenticated {}; executing as root",
            name,
            current.name()
        );
    }
    if users::switch_shell("root").is_none() {
        crate::kprintln!("[users] {:<9} root account unavailable", name);
        return;
    }
    execute(command);
    if !current.is_root() {
        let _ = users::switch_shell(current.name());
    }
}

fn print_irq() {
    let gate = crate::interrupts::irq_gate_handler(irq::VECTOR_BASE)
        .map(|handler| alloc::format!("{:#x}", handler))
        .unwrap_or_else(|| alloc::string::String::from("MISSING"));
    let info = irq::router_info();
    crate::kprintln!("\x1b[1mANGEL IRQ ROUTER\x1b[0m  device vectors + IOAPIC INTx");
    crate::kprintln!(
        "[irq] vectors     {:#04x}-{:#04x} | {} active | {} free | {} deliveries | {} rejected",
        irq::VECTOR_BASE,
        irq::VECTOR_END,
        info.routes,
        info.free_vectors,
        info.deliveries,
        info.rejected
    );
    crate::kprintln!("[irq] gate        {:#04x} -> {}", irq::VECTOR_BASE, gate);
    if info.lpc_found {
        crate::kprintln!(
            "[irq] pci         LPC 00:1f.0 | PIRQA={:#04x} PIRQB={:#04x} PIRQC={:#04x} PIRQD={:#04x}",
            info.pirq[0], info.pirq[1], info.pirq[2], info.pirq[3]
        );
    } else {
        crate::kprintln!("[irq] pci         no ICH9 LPC bridge; only firmware Interrupt Line fallback");
    }
    let mut shown = 0usize;
    for index in 0..irq::VECTOR_COUNT {
        if let Some(route) = irq::route_at(index) {
            crate::kprintln!(
                "[irq] route       {:02x}:{:02x}.{} pin {} -> link {} PIRQ {:#04x} -> GSI {} -> vector {:#04x} dest {} | {} | {} delivery",
                route.bus,
                route.device,
                route.function,
                pci::pin_name(route.pin),
                route.link,
                route.pirq,
                route.gsi,
                route.vector,
                route.destination,
                route.owner,
                irq::deliveries(route.vector)
            );
            shown += 1;
        }
    }
    if shown == 0 {
        crate::kprintln!("[irq] routes      none active");
    }
}

fn command_irq(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_irq(),
        "alloc" => {
            let report = irq::vector_test();
            crate::kprintln!(
                "[irq] alloc       {} vectors allocated, {} free after, reuse={} unique={}: {}",
                report.allocated,
                report.free_after,
                if report.reused { "yes" } else { "no" },
                if report.unique { "yes" } else { "no" },
                if report.ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if !report.ok {
                crate::kprintln!("[irq] error       {}", report.error);
            }
        }
        "test" => {
            let target_cpu = args
                .get(1)
                .and_then(|raw| raw.parse::<usize>().ok())
                .unwrap_or_else(smp::current_index);
            let state = smp::state_of(target_cpu);
            if target_cpu != 0 && state != smp::STATE_ONLINE {
                crate::kprintln!(
                    "[irq] error       CPU {} is not online (state {})",
                    target_cpu,
                    smp::state_name(state)
                );
                return;
            }
            let Some(destination) = smp::apic_id(target_cpu) else {
                crate::kprintln!("[irq] error       CPU {} has no APIC ID", target_cpu);
                return;
            };
            if destination > 0xFF {
                crate::kprintln!("[irq] error       APIC ID {} is not xAPIC-addressable", destination);
                return;
            }
            let report = ahci::interrupt_test(destination as u8, target_cpu);
            crate::kprintln!(
                "[irq] ahci        {} -> GSI {} -> vector {:#04x} | dest cpu {} apic {} -> handler cpu {} apic {} | {} interrupt(s), sector read={}: {}",
                if report.link == 0xFF {
                    alloc::format!("line {}", report.pirq)
                } else {
                    alloc::format!("link {} PIRQ {:#04x}", report.link, report.pirq)
                },
                report.gsi,
                report.vector,
                target_cpu,
                destination,
                report.handler_cpu,
                report.handler_apic,
                report.interrupts,
                if report.sector_read { "yes" } else { "no" },
                if report.ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if !report.ok {
                crate::kprintln!("[irq] error       {}", report.error);
                crate::kprintln!(
                    "[irq] detail      PxIS={:#010x} PxCI={:#x} GHC={:#x}",
                    report.port_is,
                    report.port_ci,
                    report.ghc
                );
            }
        }
        other => crate::kprintln!("[irq] usage       irq [info|test [cpu]|alloc]  (got '{}')", other),
    }
}

fn command_smp(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_smp(),
        "test" => {
            let (ok, count, delta) = smp::parallel_test();
            crate::kprintln!(
                "[smp] parallel   {} AP(s), {} worker increments: {}",
                count,
                delta,
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            let (ok, count, cycles, failures) = smp::alloc_test();
            crate::kprintln!(
                "[smp] alloc      {} AP(s), {} concurrent alloc/free cycles, {} failures: {}",
                count,
                cycles,
                failures,
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            let ipi = smp::ipi_test();
            crate::kprintln!(
                "[smp] ipi        {} AP(s), resched {}/{}, wake {}/{}, tlb {}/{} ack, {} us: {}",
                ipi.aps,
                ipi.resched,
                ipi.aps,
                ipi.wake,
                ipi.aps,
                ipi.tlb_acked,
                ipi.tlb_sent,
                ipi.elapsed_us,
                if ipi.passed() { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        "ipi" => {
            let ipi = smp::ipi_test();
            crate::kprintln!(
                "[smp] ipi        {} AP(s), resched {}/{}, wake {}/{}, tlb {}/{} ack, {} us: {}",
                ipi.aps,
                ipi.resched,
                ipi.aps,
                ipi.wake,
                ipi.aps,
                ipi.tlb_acked,
                ipi.tlb_sent,
                ipi.elapsed_us,
                if ipi.passed() { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        "alloc" => {
            let (ok, count, cycles, failures) = smp::alloc_test();
            crate::kprintln!(
                "[smp] alloc      {} AP(s), {} concurrent alloc/free cycles, {} failures: {}",
                count,
                cycles,
                failures,
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[smp] usage      smp [info|test|ipi|alloc]  (got '{}')", other),
    }
}

