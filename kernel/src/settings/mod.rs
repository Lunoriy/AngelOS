//! ANGEL SETTINGS — the model behind the settings window.
//!
//! The model knows nothing about the kernel: it holds the page list, the
//! controls, the stored values, the clamping rules and the text every page
//! shows. `window/` draws it on the compositor and reads the keyboard, and
//! `tests/settings.rs` compiles the model on the host.
//!
//! The file on disk is `/etc/settings.conf` in the AngelData store, the same
//! store `/etc/network.conf` uses. It is plain `key=value` text:
//!
//! ```text
//! wallpaper=gradient
//! accent=dark
//! transparency=12
//! inner_gap_px=12
//! corners=rounded
//! ```
//!
//! A missing file, an unknown key or an unusable value keeps the default for
//! that key. Nothing here invents a setting the system cannot apply: each
//! control names a real action, and the window refuses to open when the store
//! cannot save the result.

#![allow(unused_imports)]

mod controls;
mod report;
mod values;

pub use controls::{
    controls, page_index, page_title, Action, Control, Cursor, Info, Kind, Page, PageInfo, PAGES,
};
pub use report::{
    about_rows, format_cidr, format_duration, format_ipv4, format_size, value, AboutFacts,
    Snapshot, DISPLAY_NOTE,
};
pub use values::{
    load, save, merge_preserving, Accent, Corners, ImagePath, Settings, Store, Wallpaper, DEFAULT, DEFAULT_TRANSPARENCY,
    DEFAULT_INNER_GAP_PX, MAX_TRANSPARENCY, MIN_TRANSPARENCY, PATH, TRANSPARENCY_STEP, WALLPAPERS,
};

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub use values::FileStore;

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod window;
