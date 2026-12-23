//! Settings: every page with live controls, for the mouse and the keyboard.
//!
//! Stored values go through the settings model and `settings::window::apply`,
//! the same path the `settings` command used before, so there is one place that
//! saves and applies a value.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{size_text, Key, Reply, WindowApp};
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets::{self, Look};
use crate::gfx::wm::AppKind;
use crate::gfx::{font, tokens, Rect, Surface};
use crate::keymap::{self, Layout};
use crate::profile::{self, Profile};
use crate::settings::{self, window, Action, Corners, FileStore, ImagePath, Settings, Snapshot, Wallpaper};

const SIDEBAR: i32 = 196;
const ROW: i32 = 60;
const TOP: i32 = 68;
const FOOTER: i32 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page { Appearance, Display, Sound, Region, Network, Account, About }

const PAGES: [(Page, &str, Icon); 7] = [
    (Page::Appearance, "Appearance", Icon::Paint), (Page::Display, "Display", Icon::Display),
    (Page::Sound, "Sound and power", Icon::Volume), (Page::Region, "Keyboard and time", Icon::Clock),
    (Page::Network, "Network", Icon::Network), (Page::Account, "Account", Icon::User), (Page::About, "About", Icon::Info),
];

const MODES: [(i32, i32, &str); 4] = [(1024, 768, "1024x768"), (1280, 800, "1280x800"),
    (1600, 900, "1600x900"), (1920, 1080, "1920x1080")];

/// What a row changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Wallpaper, GradientStart, GradientEnd, GradientAxis, ImagePath, Transparency, Gap, Corners, Accent,
    Mode, Volume, Mute, Alerts, Profile, Layout, Zone, Renew, Password, Nothing,
}

