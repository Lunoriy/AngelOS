fn print_bluetooth() {
    let report = bluetooth::info();
    crate::kprintln!("\x1b[1mANGEL BLUETOOTH\x1b[0m  HCI over COM2 (H4)");
    if !report.initialized {
        crate::kprintln!("[bt] state      not initialised: {}", report.error);
        crate::kprintln!("[bt] hint       connect an HCI test controller to COM2, then 'bluetooth init'");
        return;
    }
    let address = bluetooth::bd_addr_text(&report);
    crate::kprintln!(
        "[bt] controller  HCI {:#04x} rev {:#06x} | LMP {} | manufacturer {:#06x} | BD_ADDR {}",
        report.hci_version,
        report.hci_revision,
        report.lmp_version,
        report.manufacturer,
        core::str::from_utf8(&address[..17]).unwrap_or("??")
    );
    crate::kprintln!(
        "[bt] buffers     ACL MTU {} x{} | SCO MTU {} x{}",
        report.acl_mtu, report.acl_packets, report.sco_mtu, report.sco_packets
    );
    crate::kprintln!("[bt] transport  COM2 115200 8N1 | HCI commands {} | events {}", report.commands, report.events);
}

fn command_bluetooth(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_bluetooth(),
        "init" | "test" => {
            let ok = bluetooth::init();
            print_bluetooth();
            crate::kprintln!(
                "[bt] self-test  controller bring-up: {}",
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[bt] usage        bluetooth [info|init|test]  (got '{}')", other),
    }
}

fn print_bootinfo() {
    let info = bootinfo::info();
    let valid = bootinfo::validate();
    crate::kprintln!("\x1b[1mANGEL BOOTINFO\x1b[0m  versioned handoff data (no firmware calls after ExitBootServices)");
    crate::kprintln!(
        "[bootinfo] header    magic={:#x} version={} size={} checksum={:#x}",
        info.magic, info.version, info.size, info.checksum
    );
    crate::kprintln!(
        "[bootinfo] framebuffer {} | base={:#x} {}x{} stride={} bytes={} | rsdp={:#x}",
        if info.framebuffer.valid { "yes" } else { "none" },
        info.framebuffer.base,
        info.framebuffer.width,
        info.framebuffer.height,
        info.framebuffer.stride,
        info.framebuffer.bytes,
        info.rsdp
    );
    crate::kprintln!(
        "[bootinfo] memory    map={:#x} bytes={} key={:#x} desc={} | {} regions / {} descriptors | usable {} MiB",
        info.memory_map_addr,
        info.memory_map_bytes,
        info.memory_map_key,
        info.descriptor_size,
        info.regions,
        info.descriptors,
        info.usable_bytes / (1024 * 1024)
    );
    crate::kprintln!(
        "[bootinfo] kernel    base={:#x} size={} KiB entry={:#x} | validation: {}",
        info.kernel_base,
        info.kernel_size / 1024,
        info.kernel_entry,
        if valid { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
    );
    if !valid {
        crate::kprintln!("[bootinfo] error     {}", bootinfo::last_error());
    }
}

fn print_acpi() {
    let info = acpi::info();
    crate::kprintln!("\x1b[1mANGEL ACPI\x1b[0m  firmware tables, checksum-validated during boot");
    if !info.valid {
        crate::kprintln!("  no valid RSDP captured");
        return;
    }
    crate::kprintln!("  root       {}", if info.xsdt { "XSDT (ACPI 2.0+)" } else { "RSDT (ACPI 1.0)" });
    crate::kprintln!("  bsp apic   {}", info.bsp_apic_id);
    crate::kprintln!("  cpus       {} enabled LAPIC/x2APIC entries", info.cpus);
    crate::kprintln!("  lapic      {:#x} (MADT address / override)", info.lapic_addr);
    crate::kprintln!("  ioapic     {} at {:#x} | {} ISA IRQ overrides", info.ioapics, info.ioapic_addr, info.isa_overrides);
    if info.fadt {
        crate::kprintln!("  fadt       pm_timer={:#x} len={} | {} bit",
            info.pm_timer_port, info.pm_timer_len, if info.pm_timer_64bit { 32 } else { 24 });
    }
    if info.hpet {
        crate::kprintln!("  hpet       base={:#x} | {} MHz | {} timers | rev {:#x} | MMIO probed={}",
            info.hpet_base, info.hpet_frequency_hz / 1_000_000, info.hpet_timers,
            info.hpet_revision, if info.hpet_probed { "yes" } else { "no" });
    }
    crate::kprintln!("  ecam       {:#x}", info.ecam_base);
    crate::kprintln!("  tables     {}", info.tables);
    for (signature, address) in acpi::table_signatures() {
        if signature == 0 {
            break;
        }
        let text = acpi::signature_text(signature);
        crate::kprintln!("    {}  {:#x}", core::str::from_utf8(&text).unwrap_or("????"), address);
    }
}

fn print_pci(args: &[&str]) {
    let report = pci::info();
    let list_all = args.first().copied() == Some("list");
    crate::kprintln!("\x1b[1mANGEL PCI\x1b[0m  read-only ECAM enumeration (no BAR writes, no IRQ programming)");
    crate::kprintln!(
        "  ecam       segment {} | buses {}-{} | {} buses scanned | {} functions",
        report.segment,
        report.start_bus,
        report.end_bus,
        report.buses_scanned,
        report.functions
    );
    crate::kprintln!(
        "  result     {} devices | {} configuration pages | {} map failures | {}",
        report.devices,
        report.mapped_pages,
        report.config_failures,
        if report.truncated { "TRUNCATED" } else { "complete" }
    );
    if !report.error.is_empty() {
        crate::kprintln!("  error      {}", report.error);
        return;
    }
    let limit = if list_all { report.devices } else { report.devices.min(16) };
    for index in 0..limit {
        let Some(device) = pci::device(index) else {
            break;
        };
        crate::kprintln!(
            "[pci] {:02x}:{:02x}.{} {:04x}:{:04x} {} [{:02x}/{:02x}/{:02x}] hdr {:02x} msi={} msix={} pcie={} int={} line={}",
            device.bus,
            device.device,
            device.function,
            device.vendor,
            device.device_id,
            pci::class_name(device.class, device.subclass),
            device.class,
            device.subclass,
            device.prog_if,
            device.header,
            yes(device.msi),
            yes(device.msix),
            yes(device.pcie),
            pci::pin_name(device.interrupt_pin),
            device.interrupt_line
        );
        if device.bars.iter().any(|bar| *bar != 0) {
            crate::kprintln!(
                "       bars      0={:#x} ({}) 1={:#x} ({}) 2={:#x} ({}) 3={:#x} ({}) 4={:#x} ({}) 5={:#x} ({})",
                device.bars[0], pci::bar_text(&device, 0),
                device.bars[1], pci::bar_text(&device, 1),
                device.bars[2], pci::bar_text(&device, 2),
                device.bars[3], pci::bar_text(&device, 3),
                device.bars[4], pci::bar_text(&device, 4),
                device.bars[5], pci::bar_text(&device, 5)
            );
        }
    }
    if limit < report.devices {
        crate::kprintln!("[pci] {} more; use `pci list`", report.devices - limit);
    }
    if let Some(lpc) = (0..report.devices)
        .filter_map(pci::device)
        .find(|device| device.bus == 0 && device.device == 0x1f && device.function == 0)
    {
        let mut line = alloc::string::String::new();
        for offset in 0x60..=0x63u16 {
            if let Some(value) = pci::config_read_u8(&lpc, offset) {
                let _ = core::fmt::Write::write_fmt(
                    &mut line,
                    format_args!(" {}={:#04x}", offset, value),
                );
            }
        }
        crate::kprintln!("[pci] lpc pirq    00:1f.0{}", line);
    }
}

