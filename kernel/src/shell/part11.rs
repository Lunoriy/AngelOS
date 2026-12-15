fn print_ahci() {
    let report = ahci::info();
    crate::kprintln!("\x1b[1mANGEL AHCI\x1b[0m  single-sector SATA path (READ/WRITE DMA EXT + FLUSH)");
    if !report.found {
        crate::kprintln!("  controller  unavailable: {}", report.error);
        return;
    }
    crate::kprintln!(
        "[ahci] controller  BAR5={:#x} | version {:#x} | PI={:#x} | port {}",
        report.bar,
        report.version,
        report.implemented_ports,
        report.port
    );
    crate::kprintln!(
        "[ahci] port        signature {:#06x} | SSTS {:#x} | TFD {:#x}",
        report.signature,
        report.ssts,
        report.tfd
    );
    if report.sector_read {
        crate::kprintln!(
            "[ahci] sector 0    signature {:#06x} | first {:02x} {:02x} {:02x} {:02x} | DMA {} bytes",
            report.signature_word,
            report.first_bytes[0],
            report.first_bytes[1],
            report.first_bytes[2],
            report.first_bytes[3],
            report.last_prdbc
        );
    } else {
        crate::kprintln!("  sector 0    read failed: {}", report.error);
    }
    if !report.error.is_empty() && report.sector_read {
        crate::kprintln!("  note        {}", report.error);
    }
}

fn print_gpt() {
    let report = gpt::info();
    crate::kprintln!("\x1b[1mANGEL GPT\x1b[0m  read-only GUID Partition Table");
    if !report.valid {
        crate::kprintln!("  unavailable {}", report.error);
        return;
    }
    crate::kprintln!(
        "  header     revision {:#x} | size {} | header CRC {} | entries CRC {}",
        report.revision,
        report.header_size,
        yes(report.header_crc_ok),
        yes(report.entries_crc_ok)
    );
    crate::kprintln!(
        "  table      entries LBA {} | {:#x} entries x {} bytes | usable {}-{}",
        report.entries_lba,
        report.entry_count,
        report.entry_size,
        report.first_usable,
        report.last_usable
    );
    let mut index = 0;
    while index < report.partitions {
        if let Some(partition) = gpt::partition(index) {
            let name = core::str::from_utf8(&partition.name[..partition.name_len]).unwrap_or("?");
            crate::kprintln!(
                "[gpt] partition {}  LBA {}-{} | {} | attributes {:#x} | '{}'",
                partition.index,
                partition.first_lba,
                partition.last_lba,
                gpt::type_name(&partition.type_guid),
                partition.attributes,
                name
            );
        }
        index += 1;
    }
}

fn command_gpt(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" | "list" => print_gpt(),
        other => crate::kprintln!("[gpt] usage       gpt [info|list]  (got '{}')", other),
    }
}

fn command_ahci(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_ahci(),
        "read" => {
            let mut sector = [0u8; 512];
            if ahci::read_sector(0, &mut sector) {
                crate::kprintln!(
                    "[ahci] read        LBA 0, 512 bytes | signature {:#06x}",
                    u16::from_le_bytes([sector[510], sector[511]])
                );
            } else {
                crate::kprintln!("[ahci] read        LBA 0 failed (see `ahci info`)");
            }
        }
        other => crate::kprintln!("[ahci] usage       ahci [info|read]  (got '{}')", other),
    }
}

fn command_pci(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" | "list" => print_pci(args),
        other => crate::kprintln!("[pci] usage       pci [info|list]  (got '{}')", other),
    }
}

