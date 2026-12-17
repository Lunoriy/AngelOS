//! Page list, controls and cursor, compiled with `tests/settings.rs`.

use super::settings::{
    self, Action, Cursor, Kind, Page, Settings, Wallpaper, DEFAULT, MAX_TRANSPARENCY,
    MIN_TRANSPARENCY, PAGES, TRANSPARENCY_STEP,
};
use super::snapshot;
use alloc::vec::Vec;

/// The page list is the left list of the window: five pages, in this order.
#[test]
fn page_list_is_complete_and_in_order() {
    let titles: Vec<&str> = PAGES.iter().map(|entry| entry.title).collect();
    assert_eq!(
        titles,
        alloc::vec!["Appearance", "Display", "Network", "Account", "About"]
    );
    assert_eq!(settings::page_index(Page::Appearance), 0);
    assert_eq!(settings::page_index(Page::About), 4);
    assert_eq!(settings::page_title(Page::Network), "Network");
    for entry in PAGES.iter() {
        assert!(!settings::controls(entry.page).is_empty(), "{} has rows", entry.title);
    }
}

/// Every row belongs to the page it is listed under, and the order inside a page
/// is the order on screen.
#[test]
fn every_row_belongs_to_its_page() {
    for entry in PAGES.iter() {
        for control in settings::controls(entry.page) {
            assert_eq!(control.page, entry.page, "{} is on {}", control.label, entry.title);
        }
    }
    let labels: Vec<&str> =
        settings::controls(Page::Appearance).iter().map(|c| c.label).collect();
    assert_eq!(
        labels,
        alloc::vec!["Wallpaper", "Image path", "Gradient start", "Gradient end",
            "Gradient direction", "Terminal transparency", "Tiling gap", "Window corners", "Card accent"]
    );
    let network: Vec<&str> =
        settings::controls(Page::Network).iter().map(|c| c.label).collect();
    assert_eq!(
        network,
        alloc::vec!["Link", "IPv4 address", "Gateway", "DNS", "DHCP lease", "Renew lease"]
    );
}

/// No row may look interactive and do nothing. A stored row names a key the
/// file really holds; a button names a kernel action; an info row reports a
/// value.
#[test]
fn every_control_maps_to_a_real_setting_or_action() {
    let state = snapshot(DEFAULT);
    let keys = ["wallpaper", "accent", "transparency", "inner_gap_px", "corners",
        "gradient_start", "gradient_end", "gradient_vertical", "image_path"];
    let mut stored = 0usize;
    let mut buttons = 0usize;
    let mut infos = 0usize;
    for entry in PAGES.iter() {
        for control in settings::controls(entry.page) {
            match control.kind {
                Kind::Info => {
                    assert!(
                        matches!(control.action, Action::Show(_)),
                        "{} reports a value",
                        control.label
                    );
                    infos += 1;
                }
                Kind::Choice | Kind::Toggle | Kind::Value => {
                    let key = control.action.key().expect("a stored row names its key");
                    assert!(keys.contains(&key), "{} writes '{}'", control.label, key);
                    let encoded = state.settings.encode();
                    assert!(
                        encoded.lines().any(|line| line.starts_with(key)),
                        "the file holds '{}'",
                        key
                    );
                    stored += 1;
                }
                Kind::Button => {
                    assert!(
                        matches!(control.action, Action::RenewLease | Action::PasswordPrompt | Action::SetImagePath),
                        "{} is a real button",
                        control.label
                    );
                    assert!(
                        !control.action.persists() || control.action == Action::SetImagePath,
                        "{} is a path editor or changes no stored value",
                        control.label
                    );
                    buttons += 1;
                }
            }
            assert!(
                !settings::value(control, &state).is_empty(),
                "{} has a value",
                control.label
            );
        }
    }
    assert_eq!(stored, 8, "eight direct settings");
    assert_eq!(buttons, 3, "three buttons");
    assert_eq!(infos, 14, "fourteen reported values");
}

