
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

struct FixedText<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> FixedText<N> {
    const fn new() -> Self { Self { bytes: [0; N], len: 0 } }
    fn clear(&mut self) { self.len = 0; }
    fn as_str(&self) -> &str { core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("") }
}

impl<const N: usize> Write for FixedText<N> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        let target = self.bytes.get_mut(self.len..end).ok_or(core::fmt::Error)?;
        target.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

use crate::users::useradmin;

use crate::{acpi, ahci, apic, bench, bluetooth, bootinfo, clock, cpu, fs_mount, gpt, heap, input, interrupts, irq, login, memmap, net, nvme, paging, pci, power, process, profile, sched, serial, smp, splash, user, users, vfs, xhci, CODENAME, VERSION};

pub const LINE_MAX: usize = 256;
const HISTORY_MAX: usize = 16;
const HISTORY_LEN: usize = 128;

static mut LINE: [u8; LINE_MAX] = [0; LINE_MAX];

struct Shell {
    show_banner: bool,
    config: Option<config::Config>,
    exit: Option<i64>,
    repository: Option<repo::Repository>,
    checked_dirty: Option<bool>,
    draft: [u8; LINE_MAX],
    draft_len: usize,
    history: [[u8; HISTORY_LEN]; HISTORY_MAX],
    history_len: [usize; HISTORY_MAX],
    history_count: usize,
    history_pos: usize,
    fn_depth: u8,
    source_depth: u8,
}

