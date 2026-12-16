//! ANGEL SHELL — `angelos`, the shell of AngelOS!.
//!
//! Stage 1 provides the interactive core: line editing, history, tab
//! completion, a themed prompt and the system command set. It runs entirely on
//! the kernel's own console transport and never calls firmware.

use alloc::string::String;

use crate::{acpi, ahci, apic, bench, bluetooth, bootinfo, clock, cpu, fs_mount, gpt, heap, input, installer, interrupts, irq, memmap, net, nvme, paging, pci, power, process, profile, sched, serial, smp, splash, user, users, vfs, xhci, CODENAME, VERSION};

pub const LINE_MAX: usize = 256;
const HISTORY_MAX: usize = 16;
const HISTORY_LEN: usize = 128;

static mut LINE: [u8; LINE_MAX] = [0; LINE_MAX];

struct Shell {
    history: [[u8; HISTORY_LEN]; HISTORY_MAX],
    history_len: [usize; HISTORY_MAX],
    history_count: usize,
    history_pos: usize,
}

impl Shell {
    const fn new() -> Shell {
        Shell {
            history: [[0; HISTORY_LEN]; HISTORY_MAX],
            history_len: [0; HISTORY_MAX],
            history_count: 0,
            history_pos: 0,
        }
    }

    fn history_add(&mut self, len: usize) {
        if len == 0 || len >= HISTORY_LEN {
            return;
        }
        if self.history_count > 0 {
            let last = self.history_count - 1;
            let mut identical = self.history_len[last] == len;
            if identical {
                for index in 0..len {
                    if self.history[last][index] != read_line_byte(index) {
                        identical = false;
                        break;
                    }
                }
            }
            if identical {
                return;
            }
        }
        if self.history_count == HISTORY_MAX {
            for slot in 1..HISTORY_MAX {
                self.history[slot - 1] = self.history[slot];
                self.history_len[slot - 1] = self.history_len[slot];
            }
            self.history_count -= 1;
        }
        let slot = self.history_count;
        for index in 0..len {
            self.history[slot][index] = read_line_byte(index);
        }
        self.history_len[slot] = len;
        self.history_count += 1;
    }

    fn load_history(&mut self, slot: usize) -> usize {
        let len = self.history_len[slot].min(LINE_MAX);
        for index in 0..len {
            write_line_byte(index, self.history[slot][index]);
        }
        len
    }

    fn complete(&mut self, len: usize) -> usize {
        let prefix = line_text(len);
        let mut found: [&'static str; 8] = [""; 8];
        let mut found_len = 0usize;
        for command in COMMANDS {
            if !prefix.is_empty() && command.name.starts_with(prefix) {
                if found_len < found.len() {
                    found[found_len] = command.name;
                    found_len += 1;
                }
            }
        }

        if found_len == 1 {
            let name = found[0];
            let mut out = 0usize;
            for byte in name.bytes() {
                write_line_byte(out, byte);
                out += 1;
            }
            if let Some(argument) = COMMANDS.iter().find(|c| c.name == name).and_then(|c| c.argument) {
                if !argument.is_empty() {
                    write_line_byte(out, b' ');
                    out += 1;
                }
            }
            serial::write_byte(b' ');
            return out;
        }

        if found_len > 1 {
            serial::write_str("\n");
            for index in 0..found_len {
                serial::write_str(found[index]);
                serial::write_str("  ");
            }
            serial::write_str("\n");
        } else {
            serial::write_byte(0x07); // bell
        }
        len
    }

    fn escape(&mut self, len: &mut usize) {
        if input::read_byte() != b'[' {
            return;
        }
        match input::read_byte() {
            b'A' => {
                if self.history_pos > 0 {
                    self.history_pos -= 1;
                    *len = self.load_history(self.history_pos);
                }
            }
            b'B' => {
                if self.history_pos + 1 < self.history_count {
                    self.history_pos += 1;
                    *len = self.load_history(self.history_pos);
                } else {
                    self.history_pos = self.history_count;
                    *len = 0;
                }
            }
            _ => {}
        }
    }

    /// Read a credential without recording it in history or echoing it. The
    /// caller must consume the returned bytes before the next shell command.
    fn read_secret(&mut self) -> Option<usize> {
        let mut len = 0usize;
        loop {
            let byte = input::read_byte();
            match byte {
                b'\r' | b'\n' => {
                    serial::write_str("\n");
                    return Some(len);
                }
                0x7F | 0x08 => {
                    if len > 0 {
                        len -= 1;
                        serial::write_str("\x08 \x08");
                    }
                }
                0x03 => {
                    serial::write_str("^C\n");
                    return None;
                }
                0x20..=0x7E => {
                    if len < LINE_MAX {
                        write_line_byte(len, byte);
                        len += 1;
                        serial::write_byte(b'*');
                    }
                }
                _ => {}
            }
        }
    }

    fn read_line(&mut self) -> Option<usize> {
        let mut len = 0usize;
        self.history_pos = self.history_count;

        loop {
            let byte = input::read_byte();
            match byte {
                b'\r' | b'\n' => {
                    serial::write_str("\n");
                    return Some(len);
                }
                0x7F | 0x08 => {
                    if len > 0 {
                        len -= 1;
                        serial::write_str("\x08 \x08");
                    }
                }
                0x03 => {
                    serial::write_str("^C\n");
                    return None;
                }
                0x0C => {
                    serial::write_str("\x1b[2J\x1b[1H");
                    redraw(len);
                }
                0x13 => {
                    // Ctrl+S: the settings window, from the middle of a line.
                    // The line is kept; the prompt is redrawn when the window
                    // closes.
                    command_settings();
                    redraw(len);
                }
                0x15 => {
                    len = 0;
                    redraw(len);
                }
                b'\t' => {
                    len = self.complete(len);
                    redraw(len);
                }
                0x1B => {
                    self.escape(&mut len);
                    redraw(len);
                }
                0x20..=0x7E => {
                    if len < LINE_MAX {
                        write_line_byte(len, byte);
                        len += 1;
                        serial::write_byte(byte);
                    }
                }
                _ => {}
            }
        }
    }
}

static mut SHELL: Shell = Shell::new();

/// Returns the shell state for the single-threaded command loop.
///
/// SAFETY: `SHELL` is only touched by the boot thread, the timer ISR never calls
/// into this module, and callers must not hold this reference across a call that
/// also takes `shell_ref()`. That aliasing rule is documented as a known weakness
/// in docs/UNSAFE_AUDIT.md and gets removed in M1 (ownership instead of statics).
fn shell() -> &'static mut Shell {
    unsafe { &mut *core::ptr::addr_of_mut!(SHELL) }
}

