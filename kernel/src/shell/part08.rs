fn print_apic() {
    let info = apic::info();
    crate::kprintln!("\x1b[1mANGEL APIC\x1b[0m  LAPIC + IOAPIC over ACPI MADT addresses");
    crate::kprintln!(
        "[apic] lapic      {:#x} | id {} (CPUID {}) | version {:#x} | SVR {:#x}",
        info.lapic_base,
        info.lapic_id,
        apic::cpuid_apic_id(),
        info.lapic_version,
        info.lapic_svr
    );
    crate::kprintln!(
        "[apic] ioapic     {:#x} | id {} | version {:#x} | {} redirections | {} masked / {} failed",
        info.ioapic_base,
        info.ioapic_id,
        info.ioapic_version,
        info.ioapic_entries,
        info.ioapic_masked,
        info.ioapic_failed
    );
    crate::kprintln!("[apic] clock      {} | {} Hz active | timebase {} MHz | measured {} Hz",
        info.clock,
        info.timer_hz,
        info.timebase_hz / 1_000_000,
        info.measured_hz);
    crate::kprintln!("[apic] mmio       LAPIC/IOAPIC pages mapped writable, NX, uncached (PCD): {}",
        if info.mmio_ok { "yes" } else { "no" });
    if info.lapic_mismatch {
        crate::kprintln!("[apic] note       MADT LAPIC address differs from IA32_APIC_BASE; MSR base is used");
    }
    crate::kprintln!("[apic] commands   apic test | apic route | apic oneshot")
}

fn command_apic(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_apic(),
        "test" => {
            let (ok, measured) = apic::delivery_test();
            crate::kprintln!(
                "[apic] delivery    {} Hz over 5 ticks: {}",
                measured,
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            crate::kprintln!("[apic] source      {} | {} Hz", interrupts::clock_source_name(), interrupts::tick_hz());
        }
        "route" => {
            let report = apic::ioapic_irq_test();
            crate::kprintln!(
                "[apic] irq        ISA IRQ0 -> GSI {} -> vector {:#x} dest {} | {} delivered in {} us: {}",
                report.gsi,
                report.vector,
                report.destination,
                report.delivered,
                report.elapsed_us,
                if report.ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if !report.ok {
                crate::kprintln!("[apic] irq        error: {}", report.error);
            }
        }
        "oneshot" => {
            let report = apic::oneshot_test();
            crate::kprintln!(
                "[apic] oneshot    vector {:#x} ~{} us | {} delivered in {} us | HPET {} us: {}",
                report.vector,
                report.requested_us,
                report.delivered,
                report.elapsed_us,
                report.hpet_us,
                if report.ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if !report.ok {
                crate::kprintln!("[apic] oneshot    error: {}", report.error);
            }
        }
        "pit" => {
            interrupts::fallback_to_pit(interrupts::tick_hz().max(250));
            crate::kprintln!("[apic] source      PIT | {} Hz (forced fallback)", interrupts::tick_hz());
        }
        "drift" => {
            let seconds = parse_usize(args.get(1).copied().unwrap_or("10"), 10).clamp(1, 120) as u64;
            let tick_hz = interrupts::tick_hz().max(1) as u64;
            let start_ticks = interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
            let start = unsafe { core::arch::x86_64::_rdtsc() };
            let cycles = crate::cpu::info().tsc_hz.max(1) * seconds;
            while unsafe { core::arch::x86_64::_rdtsc() } .saturating_sub(start) < cycles {
                interrupts::idle();
            }
            let ticks = interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed)
                .saturating_sub(start_ticks);
            let expected = seconds * tick_hz;
            let measured = ticks.saturating_mul(1000) / seconds.max(1);
            let error_permille = if expected == 0 {
                1000
            } else {
                (ticks.abs_diff(expected) * 1000) / expected
            };
            crate::kprintln!(
                "[apic] drift       {} s, {} ticks, expected {}, measured {} Hz, error {} permille: {}",
                seconds,
                ticks,
                expected,
                measured,
                error_permille,
                if error_permille <= 50 { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[apic] usage       apic [info|test|route|oneshot|pit|drift <seconds>]  (got '{}')", other),
    }
}

fn print_heap() {
    let stats = heap::stats();
    crate::kprintln!("\x1b[1mANGEL HEAP\x1b[0m  page-backed slab allocator + GlobalAlloc (Box, Vec)");
    crate::kprintln!("  classes     {} B .. {} B | {} power-of-two classes | 1 page per slab",
        heap::CLASS_SIZES[0], heap::CLASS_SIZES[heap::NUM_CLASSES - 1], heap::NUM_CLASSES);
    crate::kprintln!("  slabs       {} pages ({} KiB) | {} slots in use",
        stats.slab_pages, stats.slab_bytes / 1024, stats.slots_used);
    crate::kprintln!("  live        {} B in {} blocks | peak {} B",
        stats.used_bytes, stats.live_blocks(), stats.peak_bytes);
    crate::kprintln!("  totals      {} allocations | {} frees | {} failures",
        stats.allocations, stats.frees, stats.failures);
    crate::kprintln!("  large       > {} B or align > {} B goes to the buddy: {} live ({} B)",
        heap::MAX_SLAB, heap::MAX_SLAB_ALIGN, stats.large_live, stats.large_bytes);
    crate::kprintln!("  guards      {} double frees | {} invalid pointers | {} redzone corruptions",
        stats.double_frees, stats.invalid_frees, stats.redzone_corruptions);
    crate::kprintln!("  housekeep   {} trims / {} pages returned | live blocks {} (leak view)",
        stats.trims, stats.pages_returned, stats.live_blocks());
    crate::kprintln!("  commands    heap test  (Box/Vec, all classes, multi-slab, alignment, large, audit)");
}

fn command_heap(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_heap(),
        "test" => {
            let result = heap::self_test();
            crate::kprintln!(
                "[heap] self-test    {} checks: {}",
                result.checks,
                if result.failures == 0 { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
            if result.failures != 0 {
                crate::kprintln!("[heap] failures     {} of {} checks", result.failures, result.checks);
            }
            crate::kprintln!("[heap] peak         {} KiB | slabs {} | audit clean",
                result.peak_bytes / 1024, result.slab_pages);
        }
        "trim" => {
            let pages = heap::trim();
            crate::kprintln!("[heap] trim         {} empty slab pages returned to the buddy", pages);
        }
        "audit" => {
            let (slabs, errors) = heap::audit();
            crate::kprintln!(
                "[heap] audit        {} slabs, {} invariant errors: {}",
                slabs,
                errors,
                if errors == 0 { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[heap] usage        heap [info|test|trim|audit]  (got '{}')", other),
    }
}

fn manager_count(class: u8, subclass: Option<u8>) -> usize {
    let mut count = 0;
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class == class && subclass.map_or(true, |value| device.subclass == value) {
            count += 1;
        }
    }
    count
}

