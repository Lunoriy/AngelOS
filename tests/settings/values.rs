//! Values, persistence and page reports, compiled with `tests/settings.rs`.

use super::settings::{
    self, about_rows, format_duration, format_size, load, save, Accent, Page, Settings, Wallpaper,
    DEFAULT, MAX_TRANSPARENCY, MIN_TRANSPARENCY,
};
use super::{snapshot, Memory};
use alloc::string::String;
use alloc::vec::Vec;

/// The transparency control is the only number, and it stays inside the range
/// the terminal can draw.
#[test]
fn transparency_is_clamped_to_the_documented_range() {
    assert_eq!(Settings::parse("transparency=0").transparency, MIN_TRANSPARENCY);
    assert_eq!(Settings::parse("transparency=200").transparency, MAX_TRANSPARENCY);
    assert_eq!(Settings::parse("transparency=-3").transparency, MIN_TRANSPARENCY);
    assert_eq!(Settings::parse("transparency=9999").transparency, MAX_TRANSPARENCY);
    let mut chosen = Settings { transparency: MAX_TRANSPARENCY, ..DEFAULT };
    assert_eq!(chosen.clamped().transparency, MAX_TRANSPARENCY);
    chosen.transparency = 250;
    assert_eq!(chosen.clamped().transparency, MAX_TRANSPARENCY);
}

/// The shipped transparency paints the terminal at the documented opacity, and
/// the two ends of the range are solid and clear.
#[test]
fn terminal_opacity_matches_the_value_in_percent() {
    assert_eq!(DEFAULT.terminal_opacity(), 224, "the shipped terminal look");
    let solid = Settings { transparency: MIN_TRANSPARENCY, ..DEFAULT };
    assert_eq!(solid.terminal_opacity(), 255);
    let clear = Settings { transparency: MAX_TRANSPARENCY, ..DEFAULT };
    assert_eq!(clear.terminal_opacity(), 204);
}

/// What the window writes is what the next boot reads, byte for byte.
#[test]
fn settings_survive_the_store_round_trip() {
    let mut store = Memory::empty();
    let chosen = Settings {
        wallpaper: Wallpaper::Solid,
        accent: Accent::Light,
        transparency: 20,
        ..DEFAULT
    };
    assert_eq!(load(&mut store), DEFAULT, "a missing file keeps the default");
    assert!(save(&chosen, &mut store), "the store takes the file");
    assert_eq!(store.writes, 1);
    assert_eq!(load(&mut store), chosen, "the same values come back");
    let text = String::from_utf8(store.text.clone().expect("the file exists")).expect("utf-8");
    assert_eq!(text, "wallpaper=solid\naccent=light\ntransparency=20\ninner_gap_px=12\ncorners=rounded\ngradient_start=8\ngradient_end=208\ngradient_vertical=false\nimage_path=\n");
}

#[test]
fn desktop_save_keeps_clock_values_in_shared_file() {
    let mut store = Memory {
        text: Some(b"timezone=Europe/Berlin\ntimezone_offset_minutes=60\nwallpaper=boot\n".to_vec()),
        writes: 0,
    };
    assert!(save(&DEFAULT, &mut store));
    let text = String::from_utf8(store.text.unwrap()).unwrap();
    assert!(text.contains("timezone=Europe/Berlin\n"));
    assert!(text.contains("timezone_offset_minutes=60\n"));
    assert_eq!(text.matches("wallpaper=").count(), 1);
}

/// A hand-edited file cannot leave the window with a value it cannot apply.
#[test]
fn parse_keeps_the_default_for_anything_it_cannot_use() {
    assert_eq!(Settings::parse(""), DEFAULT);
    assert_eq!(Settings::parse("nonsense"), DEFAULT);
    assert_eq!(Settings::parse("wallpaper=circles"), DEFAULT);
    assert_eq!(
        Settings::parse("wallpaper=boot\naccent=light"),
        Settings { wallpaper: Wallpaper::BootImage, accent: Accent::Light, ..DEFAULT }
    );
    // A comment and a space around the separator are accepted.
    assert_eq!(
        Settings::parse("  wallpaper = solid  # no image\naccent=dark"),
        Settings { wallpaper: Wallpaper::Solid, ..DEFAULT }
    );
}

/// The About page reports the known state in full.
#[test]
fn about_page_reports_a_known_state() {
    let state = snapshot(DEFAULT);
    let rows = about_rows(&state.about);
    assert_eq!(rows[0], ("Version", String::from("0.1.0")));
    assert_eq!(rows[1], ("Build date", String::from("2026-12-15")));
    assert_eq!(rows[2], ("Memory", String::from("2.0 GiB")));
    assert_eq!(rows[3], ("Disk", String::from("512 MiB")));
    assert_eq!(rows[4], ("Boot time", String::from("1.2 s")));
    let about: Vec<String> = settings::controls(Page::About)
        .iter()
        .map(|control| settings::value(control, &state))
        .collect();
    assert_eq!(
        about,
        alloc::vec![
            String::from("0.1.0"),
            String::from("2026-12-15"),
            String::from("2.0 GiB"),
            String::from("512 MiB"),
            String::from("1.2 s"),
        ]
    );
}

/// Sizes and durations read the way the pages write them.
#[test]
fn sizes_and_durations_have_one_form() {
    assert_eq!(format_size(0), "0 MiB");
    assert_eq!(format_size(1024 * 1024), "1 MiB");
    assert_eq!(format_size(1536 * 1024 * 1024), "1.5 GiB");
    assert_eq!(format_duration(0), "0 ms");
    assert_eq!(format_duration(999), "999 ms");
    assert_eq!(format_duration(1000), "1.0 s");
    assert_eq!(format_duration(65_000), "65.0 s");
}

/// Display reports the live mode and says who set it.
#[test]
fn display_page_reports_the_mode_and_its_source() {
    let state = snapshot(DEFAULT);
    let values: Vec<String> = settings::controls(Page::Display)
        .iter()
        .map(|control| settings::value(control, &state))
        .collect();
    assert_eq!(values[0], "1280x800");
    assert_eq!(values[1], "BGRx 32 bpp");
    assert_eq!(values[2], "set by the firmware");
}

/// Network reports link, address, gateway, DNS and the age of the lease.
#[test]
fn network_page_reports_the_net_state() {
    let state = snapshot(DEFAULT);
    let values: Vec<String> = settings::controls(Page::Network)
        .iter()
        .map(|control| settings::value(control, &state))
        .collect();
    assert_eq!(values[0], "up");
    assert_eq!(values[1], "10.0.2.15/24");
    assert_eq!(values[2], "10.0.2.2");
    assert_eq!(values[3], "10.0.2.3");
    assert_eq!(values[4], "dhcp, 65.0 s old");

    let mut quiet = snapshot(DEFAULT);
    quiet.link = false;
    quiet.lease_age_ms = None;
    quiet.config_source = "/etc/network.conf";
    let values: Vec<String> = settings::controls(Page::Network)
        .iter()
        .map(|control| settings::value(control, &quiet))
        .collect();
    assert_eq!(values[0], "down");
    assert_eq!(values[4], "no DHCP lease this boot, address from /etc/network.conf");
}