fn shell_ref() -> &'static Shell {
    unsafe { &*core::ptr::addr_of!(SHELL) }
}

fn read_line_byte(index: usize) -> u8 {
    unsafe { core::ptr::read((core::ptr::addr_of!(LINE) as *const u8).add(index)) }
}

fn write_line_byte(index: usize, byte: u8) {
    unsafe {
        core::ptr::write((core::ptr::addr_of_mut!(LINE) as *mut u8).add(index), byte);
    }
}

fn line_text(len: usize) -> &'static str {
    let len = len.min(LINE_MAX);
    let pointer = core::ptr::addr_of!(LINE) as *const u8;
    match core::str::from_utf8(unsafe { core::slice::from_raw_parts(pointer, len) }) {
        Ok(text) => text,
        Err(_) => "",
    }
}

fn redraw(len: usize) {
    serial::write_str("\r\x1b[2K");
    print_prompt();
    for index in 0..len {
        serial::write_byte(read_line_byte(index));
    }
}

fn print_prompt() {
    let account = users::shell_account();
    serial::write_str("\x1b[38;5;51m");
    serial::write_str(account.name());
    serial::write_str("\x1b[0m\x1b[38;5;244m@angelos:\x1b[0m\x1b[38;5;213m");
    let mut cwd = [0u8; vfs::PATH_MAX];
    let cwd_text = vfs::cwd_into(&mut cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok())
        .unwrap_or("/");
    serial::write_str(cwd_text);
    serial::write_str("\x1b[0m");
    if account.is_root() {
        serial::write_str("\x1b[38;5;203m#\x1b[0m ");
    } else {
        serial::write_str("\x1b[38;5;244m$\x1b[0m ");
    }
}

fn ask_secret(label: &str) -> Option<usize> {
    serial::write_str(label);
    shell().read_secret()
}

fn print_welcome() {
    // Do not clear the framebuffer console here: the banner stays in the
    // background and the boot log remains visible above the first prompt on a
    // real display. Serial terminals still get a compact separator.
    crate::kprintln!("");
    crate::kprintln!("  profile  \x1b[38;5;213m{}\x1b[0m   tick {} Hz", profile::current().name(), interrupts::tick_hz());
    crate::kprintln!("  boot     {} ms to prompt", crate::boot_time_ms());
    crate::kprintln!("  shell    type \x1b[1mhelp\x1b[0m for the command list");
    crate::kprintln!("");
}

struct CommandHelp {
    name: &'static str,
    argument: Option<&'static str>,
    description: &'static str,
}