fn command_vm(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => {
            let state = paging::stats();
            crate::kprintln!(
                "[vm ] paging       {} | 4-level | own CR3 {:#x} | {} MiB identity-mapped | 2 MiB pages",
                if state.active { "active" } else { "inactive" },
                state.root,
                state.mapped_bytes / (1024 * 1024)
            );
            if let Some(pa) = paging::translate(state.root) {
                crate::kprintln!("[vm ] self-map      CR3 {:#x} -> {:#x} (page tables are mapped)", state.root, pa);
            }
            crate::kprintln!(
                "[vm ] w^x          {} | text RX {} KiB | rodata {} KiB + data {} KiB NX | image {} KiB at {:#x}",
                if state.wx_active { "active" } else { "inactive" },
                state.text_bytes / 1024,
                state.ro_bytes / 1024,
                state.rw_bytes / 1024,
                state.image_bytes / 1024,
                state.image_base
            );
            crate::kprintln!("[vm ] cpu state     EFER.NXE={} CR0.WP={} | RWX sections={}",
                yes(state.nx), yes(state.wp), state.wx_conflicts);
            crate::kprintln!("[vm ] hardening     CR4.SMEP={} | CR4.SMAP={} | AC only around validated user copies",
                yes(state.smep), yes(state.smap));
            crate::kprintln!("[vm ] commands      vm test  (map/translate/unmap + NX/W^X)  |  vm fault (fatal, by design)");
        }
        "test" => {
            let ok = paging::self_test();
            crate::kprintln!(
                "[vm ] page test    map/translate/unmap: {}",
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            let wx = paging::wx_self_test();
            crate::kprintln!(
                "[vm ] wx test      NX/W^X: {} checks: {}",
                wx.checks,
                if wx.failures == 0 { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if wx.failures != 0 {
                crate::kprintln!("[vm ] failures     {} of {} W^X checks", wx.failures, wx.checks);
            }
        }
        "fault" => {
            crate::kprintln!("[vm ] fault test   reading an unmapped page; faults are fatal in stage 2");
            let _ = unsafe { core::ptr::read_volatile(0xFFFF_9000_0000_0000u64 as *const u64) };
        }
        other => crate::kprintln!("[vm ] usage        vm [info|test|fault]  (got '{}')", other),
    }
}

fn command_profile(args: &[&str]) {
    match args.first().copied() {
        None => {
            crate::kprintln!("\x1b[1mPERFORMANCE PROFILES\x1b[0m");
            for profile in profile::Profile::ALL {
                let marker = if profile == profile::current() { "\x1b[38;5;82m*\x1b[0m" } else { " " };
                crate::kprintln!("  {} {:<22} tick {:>4} Hz  {}", marker, profile.short(), profile.policy().tick_hz, profile.description());
            }
            crate::kprintln!("  active: \x1b[38;5;213m{}\x1b[0m", profile::current().name());
        }
        Some(name) => match profile::Profile::from_name(name) {
            Some(profile) => {
                let policy = profile::apply(profile);
                crate::kprintln!("[perf] {} \x1b[38;5;82mactive\x1b[0m", profile.name());
                crate::kprintln!("       tick         {} Hz  (enforced now)", policy.tick_hz);
                crate::kprintln!("       placement    {}", policy.placement);
                crate::kprintln!("       migration    {}", policy.migration);
                crate::kprintln!("       irq          {}", policy.irq);
                crate::kprintln!("       io           {}", policy.io);
                crate::kprintln!("       numa         {}", policy.numa);
            }
            None => crate::kprintln!("[perf] unknown profile '{}' - try: max, latency, network, storage, balanced", name),
        },
    }
}

fn command_bench(args: &[&str]) {
    // Metric semantics, so a reported number can never be read as a different one:
    // memcpy = bytes moved per second (source read + destination write counted once),
    // alu = dependent 64-bit operations, alloc = alloc+free pairs.
    let what = args.first().copied().unwrap_or("all");
    let all = what == "all";
    if !all && !matches!(what, "tsc" | "mem" | "alu" | "alloc") {
        crate::kprintln!("[bench] usage      bench [tsc|mem|alu|alloc|all]");
        return;
    }

    let cpu = cpu::info();
    crate::kprintln!("\x1b[1mANGEL BENCH\x1b[0m  measured on this machine, no estimates");
    crate::kprintln!("  kernel      {} {} | {} build | {}", CODENAME, VERSION, if cfg!(debug_assertions) { "debug" } else { "release" }, crate::TARGET);
    crate::kprintln!("  cpu         {} | {}C/{}T | tsc {} MHz", cpu.brand_str(), cpu.cores, cpu.logical, cpu.tsc_hz / 1_000_000);
    crate::kprintln!("  profile     {} | tick {} Hz", profile::current().name(), interrupts::tick_hz());
    crate::kprintln!("  method      3 samples per metric, median; {} ms time slice per sample", bench::SAMPLE_MS);
    crate::kprintln!("  ---");

    if all || what == "tsc" {
        crate::kprintln!("  tsc          {:>6} MHz   PIT-calibrated (invariant: {})", cpu.tsc_hz / 1_000_000, yes(cpu.has(cpu::F_INVARIANT_TSC)));
    }
    if all || what == "mem" {
        crate::kprintln!("  memcpy       {:>6} MiB/s  {} MiB working set, 8-byte volatile copy", bench::median_of_three(bench::memcpy_mibs), 4);
    }
    if all || what == "alu" {
        crate::kprintln!("  alu          {:>6} Mops/s dependent 64-bit xor-shift/multiply chain", bench::median_of_three(bench::alu_mops));
    }
    if all || what == "alloc" {
        crate::kprintln!("  frame alloc  {:>6} ops/s  allocate + free one 4 KiB frame", bench::median_of_three(bench::alloc_ops_per_sec));
    }
}

