
use alloc::string::String;
use alloc::vec::Vec;

use crate::users::useradmin;

use crate::{acpi, ahci, apic, bench, bluetooth, bootinfo, clock, cpu, fs_mount, gpt, heap, input, installer, interrupts, irq, login, memmap, net, nvme, paging, pci, power, process, profile, sched, serial, smp, splash, user, users, vfs, xhci, CODENAME, VERSION};

pub const LINE_MAX: usize = 256;
const HISTORY_MAX: usize = 16;
const HISTORY_LEN: usize = 128;

static mut LINE: [u8; LINE_MAX] = [0; LINE_MAX];

struct Shell {
    show_banner: bool,
    config: Option<config::Config>,
    history: [[u8; HISTORY_LEN]; HISTORY_MAX],
    history_len: [usize; HISTORY_MAX],
    history_count: usize,
    history_pos: usize,
}

impl Shell {
    const fn new() -> Shell {
        Shell {
            show_banner: true,
            config: None,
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

    /// Read a credential without recording it in history. `echo` false shows
    /// nothing at all: no character and no mask, so the length of the password
    /// stays off the glass. The caller must consume the returned bytes before
    /// the next shell command.
    ///
    /// Input is UTF-8 bytes and the line keeps the exact code points the
    /// keyboard produced; with `echo` true each code point is masked by one
    /// `*` and removed as a whole character on Backspace.
    fn read_secret(&mut self, echo: bool) -> Option<usize> {
        let mut len = 0usize;
        let mut utf8 = crate::keymap::text::Utf8Decoder::new();
        loop {
            #[cfg(feature = "desktop-pet")]
            let byte = input::read_byte_with_idle(crate::gfx::desktop_pet::tick);
            #[cfg(not(feature = "desktop-pet"))]
            let byte = input::read_byte();
            if utf8.is_pending() || byte >= 0x80 {
                if let Some(ch) = utf8.feed(byte) {
                    if !ch.is_control() && push_line_char(&mut len, ch) {
                        if echo {
                            serial::write_byte(b'*');
                        }
                    }
                }
                continue;
            }
            match byte {
                b'\r' | b'\n' => {
                    serial::write_str("\n");
                    return Some(len);
                }
                0x7F | 0x08 => {
                    if pop_line_char(&mut len).is_some() {
                        serial::write_str("\x08 \x08");
                    }
                }
                0x03 => {
                    serial::write_str("^C\n");
                    return None;
                }
                0x20..=0x7E => {
                    if push_line_char(&mut len, byte as char) {
                        if echo {
                            serial::write_byte(b'*');
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn read_line(&mut self) -> Option<usize> {
        let mut len = 0usize;
        let mut utf8 = crate::keymap::text::Utf8Decoder::new();
        self.history_pos = self.history_count;

        loop {
            #[cfg(feature = "desktop-pet")]
            let byte = input::read_byte_with_idle(crate::gfx::desktop_pet::tick);
            #[cfg(not(feature = "desktop-pet"))]
            let byte = input::read_byte();
            if utf8.is_pending() || byte >= 0x80 {
                if let Some(ch) = utf8.feed(byte) {
                    if !ch.is_control() && push_line_char(&mut len, ch) {
                        echo_char(ch);
                    }
                }
                continue;
            }
            match byte {
                b'\r' | b'\n' => {
                    serial::write_str("\n");
                    return Some(len);
                }
                0x7F | 0x08 => {
                    if pop_line_char(&mut len).is_some() {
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
                    utf8.reset();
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
                    if push_line_char(&mut len, byte as char) {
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

fn line_slice() -> &'static mut [u8] {
    // SAFETY: only the shell thread touches LINE, exactly as with the helpers
    // above; the slice points at the static buffer itself.
    unsafe { core::slice::from_raw_parts_mut(core::ptr::addr_of_mut!(LINE) as *mut u8, LINE_MAX) }
}

fn push_line_char(len: &mut usize, ch: char) -> bool {
    crate::keymap::text::append_char(line_slice(), len, ch) > 0
}

fn pop_line_char(len: &mut usize) -> Option<char> {
    crate::keymap::text::pop_char(line_slice(), len)
}

fn echo_char(ch: char) {
    let mut encoded = [0u8; 4];
    let count = crate::keymap::text::encode_char(ch, &mut encoded);
    for byte in &encoded[..count] {
        serial::write_byte(*byte);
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

fn prompt<'a>(account: &'a users::Account, cwd: &'a mut [u8; vfs::PATH_MAX], ush: bool) -> ui::Prompt<'a> {
    let cwd_text = vfs::cwd_into(cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok())
        .unwrap_or("/");
    ui::Prompt {
        name: account.name(),
        path: cwd_text,
        root: account.is_root(),
        layout: crate::keymap::current().label(),
        ush,
    }
}

fn print_prompt() {
    let account = users::shell_account();
    let mut cwd = [0; vfs::PATH_MAX];
    let path = vfs::cwd_into(&mut cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok()).unwrap_or("/");
    let config = shell_ref().config.as_ref().cloned().unwrap_or_default();
    if config.theme == config::Theme::Classic && !config.custom_prompt {
        crate::kprint!("{}", prompt(&account, &mut cwd, false));
        return;
    }
    let text = config::render_prompt(&config, "US", account.name(), "angelos", path, account.is_root());
    crate::kprint!("{}", Ink(ACCENT, text));
}

fn reload_config(initial: bool) -> bool {
    let account = users::shell_account();
    let creds = users::shell_credentials();
    let mut next = config::Config::default();
    for path in [String::from("/etc/shell.conf"), alloc::format!("{}/.angelrc", account.home())] {
        let bytes = match vfs::read_file_as(&path, creds) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        match config::parse(&next, &bytes) {
            Ok(parsed) => next = parsed,
            Err(error) => {
                crate::kprintln!("[shell] config    {}:{}: {}", path, error.line, error.reason);
                if initial { next = config::Config::default(); break; }
                return false;
            }
        }
    }
    shell().show_banner = next.banner;
    if let Some(terminal) = crate::terminal::platform::terminal() {
        let mut style = terminal.style();
        let neutral = next.accent as u32;
        style.accent = neutral << 16 | neutral << 8 | neutral;
        terminal.set_style(style);
    }
    let choice = next.corners.map(|corners| match corners {
        config::CornerStyle::Rounded => crate::settings::Corners::Rounded,
        config::CornerStyle::Square => crate::settings::Corners::Square,
    });
    crate::gfx::desktop::set_corner_override(choice);
    crate::terminal::platform::apply_corners(choice.unwrap_or_else(||
        crate::settings::load(&mut crate::settings::FileStore).corners));
    crate::gfx::desktop::repaint_files();
    shell().config = Some(next);
    if shell_ref().config.as_ref().is_some_and(|config| !config.env.is_empty()) {
        crate::kprintln!("[shell] config    child process environment is not available in the recovery shell");
    }
    true
}

fn ask_secret(label: &str) -> Option<usize> {
    serial::write_str(label);
    shell().read_secret(true)
}

/// The shell as `login::Console`, so the account commands read and write with
/// the same console the login prompt uses. A password read here has no echo at
/// all (`docs/USERS.md`).
struct ShellConsole;

impl login::Console for ShellConsole {
    fn write(&mut self, text: &str) {
        serial::write_str(text);
    }

    fn read_line(&mut self, echo: bool) -> Option<usize> {
        shell().read_secret(echo)
    }

    fn line(&self, length: usize) -> &str {
        line_text(length)
    }
}

fn print_welcome() {
    crate::kprint!("{}", ui::Banner(VERSION, "angel"));
    crate::kprintln!(
        "  layout   \x1b[38;5;213m{}\x1b[0m (Ctrl+Alt+L switches; layout [us|de])",
        crate::keymap::current().label()
    );
}
