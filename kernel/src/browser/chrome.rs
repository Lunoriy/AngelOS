use super::local::{Browser, Focus, Page, RemotePhase, ARTICLE};
use crate::gfx::{tokens::*, Rect, Surface};
use crate::terminal::font8x16;

const GLASS: u32 = 0xe6101010;
const DARK: u32 = 0xff101010;
const ERROR: u32 = 0xff242424;
fn fill(s: &mut Surface, x: i32, y: i32, w: i32, h: i32, c: u32) {
    s.fill_rect(Rect::new(x, y, w, h), c);
}
fn ring(s: &mut Surface, x: i32, y: i32, w: i32, h: i32, n: i32, c: u32) {
    for (a, b, d, e) in [
        (x, y, w, n),
        (x, y + h - n, w, n),
        (x, y, n, h),
        (x + w - n, y, n, h),
    ] {
        fill(s, a, b, d, e, c);
    }
}
fn text(s: &mut Surface, x: i32, y: i32, width: i32, t: &str, c: u32) {
    let cap = width.max(0) as usize / 8;
    for (i, b) in t.bytes().take(cap).enumerate() {
        let ch = if t.len() > cap && i + 3 >= cap {
            b'.'
        } else {
            b
        };
        for (row, bits) in font8x16::glyph(ch).iter().enumerate() {
            for col in 0..8 {
                if bits & (128 >> col) != 0 {
                    s.put(x + i as i32 * 8 + col, y + row as i32, c);
                }
            }
        }
    }
}
fn field(
    s: &mut Surface,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    value: &str,
    focus: bool,
    selected: bool,
) {
    fill(s, x, y, w, h, if selected { SELECTION } else { DARK });
    ring(
        s,
        x,
        y,
        w,
        h,
        1,
        if focus { FOCUS } else { INACTIVE_BORDER },
    );
    let len = ((w - 20).max(0) / 8) as usize;
    let tail = &value[value.len().saturating_sub(len)..];
    text(s, x + 8, y + h / 2 - 8, w - 16, tail, PRIMARY);
    if focus && !selected {
        fill(
            s,
            x + 8 + tail.len() as i32 * 8,
            y + h / 2 - 8,
            2,
            16,
            FOCUS,
        );
    }
}
fn error_panel(
    s: &mut Surface,
    w: i32,
    title: &str,
    url: &str,
    detail: &str,
) {
    fill(s, 0, 104, w, 136, ERROR);
    text(s, 16, 114, w - 32, "ERROR", FOCUS);
    text(s, 16, 132, w - 32, title, FOCUS);
    text(s, 16, 150, w - 32, url, FOCUS);
    let cols = ((w - 32) / 8).max(1) as usize;
    let mut y = 168;
    for part in detail.as_bytes().chunks(cols).take(2) {
        let line = core::str::from_utf8(part).unwrap_or("");
        text(s, 16, y, w - 32, line, FOCUS);
        y += 16;
    }
    for (x, name) in [(16, "Retry"), (96, "Back"), (176, "Details")] {
        text(s, x + 8, 206, 88, name, FOCUS);
    }
}

struct Layout {
    first: usize,
    visible: usize,
    tab: i32,
    address: i32,
    end: i32,
    search: Rect,
}
impl Layout {
    fn new(b: &Browser, w: i32, h: i32) -> Self {
        let visible = b.tabs.len().min(((w - 32) / 96) as usize);
        let tab = ((w - 32) / visible as i32).min(200);
        let sw = (w - 32).min(480);
        Self {
            visible,
            tab,
            first: (b.active + 1).saturating_sub(visible),
            address: 168.min(w - 160),
            end: w - if w < 480 { 40 } else { 104 },
            search: Rect::new((w - sw) / 2, (104 + (h - 104) / 2).min(h - 84), sw, 44),
        }
    }
}