const COMMANDS: &[CommandHelp] = &[
    CommandHelp { name: "help", argument: None, description: "this command list" },
    CommandHelp { name: "sysinfo", argument: None, description: "system summary" },
    CommandHelp { name: "hw", argument: None, description: "CPU, topology, caches, ISA features" },
    CommandHelp { name: "arch", argument: None, description: "GDT, TSS, kernel entry stack, double-fault IST" },
    CommandHelp { name: "splash", argument: Some("[info|test]"), description: "GOP banner, framebuffer boot console, renderer self-test" },
    CommandHelp { name: "vm", argument: Some("[info|test|fault]"), description: "paging state, map/unmap self-test" },
    CommandHelp { name: "acpi", argument: None, description: "RSDP, MADT topology, MCFG ECAM, table list" },
    CommandHelp { name: "bootinfo", argument: None, description: "versioned BootInfo handoff and validation" },
    CommandHelp { name: "bluetooth", argument: Some("[info|init|test]"), description: "HCI over COM2 (H4), controller bring-up" },
    CommandHelp { name: "manager", argument: Some("[info|network|bluetooth|disk|nvme|usb|display|hdmi|displayport]"), description: "port/device inventory and driver boundaries" },
    CommandHelp { name: "block", argument: Some("[info|stats|queue|test]"), description: "synchronous AHCI/NVMe sector layer, DMA cache and diagnostics" },
    CommandHelp { name: "nvme", argument: Some("[info|test|write]"), description: "NVMe controller, namespace, LBA-0 read and explicit write/readback" },
    CommandHelp { name: "pci", argument: Some("[info|list]"), description: "PCIe ECAM devices, BARs, MSI/MSI-X capabilities" },
    CommandHelp { name: "ahci", argument: Some("[info|read]"), description: "AHCI disk port, read sector and persistent write/flush path" },
    CommandHelp { name: "gpt", argument: Some("[info|list]"), description: "read-only GPT header, CRC and partitions" },
    CommandHelp { name: "apic", argument: Some("[info|test|route|oneshot]"), description: "LAPIC, IOAPIC, timer delivery, ISA IRQ0 route, one-shot" },
    CommandHelp { name: "irq", argument: Some("[info|test [cpu]|alloc]"), description: "device IRQ routing, PCI INTx/PIRQ, vector allocation, IRQ affinity" },
    CommandHelp { name: "smp", argument: Some("[test]"), description: "MADT CPUs, AP states, parallel execution" },
    CommandHelp { name: "user", argument: Some("[run <name>|test|badelf]"), description: "Ring-3 ELF processes and syscalls" },
    CommandHelp { name: "users", argument: Some("[list|test]"), description: "persistent accounts, UIDs and real home directories" },
    CommandHelp { name: "ps", argument: None, description: "user-space process listing (M5 coreutil)" },
    CommandHelp { name: "vfs", argument: Some("[info|test|mount|unmount|fsck]"), description: "real persistent directory tree, permissions and self-test" },
    CommandHelp { name: "angelfs", argument: Some("[info|format|mount|unmount|fsck|test]"), description: "AngelFS volume: mount, unmount, offline checker, RAM self-test" },
    CommandHelp { name: "ls", argument: Some("[path]"), description: "list a directory in the VFS" },
    CommandHelp { name: "mkdir", argument: Some("<path>"), description: "create a directory with the current identity" },
    CommandHelp { name: "rmdir", argument: Some("<path>"), description: "remove an empty directory" },
    CommandHelp { name: "write", argument: Some("<path> [text...]"), description: "create or overwrite a persistent VFS file (max 4096 bytes)" },
    CommandHelp { name: "cat", argument: Some("<path>"), description: "print a persistent VFS file" },
    CommandHelp { name: "rm", argument: Some("<path>"), description: "remove a persistent VFS file" },
    CommandHelp { name: "cd", argument: Some("[path]"), description: "change the shell working directory" },
    CommandHelp { name: "pwd", argument: None, description: "print the current working directory" },
    CommandHelp { name: "whoami", argument: None, description: "current shell account" },
    CommandHelp { name: "id", argument: None, description: "UID/GID of the current shell account" },
    CommandHelp { name: "home", argument: None, description: "home path and real directory for the current account" },
    CommandHelp { name: "useradd", argument: Some("<name>"), description: "create a locked account (root only)" },
    CommandHelp { name: "userdel", argument: Some("<name>"), description: "remove an account (root only)" },
    CommandHelp { name: "passwd", argument: Some("[user|-l user|-u user|-s [user]]"), description: "password manager: change, lock, unlock, status" },
    CommandHelp { name: "su", argument: Some("[user]"), description: "switch the shell login identity" },
    CommandHelp { name: "fly", argument: Some("<command>"), description: "authenticate and run one command as root (sudo)" },
    CommandHelp { name: "sudo", argument: Some("<command>"), description: "alias for fly" },
    CommandHelp { name: "fault", argument: None, description: "trigger #BP to verify exception entry (halts by design)" },
    CommandHelp { name: "mem", argument: Some("[map|alloc|free|test]"), description: "physical memory and frame allocator" },
    CommandHelp { name: "heap", argument: Some("[info|test|trim|audit]"), description: "slab heap, GlobalAlloc (Box, Vec), invariants" },
    CommandHelp { name: "profile", argument: Some("[max|latency|network|storage|balanced]"), description: "switch performance profile" },
    CommandHelp { name: "bench", argument: Some("[tsc|mem|alu|alloc|all]"), description: "live measurements" },
    CommandHelp { name: "date", argument: None, description: "calendar date from the CMOS real-time clock (UTC)" },
    CommandHelp { name: "time", argument: None, description: "clock time from the CMOS real-time clock (UTC)" },
    CommandHelp { name: "dns", argument: Some("<name>"), description: "resolve a name over UDP port 53" },
    CommandHelp { name: "dhcp", argument: None, description: "request an address over DHCP and adopt the lease" },
    CommandHelp { name: "install", argument: None, description: "copy the running boot payload to another AHCI disk (root)" },
    CommandHelp { name: "settings", argument: None, description: "settings window: appearance, display, network, account, about" },
    CommandHelp { name: "uptime", argument: None, description: "time since boot" },
    CommandHelp { name: "history", argument: None, description: "command history" },
    CommandHelp { name: "version", argument: None, description: "kernel identification" },
    CommandHelp { name: "clear", argument: None, description: "clear the terminal" },
    CommandHelp { name: "reboot", argument: Some("now"), description: "reset the machine through ACPI (the word 'now' is required)" },
    CommandHelp { name: "shutdown", argument: Some("now"), description: "power off through ACPI S5 (the word 'now' is required)" },
];

fn print_help() {
    crate::kprintln!("\x1b[1mANGEL SHELL\x1b[0m  (angel)");
    for command in COMMANDS {
        let mut line = [b' '; 48];
        for (index, byte) in command.name.bytes().enumerate() {
            if index < line.len() {
                line[index] = byte;
            }
        }
        let mut cursor = command.name.len().min(line.len());
        if let Some(argument) = command.argument {
            if cursor < line.len() {
                line[cursor] = b' ';
                cursor += 1;
            }
            for byte in argument.bytes() {
                if cursor < line.len() {
                    line[cursor] = byte;
                    cursor += 1;
                }
            }
        }
        let padded = core::str::from_utf8(&line[..32]).unwrap_or(command.name);
        crate::kprintln!("  \x1b[38;5;51m{}\x1b[0m {}", padded, command.description);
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
            crate::kprintln!("[mem] self-test    {} frames written and verified: {}", frames, if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" });
        }
        "stress" => {
            let cycles = parse_usize(args.get(1).copied().unwrap_or("100000"), 100000).clamp(1, 5_000_000);
            let (alloc_failures, coalesce_failures) = memmap::buddy_self_test(cycles);
            let ok = alloc_failures == 0 && coalesce_failures == 0;
            crate::kprintln!(
                "[mem] stress       {} alloc/free cycles, 1000 coalescing rounds: {}",
                cycles,
                if ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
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
            "[smp] cpu {}      apic {:>3} | {:<10} | work {}",
            row.index,
            row.apic_id,
            smp::state_name(row.state),
            row.work
        );
    }
    crate::kprintln!("  commands   smp test  (all online APs must advance independently)");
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
                if pass { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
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
                if pass { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[sched] usage     sched [info|stats|test|steal|bench]  (got '{}')", other),
    }
}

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
                None => crate::kprintln!("[splash] banner       missing (place Banner.jpg or assets/boot/angelos.png)"),
            }
        }
        "test" => {
            let (checks, failures) = splash::self_test();
            crate::kprintln!(
                "[splash] self-test    {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        other => crate::kprintln!("[splash] usage       splash [info|test]  (got '{}')", other),
    }
}