/// Arrows stay inside the window: a page wraps its rows, left and right change
/// the page and start the new one at its first row.
#[test]
fn cursor_wraps_rows_and_changes_pages() {
    let mut cursor = Cursor::new();
    assert_eq!(cursor.page(), Page::Appearance);
    assert_eq!(cursor.row, 0);
    assert!(cursor.down());
    assert_eq!(cursor.row, 1);
    assert!(cursor.up());
    assert_eq!(cursor.row, 0);
    cursor.page = settings::page_index(Page::Network);
    for _ in 0..settings::controls(Page::Network).len() {
        cursor.down();
    }
    assert_eq!(cursor.row, 0, "six downs through six rows come back");
    assert!(cursor.next_page());
    assert_eq!(cursor.page(), Page::Account);
    assert_eq!(cursor.row, 0, "a new page starts at its first row");
    assert!(cursor.previous_page());
    assert_eq!(cursor.page(), Page::Network);
    cursor.page = settings::page_index(Page::About);
    assert!(cursor.next_page());
    assert_eq!(cursor.page(), Page::Appearance);
}

/// Enter on a stored row changes exactly that value; Enter on an info row
/// returns nothing and leaves every value alone.
#[test]
fn enter_changes_the_selected_value() {
    let mut state = DEFAULT;
    let mut cursor = Cursor::new();

    cursor.row = 0;
    assert_eq!(cursor.activate(&mut state), Some(Action::SetWallpaper));
    assert_eq!(state.wallpaper, Wallpaper::Solid);
    assert_eq!(cursor.activate(&mut state), Some(Action::SetWallpaper));
    assert_eq!(state.wallpaper, Wallpaper::Image);
    assert_eq!(cursor.activate(&mut state), Some(Action::SetWallpaper));
    assert_eq!(state.wallpaper, Wallpaper::BootImage);
    assert_eq!(cursor.activate(&mut state), Some(Action::SetWallpaper));
    assert_eq!(state.wallpaper, Wallpaper::Gradient, "the choice wraps");

    cursor.row = 8;
    assert_eq!(cursor.activate(&mut state), Some(Action::SetAccent));
    assert_eq!(state.accent, settings::Accent::Light);
    assert_eq!(cursor.activate(&mut state), Some(Action::SetAccent));
    assert_eq!(state.accent, settings::Accent::Dark);

    cursor.row = 5;
    assert_eq!(cursor.activate(&mut state), Some(Action::SetTransparency));
    assert_eq!(state.transparency, DEFAULT.transparency + TRANSPARENCY_STEP);
    for _ in 0..12 {
        cursor.activate(&mut state);
    }
    assert!(state.transparency <= MAX_TRANSPARENCY);
    let mut top = Settings { transparency: MAX_TRANSPARENCY, ..DEFAULT };
    cursor.activate(&mut top);
    assert_eq!(top.transparency, MIN_TRANSPARENCY);

    let before = state;
    cursor.page = settings::page_index(Page::About);
    cursor.row = 0;
    assert_eq!(cursor.activate(&mut state), None);
    assert_eq!(state, before);
}

/// The two buttons return their action and persist nothing themselves.
#[test]
fn buttons_report_their_action_without_touching_the_file() {
    let mut state = DEFAULT;
    let mut cursor = Cursor::new();
    cursor.page = settings::page_index(Page::Network);
    cursor.row = settings::controls(Page::Network).len() - 1;
    assert_eq!(cursor.activate(&mut state), Some(Action::RenewLease));
    assert_eq!(state, DEFAULT);
    cursor.page = settings::page_index(Page::Account);
    cursor.row = 1;
    assert_eq!(cursor.activate(&mut state), Some(Action::PasswordPrompt));
    assert_eq!(state, DEFAULT);
    assert_eq!(settings::value(&cursor.rows()[0], &snapshot(DEFAULT)), "angel");
    assert!(matches!(cursor.rows()[1].action, Action::PasswordPrompt));
}
