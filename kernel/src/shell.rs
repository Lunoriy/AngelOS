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
            // Home, End, PageUp, PageDown and Delete arrive as `ESC [ number ~`.
            // The trailing `~` must be eaten here, or the shell would type it.
            b'0'..=b'9' => {
                loop {
                    match input::read_byte() {
                        b'~' => break,
                        b'0'..=b'9' | b';' => continue,
                        _ => break,
                    }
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
    CommandHelp { name: "edit", argument: Some("<path>"), description: "full-screen text editor (^S save, ^Q quit)" },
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
