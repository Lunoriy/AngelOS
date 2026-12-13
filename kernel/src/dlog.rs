//! ANGEL LOG — one debug log for the UART and the boot screen.
//!
//! Every bring-up message has three parts: a level, a short tag and the text.
//! The level filters the log without touching the call sites, and the sinks are
//! selected at runtime so a machine with no UART still shows the log on the
//! framebuffer and a headless machine still shows it on the serial line.
//!
//! The log is deliberately tiny: no allocation, no locks and no buffering. A
//! message is formatted straight into the sinks, so the log keeps working
//! before the heap exists and inside a fault path. `kprint!`/`kprintln!` use the
//! same sinks; this module adds the filtering and the uniform tag prefix.

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Message severity. The order is the filter order: a higher level is more
/// verbose, so `Level::Info` shows errors, warnings and info but not debug.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl Level {
    fn from_u8(value: u8) -> Level {
        match value {
            0 => Level::Error,
            1 => Level::Warn,
            2 => Level::Info,
            _ => Level::Debug,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
        }
    }
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static SERIAL_SINK: AtomicBool = AtomicBool::new(true);
static SCREEN_SINK: AtomicBool = AtomicBool::new(true);
/// Messages dropped by the level filter; a silently short log is a bug.
static FILTERED: AtomicU8 = AtomicU8::new(0);

pub fn set_level(level: Level) {
    LEVEL.store(level as u8, Ordering::Relaxed);
}

pub fn level() -> Level {
    Level::from_u8(LEVEL.load(Ordering::Relaxed))
}

/// Select the sinks. Returns the previous setting.
pub fn set_sinks(serial: bool, screen: bool) -> (bool, bool) {
    (
        SERIAL_SINK.swap(serial, Ordering::Relaxed),
        SCREEN_SINK.swap(screen, Ordering::Relaxed),
    )
}

pub fn sinks() -> (bool, bool) {
    (
        SERIAL_SINK.load(Ordering::Relaxed),
        SCREEN_SINK.load(Ordering::Relaxed),
    )
}

pub fn enabled(level: Level) -> bool {
    level <= self::level()
}

/// Count of messages suppressed by the level filter.
pub fn filtered() -> u8 {
    FILTERED.load(Ordering::Relaxed)
}

struct Sinks {
    serial: bool,
    screen: bool,
}

impl fmt::Write for Sinks {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        crate::serial::emit(text, self.serial, self.screen);
        Ok(())
    }
}

/// Write one log line: `[ tag ] message` and a newline. The tag is expected to
/// be short and lowercase, for example `acpi` or `nvme`.
pub fn log(level: Level, tag: &str, args: fmt::Arguments) {
    if !enabled(level) {
        FILTERED.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let (serial, screen) = sinks();
    let mut sink = Sinks { serial, screen };
    let _ = fmt::Write::write_fmt(&mut sink, format_args!("[ {} ] ", tag));
    let _ = fmt::Write::write_fmt(&mut sink, args);
    let _ = fmt::Write::write_fmt(&mut sink, format_args!("\n"));
}

/// `dlog_error!(tag, "fmt", args)` — fatal or nearly fatal bring-up faults.
#[macro_export]
macro_rules! dlog_error {
    ($tag:expr, $($arg:tt)*) => {
        $crate::dlog::log($crate::dlog::Level::Error, $tag, format_args!($($arg)*))
    };
}

/// `dlog_warn!(tag, "fmt", args)` — the feature is missing, the boot continues.
#[macro_export]
macro_rules! dlog_warn {
    ($tag:expr, $($arg:tt)*) => {
        $crate::dlog::log($crate::dlog::Level::Warn, $tag, format_args!($($arg)*))
    };
}

/// `dlog_info!(tag, "fmt", args)` — normal bring-up progress.
#[macro_export]
macro_rules! dlog_info {
    ($tag:expr, $($arg:tt)*) => {
        $crate::dlog::log($crate::dlog::Level::Info, $tag, format_args!($($arg)*))
    };
}

/// `dlog_debug!(tag, "fmt", args)` — register-level detail, off by default.
#[macro_export]
macro_rules! dlog_debug {
    ($tag:expr, $($arg:tt)*) => {
        $crate::dlog::log($crate::dlog::Level::Debug, $tag, format_args!($($arg)*))
    };
}
