//! Minesweeper: the first click is always safe.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{Key, Random, Reply, WindowApp};
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

#[derive(Clone, Copy, Default)]
struct Cell { mine: bool, open: bool, flag: bool, near: u8 }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Ready, Running, Won, Lost }

const LEVELS: [(&str, i32, usize); 3] = [("Easy", 9, 10), ("Medium", 13, 28), ("Hard", 16, 48)];

pub struct Mines {
    random: Random,
    level: usize,
    side: i32,
    cells: Vec<Cell>,
    cursor: (i32, i32),
    phase: Phase,
    started: u64,
    seconds: u64,
    keyboard: bool,
    size: (i32, i32),
}

impl Mines {
    pub fn new(seed: u64) -> Self {
        let mut game = Self { random: Random::new(seed), level: 0, side: 0, cells: Vec::new(), cursor: (0, 0),
            phase: Phase::Ready, started: 0, seconds: 0, keyboard: false, size: (0, 0) };
        game.restart(0);
        game
    }

    fn restart(&mut self, level: usize) {
        self.level = level;
        self.side = LEVELS[level].1;
        self.cells = vec![Cell::default(); (self.side * self.side) as usize];
        self.cursor = (self.side / 2, self.side / 2);
        self.phase = Phase::Ready;
        self.seconds = 0;
    }

    fn at(&self, x: i32, y: i32) -> usize { (y * self.side + x) as usize }

    fn near(&self, x: i32, y: i32) -> impl Iterator<Item = (i32, i32)> {
        let side = self.side;
        (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
            .filter(move |at| *at != (x, y) && at.0 >= 0 && at.1 >= 0 && at.0 < side && at.1 < side)
    }

    /// Place the mines away from the first cell.
    fn lay(&mut self, x: i32, y: i32) {
        let mut left = LEVELS[self.level].2;
        while left > 0 {
            let index = self.random.below(self.cells.len());
            let (mx, my) = (index as i32 % self.side, index as i32 / self.side);
            if self.cells[index].mine || (mx - x).abs() <= 1 && (my - y).abs() <= 1 { continue; }
            self.cells[index].mine = true;
            left -= 1;
        }
        for cy in 0..self.side {
            for cx in 0..self.side {
                let count = self.near(cx, cy).filter(|(nx, ny)| self.cells[self.at(*nx, *ny)].mine).count();
                let index = self.at(cx, cy);
                self.cells[index].near = count as u8;
            }
        }
        self.phase = Phase::Running;
        self.started = crate::net::now_ms();
    }

    fn open(&mut self, x: i32, y: i32) {
        if matches!(self.phase, Phase::Won | Phase::Lost) { return; }
        if self.phase == Phase::Ready { self.lay(x, y); }
        let cell = self.cells[self.at(x, y)];
        if cell.flag { return; }
        let mut queue = Vec::new();
        if cell.open {
            // All mines around are marked: open the rest.
            let flags = self.near(x, y).filter(|(nx, ny)| self.cells[self.at(*nx, *ny)].flag).count();
            if flags == cell.near as usize { queue.extend(self.near(x, y)); }
        } else {
            queue.push((x, y));
        }
        while let Some((x, y)) = queue.pop() {
            let index = self.at(x, y);
            if self.cells[index].open || self.cells[index].flag { continue; }
            self.cells[index].open = true;
            if self.cells[index].mine { self.phase = Phase::Lost; return; }
            if self.cells[index].near == 0 { queue.extend(self.near(x, y)); }
        }
        if self.cells.iter().all(|cell| cell.open || cell.mine) {
            self.phase = Phase::Won;
            for cell in &mut self.cells { cell.flag = cell.mine; }
        }
    }

    fn flag(&mut self, x: i32, y: i32) {
        let index = self.at(x, y);
        if matches!(self.phase, Phase::Ready | Phase::Running) && !self.cells[index].open {
            self.cells[index].flag = !self.cells[index].flag;
        }
    }

    fn board(&self) -> (Rect, i32) {
        let cell = ((self.size.0 - 32).min(self.size.1 - 116) / self.side).max(12);
        let total = cell * self.side;
        (Rect::new((self.size.0 - total) / 2, 100 + (self.size.1 - 116 - total).max(0) / 2, total, total), cell)
    }

    fn hit(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let (board, cell) = self.board();
        board.contains(x, y).then(|| ((x - board.x) / cell, (y - board.y) / cell))
    }

    fn level_rect(&self, index: usize) -> Rect { Rect::new(16 + index as i32 * 92, 56, 86, 32) }
    fn restart_rect(&self) -> Rect { Rect::new(self.size.0 / 2 - 20, 8, 40, 40) }
}

impl WindowApp for Mines {
    fn title(&self) -> String { String::from("Minesweeper") }

