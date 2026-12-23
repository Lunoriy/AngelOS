//! Calendar with a clock: one month at a time, week numbers, today marked.

use alloc::format;
use alloc::string::String;

use super::{local_time, weekday, Key, Reply, WindowApp};
use crate::clock::{self, Fields};
use crate::gfx::icons::Icon;
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July",
    "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
/// Width of the clock pane on the left.
const PANE: i32 = 212;

pub struct Calendar {
    year: i32,
    month: u8,
    chosen: Option<(i32, u8, u8)>,
    now: Option<Fields>,
    size: (i32, i32),
}

/// ISO 8601 week number of a date.
fn week_number(year: i32, month: u8, day: u8) -> i64 {
    let days = |year, month, day| clock::fields_to_unix(Fields { year, month, day, hour: 0, minute: 0, second: 0 })
        .unix.div_euclid(86_400);
    // The week belongs to the year of its Thursday.
    let thursday = days(year, month, day) - weekday(year, month, day) as i64 + 3;
    let owner = clock::unix_to_fields(clock::Timestamp { unix: thursday * 86_400 }).year;
    (thursday - days(owner, 1, 1)) / 7 + 1
}

impl Calendar {
    pub fn new() -> Self {
        let now = local_time();
        let (year, month) = now.map_or((2026, 1), |time| (time.year, time.month));
        Self { year, month, chosen: None, now, size: (0, 0) }
    }

    fn step(&mut self, months: i32) {
        let index = (self.year * 12 + self.month as i32 - 1 + months).clamp(1970 * 12, 2199 * 12 + 11);
        self.year = index / 12;
        self.month = (index % 12) as u8 + 1;
    }

    fn button(&self, index: i32) -> Rect {
        Rect::new(self.size.0 - 16 - 36 * (3 - index) - if index == 0 { 36 } else { 0 }, 16,
            if index == 0 { 68 } else { 32 }, 32)
    }

    fn grid(&self) -> Rect { Rect::new(PANE + 16, 64, self.size.0 - PANE - 32, self.size.1 - 80) }

    /// Cell of a column (0 is the week number) and a row (0 is the header).
    fn cell(&self, column: i32, row: i32) -> Rect {
        let grid = self.grid();
        let (left, right) = (grid.x + grid.width * column / 8, grid.x + grid.width * (column + 1) / 8);
        let header = 28;
        let body = grid.height - header;
        if row == 0 { return Rect::new(left, grid.y, right - left, header); }
        let (top, bottom) = (body * (row - 1) / 6, body * row / 6);
        Rect::new(left, grid.y + header + top, right - left, bottom - top)
    }

    fn day_at(&self, x: i32, y: i32) -> Option<u8> {
        let first = weekday(self.year, self.month, 1) as i32;
        (1..=clock::days_in_month(self.year, self.month)).find(|day| {
            let slot = first + *day as i32 - 1;
            self.cell(slot % 7 + 1, slot / 7 + 1).contains(x, y)
        })
    }
}

impl WindowApp for Calendar {
    fn title(&self) -> String { format!("Calendar - {} {}", MONTHS[self.month as usize - 1], self.year) }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let (ui, small) = (font::ui(), font::small());
        surface.fill_rect(Rect::new(0, 0, PANE, surface.height), 0x30_000000);
        surface.fill_rect(Rect::new(PANE, 0, 1, surface.height), tokens::HAIRLINE);
        match &self.now {
            Some(now) => {
                font::draw(surface, font::big(), 22, 20, &format!("{:02}:{:02}", now.hour, now.minute), tokens::PRIMARY);
                widgets::meter(surface, Rect::new(24, 84, PANE - 48, 4), now.second as u64, 59);
                let day = DAYS[weekday(now.year, now.month, now.day)];
                font::draw(surface, font::title(), 24, 104, day, tokens::PRIMARY);
                font::draw(surface, ui, 24, 136, &format!("{} {} {}", now.day, MONTHS[now.month as usize - 1], now.year), tokens::SECONDARY);
                let week = week_number(now.year, now.month, now.day);
                font::draw(surface, small, 24, 162, &format!("Week {}", week), tokens::DISABLED);
            }
            None => font::draw(surface, ui, 24, 24, "Clock not set", tokens::SECONDARY),
        }
        if let (Some((year, month, day)), Some(now)) = (self.chosen, &self.now) {
            let days = |year, month, day| clock::fields_to_unix(Fields { year, month, day, hour: 0, minute: 0, second: 0 })
                .unix.div_euclid(86_400);
            let distance = days(year, month, day) - days(now.year, now.month, now.day);
            let card = Rect::new(16, surface.height - 104, PANE - 32, 88);
            widgets::card(surface, card, Look::Normal);
            font::draw(surface, ui, card.x + 14, card.y + 8, DAYS[weekday(year, month, day)], tokens::PRIMARY);
            font::draw(surface, small, card.x + 14, card.y + 34, &format!("{} {} {}", day, MONTHS[month as usize - 1], year), tokens::SECONDARY);
            let text = match distance {
                0 => String::from("Today"),
                1 => String::from("Tomorrow"),
                -1 => String::from("Yesterday"),
                days if days > 0 => format!("in {} days", days),
                days => format!("{} days ago", -days),
            };
            font::draw(surface, small, card.x + 14, card.y + 58, &text, tokens::PRIMARY);
        }