fn command_user(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "run" => {
            let name = args.get(1).copied().unwrap_or("hello");
            if user::run_as(name, users::shell_uid(), users::shell_gid()) {
                crate::kprintln!("[user] {} PASS", name);
            } else {
                crate::kprintln!("[user] {} FAIL", name);
            }
        }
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
    let (accounts, count) = users::snapshot();
    crate::kprintln!("\x1b[1mANGEL USER MANAGER\x1b[0m  persistent account store; real VFS home directories");
    for index in 0..count {
        let account = &accounts[index];
        crate::kprintln!(
            "[users] account   {} uid={} gid={} home={} shell={} state={}",
            account.name(),
            account.uid,
            account.gid,
            account.home(),
            account.shell(),
            if account.is_root() {
                "root"
            } else if account.locked {
                "locked"
            } else {
                "user"
            }
        );
    }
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

fn command_ps() {
    if !user::run_as("ps", users::shell_uid(), users::shell_gid()) {
        crate::kprintln!("[ps] command FAIL");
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

fn print_cwd() {
    let mut cwd = [0u8; vfs::PATH_MAX];
    if let Some(len) = vfs::cwd_into(&mut cwd) {
        if let Ok(text) = core::str::from_utf8(&cwd[..len]) {
            crate::kprintln!("[vfs] cwd       {}", text);
            return;
        }
    }
    crate::kprintln!("[vfs] cwd       ?");
}

fn vfs_list(args: &[&str]) {
    let account = users::shell_account();
    let path = args.first().copied().unwrap_or(".");
    match vfs::list(path, account.uid, account.gid) {
        Ok(entries) => {
            crate::kprintln!("[vfs] list      {} ({} entries)", path, entries.len());
            for entry in entries {
                crate::kprintln!(
                    "[vfs] entry     {:<16} uid={} gid={} mode={:#o} {} size={}",
                    entry.name,
                    entry.uid,
                    entry.gid,
                    entry.mode,
                    if entry.is_dir() { "dir" } else { "file" },
                    entry.size
                );
            }
        }
        Err(error) => crate::kprintln!("[vfs] error     ls {}: {}", path, error),
    }
}

fn command_ls(args: &[&str]) {
    vfs_list(args);
}

fn store_warning() {
    let (directory_ready, _, _, directory_error) = crate::store::status();
    let (file_ready, _, file_error) = crate::store::file_status();
    if directory_ready && directory_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   tree changed in RAM but not on disk: {}",
            directory_error
        );
    }
    if file_ready && file_error != "ok" {
        crate::kprintln!(
            "[vfs] warning   files changed in RAM but not on disk: {}",
            file_error
        );
    }
}

fn command_mkdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     mkdir <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::mkdir(path, account.uid, account.gid) {
        Ok(entry) => {
            crate::kprintln!(
                "[vfs] mkdir     {} owner={}:{} mode={:#o}",
                path, entry.uid, entry.gid, entry.mode
            );
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     mkdir {}: {}", path, error),
    }
}

fn command_rmdir(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     rmdir <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::rmdir(path, account.uid, account.gid) {
        Ok(()) => {
            crate::kprintln!("[vfs] rmdir     {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rmdir {}: {}", path, error),
    }
}

fn command_write(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     write <path> [text...]");
        return;
    };
    let mut content = [0u8; 4096];
    let mut length = 0usize;
    for (index, word) in args.iter().skip(1).enumerate() {
        if index > 0 {
            if length == content.len() {
                crate::kprintln!("[vfs] error     write {}: text exceeds 4096 bytes", path);
                return;
            }
            content[length] = b' ';
            length += 1;
        }
        let bytes = word.as_bytes();
        if length + bytes.len() > content.len() {
            crate::kprintln!("[vfs] error     write {}: text exceeds 4096 bytes", path);
            return;
        }
        content[length..length + bytes.len()].copy_from_slice(bytes);
        length += bytes.len();
    }
    let account = users::shell_account();
    let result = if vfs::stat(path).is_some() {
        vfs::write_file(path, &content[..length], account.uid, account.gid)
    } else {
        vfs::create_file(path, &content[..length], account.uid, account.gid)
    };
    match result {
        Ok(entry) => {
            crate::kprintln!("[vfs] write     {} ({} bytes, mode={:#o})", path, entry.size, entry.mode);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     write {}: {}", path, error),
    }
}

fn command_cat(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     cat <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::read_file(path, account.uid, account.gid) {
        Ok(content) => {
            crate::kprintln!("[vfs] cat       {} ({} bytes)", path, content.len());
            match core::str::from_utf8(&content) {
                Ok(text) => serial::write_str(text),
                Err(_) => {
                    for byte in &content {
                        serial::write_byte(if byte.is_ascii_graphic() || *byte == b' ' { *byte } else { b'.' });
                    }
                }
            }
            if !content.ends_with(b"\n") {
                serial::write_str("\n");
            }
        }
        Err(error) => crate::kprintln!("[vfs] error     cat {}: {}", path, error),
    }
}

fn command_rm(args: &[&str]) {
    let Some(path) = args.first().copied() else {
        crate::kprintln!("[vfs] usage     rm <path>");
        return;
    };
    let account = users::shell_account();
    match vfs::unlink(path, account.uid, account.gid) {
        Ok(()) => {
            crate::kprintln!("[vfs] rm        {}", path);
            store_warning();
        }
        Err(error) => crate::kprintln!("[vfs] error     rm {}: {}", path, error),
    }
}

fn command_cd(args: &[&str]) {
    let account = users::shell_account();
    let path = args.first().copied().unwrap_or_else(|| account.home());
    match vfs::chdir(path, account.uid, account.gid) {
        Ok(_) => print_cwd(),
        Err(error) => crate::kprintln!("[vfs] error     cd {}: {}", path, error),
    }
}

fn command_pwd() {
    print_cwd();
}

fn command_vfs(args: &[&str]) {
    match args.first().copied().unwrap_or("info") {
        "info" => {
            let (store_ready, store_lba, store_generation, store_error) = crate::store::status();
            if store_ready {
                crate::kprintln!(
                    "[vfs] info      {} directories, {} files | persistent on AngelData LBA {} generation {}",
                    vfs::dir_count(),
                    vfs::file_count(),
                    store_lba,
                    store_generation
                );
            } else {
                crate::kprintln!(
                    "[vfs] info      {} directories, {} files | memory-only: {}",
                    vfs::dir_count(),
                    vfs::file_count(),
                    store_error
                );
            }
            for (path, entry) in vfs::tree() {
                crate::kprintln!(
                    "[vfs] node      {:<14} owner={}:{} mode={:#o} entries={}",
                    path, entry.uid, entry.gid, entry.mode, entry.children
                );
            }
            print_cwd();
        }
        "test" => {
            let (checks, failures) = vfs::self_test();
            crate::kprintln!(
                "[vfs] self-test {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        "format" => {
            let (dir, files, accounts) = crate::store::format_versions();
            crate::kprintln!(
                "[vfs] format    dir v{} | files v{} | accounts v{} | backup superblocks yes | migration no",
                dir, files, accounts
            );
        }
        "inodes" => {
            crate::kprintln!("[vfs] inode     ino ppid type  name | live VFS table");
            for (ino, parent, name, is_dir, size) in vfs::inode_table() {
                crate::kprintln!(
                    "[vfs] inode     {:<3} {:<4} {:<4} {} | size {}",
                    ino,
                    parent,
                    if is_dir { "dir" } else { "file" },
                    name,
                    size
                );
            }
        }
        "mount" => command_angelfs_mount(&args[1..]),
        "unmount" | "umount" => command_angelfs_unmount(&args[1..]),
        "fsck" => print_angelfs_check(),
        "ls" | "list" => vfs_list(&args[1..]),
        "mkdir" => command_mkdir(&args[1..]),
        "rmdir" => command_rmdir(&args[1..]),
        "write" => command_write(&args[1..]),
        "cat" => command_cat(&args[1..]),
        "rm" => command_rm(&args[1..]),
        "cd" => command_cd(&args[1..]),
        "pwd" => command_pwd(),
        other => crate::kprintln!(
            "[vfs] usage     vfs [info|test|format|inodes|mount|unmount|fsck|ls|mkdir|rmdir|write|cat|rm|cd|pwd]  (got '{}')",
            other
        ),
    }
}

fn angelfs_require_root(operation: &str) -> bool {
    if users::shell_is_root() {
        return true;
    }
    crate::kprintln!(
        "\x1b[38;5;203mangel: permission denied\x1b[0m: 'angelfs {}' requires root (try fly angelfs {})",
        operation,
        operation
    );
    false
}

/// A slot that never carried the magic was never written (a fresh format
/// clears the spare slot); only a slot with the magic and a bad checksum is
/// reported as damaged.
fn slot_state(report: &angelfs::CheckReport, slot: char, valid: bool) -> &'static str {
    if valid {
        return "ok";
    }
    let prefix = alloc::format!("superblock slot {}", slot);
    if report.issues.iter().any(|issue| issue.kind.starts_with(&prefix)) {
        "damaged"
    } else {
        "empty"
    }
}

fn print_angelfs_check() {
    let report = match fs_mount::fsck() {
        Ok(report) => report,
        Err(error) => {
            crate::kprintln!("[angelfs] error     fsck: {}", error);
            return;
        }
    };
    crate::kprintln!(
        "[angelfs] fsck      superblock A {} | B {} | active slot {} generation {}{}",
        slot_state(&report, 'A', report.slot_a.is_some()),
        slot_state(&report, 'B', report.slot_b.is_some()),
        report.active_slot,
        report.generation,
        if report.recovered_from_previous {
            " | mounted from the previous generation"
        } else {
            ""
        }
    );
    crate::kprintln!(
        "[angelfs] fsck      blocks {} | metadata {} | data {} | free {} (declared {})",
        report.total_blocks,
        report.blocks_used_by_metadata,
        report.blocks_used_by_data,
        report.blocks_free_in_bitmap,
        report.blocks_free_declared
    );
    crate::kprintln!(
        "[angelfs] fsck      inodes {} | reachable {} | {} files | {} directories | max depth {}",
        report.inodes_used,
        report.reachable_inodes,
        report.files,
        report.dirs,
        report.max_depth
    );
    for issue in report.issues.iter().take(16) {
        crate::kprintln!("[angelfs] issue     {}: {}", issue.kind, issue.detail);
    }
    let result = if report.clean() {
        "PASS"
    } else if report.consistent() {
        "PASS (mounted state consistent, stale superblock slot)"
    } else {
        "FAIL"
    };
    crate::kprintln!("[angelfs] fsck      result: {} ({} issues)", result, report.issues.len());
}

fn command_angelfs_mount(args: &[&str]) {
    if !angelfs_require_root("mount") {
        return;
    }
    let point = args.first().copied().unwrap_or("/mnt");
    match vfs::mount_angelfs(point, 0, 0) {
        Ok(()) => match fs_mount::info() {
            Some((info, base, blocks)) => crate::kprintln!(
                "[angelfs] mount     {} | volume LBA {} | {} blocks of 4096 B | generation {} slot {} | {} files, {} directories",
                point, base, blocks, info.generation, info.slot, info.files, info.dirs
            ),
            None => crate::kprintln!("[angelfs] mount     {} | volume state unavailable", point),
        },
        Err(error) => crate::kprintln!("[angelfs] error     mount {}: {}", point, error),
    }
}

fn command_angelfs_unmount(args: &[&str]) {
    if !angelfs_require_root("unmount") {
        return;
    }
    let point = match args.first().copied() {
        Some(point) => String::from(point),
        None => match vfs::mount_point() {
            Some(point) => point,
            None => {
                crate::kprintln!("[angelfs] error     unmount: no AngelFS volume is mounted");
                return;
            }
        },
    };
    match vfs::unmount_angelfs(&point) {
        Ok(()) => crate::kprintln!("[angelfs] unmount   {} | volume flushed and detached", point),
        Err(error) => crate::kprintln!("[angelfs] error     unmount {}: {}", point, error),
    }
}

fn command_angelfs(args: &[&str]) {
    match args.first().copied().unwrap_or("info") {
        "info" => {
            match fs_mount::info() {
                Some((info, base, blocks)) => {
                    crate::kprintln!(
                        "[angelfs] volume    LBA {} | {} blocks of 4096 B | generation {} slot {}",
                        base, blocks, info.generation, info.slot
                    );
                    crate::kprintln!(
                        "[angelfs] usage     inodes {} | {} files | {} directories | free blocks {}",
                        info.used_inodes, info.files, info.dirs, info.free_blocks
                    );
                }
                None => crate::kprintln!("[angelfs] info      not mounted: {}", fs_mount::last_error()),
            }
            match vfs::mount_point() {
                Some(point) => crate::kprintln!("[angelfs] mount     {} | mirrored into the VFS", point),
                None => crate::kprintln!("[angelfs] mount     not mounted (use 'angelfs mount /mnt')"),
            }
            crate::kprintln!("[angelfs] probe     {}", fs_mount::probe());
        }
        "format" => {
            if !angelfs_require_root("format") {
                return;
            }
            match fs_mount::format() {
                Ok((info, _, _)) => crate::kprintln!(
                    "[angelfs] format    generation {} slot {} | {} blocks | {} free blocks | volume unmounted (mount with 'vfs mount /mnt')",
                    info.generation, info.slot, info.total_blocks, info.free_blocks
                ),
                Err(error) => crate::kprintln!("[angelfs] error     format: {}", error),
            }
        }
        "mount" => command_angelfs_mount(&args[1..]),
        "unmount" | "umount" => command_angelfs_unmount(&args[1..]),
        "fsck" => print_angelfs_check(),
        "test" => {
            let (checks, failures) = fs_mount::self_test();
            crate::kprintln!(
                "[angelfs] test      {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            );
        }
        other => crate::kprintln!(
            "[angelfs] usage     angelfs [info|format|mount [path]|unmount|fsck|test]  (got '{}')",
            other
        ),
    }
}

fn command_useradd(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     useradd <name>");
        return;
    };
    match users::add_user(name) {
        Some(account) => {
            crate::kprintln!(
                "[users] useradd   {} uid={} gid={} home={} shell={} (locked; set a password)",
                account.name(),
                account.uid,
                account.gid,
                account.home(),
                account.shell()
            );
            if let Some(entry) = vfs::stat(account.home()) {
                crate::kprintln!(
                    "[users] home-dir  {} owner={}:{} mode={:#o}",
                    account.home(),
                    entry.uid,
                    entry.gid,
                    entry.mode
                );
            } else {
                crate::kprintln!("[users] home-dir  {} MISSING", account.home());
            }
        }
        None => crate::kprintln!(
            "[users] useradd   rejected '{}': invalid/duplicate name or account table full",
            name
        ),
    }
}

fn command_userdel(args: &[&str]) {
    let Some(name) = args.first().copied() else {
        crate::kprintln!("[users] usage     userdel <name>");
        return;
    };
    if name == "root" {
        crate::kprintln!("[users] userdel   refusing to remove root");
        return;
    }
    match users::delete_user(name) {
        Some(account) => crate::kprintln!("[users] userdel   {} uid={} removed", account.name(), account.uid),
        None => crate::kprintln!("[users] userdel   unknown account '{}'", name),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswdMode {
    Change,
    Lock,
    Unlock,
    Status,
}

fn command_passwd(args: &[&str]) {
    let current = users::shell_account();
    let (mode, name_arg) = match args.first().copied() {
        Some("-l") => (PasswdMode::Lock, args.get(1).copied()),
        Some("-u") => (PasswdMode::Unlock, args.get(1).copied()),
        Some("-s") => (PasswdMode::Status, args.get(1).copied()),
        other => (PasswdMode::Change, other),
    };
    let target_name = name_arg.unwrap_or(current.name());
    let Some(target) = users::lookup(target_name) else {
        crate::kprintln!("[users] passwd    unknown account '{}'", target_name);
        return;
    };
    if target.uid != current.uid && !current.is_root() {
        crate::kprintln!("[users] passwd    permission denied: only root can change another account");
        return;
    }
    if matches!(mode, PasswdMode::Lock | PasswdMode::Unlock) && !current.is_root() {
        crate::kprintln!("[users] passwd    permission denied: only root can lock or unlock accounts");
        return;
    }

    match mode {
        PasswdMode::Status => {
            crate::kprintln!(
                "[users] passwd    {}: {}, password {}",
                target.name(),
                if target.locked { "locked" } else { "unlocked" },
                if target.password_set { "set" } else { "not set" }
            );
            return;
        }
        PasswdMode::Lock => {
            if users::set_locked(target.name(), true) {
                crate::kprintln!("[users] passwd    {} locked", target.name());
            } else if target.is_root() {
                crate::kprintln!("[users] passwd    refusing to lock root");
            } else {
                crate::kprintln!("[users] passwd    could not lock '{}'", target.name());
            }
            return;
        }
        PasswdMode::Unlock => {
            if users::set_locked(target.name(), false) {
                crate::kprintln!("[users] passwd    {} unlocked", target.name());
            } else if !target.password_set {
                crate::kprintln!("[users] passwd    {} has no password; set one first", target.name());
            } else {
                crate::kprintln!("[users] passwd    could not unlock '{}'", target.name());
            }
            return;
        }
        PasswdMode::Change => {}
    }

    if !current.is_root() {
        let Some(len) = ask_secret("Current password: ") else {
            return;
        };
        if !users::authenticate(current.name(), line_text(len)) {
            crate::kprintln!("[users] passwd    authentication failed");
            return;
        }
    }

    let Some(first_len) = ask_secret("New password: ") else {
        return;
    };
    let mut first = [0u8; LINE_MAX];
    for index in 0..first_len {
        first[index] = read_line_byte(index);
    }
    let Some(second_len) = ask_secret("Retype new password: ") else {
        return;
    };
    if first_len == 0 || first_len != second_len || first[..first_len] != line_text(second_len).as_bytes()[..] {
        crate::kprintln!("[users] passwd    passwords do not match or are empty; unchanged");
        return;
    }
    if users::set_password(target.name(), line_text(second_len)) {
        crate::kprintln!("[users] passwd    {} updated", target.name());
    } else {
        crate::kprintln!("[users] passwd    could not update '{}'", target.name());
    }
}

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

fn manager_list(class: u8, subclass: Option<u8>, label: &str) {
    let mut found = false;
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class != class || !subclass.map_or(true, |value| device.subclass == value) {
            continue;
        }
        found = true;
        crate::kprintln!(
            "[pm] {:<10} {:02x}:{:02x}.{} {:04x}:{:04x} | driver: none",
            label,
            device.bus,
            device.device,
            device.function,
            device.vendor,
            device.device_id
        );
    }
    if !found {
        crate::kprintln!("[pm] {:<10} no controller", label);
    }
}

fn print_manager() {
    let pci_report = pci::info();
    let disk = ahci::info();
    let bt = bluetooth::info();
    let screen = splash::info();
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m  inventory + driver boundaries");
    crate::kprintln!(
        "[pm] pci        {} devices | {} functions | read-only ECAM",
        pci_report.devices, pci_report.functions
    );
    crate::kprintln!(
        "[pm] network    {} controller | e1000 driver: {} | TCP/IPv6/sockets: no",
        manager_count(0x02, None),
        if net::ready() { "up" } else { "not ready" }
    );
    crate::kprintln!(
        "[pm] bluetooth  HCI COM2 initialized={} | radio: no",
        yes(bt.initialized)
    );
    if disk.found {
        crate::kprintln!(
            "[pm] disk       AHCI read/write | port {} | sector0={}",
            disk.port,
            yes(disk.sector_read)
        );
    } else {
        crate::kprintln!("[pm] disk       unavailable | {}", disk.error);
    }
    let nvme = nvme::info();
    if nvme.initialized {
        crate::kprintln!(
            "[pm] nvme       read/write | namespace {} blocks x {} B | read0={}",
            nvme.namespace_size, nvme.lba_size, yes(nvme.read_ok)
        );
    } else {
        crate::kprintln!("[pm] nvme       unavailable | {}", nvme.error);
    }
    let usb = xhci::info();
    crate::kprintln!(
        "[pm] usb        {} controller | xHCI driver: {} | keyboard: {} | hubs/hot-plug: no",
        manager_count(0x0C, Some(0x03)),
        if usb.running {
            "running"
        } else if usb.found {
            "found, not running"
        } else {
            "none found"
        },
        yes(usb.keyboard)
    );
    if screen.valid {
        crate::kprintln!(
            "[pm] display    GOP {}x{} {} | {} PCI controller | GPU: none",
            screen.width,
            screen.height,
            screen.format_name(),
            manager_count(0x03, None)
        );
    } else {
        crate::kprintln!("[pm] display    GOP unavailable | GPU: none");
    }
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID | GOP framebuffer only");
    crate::kprintln!(
        "[pm] boundary   e1000 and xHCI are implemented; missing: USB hubs and hot-plug, HDMI/DP connector managers, GPU driver"
    );
}

fn manager_network() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — NETWORK");
    manager_list(0x02, None, "network");
    crate::kprintln!(
        "[pm] boundary   e1000 driver: RX/TX, ARP, IPv4, ICMP, UDP, DNS, DHCP | missing: TCP, IPv6, sockets"
    );
}

fn manager_usb() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — USB");
    manager_list(0x0C, Some(0x03), "usb");
    crate::kprintln!(
        "[pm] boundary   xHCI driver: one HID boot keyboard, polled | missing: USB hubs, hot-plug, other device classes"
    );
}

fn manager_display() {
    let screen = splash::info();
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — DISPLAY / HDMI / DISPLAYPORT");
    manager_list(0x03, None, "display");
    if screen.valid {
        crate::kprintln!(
            "[pm] output     GOP {}x{} stride {} | {}",
            screen.width,
            screen.height,
            screen.stride,
            screen.format_name()
        );
    } else {
        crate::kprintln!("[pm] output     GOP unavailable");
    }
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID/DDC | no DP AUX/HDMI infoframe path");
    crate::kprintln!("[pm] boundary   no GPU/modesetting driver; firmware GOP remains the only output");
}

fn manager_hdmi() {
    crate::kprintln!("\x1b[1mANGEL PORT MANAGER\x1b[0m — HDMI / DISPLAYPORT");
    crate::kprintln!("[pm] hdmi/dp    no connector manager | no EDID/DDC | no DP AUX/HDMI infoframe path");
    crate::kprintln!("[pm] boundary   no GPU driver, no connector discovery, no hotplug or mode change");
}

fn command_manager(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" | "ports" => print_manager(),
        "network" | "net" => manager_network(),
        "bluetooth" | "bt" => {
            print_bluetooth();
            crate::kprintln!("[pm] radio      no (HCI transport only)");
        }
        "disk" | "storage" => {
            print_ahci();
            print_nvme();
            crate::kprintln!("[pm] boundary   AHCI+NVMe sector I/O via block layer; no AngelFS yet");
        }
        "nvme" => {
            print_nvme();
            crate::kprintln!("[pm] boundary   NVMe 512-byte read/write/flush; explicit write test only");
        }
        "usb" => manager_usb(),
        "display" => manager_display(),
        "hdmi" | "displayport" | "dp" => manager_hdmi(),
        other => crate::kprintln!("[pm] usage       manager [info|network|bluetooth|disk|nvme|usb|display|hdmi|displayport]  (got '{}')", other),
    }
}

