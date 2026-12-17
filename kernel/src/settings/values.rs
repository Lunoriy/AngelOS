//! The stored values of the settings window and the file they live in.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

/// Path of the settings file in the AngelData store.
pub const PATH: &str = "/etc/settings.conf";

/// Smallest terminal transparency, in percent: a fully solid terminal.
pub const MIN_TRANSPARENCY: u8 = 0;

/// Largest transparency in the glass spec: at least 80% opacity remains.
pub const MAX_TRANSPARENCY: u8 = 20;

/// Transparency the shipped look uses. `Style::DEFAULT` paints the terminal at
/// 224 of 255, which is 88 % opaque, so 12 % is the same picture.
pub const DEFAULT_TRANSPARENCY: u8 = 12;
/// Three millimetres at the desktop's 96 DPI logical baseline, rounded to the
/// nearest even gap accepted by the split tree.
pub const DEFAULT_INNER_GAP_PX: u8 = 12;

/// Step the transparency control moves per Enter, in percent.
pub const TRANSPARENCY_STEP: u8 = 4;

/// Which desktop the compositor shows. Custom images are local BMP files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wallpaper {
    BootImage,
    Solid,
    Gradient,
    Image,
}

/// Wallpaper choices the system can really apply, in list order.
pub const WALLPAPERS: [Wallpaper; 4] = [Wallpaper::Gradient, Wallpaper::Solid, Wallpaper::Image, Wallpaper::BootImage];

impl Wallpaper {
    pub fn token(self) -> &'static str {
        match self {
            Wallpaper::BootImage => "boot",
            Wallpaper::Solid => "solid",
            Wallpaper::Gradient => "gradient",
            Wallpaper::Image => "image",
        }
    }

    pub fn parse(text: &str) -> Option<Wallpaper> {
        match text {
            "boot" => Some(Wallpaper::BootImage),
            "solid" => Some(Wallpaper::Solid),
            "gradient" => Some(Wallpaper::Gradient),
            "image" => Some(Wallpaper::Image),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Wallpaper::BootImage => "WALL.BMP (boot volume)",
            Wallpaper::Solid => "Solid background",
            Wallpaper::Gradient => "Gradient",
            Wallpaper::Image => "Custom BMP image",
        }
    }

    /// The next choice in [`WALLPAPERS`], wrapping at the end.
    pub fn next(self) -> Wallpaper {
        let index = WALLPAPERS.iter().position(|entry| *entry == self).unwrap_or(0);
        WALLPAPERS[(index + 1) % WALLPAPERS.len()]
    }
}

/// A bounded absolute VFS path for a user selected BMP.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ImagePath { bytes: [u8; 240], len: u8 }

impl ImagePath {
    pub const EMPTY: Self = Self { bytes: [0; 240], len: 0 };

    pub fn parse(path: &str) -> Option<Self> {
        if !path.starts_with('/') || path.len() > 240 || path.contains("..")
            || path.bytes().any(|byte| byte < 0x20 || byte == b'\\') { return None; }
        let mut out = Self::EMPTY;
        out.bytes[..path.len()].copy_from_slice(path.as_bytes());
        out.len = path.len() as u8;
        Some(out)
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Corners { Rounded, Square }

impl Corners {
    pub fn token(self) -> &'static str { match self { Self::Rounded => "rounded", Self::Square => "square" } }
    pub fn parse(text: &str) -> Option<Self> { match text { "rounded" => Some(Self::Rounded), "square" => Some(Self::Square), _ => None } }
    pub fn next(self) -> Self { match self { Self::Rounded => Self::Square, Self::Square => Self::Rounded } }
    pub fn radius(self) -> i32 { match self { Self::Rounded => 12, Self::Square => 0 } }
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
            Accent::Light => 0xFFE8_E8E8,
            Accent::Dark => 0xFF27_2727,
        }
    }

    /// Text on a card, `0xAARRGGBB`.
    pub fn ink(self) -> u32 {
        match self {
            Accent::Light => 0xFF16_1616,
            Accent::Dark => 0xFFE6_E6E6,
        }
    }

