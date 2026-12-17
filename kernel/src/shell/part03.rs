fn print_hardware() {
    let cpu = cpu::info();
    crate::kprintln!("\x1b[1mCPU\x1b[0m");
    crate::kprintln!("  vendor      {}", cpu.vendor_str());
    crate::kprintln!("  brand       {}", cpu.brand_str());
    crate::kprintln!("  family      {}  model {}  stepping {}", cpu.family, cpu.model, cpu.stepping);
    crate::kprintln!("  topology    {} logical | {} physical cores | {} threads per core",
        cpu.logical, cpu.cores, cpu.threads_per_core);
    crate::kprintln!("  tsc         {} MHz (invariant: {})", cpu.tsc_hz / 1_000_000, yes(cpu.has(cpu::F_INVARIANT_TSC)));
    crate::kprintln!("  hybrid      {} (P/E detection lands with AP bring-up)", yes(cpu.hybrid));
    crate::kprintln!("  leaves      basic {:#x} | extended {:#x}", cpu.max_leaf, cpu.max_ext_leaf);

    if cpu.cache_count > 0 {
        crate::kprintln!("  caches");
        for index in 0..cpu.cache_count {
            let cache = &cpu.caches[index];
            crate::kprintln!("    L{} {:<12} {:>6} KiB | line {} B | {} way | shared by {}",
                cache.level, cache.kind_name(), cache.size_kib, cache.line, cache.ways, cache.shared);
        }
    }

    crate::kprint!("  isa         ");
    let mut first = true;
    for (name, flag) in cpu::FEATURE_NAMES {
        if cpu.has(*flag) {
            if !first {
                crate::kprint!(" ");
            }
            crate::kprint!("{}", name);
            first = false;
        }
    }
    crate::kprintln!("");
}

fn print_arch() {
    let info = crate::arch::info();
    crate::kprintln!("\x1b[1mARCH\x1b[0m");
    crate::kprintln!("  cs / ss     {:#04x} / {:#04x}  (own ring-0 code/data descriptors)", info.cs, info.ss);
    crate::kprintln!("  tr          {:#04x}  (64-bit TSS, no hardware task switching)", info.tr);
    crate::kprintln!("  gdt         base {:#x} | limit {:#x}", info.gdt_base, info.gdt_limit);
    crate::kprintln!("  rsp0        {:#x}  (kernel entry stack, used from ring-3 entry on)", info.rsp0);
    crate::kprintln!("  ist1        {:#x}  (double-fault stack, active)", info.ist1);
    crate::kprintln!("  idt         own gates: 32 exceptions + timer, #DF on IST1");
    crate::kprintln!(
        "  #BP gate    {:#x} | stub {:#x} (must match)",
        interrupts::gate_handler(3),
        interrupts::stub_address(3)
    );
    let layout = interrupts::stack_layout();
    crate::kprintln!(
        "  isr stacks  exception {:#x} | timer {:#x} | rsp {:#x}",
        layout.exception_stack_top,
        layout.timer_stack_top,
        layout.current_rsp
    );
    crate::kprintln!(
        "  exc rsp     slot {:#x} | last value {:#x}",
        layout.rsp_save,
        layout.rsp_save_value
    );
}

fn print_mem_stats() {
    let memory = memmap::stats();
    crate::kprintln!("\x1b[1mMEMORY\x1b[0m");
    crate::kprintln!("  described   {} MiB across {} firmware descriptors (RAM + reserved windows)", memory.total_bytes / (1024 * 1024), memory.descriptors);
    crate::kprintln!("  usable      {} MiB in {} conventional regions", memory.usable_bytes / (1024 * 1024), memory.regions);
    crate::kprintln!("  loader      {} KiB (kernel image)", memory.loader_bytes / 1024);
    crate::kprintln!("  acpi        {} KiB", memory.acpi_bytes / 1024);
    crate::kprintln!("  reserved    {} MiB (firmware, runtime services)", memory.reserved_bytes / (1024 * 1024));
    crate::kprintln!("  mmio        {} MiB (device address space, not RAM)", memory.mmio_bytes / (1024 * 1024));
    crate::kprintln!("  frames      {} free / {} total | {} used | frame 4096 B", memory.frame_free, memory.frame_total, memory.frame_used);
    crate::kprintln!("  bitmap      {} KiB at {:#x}", memory.bitmap_kib, memory.bitmap_base);
}

fn print_mem_map() {
    let count = memmap::region_count();
    crate::kprintln!("\x1b[1mMEMORY MAP\x1b[0m  {} regions", count);
    for index in 0..count.min(32) {
        if let Some(region) = memmap::region(index) {
            crate::kprintln!("  {:#012x}  {:>8} KiB  {}", region.start, region.pages * 4, memmap::kind_name(region.ty));
        }
    }
    if count > 32 {
        crate::kprintln!("  ... {} more regions", count - 32);
    }
}

