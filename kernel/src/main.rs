//! AngelOS! — kernel (stage 1/2).
//!
//! A from-scratch, UEFI-native x86-64 kernel in `no_std` Rust. Firmware loads
//! this image, the image takes the machine over through `ExitBootServices`, and
//! everything after that — console, memory, interrupts, timing, shell — is
//! AngelOS-owned code.
//!
//! Boot path:
//!   firmware -> efi_main -> serial console -> CPUID detection -> memory map
//!   -> ExitBootServices -> frame allocator -> IDT/PIC/PIT -> TSC calibration
//!   -> ANGEL SHELL on the ANGEL console.

#![no_std]
#![no_main]
#![allow(dead_code)]

extern crate alloc;

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => {
        $crate::serial::print_fmt(format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! kprintln {
    () => {
        $crate::serial::print_fmt(format_args!("\n"))
    };
    ($($arg:tt)*) => {{
        $crate::serial::print_fmt(format_args!($($arg)*));
        $crate::serial::print_fmt(format_args!("\n"));
    }};
}

mod acpi;
mod ahci;
mod apic;
mod apps;
mod arch;
mod audio;
mod auth_gate;
mod bench;
mod block;
mod bluetooth;
mod bootinfo;
mod browser;
#[path = "rtc.rs"]
mod clock;
mod cpu;
mod dma;
mod ehci;
mod files_ui;
mod fs_mount;
mod gfx;
mod git_cmd;
mod elf;
mod fault;
mod first_boot;
mod gpt;
mod heap;
mod hid_report;
mod https;
mod https_stream;
mod https_url;
mod image;
mod kimage;
mod keymap;
mod linux_syscall;
mod input;
mod jobctl;
mod ipc;
mod installer;
mod interrupts;
mod irq;
mod log;
mod madt;
mod mask;
mod memmap;
mod multitouch;
mod net;
mod notifications;
mod nvme;
mod paging;
mod pci;
mod permissions;
mod pipes;
mod pkg;
mod pkg_net;
mod pkg_shell;
mod pkg_sig;
mod power;
mod process;
mod pty;
mod runqueue;
mod profile;
mod sched;
mod serial;
mod settings;
mod shell;
mod signals;
mod smp;
mod smp_abi;
mod splash;
mod store;
mod sync;
mod sys_update;
mod sys_update_shell;
mod syscall;
mod terminal;
mod uefi;
mod user;
mod users;
mod usb_msc;
mod vfs;
mod wallpaper;
mod xhci;
mod xhci_core;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU64, Ordering};
mod editor;
mod crypto;
mod login;
mod login_screen;
mod orbital;

/// Kernel heap: slab allocator in front of the buddy frame allocator.
#[global_allocator]
static ANGEL_ALLOCATOR: heap::AngelAlloc = heap::AngelAlloc;

pub const VERSION: &str = "0.1.0";
pub const CODENAME: &str = "AngelOS!";
/// Date this kernel was built, in `YYYY-MM-DD`.
///
/// `scripts/build.sh` sets `ANGEL_BUILD_DATE` from the date of the build. A
/// plain `cargo build` and the host tests do not set it, and the About page
/// then says so rather than inventing a date.
pub const BUILD_DATE: &str = match option_env!("ANGEL_BUILD_DATE") {
    Some(date) => date,
    None => "not recorded (build without ANGEL_BUILD_DATE)",
};
pub const TARGET: &str = if cfg!(target_os = "uefi") {
    "x86_64-unknown-uefi"
} else {
    "x86_64-unknown-none"
};

const MIB: u64 = 1024 * 1024;

static BOOT_TSC: AtomicU64 = AtomicU64::new(0);
static SHELL_TSC: AtomicU64 = AtomicU64::new(0);

/// Milliseconds from firmware entry to the shell prompt, TSC-based.
pub fn boot_time_ms() -> u64 {
    let hz = cpu::info().tsc_hz.max(1);
    let delta = SHELL_TSC
        .load(Ordering::Relaxed)
        .saturating_sub(BOOT_TSC.load(Ordering::Relaxed));
    ((delta as u128 * 1000) / hz as u128) as u64
}

#[panic_handler]
fn panic_handler(info: &PanicInfo) -> ! {
    serial::write_through();
    splash::panic_takeover();
    serial::print_fmt(format_args!("\n[kernel] panic {}\n", info));
    interrupts::halt()
}

fn flag(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn print_banner() {
    kprintln!();
    kprintln!("\x1b[1mAngelOS!\x1b[0m");
    kprintln!("Built for Performance. Engineered for Control.");
    kprintln!("Version {} :: UEFI-native bring-up", VERSION);
    kprintln!();
}

#[cfg(target_os = "none")]
#[no_mangle]
pub unsafe extern "C" fn _start(handoff: *const angel_bootinfo::BootInfo) -> ! {
    BOOT_TSC.store(unsafe { core::arch::x86_64::_rdtsc() }, Ordering::Relaxed);
    serial::init();
    print_banner();
    // The loader deliberately does not call kernel CPUID setup: this is the
    // first kernel-owned initialization after firmware release. SMEP/SMAP and
    // the TSC feature bits must be installed before paging::init runs.
    cpu::install(cpu::detect());
    smp::reset_gs_base();
    if !bootinfo::adopt(handoff) {
        kprintln!("[fatal]  BootInfo: {}", bootinfo::last_error());
        interrupts::halt();
    }
    kprintln!("[ core ] loader       UEFI loader released firmware; kernel entry reached");
    kprintln!("[ core ] ownership    firmware released; AngelOS! owns CPU, memory and devices");
    let _ = kernel_main();
    interrupts::halt()
}

#[cfg(target_os = "uefi")]
#[no_mangle]
pub extern "efiapi" fn efi_main(image: uefi::Handle, system_table: *mut uefi::SystemTable) -> usize {
    BOOT_TSC.store(unsafe { core::arch::x86_64::_rdtsc() }, Ordering::Relaxed);
    serial::init();
    print_banner();

    if system_table.is_null() {
        kprintln!("[fatal]  no UEFI system table");
        return 1;
    }
    let table = unsafe { &*system_table };
    if table.hdr.signature != uefi::SYSTEM_TABLE_SIGNATURE {
        kprintln!("[fatal]  system table signature mismatch: {:#x}", table.hdr.signature);
        return 1;
    }
    if table.boot_services.is_null() {
        kprintln!("[fatal]  firmware exposed no boot services");
        return 1;
    }
    let boot_services = unsafe { &*(table.boot_services as *const uefi::BootServices) };
    if !boot_services.signature_ok() {
        kprintln!("[fatal]  boot services signature mismatch");
        return 1;
    }

    // Paint the inverted banner while firmware services and the GOP mapping are
    // still valid. The live serial log is mirrored into the black area below it.
    let splash = splash::init(table, boot_services);
    if splash.screen.valid {
        kprintln!(
            "[ gop  ] framebuffer  {:#x} {}x{} stride {} format {} ({})",
            splash.screen.base,
            splash.screen.width,
            splash.screen.height,
            splash.screen.stride,
            splash.screen.format,
            splash.screen.format_name()
        );
        match splash.logo {
            Some((width, height)) => kprintln!(
                "[ gop  ] splash       {}x{} white-on-black banner | live boot console",
                width,
                height
            ),
            None => kprintln!("[ gop  ] splash       black fallback: {}", splash.status),
        }
    } else {
        kprintln!("[ gop  ] splash       unavailable: {}", splash.status);
    }

    // Capture the ACPI root pointer while the configuration table is still owned
    // by firmware; parsing happens after the handoff, on ANGEL's own page tables.
    let rsdp = uefi::acpi_rsdp(table);
    match rsdp {
        Some(address) => kprintln!("[ acpi ] rsdp       {:#x} from configuration table", address),
        None => kprintln!(
            "[ acpi ] rsdp       none ({} configuration table entries)",
            table.number_of_table_entries
        ),
    }
    let revision = table.firmware_revision;
    kprintln!(
        "[ core ] firmware     {} {}.{}",
        uefi::firmware_vendor(table),
        revision >> 16,
        revision & 0xFFFF
    );
    kprintln!("[ core ] kernel       {} {}", CODENAME, VERSION);

    cpu::install(cpu::detect());
    let cpu = cpu::info();
    kprintln!(
        "[ hw   ] cpu          {} | {} | {}C/{}T",
        cpu.vendor_str(),
        cpu.brand_str(),
        cpu.cores,
        cpu.logical
    );
    kprintln!(
        "[ hw   ] isa          avx2={} avx512f={} aes={} bmi2={} smep={} smap={} invtsc={}",
        flag(cpu.has(cpu::F_AVX2)),
        flag(cpu.has(cpu::F_AVX512F)),
        flag(cpu.has(cpu::F_AES)),
        flag(cpu.has(cpu::F_BMI2)),
        flag(cpu.has(cpu::F_SMEP)),
        flag(cpu.has(cpu::F_SMAP)),
        flag(cpu.has(cpu::F_INVARIANT_TSC))
    );

    if let Err(status) = memmap::capture(boot_services) {
        kprintln!("[fatal]  firmware memory map failed: {:#x}", status);
        return 1;
    }
    let memory = memmap::stats();
    kprintln!(
        "[ hw   ] memory       {} MiB described | {} MiB usable | {} regions | {} descriptors",
        memory.total_bytes / MIB,
        memory.usable_bytes / MIB,
        memory.regions,
        memory.descriptors
    );

    // Freeze the handoff data while firmware services still exist. The kernel
    // validates and adopts these bytes only after ExitBootServices.
    bootinfo::capture(splash.screen, rsdp.unwrap_or(0));
    kprintln!("[ core ] bootinfo     captured v{} ({} bytes)",
        bootinfo::VERSION, core::mem::size_of::<bootinfo::BootInfo>());

    kprintln!("[ core ] handoff      ExitBootServices");
    match unsafe { uefi::exit_boot_services(boot_services, image) } {
        Ok(()) => kprintln!(
            "[ core ] ownership    firmware released; AngelOS! owns CPU, memory and devices"
        ),
        Err(status) => {
            kprintln!("[fatal]  ExitBootServices failed: {:#x}", status);
            return 1;
        }
    }

    kernel_main()
}

/// Common post-handoff kernel path. The loader has already released firmware;
/// no UEFI service is called here.
fn kernel_main() -> usize {
    if !bootinfo::validate() {
        kprintln!("[fatal]  BootInfo validation failed: {}", bootinfo::last_error());
        return 1;
    }
    let handoff = bootinfo::info();
    if !memmap::adopt_from_bootinfo(
        handoff.memory_map_addr,
        handoff.memory_map_bytes,
        handoff.descriptor_size,
    ) {
        kprintln!("[fatal]  BootInfo memory map could not be re-parsed");
        return 1;
    }
    kprintln!(
        "[ mem  ] bootinfo     memory map re-parsed from handoff | {} regions / {} descriptors",
        memmap::stats().regions,
        memmap::stats().descriptors
    );
    if handoff.framebuffer.valid && !splash::restore(handoff.framebuffer) {
        kprintln!("[fatal]  BootInfo framebuffer rejected");
        return 1;
    }
    bootinfo::adopt_acpi_root();
    kprintln!(
        "[ core ] bootinfo     validated | medium {} | framebuffer {} | rsdp {:#x} | map {} bytes | kernel {} KiB",
        bootinfo::medium_name(handoff.boot_medium),
        if handoff.framebuffer.valid { "yes" } else { "none" },
        handoff.rsdp,
        handoff.memory_map_bytes,
        handoff.kernel_size / 1024
    );

    if !memmap::init_frames() {
        kprintln!("[fatal]  frame allocator: no conventional region large enough for the bitmap");
        return 1;
    }
    let memory = memmap::stats();
    kprintln!(
        "[ mem  ] allocator    {} frames ({} MiB) | {} free | bitmap {} KiB at {:#x}",
        memory.frame_total,
        memory.frame_total as u64 * memmap::PAGE_SIZE / MIB,
        memory.frame_free,
        memory.bitmap_kib,
        memory.bitmap_base
    );

    if !paging::init() {
        kprintln!("[fatal]  paging: page tables could not be built");
        return 1;
    }
    // The kernel just switched to its own CR3. Map the GOP surface before the
    // next mirrored log write, or the framebuffer would fault.
    let framebuffer_mapped = splash::map_framebuffer();
    if framebuffer_mapped {
        let _ = splash::paint_after_handoff();
    }
    kprintln!(
        "[ gop  ] runtime      framebuffer mapped for live console: {}",
        if framebuffer_mapped { "yes" } else { "no (banner only)" }
    );
    let paging_info = paging::stats();
    kprintln!(
        "[ mem ] paging       4-level, own CR3 {:#x}, {} MiB identity-mapped, {}",
        paging_info.root,
        paging_info.mapped_bytes / MIB,
        if paging_info.wx_active { "NX/W^X active" } else { "NX/W^X not enforced" }
    );
    kprintln!(
        "[ mem ] hardening    CR4.SMEP={} | CR4.SMAP={} | AC cleared outside user copies",
        flag(paging_info.smep),
        flag(paging_info.smap)
    );
    if paging_info.wx_active {
        kprintln!(
            "[ mem ] w^x          text RX {} KiB | rodata {} KiB + data {} KiB NX | image {} KiB at {:#x} | CR0.WP on",
            paging_info.text_bytes / 1024,
            paging_info.ro_bytes / 1024,
            paging_info.rw_bytes / 1024,
            paging_info.image_bytes / 1024,
            paging_info.image_base
        );
    }

    if !heap::init() {
        kprintln!("[fatal]  heap: slab allocator could not obtain a page from the buddy");
        return 1;
    }
    let heap_stats = heap::stats();
    kprintln!(
        "[ mem ] heap         slab {}..{} B | {} classes | {} KiB in {} slab pages | GlobalAlloc: Box, Vec",
        heap::CLASS_SIZES[0],
        heap::CLASS_SIZES[heap::NUM_CLASSES - 1],
        heap::NUM_CLASSES,
        heap_stats.slab_bytes / 1024,
        heap_stats.slab_pages
    );

    if acpi::init() {
        let acpi = acpi::info();
        kprintln!(
            "[ acpi ] tables       {} | MADT cpus={} | MCFG ecam={:#x} | IOAPIC {:#x}",
            if acpi.xsdt { "XSDT" } else { "RSDT" },
            acpi.cpus,
            acpi.ecam_base,
            acpi.ioapic_addr
        );
    } else {
        kprintln!("[ acpi ] tables       unavailable: {}", acpi::last_error());
    }
    power::init();
    let acpi_info = acpi::info();
    if acpi_info.fadt {
        kprintln!(
            "[ acpi ] fadt       pm_timer={:#x} len={} | {} bit",
            acpi_info.pm_timer_port,
            acpi_info.pm_timer_len,
            if acpi_info.pm_timer_64bit { 32 } else { 24 }
        );
    }
    if acpi_info.hpet {
        kprintln!(
            "[ acpi ] hpet       base={:#x} | {} MHz | {} timers | rev {:#x} | MMIO probed={}",
            acpi_info.hpet_base,
            acpi_info.hpet_frequency_hz / 1_000_000,
            acpi_info.hpet_timers,
            acpi_info.hpet_revision,
            if acpi_info.hpet_probed { "yes" } else { "no" }
        );
    }

    // PCIe discovery is read-only and runs after ACPI and own page tables. It
    // never writes a BAR or enables interrupts; drivers come in later slices.
    let pci = pci::init();
    kprintln!(
        "[ pci ] ecam       segment {} buses {}-{} | {} devices, {} functions | {} config pages",
        pci.segment,
        pci.start_bus,
        pci.end_bus,
        pci.devices,
        pci.functions,
        pci.mapped_pages
    );
    if !pci.error.is_empty() {
        kprintln!("[ pci ] error      {}", pci.error);
    }
    if pci.truncated {
        kprintln!("[ pci ] warning    device table truncated at {} entries", pci::MAX_DEVICES);
    }

    gfx::virtio_gpu::init();
    // Graphics: the compositor takes the framebuffer once the heap can hold the
    // back buffer. A refused allocation is logged and the boot continues on the
    // direct console.
    if gfx::platform::init() {
        let _ = gfx::shell::boot_line(&mut gfx::shell::Console);
    } else {
        kprintln!(
            "[ gfx ] error        compositor unavailable: {} | console stays direct",
            gfx::platform::last_error()
        );
    }

    // A single-sector path is the prerequisite for the GPT parser and the store. A
    // missing disk is reported honestly and does not abort the boot.
    let ahci = ahci::init_for(bootinfo::info().boot_medium);
    if ahci.found {
        kprintln!(
            "[ ahci ] controller  BAR5={:#x} | version {:#x} | PI={:#x} | port {}",
            ahci.bar, ahci.version, ahci.implemented_ports, ahci.port
        );
        if ahci.atapi {
            kprintln!(
                "[ ahci ] atapi       ATAPI CD-ROM on port {} | read-only media",
                ahci.port
            );
        } else if ahci.sector_read {
            kprintln!(
                "[ ahci ] sector 0    read {} bytes | signature {:#06x} | first {:02x} {:02x} {:02x} {:02x}",
                512,
                ahci.signature_word,
                ahci.first_bytes[0],
                ahci.first_bytes[1],
                ahci.first_bytes[2],
                ahci.first_bytes[3]
            );
            kprintln!(
                "[ ahci ] dma        sector 0 DMA wrote {} bytes | {} | VA={:#x} PA={:#x}",
                ahci.last_prdbc,
                if ahci.data_touched { "verified" } else { "untouched" },
                ahci.data_address,
                ahci.data_phys
            );
        }
        if !ahci.error.is_empty() {
            kprintln!(
                "[ ahci ] error      {} | IS={:#x} TFD={:#x} SERR={:#x} CI={:#x} CMD={:#x} CLB={:#x} FB={:#x} SACT={:#x}",
                ahci.error,
                ahci.last_is,
                ahci.last_tfd,
                ahci.last_serr,
                ahci.last_ci,
                ahci.last_cmd,
                ahci.last_clb,
                ahci.last_fb,
                ahci.last_sact
            );
            kprintln!(
                "[ ahci ] command    DW0={:#x} DW1={:#x} CTBA={:#x}:{:#x} PRDBC={}",
                ahci.cmd_dw0,
                ahci.cmd_dw1,
                ahci.cmd_ctba_high,
                ahci.cmd_ctba_low,
                ahci.last_prdbc
            );
        }
    } else {
        kprintln!("[ ahci ] storage    unavailable: {}", ahci.error);
    }

    // NVMe is a separate read-only path; absence is reported, never fatal.
    let nvme = nvme::init();
    if nvme.found {
        if nvme.initialized {
            kprintln!(
                "[ nvme ] controller  BAR0={:#x} | version {:#x} | maxq {} | dstrd {}",
                nvme.bar, nvme.version, nvme.max_queue, nvme.dstrd
            );
            kprintln!(
                "[ nvme ] namespace   {} blocks x {} B | {} MiB | LBA 0 read {} bytes | first {:02x} {:02x} {:02x} {:02x}",
                nvme.namespace_size,
                nvme.lba_size,
                nvme.namespace_size.saturating_mul(nvme.lba_size as u64) / (1024 * 1024),
                nvme.read_bytes,
                nvme.first_bytes[0],
                nvme.first_bytes[1],
                nvme.first_bytes[2],
                nvme.first_bytes[3]
            );
        } else {
            kprintln!("[ nvme ] error      {}", nvme.error);
        }
    } else {
        kprintln!("[ nvme ] storage    unavailable: {}", nvme.error);
    }

    let ehci = ehci::init();
    if ehci.found && ehci.ready {
        kprintln!(
            "[ ehci ] ready       USB mass storage on port {} | {} sectors x 512 B | writable",
            ehci.port, ehci.sectors
        );
    } else if ehci.found {
        kprintln!("[ ehci ] unavailable: {}", ehci.error);
    } else {
        kprintln!("[ ehci ] storage    unavailable: {}", ehci.error);
    }

    let gpt = gpt::init();
    if gpt.valid {
        kprintln!(
            "[ gpt ] header     revision {:#x} | header CRC {} | entries CRC {} | {} partitions",
            gpt.revision,
            flag(gpt.header_crc_ok),
            flag(gpt.entries_crc_ok),
            gpt.partitions
        );
        kprintln!(
            "[ gpt ] table      LBA {} | entries {:#x} x {} bytes | usable {}-{}",
            gpt.entries_lba,
            gpt.entry_count,
            gpt.entry_size,
            gpt.first_usable,
            gpt.last_usable
        );
        let mut index = 0;
        while index < gpt.partitions.min(4) {
            if let Some(partition) = gpt::partition(index) {
                let name = core::str::from_utf8(&partition.name[..partition.name_len]).unwrap_or("?");
                kprintln!(
                    "[ gpt ] partition {}  {}-{} | {} | name '{}'",
                    partition.index,
                    partition.first_lba,
                    partition.last_lba,
                    gpt::type_name(&partition.type_guid),
                    name
                );
            }
            index += 1;
        }
    } else {
        kprintln!("[ gpt ] unavailable  {}", gpt.error);
    }

    // Install the static monochrome desktop layer.
    let desktop = wallpaper::boot::load();
    if desktop.loaded {
        kprintln!(
            "[ gfx ] wallpaper    static monochrome {}x{} | one surface behind every window",
            desktop.width,
            desktop.height,
        );
    } else {
        kprintln!(
            "[ gfx ] wallpaper    none ({}) | background stays {:#010X}",
            desktop.note,
            gfx::platform::SHELL_BACKGROUND
        );
    }

    let phase_start = unsafe { core::arch::x86_64::_rdtsc() };
    // Own GDT + TSS before the own IDT: the double-fault gate runs on IST1.
    arch::install();
    syscall::install();
    let phase_gdt = unsafe { core::arch::x86_64::_rdtsc() };
    let arch_info = arch::info();
    kprintln!(
        "[ arch ] gdt/tss      cs={:#04x} ss={:#04x} tr={:#04x} | gdt {:#x}/{:#x} | ist1 {:#x}",
        arch_info.cs,
        arch_info.ss,
        arch_info.tr,
        arch_info.gdt_base,
        arch_info.gdt_limit,
        arch_info.ist1
    );

    let tick_hz = profile::current().policy().tick_hz;
    interrupts::init(tick_hz);
    irq::init();
    let phase_irq = unsafe { core::arch::x86_64::_rdtsc() };
    kprintln!(
        "[ core ] interrupts   own IDT, PIC remapped to 0x20, PIT bootstrap {} Hz, idle path sti;hlt",
        interrupts::tick_hz()
    );
    kprintln!(
        "[ irq  ] router       device vectors {:#04x}-{:#04x} | IOAPIC INTx + PIRQ | dispatcher lock-free",
        irq::VECTOR_BASE,
        irq::VECTOR_END
    );

    let tsc_hz = bench::calibrate_tsc();
    let phase_tsc = unsafe { core::arch::x86_64::_rdtsc() };
    cpu::set_tsc_hz(tsc_hz);
    gfx::set_tsc_hz(tsc_hz);
    kprintln!("[ bench] tsc          {} MHz | measured against the PIT", tsc_hz / 1_000_000);

    // USB HID: one xHCI controller and one boot keyboard. The driver prints its
    // own report lines; a missing controller is a log line, not a boot failure.
    xhci::init();

    let clock = apic::init(tick_hz);
    let phase_apic = unsafe { core::arch::x86_64::_rdtsc() };
    if clock.lapic_ok {
        kprintln!(
            "[ core ] clock        LAPIC timer {} Hz (measured {} Hz) | LAPIC {:#x} | IOAPIC {:#x}, {} redirections masked",
            clock.timer_hz,
            clock.measured_hz,
            clock.lapic_base,
            clock.ioapic_base,
            clock.ioapic_masked
        );
        if clock.lapic_mismatch {
            kprintln!(
                "[ core ] clock        MADT LAPIC address differs from IA32_APIC_BASE; using the MSR base"
            );
        }
    } else {
        kprintln!(
            "[ core ] clock        PIT fallback {} Hz: {}",
            interrupts::tick_hz(),
            clock.error
        );
    }
    if !clock.ioapic_ready {
        kprintln!("[ core ] ioapic      not initialized: {}", clock.ioapic_error);
    }

    clock::init();

    let smp = smp::init();
    kprintln!(
        "[ smp ] cpus       {} discovered | BSP apic {} | APs online {}/{}",
        smp.discovered,
        smp.bsp_apic_id,
        smp.online,
        smp.aps
    );
    if smp.failed != 0 {
        kprintln!("[ smp ] error      {} AP(s) failed: {}", smp.failed, smp.error);
    }
    if smp.online == 0 {
        kprintln!(
            "[ smp ] online     {} CPU online | single-CPU fallback | boot CPU apic {}",
            smp::online_cpus(),
            smp.bsp_apic_id
        );
    } else {
        kprintln!(
            "[ smp ] online     {} CPUs online | boot CPU apic {} | {} AP(s) scheduling",
            smp::online_cpus(),
            smp.bsp_apic_id,
            smp.online
        );
    }
    if smp.online != 0 {
        let (parallel, count, delta) = smp::parallel_test();
        kprintln!(
            "[ smp ] parallel   {} AP(s), {} worker increments: {}",
            count,
            delta,
            if parallel { "PASS" } else { "FAIL" }
        );
    }

    // Address-space self-test: RAM above 1 GiB, the user window and the per-CPU
    // exception stacks. It runs on every boot, so a regression also shows up in
    // the normal smoke test. The high-RAM steps report "skipped" instead of
    // failing on machines with 1 GiB or less.
    let vm = paging::high_memory_test();
    kprintln!(
        "[vm ] self test   RAM {} MiB | identity-mapped {} MiB",
        vm.ram_bytes / (1024 * 1024),
        vm.mapped_bytes / (1024 * 1024)
    );
    if vm.high_frame != 0 {
        kprintln!(
            "[vm ] high frame   {:#x} above 1 GiB: write/read PASS",
            vm.high_frame
        );
    }
    if vm.user_root != 0 {
        kprintln!(
            "[vm ] user space   root {:#x} | page {:#x} mapped in the user window",
            vm.user_root, vm.user_page
        );
    }
    kprintln!(
        "[vm ] high memory test {} checks: {}",
        vm.checks,
        if vm.failures == 0 { "PASS" } else { "FAIL" }
    );

    let tsc_now = unsafe { core::arch::x86_64::_rdtsc() };
    let per_ms = tsc_hz / 1000;
    kprintln!(
        "[ boot ] phases       gdt {} ms | irq {} ms | tsc-cal {} ms | apic {} ms",
        phase_gdt.saturating_sub(phase_start) / per_ms.max(1),
        phase_irq.saturating_sub(phase_gdt) / per_ms.max(1),
        phase_tsc.saturating_sub(phase_irq) / per_ms.max(1),
        phase_apic.saturating_sub(phase_tsc) / per_ms.max(1)
    );
    SHELL_TSC.store(tsc_now, Ordering::Relaxed);
    kprintln!(
        "[ boot ] ready        {} ms to shell prompt | profile {}",
        boot_time_ms(),
        profile::current().name()
    );
    let store_ready = store::init();
    let vfs_ready = vfs::init();
    let (_, store_lba, store_generation, store_error) = store::status();
    kprintln!(
        "[ vfs ] tree       {} directories, {} files | root/owner/mode checks{}",
        vfs::dir_count(),
        vfs::file_count(),
        if vfs_ready { ": PASS" } else { ": FAIL" }
    );
    kprintln!("[ vfs ] angelfs    {}", fs_mount::probe());
    if store_ready {
        if block::boot_read_only() {
            kprintln!(
                "[ vfs ] store      AngelData LBA {} | generation {} | read-only media ({}) | writes refused",
                store_lba,
                store_generation,
                block::media_name()
            );
        } else {
            kprintln!(
                "[ vfs ] store      AngelData LBA {} | generation {} | persistent directories: PASS",
                store_lba, store_generation
            );
        }
        let (files_ready, files_generation, files_error) = store::file_status();
        kprintln!(
            "[ vfs ] files      {} files | ANGELFILE generation {} | persistent file table: {}",
            vfs::file_count(),
            files_generation,
            if files_ready && files_error == "ok" {
                "PASS"
            } else {
                files_error
            }
        );
    } else {
        kprintln!("[ vfs ] store      unavailable: {}", store_error);
    }
    sys_update_shell::confirm_boot();
    users::init();
    kprintln!("[users] accounts   root uid=0 home=/root | angel uid=1000 home=/home/angel (persistent store when AngelData is available, real VFS directories)");
    kprintln!(
        "[login] gate       password prompt before the shell | PBKDF2-HMAC-SHA256, {} iterations, {} wrong tries then {} s | first boot asks for the root password",
        login::PBKDF2_ITERATIONS,
        login::MAX_FAILURES,
        login::LOCKOUT_SECS
    );

    // M6a: the first network slice. PCI discovery already ran; this brings one
    // supported NIC up, loads the static address from the store and leaves the
    // rings ready. It sends nothing: the boot path has no peer and no timeout to
    // spend on one.
    let net = net::init();
    if net.found {
        kprintln!(
            "[ net ] adapter    {} {:04x}:{:04x} ({}) at {:02x}:{:02x}.{} | BAR0 {:#x} | rx {} tx {} descriptors",
            net::nic::vendor_name(net.vendor),
            net.vendor,
            net.device_id,
            net.driver,
            net.bus,
            net.device,
            net.function,
            net.bar,
            net.rx_count,
            net.tx_count
        );
    } else {
        kprintln!("[ net ] adapter    none | {}", net.error);
    }
    if net.ready {
        kprintln!(
            "[ net ] link       mac {} | link {} | interrupts masked, receive polled",
            net::mac_text(net.mac),
            flag(net.link)
        );
    }
    let net_config = net.config;
    kprintln!(
        "[ net ] config     {}/{} gw {} ({})",
        net::ip_text(net_config.address),
        net_config.prefix,
        net::ip_text(net_config.gateway),
        net_config.source
    );
    if net.ready {
        kprintln!("[ net ] stack      ethernet + arp + ipv4 + icmp echo | ready");
        // Kick the DHCP client off in the background right after the NIC is up.
        // It returns at once; login and the desktop do not wait for a lease.
        let _ = net::dhcp::start();
    } else {
        kprintln!("[ net ] stack      unavailable: {}", net.error);
    }
    // Device-independent parser and buffer suite. It runs on every boot, like
    // the other subsystem self-tests, and prints one stable line.
    let (net_checks, net_failures) = net::self_test();
    kprintln!(
        "[net] self-test  {} checks, {} failures: {}",
        net_checks,
        net_failures,
        if net_failures == 0 { "PASS" } else { "FAIL" }
    );
    // Bounded live probe: resolve the gateway and send three echo requests. The
    // whole probe is capped at 1.2 s and a link without a peer only costs the
    // 300 ms resolution wait. It runs only when a static /etc/network.conf gave
    // an address before boot; with DHCP pending the address arrives in the
    // background and boot does not block on a probe.
    if net.ready && net.config.source != "default" {
        let probe = net::boot_probe();
        if probe.resolved {
            kprintln!(
                "[net] live       gateway {} | arp resolved yes | {}/{} replies | rtt {} us | {} timeouts | {} ms",
                net::ip_text(probe.gateway),
                probe.replies,
                probe.sent,
                if probe.rtt_us == u64::MAX { 0 } else { probe.rtt_us },
                probe.timeouts,
                probe.waited_ms
            );
        } else {
            kprintln!(
                "[net] live       gateway {} | arp unresolved after {} ms | 0/{} replies",
                net::ip_text(probe.gateway),
                probe.waited_ms,
                net::BOOT_PING_COUNT
            );
        }
    }

    // Intel HD Audio output: find the controller, probe the codec and play a
    // short boot beep when an analog output path came up. A missing controller
    // or codec logs one line and leaves the rest of the boot untouched.
    let audio = audio::init();
    if audio.found {
        kprintln!(
            "[audio] controller  Intel HDA {:04x}:{:04x} at {:02x}:{:02x}.{} | BAR0 {:#x} | GCAP {:#06x}",
            audio.vendor,
            audio.device_id,
            audio.bus,
            audio.device,
            audio.function,
            audio.bar,
            audio.gcap
        );
    } else {
        kprintln!("[audio] controller  none | {}", audio.error);
    }
    if audio.ready {
        kprintln!(
            "[audio] codec       cad {} | afg {} dac {} pin {} ({}) | path {} | gain {} | 48000 Hz 16-bit stereo | interrupts masked, LPIB polled",
            audio.codec_address,
            audio.function_nid,
            audio.dac_nid,
            audio.pin_nid,
            audio.pin_name,
            audio.path_len,
            audio.gain
        );
        kprintln!(
            "[audio] volume     {}% | mute {}",
            audio::volume().unwrap_or(100),
            if audio::muted() { "on" } else { "off" }
        );
        match audio::play_tone(audio::BOOT_BEEP_HZ, audio::BOOT_BEEP_MS) {
            Ok(beep) => kprintln!(
                "[audio] boot beep   {} Hz {} ms | frames {} | refills {} | {} ms | ok",
                beep.hz, beep.ms, beep.frames, beep.refills, beep.elapsed_ms
            ),
            Err(error) => kprintln!("[audio] boot beep   failed: {}", error),
        }
    } else if audio.found {
        kprintln!("[audio] output      unavailable: {}", audio.error);
    }

    let (web_checks, web_failures) = browser::self_test();
    kprintln!(
        "[web ] self-test  {} checks, {} failures: {}",
        web_checks,
        web_failures,
        if web_failures == 0 { "PASS" } else { "FAIL" }
    );

    // M5: the first ring-3 process is the user-space service supervisor. It
    // sleeps while its child runs, and the scheduler blocks sleepers, so the
    // interactive shell on the same CPU always gets the console back.
    match user::spawn_as("init", 0, smp::current_index(), 0, 0, &[], &[]) {
        Some(pid) => kprintln!("[init] spawn      pid {} | user-space service supervisor", pid),
        None => kprintln!("[init] spawn      failed (M5 supervisor unavailable)"),
    }
    kprintln!("Kernel initialization successful.");
    kprintln!();

    // Keep the boot log: the buffered console lines go to /var/log/boot.log on
    // the mounted AngelFS volume, once, before the shell takes the console.
    log::init(interrupts::ticks());

    // The login gate: the one block of this file that comes from a branch
    // besides its `mod` and `use` lines. feat/login cannot work without it,
    // and it only wraps the handoff to the shell, so the merge rule allows
    // this single exception. Everything else here stays main's own code.
    // The login gate. Nothing below this line runs until somebody logs in: the
    // shell thread is not started, and `sched::start_shell` is not called, until
    // `login::run` returns true. A cancelled prompt (Ctrl-C) asks again instead
    // of opening the shell.
    let mut console = login::TerminalConsole::new();
    let mut accounts = users::Session;
    loop {
        if !serial::present() {
            if let login_screen::paint::Outcome::Signed =
                login_screen::paint::run(VERSION, &mut accounts, users::now_secs) {
                if first_boot::after_login(&mut console) { break; }
                continue;
            }
        }
        if login::run(
            &mut console,
            &mut accounts,
            users::now_secs,
            |seconds| sched::sleep_ms(seconds.saturating_mul(1000)),
        ) {
            if first_boot::after_login(&mut console) { break; }
            continue;
        }
        kprintln!("[login] cancelled; the shell stays closed");
    }
    // Only a successful login opens user files and desktop surfaces.
    auth_gate::unlock_after_login();
    if let Some(compositor) = gfx::platform::compositor() { compositor.frame(); }

    // The Files window is the first view of the volume. It takes the screen,
    // hands it back on Escape or on any key it does not use, and returns at
    // once when there is no framebuffer. It starts after login because it shows
    // user files and creates a desktop surface, both of which the login gate
    // refuses before authentication.
    if !gfx::desktop::start() {
        kprintln!("[desktop] compositor unavailable; shell stays on the text console");
    }

    // Create the shell surface after Files releases the screen, before the
    // scheduler can print its first prompt. Serial remains the fallback.
    if !terminal::platform::init() {
        kprintln!("[term] window unavailable: {}", terminal::platform::last_error());
    }

    #[cfg(feature = "browser-autostart")]
    gfx::desktop::open_app(gfx::wm::AppKind::Browser, None);

    // Hand the BSP to the scheduler. The shell continues as a real kernel
    // thread; the shell thread is created here so the console is never idle.
    sched::start_shell()
}