impl Browser {
    pub fn click(&mut self, w: i32, h: i32, x: i32, y: i32) -> bool {
        let l = Layout::new(self, w, h);
        if self.current().focus == Focus::Confirm {
            return true;
        }
        match y {
            32..64 if x >= 0 => {
                let i = (x / l.tab) as usize;
                if i < l.visible {
                    if x % l.tab >= l.tab - 28 && (34..62).contains(&y) {
                        return self.close(l.first + i);
                    }
                    self.active = l.first + i;
                } else if x < l.tab * l.visible as i32 + 32 {
                    self.key(20, false);
                }
            }
            68..100 if x >= 8 && x < w - 8 => match x {
                8..40 => self.tab().back(),
                40..72 => self.tab().forward(),
                72..104 => {
                    self.reload_or_stop();
                }
                _ if x < l.end => {
                    self.key(12, false);
                }
                _ if x >= w - 40 => self.navigate(Page::Menu),
                _ if x >= w - 72 => self.navigate(Page::Downloads),
                _ => self.navigate(Page::Bookmarks),
            },
            104.. => {
                let p = self.current().page();
                let is_error = self.current().is_error();
                if p == Page::Remote && !is_error {
                    let hit = {
                        let t = self.current();
                        let scroll_y = (t.scroll as i32).saturating_mul(24);
                        let page_y = (y - 104) + scroll_y;
                        t.remote_layout
                            .as_ref()
                            .and_then(|layout| layout.hit_node(x, page_y))
                    };
                    if let Some(node) = hit {
                        self.page_click_node(node);
                        return true;
                    }
                }
                if p == Page::Start && (l.search.x..l.search.right()).contains(&x) {
                    if (l.search.y..l.search.bottom()).contains(&y) {
                        if self.current().focus != Focus::Search {
                            self.tab().erase();
                            self.tab().focus = Focus::Search;
                        }
                    }
                    if (l.search.bottom() + 8..l.search.bottom() + 40).contains(&y) {
                        self.navigate(Page::Reader);
                    }
                } else if is_error && (196..232).contains(&y) {
                    match x {
                        16..96 => {
                            self.key(18, false);
                        }
                        96..176 => self.tab().back(),
                        176..304 => {
                            self.key(12, false);
                        }
                        _ => {}
                    }
                } else if y >= 160 && !self.items().is_empty() {
                    self.select(self.current().scroll + ((y - 160) / 32) as usize);
                }
            }
            _ => {}
        }
        true
    }
    pub fn paint(&mut self, s: &mut Surface, layout: &str) {
        self.tab().tick_remote_timers();
        let (w, h) = (s.width, s.height);
        let l = Layout::new(self, w, h);
        s.pixels[..32 * w as usize].fill(TOPBAR);
        s.pixels[32 * w as usize..104 * w as usize].fill(GLASS);
        s.invalidate_all();
        for i in 0..9 {
            text(
                s,
                18 + 28 * i,
                8,
                8,
                ["1", "2", "3", "4", "5", "6", "7", "8", "9"][i as usize],
                if i == 0 { FOCUS } else { SECONDARY },
            );
        }
        fill(s, 8, 29, 28, 2, FOCUS);
        fill(s, 0, 31, w, 1, RULE);
        if w >= 640 {
            text(s, 276, 8, w - 500, "Angel Browser", PRIMARY);
        }
        text(
            s,
            w - 48,
            8,
            40,
            if layout == "DE" { "[DE]" } else { "[US]" },
            SECONDARY,
        );
        for i in 0..l.visible {
            let x = i as i32 * l.tab;
            let index = l.first + i;
            let tab = &self.tabs[index];
            if index == self.active {
                fill(s, x, 62, l.tab, 2, FOCUS);
            }
            text(
                s,
                x + 8,
                40,
                l.tab - 36,
                tab.display_title(),
                if index == self.active {
                    PRIMARY
                } else {
                    SECONDARY
                },
            );
            for i in -4..=4 {
                s.put(x + l.tab - 14 + i, 48 + i, PRIMARY);
                s.put(x + l.tab - 14 + i, 48 - i, PRIMARY);
            }
        }
        let new_x = l.tab * l.visible as i32 + 16;
        fill(s, new_x - 5, 48, 11, 1, FOCUS);
        fill(s, new_x, 43, 1, 11, FOCUS);
        let t = self.current();
        let page = t.page();
        let find = t.focus == Focus::Find;
        let focus = t.focus == Focus::Address;
        for (x, dir, enabled) in [(24, -1, t.can_back()), (56, 1, t.can_forward())] {
            let ink = if enabled { PRIMARY } else { DISABLED };
            fill(s, x - 6, 84, 13, 1, ink);
            for i in 1..=5 {
                s.put(x + dir * (6 - i), 84 + i, ink);
                s.put(x + dir * (6 - i), 84 - i, ink);
            }
        }
        if t.render == super::local::Render::Loading {
            for i in -5..=5 {
                s.put(88 + i, 84 + i, PRIMARY);
                s.put(88 + i, 84 - i, PRIMARY);
            }
        } else {
            for i in -6i32..=6 {
                for j in -6i32..=6 {
                    if (30..=42).contains(&(i * i + j * j)) && !(i > 0 && (-3..=1).contains(&j)) {
                        s.put(88 + i, 84 + j, PRIMARY);
                    }
                }
            }
            fill(s, 90, 81, 5, 1, PRIMARY);
            fill(s, 94, 77, 1, 5, PRIMARY);
        }
        for y in [80, 84, 88] {
            fill(s, w - 30, y, 13, 1, PRIMARY);
        }
        if w >= 480 {
            fill(s, w - 93, 78, 11, 1, PRIMARY);
            for i in [-5, 5] {
                fill(s, w - 88 + i, 78, 1, 13, PRIMARY);
            }
            for i in -5i32..=5 {
                s.put(w - 88 + i, 86 + i.abs(), PRIMARY);
            }
            fill(s, w - 56, 77, 1, 11, PRIMARY);
            for i in -4i32..=4 {
                s.put(w - 56 + i, 87 - i.abs(), PRIMARY);
            }
            fill(s, w - 62, 90, 13, 1, PRIMARY);
        }
        text(
            s,
            104,
            76,
            l.address - 104,
            if t.private {
                "Private"
            } else if page == Page::Remote {
                match t.remote_phase {
                    RemotePhase::Pending => "Loading",
                    RemotePhase::Ready => "HTTPS",
                    RemotePhase::Failed => "Blocked",
                    RemotePhase::None => "Local",
                }
            } else if page.error() {
                "Blocked"
            } else {
                "Local"
            },
            SECONDARY,
        );
        field(
            s,
            l.address,
            68,
            l.end - l.address,
            32,
            if focus { t.input() } else { t.display_url() },
            focus,
            t.selected,
        );
        let top = if find { 136 } else { 104 };
        let (bg, fg) = if self.light {
            (FOCUS, DARK)
        } else {
            (DARK, PRIMARY)
        };
        s.pixels[(top * w) as usize..].fill(bg);
        if find {
            s.pixels[104 * w as usize..136 * w as usize].fill(GLASS);
            field(s, 8, 104, w - 136, 32, t.input(), true, false);
            let count = t.matches().count();
            text(
                s,
                w - 112,
                112,
                104,
                &alloc::format!("{} / {}", if count == 0 { 0 } else { t.row + 1 }, count),
                PRIMARY,
            );
        }
        match page {
            Page::Start => {
                let r = l.search;
                text(s, w / 2 - 32, r.y - 44, 64, "AngelOS!", fg);
                field(
                    s,
                    r.x,
                    r.y,
                    r.width,
                    r.height,
                    if t.focus == Focus::Search {
                        t.input()
                    } else {
                        ""
                    },
                    t.focus == Focus::Search,
                    false,
                );
                text(s, w / 2 - 48, r.bottom() + 16, 96, "about:reader", fg);
            }
            Page::Article => {
                use super::local::Render;
                let content = match t.render {
                    Render::Pending | Render::Loading => "Loading",
                    Render::Cancelled => "Cancelled",
                    Render::Failed => "ERROR  Renderer stopped. Ctrl+R to retry.",
                    Render::Ready => core::str::from_utf8(&t.output)
                        .unwrap_or("")
                        .trim_end_matches('\0'),
                };
                let cols = ((w - 32) / 8).min(72) as usize;
                let rows = content
                    .lines()
                    .map(|line| line.len().div_ceil(cols))
                    .sum::<usize>();
                let skip = t
                    .scroll
                    .min(rows.saturating_sub(((h - top - 16) / 24) as usize));
                let mut y = top + 16 - 24 * skip as i32;
                for line in content.lines() {
                    for part in line.as_bytes().chunks(cols) {
                        if y < top {
                            y += 24;
                            continue;
                        }
                        text(
                            s,
                            (w - cols as i32 * 8) / 2,
                            y,
                            w - 32,
                            core::str::from_utf8(part).unwrap_or(""),
                            fg,
                        );
                        y += 24;
                    }
                }
            }
            Page::Reader => {
                let cols = ((w - 32) / 8).min(72) as usize;
                let x = (w - cols as i32 * 8) / 2;
                let rows = ((h - top - 32) / 24) as usize;
                let hit = if find { t.matches().nth(t.row) } else { None };
                let mut lines = 0;
                let mut active = 0;
                for (i, line) in ARTICLE.iter().enumerate() {
                    if let Some((n, col)) = hit {
                        if n == i {
                            active = lines + col / cols;
                        }
                    }
                    lines += line.len().max(1).div_ceil(cols);
                }
                let skip = if hit.is_some() {
                    active.saturating_sub(rows / 2)
                } else {
                    t.scroll
                }
                .min(lines.saturating_sub(rows));
                let mut row = 0;
                for (i, line) in ARTICLE.iter().enumerate() {
                    for start in (0..line.len().max(1)).step_by(cols) {
                        if (skip..skip + rows).contains(&row) {
                            let y = top + 16 + (row - skip) as i32 * 24;
                            text(
                                s,
                                x,
                                y,
                                cols as i32 * 8,
                                &line[start..line.len().min(start + cols)],
                                fg,
                            );
                            if let Some((n, col)) = hit {
                                let a = col.max(start);
                                let b = (col + t.edit.len()).min(start + cols);
                                if n == i && a < b {
                                    ring(
                                        s,
                                        x + (a - start) as i32 * 8 - 2,
                                        y - 2,
                                        (b - a) as i32 * 8 + 4,
                                        20,
                                        2,
                                        fg,
                                    );
                                }
                            }
                        }
                        row += 1;
                    }
                }
            }
            Page::Remote => {
                if t.remote_phase == RemotePhase::Failed {
                    error_panel(
                        s,
                        w,
                        &t.remote_title,
                        &t.remote_url,
                        &t.remote_error,
                    );
                } else if let Some(layout) = &t.remote_layout {
                    layout.paint_with_focus(
                        s,
                        0,
                        top,
                        w,
                        h - top,
                        (t.scroll as i32).saturating_mul(24),
                        t.focus_node,
                    );
                    if !t.remote_script_error.is_empty() {
                        let banner_y = h - 24;
                        fill(s, 0, banner_y, w, 24, 0xff8b_1a1a);
                        let message = alloc::format!("JS error: {}", t.remote_script_error);
                        text(s, 8, banner_y + 4, w - 16, &message, 0xffff_ffff);
                    }
                } else {
                    use super::local::RemotePhase as Phase;
                    let content = match t.remote_phase {
                        Phase::Pending => "Loading HTTPS page...",
                        Phase::None => "No page loaded",
                        Phase::Ready => core::str::from_utf8(&t.remote_text)
                            .unwrap_or("")
                            .trim_end_matches('\0'),
                        Phase::Failed => "",
                    };
                    let cols = ((w - 32) / 8).min(72) as usize;
                    let rows = content
                        .lines()
                        .map(|line| line.len().div_ceil(cols))
                        .sum::<usize>();
                    let skip = t
                        .scroll
                        .min(rows.saturating_sub(((h - top - 16) / 24) as usize));
                    let mut y = top + 16 - 24 * skip as i32;
                    for line in content.lines() {
                        for part in line.as_bytes().chunks(cols) {
                            if y < top {
                                y += 24;
                                continue;
                            }
                            text(
                                s,
                                (w - cols as i32 * 8) / 2,
                                y,
                                w - 32,
                                core::str::from_utf8(part).unwrap_or(""),
                                fg,
                            );
                            y += 24;
                        }
                    }
                }
            }
            p if p.error() => {
                error_panel(
                    s,
                    w,
                    p.title(),
                    p.url(),
                    "This address is blocked. Only local pages and verified HTTPS are shown.",
                );
            }
            _ => {
                text(s, 16, 120, w - 32, page.title(), fg);
                if page == Page::Menu {
                    text(
                        s,
                        112,
                        120,
                        w - 128,
                        if self.light {
                            "L  Dark page"
                        } else {
                            "L  Light page"
                        },
                        fg,
                    );
                }
                if page == Page::History && !t.private {
                    text(
                        s,
                        112,
                        120,
                        w - 128,
                        if t.focus == Focus::Confirm {
                            "Clear? Enter / Esc"
                        } else {
                            "C  Clear"
                        },
                        fg,
                    );
                }
                if self.items().is_empty() {
                    text(s, 16, 168, w - 32, "Empty", fg);
                }
                let rows = ((h - 160) / 32) as usize;
                let skip = (t.row + 1).saturating_sub(rows);
                for (i, item) in self.items().iter().skip(skip).take(rows).enumerate() {
                    let y = 160 + i as i32 * 32;
                    if t.row == skip + i {
                        ring(s, 12, y, w - 24, 32, 1, fg);
                    }
                    text(s, 20, y + 8, w - 40, item.title(), fg);
                }
                self.tab().scroll = skip;
            }
        }
        if !self.status.is_empty() {
            fill(s, 0, h - 24, w, 24, ERROR);
            text(s, 8, h - 20, w - 16, self.status, FOCUS);
        }
    }
}