fn command_mem(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" => print_mem_stats(),
        "map" => print_mem_map(),
        "test" => {
            let frames = parse_usize(args.get(1).copied().unwrap_or("16"), 16).clamp(1, 1024);
            let ok = memmap::frame_self_test(frames);
            crate::kprintln!("[mem] self-test    {} frames written and verified: {}", frames, status(ok));
        }
        "stress" => {
            let cycles = parse_usize(args.get(1).copied().unwrap_or("100000"), 100000).clamp(1, 5_000_000);
            let (alloc_failures, coalesce_failures) = memmap::buddy_self_test(cycles);
            let ok = alloc_failures == 0 && coalesce_failures == 0;
            crate::kprintln!(
                "[mem] stress       {} alloc/free cycles, 1000 coalescing rounds: {}",
                cycles,
                status(ok)
            );
            if !ok {
                crate::kprintln!("[mem] failures     alloc={} coalesce={}", alloc_failures, coalesce_failures);
            }
        }
        "alloc" => {
            let frames = parse_usize(args.get(1).copied().unwrap_or("1"), 1).max(1);
            match memmap::alloc_frames(frames) {
                Some(base) => crate::kprintln!("[mem] allocated    {} frames ({} KiB) at {:#x}  ->  free with: mem free {:#x} {}",
                    frames, frames * 4, base, base, frames),
                None => crate::kprintln!("[mem] alloc        no contiguous run of {} frames", frames),
            }
        }
        "free" => {
            let base = parse_hex(args.get(1).copied().unwrap_or("0"), 0);
            let frames = parse_usize(args.get(2).copied().unwrap_or("1"), 1).max(1);
            memmap::free_frames(base, frames);
            crate::kprintln!("[mem] freed        {} frames at {:#x}", frames, base);
        }
        other => crate::kprintln!("[mem] usage        mem [map|alloc <frames>|free <addr> <frames>|test [frames]]  (got '{}')", other),
    }
}

fn print_smp() {
    crate::kprintln!("\x1b[1mANGEL SMP\x1b[0m  APs start through INIT/SIPI and the 0x8000 trampoline");
    crate::kprintln!(
        "  summary    {} discovered | {} APs online | {} failed | trampoline {}",
        acpi::cpu_count(),
        smp::online_aps(),
        smp::failed_aps(),
        if smp::trampoline_ready() { "present" } else { "absent" }
    );
    for row in smp::rows() {
        crate::kprintln!(
            "[smp] cpu {}      apic {:>3} | {:<10} | work {} | processes {}",
            row.index,
            row.apic_id,
            smp::state_name(row.state),
            row.work,
            row.proc_runs
        );
    }
    crate::kprintln!("  commands   smp test  (all online APs must advance independently)");
}

fn print_cpus() {
    let online = smp::online_cpus();
    crate::kprintln!(
        "\x1b[1mANGEL CPUs\x1b[0m  {} online | {} discovered | {} failed",
        online,
        acpi::cpu_count(),
        smp::failed_aps()
    );
    for row in smp::rows() {
        if row.state != smp::STATE_BSP && row.state != smp::STATE_ONLINE {
            continue;
        }
        let role = if row.state == smp::STATE_BSP { "boot" } else { "app" };
        crate::kprintln!(
            "[cpus] cpu {}      apic {:>3} | {} | processes {} | switches {}",
            row.index,
            row.apic_id,
            role,
            row.proc_runs,
            row.switches
        );
    }
    crate::kprintln!("  note       process counts are ring-3 dispatches made on each CPU");
}

fn command_cpus(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_cpus(),
        other => crate::kprintln!("[cpus] usage      cpus  (got '{}')", other),
    }
}

fn command_sched(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "bench" => {
            let report = sched::bench();
            crate::kprintln!(
                "[sched] bench    {} CPUs, context switches/s: {} / {} / {} | median {} | {} iterations",
                report.cpus,
                report.samples[0],
                report.samples[1],
                report.samples[2],
                report.median,
                report.iterations
            );
        }
        "" | "info" => {
            let info = sched::info();
            crate::kprintln!(
                "[sched] cpu {} | current thread {} | switches {} | reaped {} | APs {} | steal attempts {} steals {}",
                info.cpu,
                info.current_id,
                info.switches,
                info.reaped,
                info.online,
                info.steal_attempts,
                info.steals
            );
        }
        "stats" => {
            let stats = sched::steal_stats();
            crate::kprintln!(
                "[sched] stats    {} steal attempts, {} steals, {} stolen threads",
                stats.attempts,
                stats.steals,
                stats.stolen
            );
            for cpu in 0..smp::MAX_CPUS {
                let state = smp::state_of(cpu);
                if state == smp::STATE_BSP || state == smp::STATE_ONLINE {
                    crate::kprintln!(
                        "[sched] queue {}   {} | length {}",
                        cpu,
                        smp::state_name(state),
                        stats.queues[cpu]
                    );
                }
            }
        }
        "test" => {
            let report = sched::self_test();
            let pass = sched::test_passed(&report);
            crate::kprintln!(
                "[sched] threads  {} CPUs, {}/{} exited, {} switches, min {} iterations: {}",
                report.cpus,
                report.done,
                report.spawned,
                report.switches,
                report.minimum,
                status(pass)
            );
        }
        "steal" => {
            let report = sched::steal_test();
            let pass = sched::steal_passed(&report);
            crate::kprintln!(
                "[sched] steal    {} CPUs, {}/{} done, {} stolen, {} attempts: {}",
                report.cpus,
                report.done,
                report.spawned,
                report.stolen,
                report.attempts,
                status(pass)
            );
        }
        other => crate::kprintln!("[sched] usage     sched [info|stats|test|steal|bench]  (got '{}')", other),
    }
}