impl Shell {
    const fn new() -> Shell {
        Shell {
            show_banner: true,
            config: None,
            exit: None,
            repository: None,
            checked_dirty: None,
            draft: [0; LINE_MAX],
            draft_len: 0,
            history: [[0; HISTORY_LEN]; HISTORY_MAX],
            history_len: [0; HISTORY_MAX],
            history_count: 0,
            history_pos: 0,
            fn_depth: 0,
            source_depth: 0,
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

    fn complete(&self, len: usize) -> usize {
        let input = line_text(len);
        let mut offset = 0usize;
        for (index, character) in input.char_indices() {
            if character.is_whitespace() { offset = index + character.len_utf8(); }
        }
        let prefix = &input[offset..];
        if offset == 0 {
            let names = COMMANDS.iter().map(|command| command.name);
            let aliases = self.config.iter().flat_map(|config| config.aliases.iter())
                .map(|(name, _)| name.as_str())
                .filter(|name| !COMMANDS.iter().any(|command| command.name == *name));
            let functions = self.config.iter().flat_map(|config| config.functions.iter())
                .map(|(name, _)| name.as_str())
                .filter(|name| !COMMANDS.iter().any(|command| command.name == *name)
                    && !self.config.iter().any(|config| config.aliases.iter().any(|(alias, _)| alias == name)));
            let candidates: Vec<&str> = names.chain(aliases).chain(functions)
                .filter(|name| name.starts_with(prefix)).collect();
            return complete_names(offset, prefix, &candidates, len, " ");
        }
        if let Some(rest) = input.strip_prefix("theme ") {
            if !rest.contains(char::is_whitespace) {
                let candidates: Vec<&str> = config::Theme::NAMES.iter().copied()
                    .filter(|name| name.starts_with(prefix)).collect();
                return complete_names(offset, prefix, &candidates, len, " ");
            }
        }
        let command = input.split_whitespace().next().unwrap_or("");
        let path_command = matches!(command, "cd" | "ls" | "cat" | "write" | "rm" | "rmdir"
            | "mkdir" | "edit" | "source" | "reload" | "run" | "linux-run" | "stat"
            | "chmod" | "chown" | "wget" | "pkg" | "vfs");
        if path_command || prefix.contains('/') || prefix.starts_with('~') || prefix.starts_with('.') {
            return complete_path(offset, prefix, len);
        }
        len
    }

    fn escape(&mut self, len: &mut usize) {
        if input::read_byte() != b'[' {
            return;
        }
        match input::read_byte() {
            b'A' => {
                if self.history_pos == self.history_count {
                    self.draft[..*len].copy_from_slice(&line_slice()[..*len]);
                    self.draft_len = *len;
                }
                if self.history_pos > 0 {
                    self.history_pos -= 1;
                    *len = self.load_history(self.history_pos);
                }
            }
            b'B' => {
                if self.history_pos + 1 < self.history_count {
                    self.history_pos += 1;
                    *len = self.load_history(self.history_pos);
                } else if self.history_pos < self.history_count {
                    self.history_pos = self.history_count;
                    line_slice()[..self.draft_len].copy_from_slice(&self.draft[..self.draft_len]);
                    *len = self.draft_len;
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

    /// Read a credential without recording it in history. Every prompt uses
    /// the same mask: one `*` per accepted code point and a Backspace removes
    /// one whole character and one `*`. The caller must consume the returned
    /// bytes before the next shell command.
    fn read_secret(&mut self) -> Option<usize> {
        use crate::mask::{MaskedEditor, MaskResult, ERASE, MASK};

        let mut editor = MaskedEditor::<LINE_MAX>::new();
        loop {
            #[cfg(feature = "desktop-pet")]
            let byte = input::read_byte_with_idle(crate::gfx::desktop_pet::tick);
            #[cfg(not(feature = "desktop-pet"))]
            let byte = input::read_byte();
            match editor.handle_byte(byte) {
                MaskResult::Mask => serial::write_str(MASK),
                MaskResult::Erase => serial::write_str(ERASE),
                MaskResult::Submit => {
                    serial::write_str("\n");
                    let line = editor.line();
                    let len = line.len();
                    line_slice()[..len].copy_from_slice(line);
                    return Some(len);
                }
                MaskResult::Cancel => {
                    serial::write_str("^C\n");
                    return None;
                }
                MaskResult::None => {}
            }
        }
    }

    fn read_line(&mut self) -> Option<usize> {
        let mut len = 0usize;
        let mut utf8 = crate::keymap::text::Utf8Decoder::new();
        self.history_pos = self.history_count;
        self.draft_len = 0;

        loop {
            let byte = {
                let mut idle_work = || {
                    #[cfg(feature = "desktop-pet")]
                    crate::gfx::desktop_pet::tick();
                    if background_tick(true) {
                        redraw(len);
                    }
                };
                input::read_byte_with_idle(&mut idle_work)
            };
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
    serial::write_str("\r\x1b[K");
    print_prompt(false);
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

fn refresh_repository() {
    let mut cwd = [0; vfs::PATH_MAX];
    let repository = vfs::cwd_into(&mut cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok())
        .and_then(|path| repo::find(path, users::shell_credentials(), shell_ref().checked_dirty));
    shell().repository = repository;
}

fn print_prompt(full: bool) {
    let account = users::shell_account();
    let mut cwd = [0; vfs::PATH_MAX];
    let path = vfs::cwd_into(&mut cwd)
        .and_then(|len| core::str::from_utf8(&cwd[..len]).ok()).unwrap_or("/");
    let shell = shell_ref();
    let config = shell.config.as_ref();
    let clock = clock::format(clock::now());
    let time = if clock::anchored() {
        core::str::from_utf8(&clock[11..16]).unwrap_or("--:--")
    } else { "--:--" };
    let columns = crate::terminal::platform::terminal().map_or(80, |term| term.columns() as usize);
    let prompt = prompt::Prompt {
        theme: config.map_or(config::Theme::Studio, |config| config.theme),
        template: config.filter(|config| config.custom_prompt).map(|config| config.prompt.as_str()),
        layout: crate::keymap::current().label(),
        user: account.name(),
        path,
        home: account.home(),
        root: account.is_root(),
        columns,
        time,
        exit: shell.exit,
        git: shell.repository.as_ref().map(|repo| (repo.label(), repo.dirty)),
        env: config.map_or(&[][..], |config| config.env.as_slice()),
    };
    if full {
        let mut metadata = FixedText::<80>::new();
        if prompt.metadata(&mut metadata).is_ok() {
            serial::write_str(metadata.as_str());
        }
    }
    crate::kprint!("{prompt}");
}

fn read_config() -> Result<config::Config, ()> {
    let account = users::shell_account();
    let creds = users::shell_credentials();
    let home = alloc::format!("{}/.angelrc", account.home().trim_end_matches('/'));
    let mut next = config::Config::default();
    let mut buffer = alloc::vec![0; config::MAX_BYTES + 1];
    for path in ["/etc/shell.conf", home.as_str()] {
        let result = vfs::read_at_as(path, 0, &mut buffer, creds);
        let count = match result {
            Ok(count) => count,
            Err(error) if error.code == crate::permissions::ENOENT => continue, // ENOENT
            Err(error) => {
                crate::kprintln!("[shell] config    {path}: {error}");
                return Err(());
            }
        };
        if path == "/etc/shell.conf" {
            match vfs::stat_as(path, creds) {
                Ok(entry) if entry.uid == 0 && entry.mode & 0o022 == 0 => {}
                _ => {
                    crate::kprintln!("[shell] config    {path}: expected a root-owned file without group or other write access");
                    return Err(());
                }
            }
        }
        match config::parse(&next, &buffer[..count]) {
            Ok(parsed) => next = parsed,
            Err(error) => {
                crate::kprintln!("[shell] config    {}:{}: {}", path, error.line, error.reason);
                return Err(());
            }
        }
    }
    Ok(next)
}

fn reload_config(initial: bool) -> bool {
    let next = match read_config() {
        Ok(next) => next,
        Err(()) if initial => config::Config::default(),
        Err(()) => return false,
    };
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
    crate::gfx::desktop::repaint_windows();
    shell().config = Some(next);
    true
}

fn complete_names(offset: usize, prefix: &str, candidates: &[&str], len: usize, suffix: &str) -> usize {
    let Some(first) = candidates.first().copied() else {
        serial::write_byte(7);
        return len;
    };
    let mut common = first.len();
    for name in candidates.iter().skip(1) {
        common = first.bytes().zip(name.bytes()).take(common)
            .take_while(|(a, b)| a == b).count();
    }
    if candidates.len() == 1 || common > prefix.len() {
        let end = offset + common;
        if end + suffix.len() >= LINE_MAX { return len; }
        line_slice()[offset..end].copy_from_slice(&first.as_bytes()[..common]);
        if candidates.len() == 1 {
            line_slice()[end..end + suffix.len()].copy_from_slice(suffix.as_bytes());
            return end + suffix.len();
        }
        return end;
    }
    serial::write_str("\n");
    for (index, name) in candidates.iter().take(12).enumerate() {
        if index > 0 { crate::kprint!("  "); }
        crate::kprint!("{}  ", Ink(DIM, name));
    }
    if candidates.len() > 12 { crate::kprint!("(+{} more)", candidates.len() - 12); }
    serial::write_str("\n");
    len
}

fn complete_path(offset: usize, prefix: &str, len: usize) -> usize {
    let home = alloc::string::String::from(users::shell_account().home());
    let (dir_part, base) = match prefix.rfind('/') {
        Some(index) => (&prefix[..=index], &prefix[index + 1..]),
        None => ("", prefix),
    };
    let list_path = if dir_part.is_empty() {
        alloc::string::String::from(".")
    } else if dir_part == "~/" {
        home.clone()
    } else if let Some(rest) = dir_part.strip_prefix("~/") {
        let rest = rest.trim_end_matches('/');
        if rest.is_empty() { home.clone() }
        else { alloc::format!("{}/{}", home.trim_end_matches('/'), rest) }
    } else {
        alloc::string::String::from(dir_part)
    };
    let mut entries = match vfs::list_as(&list_path, users::shell_credentials()) {
        Ok(entries) => entries,
        Err(_) => { serial::write_byte(7); return len; }
    };
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let show_hidden = base.starts_with('.');
    let matches: Vec<&vfs::Entry> = entries.iter()
        .filter(|entry| entry.name.starts_with(base))
        .filter(|entry| show_hidden || !entry.name.starts_with('.'))
        .collect();
    let Some(first) = matches.first() else {
        serial::write_byte(7);
        return len;
    };
    let mut common = first.name.len();
    for entry in matches.iter().skip(1) {
        common = first.name.bytes().zip(entry.name.bytes()).take(common)
            .take_while(|(a, b)| a == b).count();
    }
    if matches.len() == 1 || common > base.len() {
        let start = offset + dir_part.len() + base.len();
        let end = offset + dir_part.len() + common;
        let suffix_len = usize::from(matches.len() == 1 && first.is_dir);
        if end + suffix_len >= LINE_MAX || start > end { return len; }
        line_slice()[start..end].copy_from_slice(&first.name.as_bytes()[base.len()..common]);
        if matches.len() == 1 && first.is_dir {
            write_line_byte(end, b'/');
            return end + 1;
        }
        if matches.len() == 1 {
            write_line_byte(end, b' ');
            return end + 1;
        }
        return end;
    }
    serial::write_str("\n");
    for (index, entry) in matches.iter().take(12).enumerate() {
        if index > 0 { crate::kprint!("  "); }
        if entry.is_dir {
            crate::kprint!("{}/", Ink(DIM, entry.name.as_str()));
        } else {
            crate::kprint!("{}  ", Ink(DIM, entry.name.as_str()));
        }
    }
    if matches.len() > 12 { crate::kprint!("(+{} more)", matches.len() - 12); }
    serial::write_str("\n");
    len
}

fn ask_secret(label: &str) -> Option<usize> {
    serial::write_str(label);
    shell().read_secret()
}

/// The shell as `login::Console`, so the account commands read and write with
/// the same console the login prompt uses. A password read here uses the same
/// masked editor as the other prompts (`docs/USERS.md`).
struct ShellConsole;

impl login::Console for ShellConsole {
    fn write(&mut self, text: &str) {
        serial::write_str(text);
    }

    fn read_line(&mut self, _echo: bool) -> Option<usize> {
        shell().read_secret()
    }

    fn line(&self, length: usize) -> &str {
        line_text(length)
    }
}

fn print_welcome() {
    crate::kprint!("{}", ui::Banner(VERSION, "angel"));
    crate::kprintln!(
        "  layout   {} (Ctrl+Alt+L switches; layout [us|de])",
        Ink(ACCENT, crate::keymap::current().label())
    );
}