enum Kind {
    Choice(Vec<&'static str>, usize),
    /// Position 0..=100 and the text at its right.
    Slider(i32, String),
    Switch(bool),
    Button(&'static str),
    Info(String),
}

struct Row { item: Item, label: &'static str, detail: &'static str, kind: Kind }

pub struct SettingsApp {
    page: usize,
    row: usize,
    first: usize,
    settings: Settings,
    live: Snapshot,
    /// Slider that is being dragged.
    grab: Option<Item>,
    /// The image path while it is edited.
    editing: Option<String>,
    note: String,
    next_read: u64,
    keyboard: bool,
    size: (i32, i32),
}

fn row(item: Item, label: &'static str, detail: &'static str, kind: Kind) -> Row { Row { item, label, detail, kind } }
fn info(label: &'static str, value: String) -> Row { row(Item::Nothing, label, "", Kind::Info(value)) }

impl SettingsApp {
    pub fn new() -> Self {
        let settings = settings::load(&mut FileStore);
        Self { page: 0, row: 0, first: 0, settings, live: window::snapshot(&settings), grab: None, editing: None,
            note: String::new(), next_read: 0, keyboard: false, size: (0, 0) }
    }

    fn rows(&self) -> Vec<Row> {
        let now = &self.settings;
        let live = &self.live;
        match PAGES[self.page].0 {
            Page::Appearance => {
                let chosen = settings::WALLPAPERS.iter().position(|entry| *entry == now.wallpaper).unwrap_or(0);
                let mut rows = vec![row(Item::Wallpaper, "Wallpaper", "What is behind the windows",
                    Kind::Choice(vec!["AngelOS", "Gradient", "Solid", "Picture"], chosen))];
                match now.wallpaper {
                    Wallpaper::Gradient => {
                        rows.push(row(Item::GradientStart, "First shade", "Left or top edge",
                            Kind::Slider(now.gradient_start as i32 * 100 / 255, format!("{}", now.gradient_start))));
                        rows.push(row(Item::GradientEnd, "Last shade", "Right or bottom edge",
                            Kind::Slider(now.gradient_end as i32 * 100 / 255, format!("{}", now.gradient_end))));
                        rows.push(row(Item::GradientAxis, "Direction", "", Kind::Choice(vec!["Across", "Down"], now.gradient_vertical as usize)));
                    }
                    Wallpaper::Image => rows.push(row(Item::ImagePath, "Picture", if now.image_path.as_str().is_empty() {
                        "A BMP file, for example /home/admin/drawing-1.bmp" } else { "BMP file on this system" }, Kind::Button("Change"))),
                    _ => {}
                }
                rows.push(row(Item::Transparency, "Terminal transparency", "How much of the wallpaper shines through",
                    Kind::Slider(now.transparency as i32 * 100 / settings::MAX_TRANSPARENCY as i32, format!("{}%", now.transparency))));
                rows.push(row(Item::Gap, "Space between tiles", "", Kind::Slider(now.inner_gap_px as i32 * 100 / 16, format!("{} px", now.inner_gap_px))));
                rows.push(row(Item::Corners, "Window corners", "", Kind::Choice(vec!["Rounded", "Square"], (now.corners == Corners::Square) as usize)));
                rows.push(row(Item::Accent, "Login card", "Shade of the sign-in card",
                    Kind::Choice(vec!["Light", "Dark"], (now.accent == settings::Accent::Dark) as usize)));
                rows
            }
            Page::Display => {
                let chosen = MODES.iter().position(|mode| (mode.0, mode.1) == self.output()).unwrap_or(usize::MAX);
                vec![
                    row(Item::Mode, "Resolution", "Needs a display adapter that can switch",
                        Kind::Choice(MODES.iter().map(|mode| mode.2).collect(), chosen)),
                    info("Desktop size", format!("{} x {}", self.output().0, self.output().1)),
                    info("Pixel format", String::from(live.format_name)),
                    info("Graphics", String::from(if crate::gfx::virtio_gpu::has_virgl() { "VirtIO GPU, accelerated" } else { "Software compositor" })),
                ]
            }
            Page::Sound => {
                let mut rows = Vec::new();
                match crate::audio::volume() {
                    Some(volume) => {
                        rows.push(row(Item::Volume, "Volume", "", Kind::Slider(volume as i32, format!("{}%", volume))));
                        rows.push(row(Item::Mute, "Sound", "Turn off to mute", Kind::Switch(!crate::audio::muted())));
                    }
                    None => rows.push(info("Sound", String::from("No audio device"))),
                }
                rows.push(row(Item::Alerts, "Notifications", "Short messages under the top bar", Kind::Switch(crate::notifications::enabled())));
                let chosen = Profile::ALL.iter().position(|entry| *entry == profile::current()).unwrap_or(0);
                rows.push(row(Item::Profile, "Power mode", profile::current().description(),
                    Kind::Choice(Profile::ALL.iter().map(|entry| entry.short()).collect(), chosen)));
                rows
            }
            Page::Region => {
                let zone = crate::clock::settings::zone_name();
                let chosen = ["UTC", "Europe/Berlin"].iter().position(|name| *name == zone).unwrap_or(usize::MAX);
                let mut text = String::from("Not set");
                if crate::clock::anchored() {
                    text = String::from_utf8_lossy(&crate::clock::format(crate::clock::now())).into_owned();
                }
                vec![
                    row(Item::Layout, "Keyboard layout", "Ctrl+Alt+L switches it too",
                        Kind::Choice(vec!["English", "German"], (keymap::current() == Layout::De) as usize)),
                    row(Item::Zone, "Time zone", "", Kind::Choice(vec!["UTC", "Berlin"], chosen)),
                    info("Date and time", text),
                ]
            }
            Page::Network => {
                let address = |ip| crate::net::ip_text(ip);
                vec![
                    info("Connection", String::from(if live.link { "Connected" } else { "No link" })),
                    info("Address", format!("{}/{}", address(live.ipv4), live.prefix)),
                    info("Gateway", address(live.gateway)),
                    info("Name server", address(live.dns)),
                    info("Hardware address", crate::net::mac_text(crate::net::mac_address())),
                    row(Item::Renew, "Address lease", "Ask the router for an address again", Kind::Button("Renew")),
                ]
            }
            Page::Account => {
                let account = crate::users::shell_account();
                vec![
                    info("Signed in as", live.user.clone()),
                    info("Home folder", String::from(account.home())),
                    info("Rights", String::from(if account.is_root() { "Administrator" } else { "Standard user" })),
                    row(Item::Password, "Password", "Asks in the terminal", Kind::Button("Change")),
                ]
            }
            Page::About => vec![
                info("Version", String::from(live.about.version)),
                info("Built", String::from(live.about.build_date)),
                info("Processors", format!("{}", crate::smp::online_cpus())),
                info("Memory", size_text(live.about.memory_bytes)),
                info("Disk", if live.about.disk_bytes == 0 { String::from("None") } else { size_text(live.about.disk_bytes) }),
                info("Start time", format!("{}.{:02} s", live.about.boot_ms / 1000, live.about.boot_ms % 1000 / 10)),
            ],
        }
    }

    fn output(&self) -> (i32, i32) {
        crate::gfx::desktop::work_rect().map_or((self.live.screen_width as i32, self.live.screen_height as i32),
            |rect| (rect.width, rect.height + crate::gfx::wm::BAR_HEIGHT))
    }

    fn visible(&self) -> usize { ((self.size.1 - TOP - FOOTER) / ROW).max(1) as usize }

    fn row_rect(&self, offset: usize) -> Rect {
        Rect::new(SIDEBAR + 16, TOP + offset as i32 * ROW, self.size.0 - SIDEBAR - 32, ROW - 8)
    }

    fn slider_rect(rect: Rect) -> Rect { Rect::new(rect.right() - 256, rect.y + 6, 190, rect.height - 12) }

    fn button_rect(rect: Rect) -> Rect { Rect::new(rect.right() - 124, rect.y + 10, 110, rect.height - 20) }

    /// The segments of a choice, right-aligned.
    fn segments(rect: Rect, options: &[&str]) -> Vec<Rect> {
        let widths: Vec<i32> = options.iter().map(|text| font::small().text_width(text) + 24).collect();
        let mut x = rect.right() - 14 - widths.iter().sum::<i32>();
        widths.into_iter().map(|width| {
            let segment = Rect::new(x, rect.y + 11, width, rect.height - 22);
            x += width;
            segment
        }).collect()
    }

    fn page_rect(index: usize) -> Rect { Rect::new(8, 60 + index as i32 * 40, SIDEBAR - 16, 36) }

    fn save(&mut self, action: Action) {
        self.settings = self.settings.clamped();
        self.note = String::from(window::apply(action, &self.settings, &mut FileStore));
        self.live = window::snapshot(&self.settings);
    }

    /// Choose option `index` of a row.
    fn choose(&mut self, item: Item, index: usize) {
        let now = &mut self.settings;
        match item {
            Item::Wallpaper => {
                now.wallpaper = settings::WALLPAPERS[index.min(settings::WALLPAPERS.len() - 1)];
                if now.wallpaper == Wallpaper::Image && now.image_path.as_str().is_empty() {
                    self.note = String::from("Choose a picture first");
                    self.editing = Some(files_view::join(&super::volume::home(), "drawing-1.bmp"));
                    return;
                }
                self.save(Action::SetWallpaper);
            }
            Item::GradientAxis => { now.gradient_vertical = index == 1; self.save(Action::SetGradientAxis); }
            Item::Corners => { now.corners = if index == 1 { Corners::Square } else { Corners::Rounded }; self.save(Action::SetCorners); }
            Item::Accent => { now.accent = if index == 1 { settings::Accent::Dark } else { settings::Accent::Light }; self.save(Action::SetAccent); }
            Item::Mode => {
                let (width, height, _) = MODES[index.min(MODES.len() - 1)];
                let output = crate::gfx::desktop::active_output().unwrap_or(0);
                self.note = String::from(match crate::gfx::desktop::set_output_mode(output, width, height) {
                    Ok(_) => "Resolution changed",
                    Err(error) => error,
                });
            }
            Item::Profile => { profile::apply(Profile::ALL[index.min(Profile::ALL.len() - 1)]); self.note.clear(); }
            Item::Layout => {
                keymap::set_and_save(if index == 1 { Layout::De } else { Layout::Us });
                self.note = String::from("Keyboard layout changed");
            }
            Item::Zone => self.note = String::from(match crate::clock::settings::set_named_zone(if index == 1 { "Europe/Berlin" } else { "UTC" }) {
                Ok(()) => "Time zone changed",
                Err(error) => error,
            }),
            _ => {}
        }
    }

    /// Take a slider position. Returns true when the value changed.
    fn slide(&mut self, item: Item, position: i32) -> bool {
        let before = self.settings;
        match item {
            Item::GradientStart => self.settings.gradient_start = (position * 255 / 100) as u8,
            Item::GradientEnd => self.settings.gradient_end = (position * 255 / 100) as u8,
            Item::Transparency => self.settings.transparency = (position * settings::MAX_TRANSPARENCY as i32 / 100) as u8,
            Item::Gap => self.settings.inner_gap_px = ((position * 8 + 50) / 100 * 2) as u8,
            Item::Volume => {
                if crate::audio::volume() == Some(position as u8) { return false; }
                if let Err(error) = crate::audio::set_volume(position as u8) { self.note = String::from(error); }
                return true;
            }
            _ => {}
        }
        before != self.settings
    }

    /// Save and show the value a slider was left at.
    fn settle(&mut self, item: Item) {
        match item {
            Item::GradientStart => self.save(Action::SetGradientStart),
            Item::GradientEnd => self.save(Action::SetGradientEnd),
            Item::Transparency => self.save(Action::SetTransparency),
            Item::Gap => self.save(Action::SetGap),
            _ => {}
        }
    }

    fn activate(&mut self, item: Item) -> Reply {
        match item {
            Item::Mute => { if let Err(error) = crate::audio::toggle_muted() { self.note = String::from(error); } }
            Item::Alerts => crate::notifications::set_enabled(!crate::notifications::enabled()),
            Item::ImagePath => self.editing = Some(String::from(self.settings.image_path.as_str())),
            Item::Renew => self.save(Action::RenewLease),
            Item::Password => return Reply::Open(AppKind::Terminal, Some(String::from("passwd"))),
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn set_page(&mut self, page: usize) -> Reply {
        self.page = page;
        self.row = 0;
        self.first = 0;
        self.note.clear();
        self.live = window::snapshot(&self.settings);
        Reply::Redraw
    }

    fn edit_key(&mut self, key: Key) -> Reply {
        let Some(text) = &mut self.editing else { return Reply::Idle; };
        match key {
            Key::Escape => {
                self.editing = None;
                self.settings = settings::load(&mut FileStore);
            }
            Key::Backspace => { text.pop(); }
            Key::Char(byte @ b' '..=b'~') if text.len() < 230 => text.push(byte as char),
            Key::Enter => match ImagePath::parse(text).filter(|_| crate::vfs::stat_as(text, crate::users::shell_credentials()).is_ok()) {
                Some(path) => {
                    self.settings.image_path = path;
                    self.settings.wallpaper = Wallpaper::Image;
                    self.editing = None;
                    self.save(Action::SetWallpaper);
                }
                None => self.note = String::from("There is no such file"),
            },
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }
}

impl WindowApp for SettingsApp {
    fn title(&self) -> String { format!("Settings - {}", PAGES[self.page].1) }

    fn paint(&mut self, surface: &mut Surface, focused: bool) {
        self.size = (surface.width, surface.height);
        let (ui, small) = (font::ui(), font::small());
        surface.fill_rect(Rect::new(0, 0, SIDEBAR, surface.height), 0x3000_0000);
        surface.fill_rect(Rect::new(SIDEBAR - 1, 0, 1, surface.height), tokens::HAIRLINE);
        font::draw(surface, font::title(), 20, 16, "Settings", tokens::PRIMARY);
        for (index, (_, name, icon)) in PAGES.iter().enumerate() {
            let rect = Self::page_rect(index);
            let here = index == self.page;
            if here { surface.fill_round_rect(rect, 8, tokens::PRIMARY); }
            let ink = if here { tokens::BASE } else { tokens::SECONDARY };
            icons::draw(surface, *icon, rect.x + 10, rect.y + 10, 16, ink);
            widgets::line(surface, ui, Rect::new(rect.x + 36, rect.y, rect.width - 40, rect.height), name, ink);
        }
        font::draw(surface, font::title(), SIDEBAR + 20, 16, PAGES[self.page].1, tokens::PRIMARY);
        let rows = self.rows();
        for (offset, entry) in rows.iter().enumerate().skip(self.first).take(self.visible()) {
            let rect = self.row_rect(offset - self.first);
            widgets::card(surface, rect, if focused && self.keyboard && offset == self.row { Look::Focused } else { Look::Normal });
            let x = rect.x + 16;
            if entry.detail.is_empty() {
                font::draw(surface, ui, x, rect.y + (rect.height - ui.height) / 2, entry.label, tokens::PRIMARY);
            } else {
                font::draw(surface, ui, x, rect.y + 5, entry.label, tokens::PRIMARY);
                let detail = if entry.item == Item::ImagePath && !self.settings.image_path.as_str().is_empty() {
                    self.settings.image_path.as_str() } else { entry.detail };
                let room = match &entry.kind {
                    Kind::Choice(options, _) => Self::segments(rect, options).first().map_or(200, |first| first.x - x - 12),
                    Kind::Slider(..) => Self::slider_rect(rect).x - x - 12,
                    _ => Self::button_rect(rect).x - x - 12,
                };
                font::draw(surface, small, x, rect.y + 28, &font::fit(small, detail, room), tokens::SECONDARY);
            }
            match &entry.kind {
                Kind::Choice(options, chosen) => {
                    let segments = Self::segments(rect, options);
                    if let (Some(first), Some(last)) = (segments.first(), segments.last()) {
                        surface.fill_round_rect(Rect::new(first.x - 2, first.y - 2, last.right() - first.x + 4, first.height + 4), 10, tokens::FIELD);
                    }
                    for (index, (segment, text)) in segments.iter().zip(options).enumerate() {
                        let on = index == *chosen;
                        if on { surface.fill_round_rect(*segment, 8, tokens::PRIMARY); }
                        widgets::label(surface, small, *segment, text, if on { tokens::BASE } else { tokens::SECONDARY });
                    }
                }
                Kind::Slider(position, text) => {
                    widgets::slider(surface, Self::slider_rect(rect), *position, true);
                    font::draw_right(surface, small, rect.right() - 14, rect.y + (rect.height - small.height) / 2, text, tokens::SECONDARY);
                }
                Kind::Switch(on) => widgets::switch(surface, rect.right() - 14 - widgets::SWITCH_WIDTH, rect.y + (rect.height - 24) / 2, *on),
                Kind::Button(text) => widgets::button(surface, Self::button_rect(rect), text, Look::Normal),
                Kind::Info(text) => font::draw_right(surface, ui, rect.right() - 16, rect.y + (rect.height - ui.height) / 2,
                    &font::fit(ui, text, rect.width / 2), tokens::SECONDARY),
            }
        }
        if let Some(text) = &self.editing {
            let field = Rect::new(SIDEBAR + 16, surface.height - FOOTER - 52, surface.width - SIDEBAR - 32, 44);
            surface.fill_round_rect(field, 8, 0xFF16_1616);
            widgets::field(surface, field, Some(Icon::Image), text, "Path of a BMP file, then Enter", true);
        }
        widgets::line(surface, small, Rect::new(SIDEBAR + 20, surface.height - FOOTER, surface.width - SIDEBAR - 40, FOOTER),
            &self.note, tokens::SECONDARY);
    }

    fn key(&mut self, key: Key) -> Reply {
        if self.editing.is_some() { return self.edit_key(key); }
        self.keyboard = true;
        let rows = self.rows();
        let Some(current) = rows.get(self.row) else { return Reply::Idle; };
        match key {
            Key::Tab | Key::PageDown => return self.set_page((self.page + 1) % PAGES.len()),
            Key::PageUp => return self.set_page((self.page + PAGES.len() - 1) % PAGES.len()),
            Key::Up => self.row = self.row.saturating_sub(1),
            Key::Down => self.row = (self.row + 1).min(rows.len() - 1),
            Key::Escape => return Reply::Close,
            Key::Left | Key::Right | Key::Enter | Key::Char(b' ') => {
                let forward = key != Key::Left;
                match &current.kind {
                    Kind::Choice(options, chosen) => {
                        let count = options.len();
                        let next = if *chosen >= count { 0 } else if forward { (chosen + 1) % count } else { (chosen + count - 1) % count };
                        self.choose(current.item, next);
                    }
                    Kind::Slider(position, _) => {
                        let step = if current.item == Item::Gap { 13 } else { 5 };
                        if self.slide(current.item, (position + if forward { step } else { -step }).clamp(0, 100)) { self.settle(current.item); }
                    }
                    Kind::Switch(_) | Kind::Button(_) => return self.activate(current.item),
                    Kind::Info(_) => return Reply::Idle,
                }
            }
            _ => return Reply::Idle,
        }
        self.first = self.first.clamp((self.row + 1).saturating_sub(self.visible()), self.row);
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        self.keyboard = false;
        if let Some(page) = (0..PAGES.len()).find(|index| Self::page_rect(*index).contains(x, y)) { return self.set_page(page); }
        let rows = self.rows();
        for (index, entry) in rows.iter().enumerate().skip(self.first).take(self.visible()) {
            let rect = self.row_rect(index - self.first);
            if !rect.contains(x, y) { continue; }
            self.row = index;
            match &entry.kind {
                Kind::Choice(options, _) => {
                    let Some(option) = Self::segments(rect, options).iter().position(|segment| segment.contains(x, y)) else { return Reply::Redraw; };
                    self.choose(entry.item, option);
                }
                Kind::Slider(..) => {
                    let slider = Self::slider_rect(rect);
                    if Rect::new(slider.x - 10, slider.y, slider.width + 20, slider.height).contains(x, y) {
                        self.grab = Some(entry.item);
                        self.slide(entry.item, widgets::slider_value(slider, x));
                    }
                }
                Kind::Switch(_) => return self.activate(entry.item),
                Kind::Button(_) if Self::button_rect(rect).contains(x, y) => return self.activate(entry.item),
                _ => {}
            }
            return Reply::Redraw;
        }
        Reply::Idle
    }

    fn drag(&mut self, x: i32, _y: i32) -> Reply {
        let Some(item) = self.grab else { return Reply::Idle; };
        let slider = Self::slider_rect(self.row_rect(0));
        Reply::redraw(self.slide(item, widgets::slider_value(slider, x)))
    }

    fn release(&mut self) -> Reply {
        let Some(item) = self.grab.take() else { return Reply::Idle; };
        self.settle(item);
        Reply::Redraw
    }

    fn wheel(&mut self, delta: i32) -> Reply {
        let limit = self.rows().len().saturating_sub(self.visible()) as i32;
        let next = (self.first as i32 - delta).clamp(0, limit) as usize;
        Reply::redraw(core::mem::replace(&mut self.first, next) != next)
    }

    fn tick(&mut self, now_ms: u64) -> Reply {
        // Only the pages with changing values need the clock.
        if now_ms < self.next_read || !matches!(PAGES[self.page].0, Page::Region | Page::Network | Page::Sound) { return Reply::Idle; }
        self.next_read = now_ms + 1000;
        self.live = window::snapshot(&self.settings);
        Reply::Redraw
    }
}
