//! What each page reports, as text the window draws.

use alloc::string::String;
use core::fmt::Write;

use super::controls::{Action, Control, Info};
use super::values::Settings;

/// The state of the machine the pages read. The window fills this from the
/// kernel; the host test fills it with known numbers.
pub struct Snapshot {
    pub settings: Settings,
    pub screen_width: u32,
    pub screen_height: u32,
    pub format_name: &'static str,
    pub display_from_firmware: bool,
    pub link: bool,
    pub ipv4: [u8; 4],
    pub prefix: u8,
    pub gateway: [u8; 4],
    pub dns: [u8; 4],
    /// Age of the DHCP lease the kernel adopted this boot, if it has one.
    pub lease_age_ms: Option<u64>,
    /// Source of the address, as the net module names it.
    pub config_source: &'static str,
    pub user: String,
    pub about: AboutFacts,
}

/// The five lines the About page reports.
pub struct AboutFacts {
    pub version: &'static str,
    pub build_date: &'static str,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    pub boot_ms: u64,
}

/// Size in MiB, or in GiB once it reaches one GiB, with one decimal place.
pub fn format_size(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    let mut text = String::new();
    if bytes >= GIB {
        let tenths = bytes * 10 / GIB;
        let _ = write!(text, "{}.{} GiB", tenths / 10, tenths % 10);
    } else {
        let _ = write!(text, "{} MiB", bytes / MIB);
    }
    text
}

/// A duration in milliseconds as the window writes it: whole milliseconds
/// below one second, seconds with one decimal place above it.
pub fn format_duration(ms: u64) -> String {
    let mut text = String::new();
    if ms < 1000 {
        let _ = write!(text, "{} ms", ms);
    } else {
        let tenths = ms / 100;
        let _ = write!(text, "{}.{} s", tenths / 10, tenths % 10);
    }
    text
}

/// Dotted-quad text for one IPv4 address.
pub fn format_ipv4(address: [u8; 4]) -> String {
    let mut text = String::new();
    let _ = write!(text, "{}.{}.{}.{}", address[0], address[1], address[2], address[3]);
    text
}

/// Dotted quad with the prefix length, the form the net module prints.
pub fn format_cidr(address: [u8; 4], prefix: u8) -> String {
    let mut text = format_ipv4(address);
    let _ = write!(text, "/{}", prefix);
    text
}

/// The five About rows, as (label, value).
pub fn about_rows(facts: &AboutFacts) -> [(&'static str, String); 5] {
    [
        ("Version", String::from(facts.version)),
        ("Build date", String::from(facts.build_date)),
        ("Memory", format_size(facts.memory_bytes)),
        ("Disk", format_size(facts.disk_bytes)),
        ("Boot time", format_duration(facts.boot_ms)),
    ]
}

/// Value of one control for the current snapshot.
pub fn value(control: &Control, snapshot: &Snapshot) -> String {
    match control.action {
        Action::SetWallpaper => String::from(snapshot.settings.wallpaper.label()),
        Action::SetAccent => String::from(snapshot.settings.accent.label()),
        Action::SetTransparency => {
            let mut text = String::new();
            let _ = write!(text, "{} %", snapshot.settings.transparency);
            text
        }
        Action::SetGap => alloc::format!("{} px", snapshot.settings.inner_gap_px),
        Action::SetCorners => String::from(snapshot.settings.corners.token()),
        Action::SetGradientStart => alloc::format!("#{0:02X}{0:02X}{0:02X}", snapshot.settings.gradient_start),
        Action::SetGradientEnd => alloc::format!("#{0:02X}{0:02X}{0:02X}", snapshot.settings.gradient_end),
        Action::SetGradientAxis => String::from(if snapshot.settings.gradient_vertical { "vertical" } else { "horizontal" }),
        Action::SetImagePath => String::from(if snapshot.settings.image_path.as_str().is_empty() {
            "Enter a BMP path"
        } else { snapshot.settings.image_path.as_str() }),
        Action::RenewLease => String::from("Enter to renew"),
        Action::PasswordPrompt => String::from("Enter to open"),
        Action::Show(info) => info_text(info, snapshot),
    }
}

fn info_text(info: Info, snapshot: &Snapshot) -> String {
    match info {
        Info::Resolution => {
            let mut text = String::new();
            let _ = write!(text, "{}x{}", snapshot.screen_width, snapshot.screen_height);
            text
        }
        Info::ColourDepth => String::from(snapshot.format_name),
        Info::ModeSource => {
            if snapshot.display_from_firmware {
                String::from("set by the firmware")
            } else {
                String::from("set by AngelOS")
            }
        }
        Info::Link => {
            if snapshot.link {
                String::from("up")
            } else {
                String::from("down")
            }
        }
        Info::Ipv4 => format_cidr(snapshot.ipv4, snapshot.prefix),
        Info::Gateway => format_ipv4(snapshot.gateway),
        Info::Dns => format_ipv4(snapshot.dns),
        Info::Lease => lease_text(snapshot),
        Info::User => snapshot.user.clone(),
        Info::Version => String::from(snapshot.about.version),
        Info::BuildDate => String::from(snapshot.about.build_date),
        Info::Memory => format_size(snapshot.about.memory_bytes),
        Info::Disk => format_size(snapshot.about.disk_bytes),
        Info::BootTime => format_duration(snapshot.about.boot_ms),
    }
}

/// The lease row: the age this boot counted, or the plain truth that there is
/// no lease, together with where the address came from instead.
fn lease_text(snapshot: &Snapshot) -> String {
    let mut text = String::new();
    match snapshot.lease_age_ms {
        Some(ms) => {
            let _ = write!(text, "dhcp, {} old", format_duration(ms));
            if snapshot.config_source != "dhcp" {
                text.push_str(" (address from ");
                text.push_str(snapshot.config_source);
                text.push(')');
            }
        }
        None => {
            text.push_str("no DHCP lease this boot, address from ");
            text.push_str(snapshot.config_source);
        }
    }
    text
}

/// The one note the Display page adds under its rows.
pub const DISPLAY_NOTE: &str =
    "The mode comes from the GOP the firmware set before handoff; AngelOS does not change it yet.";