fn nvme_text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?").trim_end()
}

fn print_nvme() {
    let report = nvme::info();
    crate::kprintln!("\x1b[1mANGEL NVME\x1b[0m  controller/namespace block path");
    if !report.found {
        crate::kprintln!("[nvme] controller  unavailable: {}", report.error);
        return;
    }
    crate::kprintln!(
        "[nvme] controller  BAR0={:#x} | version {:#x} | CAP={:#x} | maxq {} | dstrd {}",
        report.bar, report.version, report.cap, report.max_queue, report.dstrd
    );
    if !report.initialized {
        crate::kprintln!("[nvme] state       not initialised: {}", report.error);
        if report.status != 0 {
            crate::kprintln!("[nvme] status      {:#06x}", report.status);
        }
        return;
    }
    crate::kprintln!(
        "[nvme] model       '{}' | serial '{}'",
        nvme_text(&report.model),
        nvme_text(&report.serial)
    );
    crate::kprintln!(
        "[nvme] namespace   {} blocks x {} B | {} MiB",
        report.namespace_size,
        report.lba_size,
        report.namespace_size.saturating_mul(report.lba_size as u64) / (1024 * 1024)
    );
    if report.read_ok {
        crate::kprintln!(
            "[nvme] read        LBA 0 | {} bytes | status {:#06x} | first {:02x} {:02x} {:02x} {:02x} ({})",
            report.read_bytes,
            report.read_status,
            report.first_bytes[0],
            report.first_bytes[1],
            report.first_bytes[2],
            report.first_bytes[3],
            nvme_text(&report.first_bytes)
        );
    } else {
        crate::kprintln!("[nvme] read        FAILED: {}", report.error);
    }
}

