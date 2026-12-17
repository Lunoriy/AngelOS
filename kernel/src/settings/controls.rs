//! The pages of the window, the control behind every row, and the cursor.

use super::values::{Settings, MAX_TRANSPARENCY, MIN_TRANSPARENCY, TRANSPARENCY_STEP};

/// The pages of the window, in the order the left list shows them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Appearance,
    Display,
    Network,
    Account,
    About,
}

/// One entry of the left list.
pub struct PageInfo {
    pub page: Page,
    pub title: &'static str,
}

/// Every page, in display order. The window lists exactly this array.
pub const PAGES: [PageInfo; 5] = [
    PageInfo { page: Page::Appearance, title: "Appearance" },
    PageInfo { page: Page::Display, title: "Display" },
    PageInfo { page: Page::Network, title: "Network" },
    PageInfo { page: Page::Account, title: "Account" },
    PageInfo { page: Page::About, title: "About" },
];

/// Index of a page in [`PAGES`].
pub fn page_index(page: Page) -> usize {
    PAGES.iter().position(|entry| entry.page == page).unwrap_or(0)
}

/// Title of a page, as the left list and the page header read it.
pub fn page_title(page: Page) -> &'static str {
    PAGES[page_index(page)].title
}

/// A read-only field the page reports from the running system.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Info {
    Resolution,
    ColourDepth,
    ModeSource,
    Link,
    Ipv4,
    Gateway,
    Dns,
    Lease,
    User,
    Version,
    BuildDate,
    Memory,
    Disk,
    BootTime,
}

/// What Enter does on a control. A stored action changes one value in
/// [`Settings`]; the other two call the kernel and change nothing on disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    SetWallpaper,
    SetAccent,
    SetTransparency,
    SetGap,
    SetCorners,
    SetGradientStart,
    SetGradientEnd,
    SetGradientAxis,
    SetImagePath,
    RenewLease,
    PasswordPrompt,
    Show(Info),
}

impl Action {
    /// Key this action writes, for the actions that persist something.
    pub fn key(self) -> Option<&'static str> {
        match self {
            Action::SetWallpaper => Some("wallpaper"),
            Action::SetAccent => Some("accent"),
            Action::SetTransparency => Some("transparency"),
            Action::SetGap => Some("inner_gap_px"),
            Action::SetCorners => Some("corners"),
            Action::SetGradientStart => Some("gradient_start"),
            Action::SetGradientEnd => Some("gradient_end"),
            Action::SetGradientAxis => Some("gradient_vertical"),
            Action::SetImagePath => Some("image_path"),
            _ => None,
        }
    }

    /// True for the actions that change a stored value.
    pub fn persists(self) -> bool {
        self.key().is_some()
    }
}

/// How a row looks and behaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A value from a short list; Enter picks the next one.
    Choice,
    /// Two values; Enter swaps them.
    Toggle,
    /// A number in a range; Enter steps it and wraps at the top.
    Value,
    /// Runs a kernel action.
    Button,
    /// Reports a value and does nothing.
    Info,
}

pub struct Control {
    pub page: Page,
    pub label: &'static str,
    pub kind: Kind,
    pub action: Action,
}

const fn row(page: Page, label: &'static str, kind: Kind, action: Action) -> Control {
    Control { page, label, kind, action }
}

pub const APPEARANCE: [Control; 9] = [
    row(Page::Appearance, "Wallpaper", Kind::Choice, Action::SetWallpaper),
    row(Page::Appearance, "Image path", Kind::Button, Action::SetImagePath),
    row(Page::Appearance, "Gradient start", Kind::Value, Action::SetGradientStart),
    row(Page::Appearance, "Gradient end", Kind::Value, Action::SetGradientEnd),
    row(Page::Appearance, "Gradient direction", Kind::Toggle, Action::SetGradientAxis),
    row(Page::Appearance, "Terminal transparency", Kind::Value, Action::SetTransparency),
    row(Page::Appearance, "Tiling gap", Kind::Value, Action::SetGap),
    row(Page::Appearance, "Window corners", Kind::Toggle, Action::SetCorners),
    row(Page::Appearance, "Card accent", Kind::Toggle, Action::SetAccent),
];

pub const DISPLAY: [Control; 3] = [
    row(Page::Display, "Resolution", Kind::Info, Action::Show(Info::Resolution)),
    row(Page::Display, "Colour depth", Kind::Info, Action::Show(Info::ColourDepth)),
    row(Page::Display, "Mode source", Kind::Info, Action::Show(Info::ModeSource)),
];

pub const NETWORK: [Control; 6] = [
    row(Page::Network, "Link", Kind::Info, Action::Show(Info::Link)),
    row(Page::Network, "IPv4 address", Kind::Info, Action::Show(Info::Ipv4)),
    row(Page::Network, "Gateway", Kind::Info, Action::Show(Info::Gateway)),
    row(Page::Network, "DNS", Kind::Info, Action::Show(Info::Dns)),
    row(Page::Network, "DHCP lease", Kind::Info, Action::Show(Info::Lease)),
    row(Page::Network, "Renew lease", Kind::Button, Action::RenewLease),
];