        font::draw(surface, font::title(), PANE + 24, 17, &format!("{} {}", MONTHS[self.month as usize - 1], self.year), tokens::PRIMARY);
        widgets::button(surface, self.button(0), "Today", Look::Normal);
        widgets::icon_button(surface, self.button(1), Icon::ChevronLeft, "", Look::Normal);
        widgets::icon_button(surface, self.button(2), Icon::ChevronRight, "", Look::Normal);

        widgets::label(surface, small, self.cell(0, 0), "Wk", tokens::DISABLED);
        for (index, day) in DAYS.iter().enumerate() {
            widgets::label(surface, small, self.cell(index as i32 + 1, 0), &day[..3],
                if index >= 5 { tokens::DISABLED } else { tokens::SECONDARY });
        }
        let first = weekday(self.year, self.month, 1) as i32;
        let length = clock::days_in_month(self.year, self.month);
        for day in 1..=length {
            let slot = first + day as i32 - 1;
            let cell = self.cell(slot % 7 + 1, slot / 7 + 1);
            if slot % 7 == 0 || day == 1 {
                widgets::label(surface, small, self.cell(0, slot / 7 + 1),
                    &format!("{}", week_number(self.year, self.month, day)), tokens::DISABLED);
            }
            let today = self.now.as_ref().is_some_and(|now| (now.year, now.month, now.day) == (self.year, self.month, day));
            let size = cell.width.min(cell.height).min(44) - 4;
            let mark = Rect::new(cell.x + (cell.width - size) / 2, cell.y + (cell.height - size) / 2, size, size);
            if today { surface.fill_round_rect(mark, size / 2, tokens::PRIMARY); }
            else if self.chosen == Some((self.year, self.month, day)) {
                surface.fill_round_rect(mark, size / 2, tokens::CARD_HIGH);
                widgets::outline(surface, mark, size / 2, tokens::SECONDARY);
            }
            let ink = if today { tokens::BASE } else if slot % 7 >= 5 { tokens::SECONDARY } else { tokens::PRIMARY };
            widgets::label(surface, ui, cell, &format!("{}", day), ink);
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Left | Key::PageUp => self.step(-1),
            Key::Right | Key::PageDown => self.step(1),
            Key::Up => self.step(-12),
            Key::Down => self.step(12),
            Key::Home | Key::Char(b't') => *self = Calendar { size: self.size, ..Calendar::new() },
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        if self.button(0).contains(x, y) { *self = Calendar { size: self.size, ..Calendar::new() }; return Reply::Redraw; }
        if self.button(1).contains(x, y) { self.step(-1); return Reply::Redraw; }
        if self.button(2).contains(x, y) { self.step(1); return Reply::Redraw; }
        let Some(day) = self.day_at(x, y) else { return Reply::Idle; };
        self.chosen = Some((self.year, self.month, day));
        Reply::Redraw
    }

    fn wheel(&mut self, delta: i32) -> Reply { self.step(-delta.signum()); Reply::Redraw }

    fn tick(&mut self, _now_ms: u64) -> Reply {
        let now = local_time();
        if now.as_ref().map(|time| (time.minute, time.second)) == self.now.as_ref().map(|time| (time.minute, time.second)) {
            return Reply::Idle;
        }
        self.now = now;
        Reply::Redraw
    }
}