fn command_nvme(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => print_nvme(),
        "test" | "read" => {
            let ok = nvme::init();
            crate::block::invalidate(crate::block::Device::Nvme);
            print_nvme();
            crate::kprintln!(
                "[nvme] self-test  read-only LBA-0 path: {}",
                if ok.read_ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" }
            );
        }
        "write" => {
            let ok = nvme::init();
            crate::block::invalidate(crate::block::Device::Nvme);
            print_nvme();
            let report = nvme::write_test();
            crate::block::invalidate(crate::block::Device::Nvme);
            crate::kprintln!(
                "[nvme] write      LBA 1 | 512 bytes | write {:#06x} flush {:#06x} read {:#06x} | mismatches {}",
                report.write_status,
                report.flush_status,
                report.read_status,
                report.mismatches
            );
            crate::kprintln!(
                "[nvme] self-test  write/readback LBA 1: {} ({})",
                if report.ok { "\x1b[38;5;82mPASS\x1b[0m" } else { "\x1b[38;5;203mFAIL\x1b[0m" },
                report.error
            );
            let _ = ok;
        }
        other => crate::kprintln!("[nvme] usage       nvme [info|test|write]  (got '{}')", other),
    }
}

fn block_device_name(device: crate::block::Device) -> &'static str {
    match device {
        crate::block::Device::Ahci => "ahci",
        crate::block::Device::Nvme => "nvme",
    }
}