pub const ACCOUNT: [Control; 2] = [
    row(Page::Account, "Signed-in user", Kind::Info, Action::Show(Info::User)),
    row(Page::Account, "Change password", Kind::Button, Action::PasswordPrompt),
];

pub const ABOUT: [Control; 5] = [
    row(Page::About, "Version", Kind::Info, Action::Show(Info::Version)),
    row(Page::About, "Build date", Kind::Info, Action::Show(Info::BuildDate)),
    row(Page::About, "Memory", Kind::Info, Action::Show(Info::Memory)),
    row(Page::About, "Disk", Kind::Info, Action::Show(Info::Disk)),
    row(Page::About, "Boot time", Kind::Info, Action::Show(Info::BootTime)),
];

/// The rows of one page, in display order.
pub fn controls(page: Page) -> &'static [Control] {
    match page {
        Page::Appearance => &APPEARANCE,
        Page::Display => &DISPLAY,
        Page::Network => &NETWORK,
        Page::Account => &ACCOUNT,
        Page::About => &ABOUT,
    }
}

/// The keyboard position: one page and one row inside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cursor {
    pub page: usize,
    pub row: usize,
}

impl Cursor {
    pub const fn new() -> Cursor {
        Cursor { page: 0, row: 0 }
    }

    pub fn page(&self) -> Page {
        PAGES[self.page.min(PAGES.len() - 1)].page
    }

    pub fn rows(&self) -> &'static [Control] {
        controls(self.page())
    }

    pub fn control(&self) -> Control {
        let rows = self.rows();
        let row = self.row.min(rows.len().saturating_sub(1));
        row_copy(&rows[row])
    }

    /// Move down one row, wrapping to the top at the last row.
    pub fn down(&mut self) -> bool {
        let rows = self.rows().len();
        if rows == 0 {
            return false;
        }
        let next = (self.row + 1) % rows;
        if next == self.row {
            return false;
        }
        self.row = next;
        true
    }

    /// Move up one row, wrapping to the bottom at the first row.
    pub fn up(&mut self) -> bool {
        let rows = self.rows().len();
        if rows == 0 {
            return false;
        }
        let next = (self.row + rows - 1) % rows;
        if next == self.row {
            return false;
        }
        self.row = next;
        true
    }

    /// Select the next page and start it at its first row.
    pub fn next_page(&mut self) -> bool {
        let next = (self.page + 1) % PAGES.len();
        if next == self.page {
            return false;
        }
        self.page = next;
        self.row = 0;
        true
    }

    /// Select the previous page and start it at its first row.
    pub fn previous_page(&mut self) -> bool {
        let next = (self.page + PAGES.len() - 1) % PAGES.len();
        if next == self.page {
            return false;
        }
        self.page = next;
        self.row = 0;
        true
    }

    /// Enter on the selected row.
    ///
    /// A stored action moves the value it owns and returns that action so the
    /// caller can save and apply it. A button returns its action without
    /// touching a value, and an info row does nothing.
    pub fn activate(&mut self, settings: &mut Settings) -> Option<Action> {
        let control = self.control();
        match control.action {
            Action::SetWallpaper => {
                settings.wallpaper = settings.wallpaper.next();
                *settings = settings.clamped();
                Some(control.action)
            }
            Action::SetAccent => {
                settings.accent = settings.accent.next();
                *settings = settings.clamped();
                Some(control.action)
            }
            Action::SetTransparency => {
                let next = settings.transparency.saturating_add(TRANSPARENCY_STEP);
                settings.transparency = if next > MAX_TRANSPARENCY {
                    MIN_TRANSPARENCY
                } else {
                    next
                };
                *settings = settings.clamped();
                Some(control.action)
            }
            Action::SetGap => {
                settings.inner_gap_px = if settings.inner_gap_px >= 16 { 0 } else { settings.inner_gap_px + 2 };
                Some(control.action)
            }
            Action::SetCorners => { settings.corners = settings.corners.next(); Some(control.action) }
            Action::SetGradientStart => {
                settings.gradient_start = settings.gradient_start.wrapping_add(16);
                Some(control.action)
            }
            Action::SetGradientEnd => {
                settings.gradient_end = settings.gradient_end.wrapping_add(16);
                Some(control.action)
            }
            Action::SetGradientAxis => {
                settings.gradient_vertical = !settings.gradient_vertical;
                Some(control.action)
            }
            Action::SetImagePath | Action::RenewLease | Action::PasswordPrompt => Some(control.action),
            Action::Show(_) => None,
        }
    }
}

fn row_copy(control: &Control) -> Control {
    Control { page: control.page, label: control.label, kind: control.kind, action: control.action }
}