    /// Selection fill, `0xAARRGGBB`: the accent that says which row is active.
    pub fn selection(self) -> u32 {
        match self {
            Accent::Light => 0xFF60_6060,
            Accent::Dark => 0xFF90_9090,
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
    pub inner_gap_px: u8,
    pub corners: Corners,
    pub gradient_start: u8,
    pub gradient_end: u8,
    pub gradient_vertical: bool,
    pub image_path: ImagePath,
}

pub const DEFAULT: Settings = Settings {
    wallpaper: Wallpaper::Gradient,
    accent: Accent::Dark,
    transparency: DEFAULT_TRANSPARENCY,
    inner_gap_px: DEFAULT_INNER_GAP_PX,
    corners: Corners::Rounded,
    gradient_start: 8,
    gradient_end: 208,
    gradient_vertical: false,
    image_path: ImagePath::EMPTY,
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
            inner_gap_px: self.inner_gap_px.min(16) & !1,
            corners: self.corners,
            gradient_start: self.gradient_start,
            gradient_end: self.gradient_end,
            gradient_vertical: self.gradient_vertical,
            image_path: self.image_path,
        }
    }

    /// The terminal background opacity, 0..=255, for a transparency in percent.
    ///
    /// Rounded to the nearest step, so the shipped 12 % is 224 of 255, the
    /// opacity `terminal::DEFAULT_OPACITY` names. The two ends are exact: 0 % is
    /// 255 (solid) and 20 % is 204 (the glass spec's lower opacity bound).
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
        let _ = writeln!(text, "inner_gap_px={}", settings.inner_gap_px);
        let _ = writeln!(text, "corners={}", settings.corners.token());
        let _ = writeln!(text, "gradient_start={}", settings.gradient_start);
        let _ = writeln!(text, "gradient_end={}", settings.gradient_end);
        let _ = writeln!(text, "gradient_vertical={}", settings.gradient_vertical);
        let _ = writeln!(text, "image_path={}", settings.image_path.as_str());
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
                "inner_gap_px" => if let Ok(gap) = value.parse::<u8>() { settings.inner_gap_px = gap; },
                "corners" => if let Some(corners) = Corners::parse(value) { settings.corners = corners; },
                "gradient_start" => if let Ok(level) = value.parse::<u8>() { settings.gradient_start = level; },
                "gradient_end" => if let Ok(level) = value.parse::<u8>() { settings.gradient_end = level; },
                "gradient_vertical" => if let Ok(vertical) = value.parse::<bool>() { settings.gradient_vertical = vertical; },
                "image_path" => if let Some(path) = ImagePath::parse(value) { settings.image_path = path; },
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
    const KEYS: &[&str] = &["wallpaper", "accent", "transparency", "inner_gap_px", "corners",
        "gradient_start", "gradient_end", "gradient_vertical", "image_path"];
    let encoded = settings.encode();
    let text = match store.read(PATH) {
        Some(bytes) => {
            if bytes.len() > 16 * 1024 { return false; }
            let Ok(existing) = core::str::from_utf8(&bytes) else { return false; };
            merge_preserving(existing, KEYS, &encoded)
        }
        None => encoded,
    };
    store.write(PATH, text.as_bytes())
}

/// Replace owned keys while retaining other settings in the shared file.
pub fn merge_preserving(existing: &str, owned: &[&str], replacement: &str) -> String {
    let mut merged = String::new();
    for line in existing.lines() {
        let key = line.split_once('=').map(|(key, _)| key.trim());
        if key.is_some_and(|key| owned.contains(&key)) { continue; }
        merged.push_str(line);
        merged.push('\n');
    }
    merged.push_str(replacement);
    merged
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
        if crate::vfs::stat(path).is_some() {
            crate::vfs::write_file(path, bytes, 0, 0).is_ok()
        } else {
            crate::vfs::create_file(path, bytes, 0, 0).is_ok()
        }
    }
}