    fn paint(&mut self, surface: &mut Surface, focused: bool) {
        self.size = (surface.width, surface.height);
        let flags = self.cells.iter().filter(|cell| cell.flag).count();
        icons::draw(surface, Icon::Flag, 20, 18, 20, tokens::SECONDARY);
        font::draw(surface, font::title(), 48, 13, &format!("{}", LEVELS[self.level].2 as i64 - flags as i64), tokens::PRIMARY);
        let time = format!("{}:{:02}", self.seconds / 60, self.seconds % 60);
        font::draw_right(surface, font::title(), surface.width - 20, 13, &time, tokens::PRIMARY);
        let restart = self.restart_rect();
        widgets::icon_button(surface, restart, Icon::Refresh, "", if self.phase == Phase::Lost { Look::Active } else { Look::Normal });
        for (index, (name, _, _)) in LEVELS.iter().enumerate() {
            widgets::button(surface, self.level_rect(index), name, if index == self.level { Look::Active } else { Look::Normal });
        }
        let note = match self.phase { Phase::Won => "Cleared!", Phase::Lost => "Boom. Try again", _ => "" };
        font::draw_right(surface, font::ui(), surface.width - 20, 60, note, tokens::PRIMARY);

        let (board, size) = self.board();
        for y in 0..self.side {
            for x in 0..self.side {
                let cell = self.cells[self.at(x, y)];
                let rect = Rect::new(board.x + x * size + 1, board.y + y * size + 1, size - 2, size - 2);
                let show_mine = cell.mine && self.phase == Phase::Lost;
                if cell.open || show_mine {
                    surface.fill_round_rect(rect, 4, if cell.open && cell.mine { tokens::PRIMARY } else { tokens::FIELD });
                } else {
                    surface.fill_round_rect(rect, 4, 0x38FF_FFFF);
                }
                if show_mine {
                    icons::centred(surface, Icon::Mines, rect, size * 6 / 10, if cell.open { tokens::BASE } else { tokens::SECONDARY });
                } else if cell.flag {
                    icons::centred(surface, Icon::Flag, rect, size * 6 / 10, tokens::PRIMARY);
                } else if cell.open && cell.near > 0 {
                    // One to three get brighter with the danger.
                    let ink = [0xFF90_9090, 0xFFC0_C0C0, tokens::FOCUS][(cell.near as usize - 1).min(2)];
                    widgets::label(surface, font::ui(), rect, &format!("{}", cell.near), ink);
                }
                if focused && self.keyboard && self.cursor == (x, y) { widgets::outline(surface, rect, 4, tokens::FOCUS); }
            }
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        self.keyboard = true;
        let (x, y) = self.cursor;
        match key {
            Key::Left => self.cursor.0 = (x - 1).max(0),
            Key::Right => self.cursor.0 = (x + 1).min(self.side - 1),
            Key::Up => self.cursor.1 = (y - 1).max(0),
            Key::Down => self.cursor.1 = (y + 1).min(self.side - 1),
            Key::Enter | Key::Char(b' ') => self.open(x, y),
            Key::Char(b'f') => self.flag(x, y),
            Key::Char(b'n') | Key::Function(2) => self.restart(self.level),
            Key::Char(digit @ b'1'..=b'3') => self.restart((digit - b'1') as usize),
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        self.keyboard = false;
        if self.restart_rect().contains(x, y) { self.restart(self.level); return Reply::Redraw; }
        for index in 0..LEVELS.len() {
            if self.level_rect(index).contains(x, y) { self.restart(index); return Reply::Redraw; }
        }
        let Some((cx, cy)) = self.hit(x, y) else { return Reply::Idle; };
        self.cursor = (cx, cy);
        self.open(cx, cy);
        Reply::Redraw
    }

    fn alternate(&mut self, x: i32, y: i32) -> Option<Reply> {
        let (cx, cy) = self.hit(x, y)?;
        self.flag(cx, cy);
        Some(Reply::Redraw)
    }

    fn tick(&mut self, now_ms: u64) -> Reply {
        if self.phase != Phase::Running { return Reply::Idle; }
        let seconds = now_ms.saturating_sub(self.started) / 1000;
        let changed = seconds != self.seconds;
        self.seconds = seconds;
        Reply::redraw(changed)
    }
}
