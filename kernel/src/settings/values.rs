//! The stored values of the settings window and the file they live in.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

/// Path of the settings file in the AngelData store.
pub const PATH: &str = "/etc/settings.conf";

/// Smallest terminal transparency, in percent: a fully solid terminal.
pub const MIN_TRANSPARENCY: u8 = 0;

/// Largest terminal transparency, in percent. Past this the grid text sits on
/// the wallpaper with too little contrast to read, so the value is clamped.
pub const MAX_TRANSPARENCY: u8 = 80;

/// Transparency the shipped look uses. `Style::DEFAULT` paints the terminal at
/// 224 of 255, which is 88 % opaque, so 12 % is the same picture.
pub const DEFAULT_TRANSPARENCY: u8 = 12;

/// Step the transparency control moves per Enter, in percent.
pub const TRANSPARENCY_STEP: u8 = 10;

/// Which desktop the compositor shows.
///
/// `WALL.BMP` on the boot volume is the only image the kernel can load, so the
/// list of wallpapers that exist has two entries: that image, or the flat
/// compositor background with no image at all.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wallpaper {
    BootImage,
    Solid,
}

/// Wallpaper choices the system can really apply, in list order.
pub const WALLPAPERS: [Wallpaper; 2] = [Wallpaper::BootImage, Wallpaper::Solid];

impl Wallpaper {
    pub fn token(self) -> &'static str {
        match self {
            Wallpaper::BootImage => "boot",
            Wallpaper::Solid => "solid",
        }
    }

    pub fn parse(text: &str) -> Option<Wallpaper> {
        match text {
            "boot" => Some(Wallpaper::BootImage),
            "solid" => Some(Wallpaper::Solid),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Wallpaper::BootImage => "WALL.BMP (boot volume)",
            Wallpaper::Solid => "Solid background",
        }
    }

    /// The next choice in [`WALLPAPERS`], wrapping at the end.
    pub fn next(self) -> Wallpaper {
        let index = WALLPAPERS.iter().position(|entry| *entry == self).unwrap_or(0);
        WALLPAPERS[(index + 1) % WALLPAPERS.len()]
    }
}

/// Card accent of the settings window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Accent {
    Light,
    Dark,
}

impl Accent {
    pub fn token(self) -> &'static str {
        match self {
            Accent::Light => "light",
            Accent::Dark => "dark",
        }
    }

    pub fn parse(text: &str) -> Option<Accent> {
        match text {
            "light" => Some(Accent::Light),
            "dark" => Some(Accent::Dark),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Accent::Light => "Light",
            Accent::Dark => "Dark",
        }
    }

    pub fn next(self) -> Accent {
        match self {
            Accent::Light => Accent::Dark,
            Accent::Dark => Accent::Light,
        }
    }

    /// Card fill, `0xAARRGGBB`.
    pub fn card(self) -> u32 {
        match self {
            Accent::Light => 0xFFE8_EDF2,
            Accent::Dark => 0xFF1E_2733,
        }
    }

    /// Text on a card, `0xAARRGGBB`.
    pub fn ink(self) -> u32 {
        match self {
            Accent::Light => 0xFF16_1B21,
            Accent::Dark => 0xFFE6_EDF4,
        }
    }

    /// Selection fill, `0xAARRGGBB`: the accent that says which row is active.
    pub fn selection(self) -> u32 {
        match self {
            Accent::Light => 0xFF3A_6EA5,
            Accent::Dark => 0xFFFF_C14D,
        }
    }
}

/// Everything the settings window can change and save.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    pub wallpaper: Wallpaper,
    pub accent: Accent,
    /// Terminal transparency in percent, always inside the documented range.
    pub transparency: u8,
}

pub const DEFAULT: Settings = Settings {
    wallpaper: Wallpaper::BootImage,
    accent: Accent::Dark,
    transparency: DEFAULT_TRANSPARENCY,
};

impl Settings {
    /// Force every value back into its range. Called after a parse and after a
    /// control moves, so an out-of-range value cannot reach the kernel.
    pub fn clamped(self) -> Settings {
        Settings {
            wallpaper: self.wallpaper,
            accent: self.accent,
            transparency: self
                .transparency
                .clamp(MIN_TRANSPARENCY, MAX_TRANSPARENCY),
        }
    }

    /// The terminal background opacity, 0..=255, for a transparency in percent.
    ///
    /// Rounded to the nearest step, so the shipped 12 % is 224 of 255, the
    /// opacity `terminal::DEFAULT_OPACITY` names. The two ends are exact: 0 % is
    /// 255 (solid) and 80 % is 51 (mostly see-through).
    pub fn terminal_opacity(&self) -> u8 {
        let transparency = self.transparency.clamp(MIN_TRANSPARENCY, MAX_TRANSPARENCY) as u32;
        let cleared = (transparency * 255 + 50) / 100;
        (255 - cleared.min(255)) as u8
    }

    /// One `key=value` line per stored value, in a fixed order.
    pub fn encode(&self) -> String {
        let settings = self.clamped();
        let mut text = String::new();
        let _ = writeln!(text, "wallpaper={}", settings.wallpaper.token());
        let _ = writeln!(text, "accent={}", settings.accent.token());
        let _ = writeln!(text, "transparency={}", settings.transparency);
        text
    }

    /// Read the documented format. A missing key, an unknown key or a value
    /// this build cannot use keeps the default for that key, so a hand-edited
    /// file never leaves the window with a value it cannot draw.
    pub fn parse(text: &str) -> Settings {
        let mut settings = DEFAULT;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("");
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "wallpaper" => {
                    if let Some(wallpaper) = Wallpaper::parse(value) {
                        settings.wallpaper = wallpaper;
                    }
                }
                "accent" => {
                    if let Some(accent) = Accent::parse(value) {
                        settings.accent = accent;
                    }
                }
                "transparency" => {
                    // A number out of range is clamped, not ignored: the window
                    // can still show a value it can apply.
                    if let Ok(percent) = value.parse::<i64>() {
                        settings.transparency =
                            percent.clamp(MIN_TRANSPARENCY as i64, MAX_TRANSPARENCY as i64) as u8;
                    }
                }
                _ => {}
            }
        }
        settings.clamped()
    }
}

/// The little bit of storage the settings need. The kernel passes the VFS, the
/// host test passes a `Vec`, and neither the parsing nor the clamping has to
/// know the difference.
pub trait Store {
    fn read(&mut self, path: &str) -> Option<Vec<u8>>;
    fn write(&mut self, path: &str, bytes: &[u8]) -> bool;
}

/// Load the settings through any store. A store that cannot read, or a file
/// that is not UTF-8, keeps the default.
pub fn load(store: &mut dyn Store) -> Settings {
    let Some(bytes) = store.read(PATH) else {
        return DEFAULT;
    };
    let Ok(text) = core::str::from_utf8(&bytes) else {
        return DEFAULT;
    };
    Settings::parse(text)
}

/// Write the settings through any store and report whether the store took them.
pub fn save(settings: &Settings, store: &mut dyn Store) -> bool {
    store.write(PATH, settings.encode().as_bytes())
}

/// The VFS-backed store: `/etc/settings.conf` on the AngelData partition, the
/// same file table that holds `/etc/network.conf` and the home directories.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub struct FileStore;

#[cfg(any(target_os = "none", target_os = "uefi"))]
impl Store for FileStore {
    fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        crate::vfs::read_file(path, 0, 0).ok()
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> bool {
        crate::vfs::write_file(path, bytes, 0, 0).is_ok()
    }
}