fn command_block(args: &[&str]) {
    match args.first().copied().unwrap_or("") {
        "" | "info" => {
            crate::kprintln!("\x1b[1mANGEL BLOCK\x1b[0m  synchronous 512-byte sector layer");
            for device in [crate::block::Device::Ahci, crate::block::Device::Nvme] {
                let report = crate::block::info(device);
                if report.available {
                    if report.sectors == 0 {
                        crate::kprintln!(
                            "[block] device    {} | available yes | sector {} B | sectors unknown | {}",
                            block_device_name(device),
                            report.sector_size,
                            report.error
                        );
                    } else {
                        crate::kprintln!(
                            "[block] device    {} | available yes | sector {} B | sectors {} | {}",
                            block_device_name(device),
                            report.sector_size,
                            report.sectors,
                            report.error
                        );
                    }
                } else {
                    crate::kprintln!(
                        "[block] device    {} | available no | sector {} B | {}",
                        block_device_name(device),
                        report.sector_size,
                        report.error
                    );
                }
            }
        }
        "stats" => {
            let stats = crate::block::stats();
            let dma = crate::dma::stats();
            crate::kprintln!(
                "[block] stats      reads {} | writes {} | flushes {} | cache hit {} miss {} evict {}",
                stats.reads,
                stats.writes,
                stats.flushes,
                stats.cache_hits,
                stats.cache_misses,
                stats.cache_evictions
            );
            crate::kprintln!(
                "[block] stats      errors {} | invalidations {} | last '{}' | dma used {}/{}",
                stats.errors,
                stats.invalidations,
                crate::block::last_error().as_str(),
                dma.used,
                crate::dma::SLOTS
            );
        }
        "queue" => {
            let queue = crate::block::queue_info();
            crate::kprintln!(
                "[block] queue      software depth {} | nvme io depth {} | async no",
                queue.software_depth,
                queue.nvme_io_depth
            );
            crate::kprintln!(
                "[block] boundary   synchronous polling; one request gate; no retry/queue manager"
            );
        }
        "test" => {
            let (checks, failures) = crate::block::self_test();
            let dma = crate::dma::stats();
            crate::kprintln!(
                "[block] cache      invalidate/read/read hit/miss path; {} DMA pages",
                crate::dma::SLOTS
            );
            crate::kprintln!(
                "[block] dma        acquires {} releases {} exhausted {} used {}/{}",
                dma.acquires,
                dma.releases,
                dma.exhausted,
                dma.used,
                crate::dma::SLOTS
            );
            crate::kprintln!(
                "[block] self-test  {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 {
                    "\x1b[38;5;82mPASS\x1b[0m"
                } else {
                    "\x1b[38;5;203mFAIL\x1b[0m"
                }
            );
        }
        other => crate::kprintln!("[block] usage     block [info|stats|queue|test]  (got '{}')", other),
    }
}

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
            "\x1b[38;5;203mangel: permission denied\x1b[0m: '{}' requires root (try fly {})",
            command,
            command
        );
        return;
    }

    match command {
        "" => {}
        "help" | "?" => print_help(),
        "sysinfo" | "info" => print_sysinfo(),
        "hw" | "cpu" => print_hardware(),
        "arch" => print_arch(),
        "splash" => command_splash(args),
        "acpi" => print_acpi(),
        "bootinfo" => print_bootinfo(),
        "bluetooth" => command_bluetooth(args),
        "manager" | "ports" => command_manager(args),
        "block" => command_block(args),
        "nvme" => command_nvme(args),
        "pci" => command_pci(args),
        "ahci" => command_ahci(args),
        "gpt" => command_gpt(args),
        "apic" => command_apic(args),
        "irq" => command_irq(args),
        "smp" => command_smp(args),
        "sched" => command_sched(args),
        "user" => command_user(args),
        "users" => command_users(args),
        "ps" => command_ps(),
        "vfs" => command_vfs(args),
        "angelfs" => command_angelfs(args),
        "ls" => command_ls(args),
        "mkdir" => command_mkdir(args),
        "rmdir" => command_rmdir(args),
        "write" => command_write(args),
        "cat" => command_cat(args),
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
        "date" => command_date(),
        "time" => command_time(),
        "dns" => command_dns(args),
        "dhcp" => command_dhcp(),
        "install" => installer::run(),
        other => {
            crate::kprintln!("\x1b[38;5;203mangel: command not found: {}\x1b[0m", other);
            crate::kprintln!("       type 'help' for the command list");
        }
    }
}

pub fn run() -> ! {
    print_welcome();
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
