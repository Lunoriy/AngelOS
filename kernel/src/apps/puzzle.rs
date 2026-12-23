//! 2048: slide equal tiles together.

use alloc::format;
use alloc::string::String;

use super::{Key, Random, Reply, WindowApp};
use crate::gfx::icons::Icon;
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

type Board = [[u8; 4]; 4];

pub struct Puzzle {
    random: Random,
    /// Powers of two; zero is empty.
    board: Board,
    score: u32,
    best: u32,
    undo: Option<(Board, u32)>,
    size: (i32, i32),
    grab: Option<(i32, i32)>,
}

/// Slide one row to the left. Returns the points won.
fn slide(row: &mut [u8; 4]) -> u32 {
    let (mut out, mut length, mut points, mut merged) = ([0u8; 4], 0, 0, false);
    for value in row.iter().copied().filter(|value| *value > 0) {
        if length > 0 && !merged && out[length - 1] == value {
            out[length - 1] += 1;
            points += 1 << out[length - 1];
            merged = true;
        } else {
            out[length] = value;
            length += 1;
            merged = false;
        }
    }
    *row = out;
    points
}

fn turned(board: &Board) -> Board {
    let mut out = [[0; 4]; 4];
    for y in 0..4 { for x in 0..4 { out[x][3 - y] = board[y][x]; } }
    out
}

/// Move the board: 0 left, 1 down, 2 right, 3 up.
fn moved(board: &Board, turns: usize) -> (Board, u32) {
    let mut next = *board;
    for _ in 0..turns { next = turned(&next); }
    let points = next.iter_mut().map(slide).sum();
    for _ in 0..(4 - turns) % 4 { next = turned(&next); }
    (next, points)
}

impl Puzzle {
    pub fn new(seed: u64) -> Self {
        let mut game = Self { random: Random::new(seed), board: [[0; 4]; 4], score: 0, best: 0, undo: None,
            size: (0, 0), grab: None };
        game.restart();
        game
    }

    fn restart(&mut self) {
        self.board = [[0; 4]; 4];
        self.score = 0;
        self.undo = None;
        self.spawn();
        self.spawn();
    }

    fn spawn(&mut self) {
        let free = self.board.iter().flatten().filter(|value| **value == 0).count();
        if free == 0 { return; }
        let chosen = self.random.below(free);
        let value = if self.random.below(10) == 0 { 2 } else { 1 };
        if let Some(cell) = self.board.iter_mut().flatten().filter(|value| **value == 0).nth(chosen) { *cell = value; }
    }

    fn play(&mut self, turns: usize) -> Reply {
        let (next, points) = moved(&self.board, turns);
        if next == self.board { return Reply::Idle; }
        self.undo = Some((self.board, self.score));
        self.board = next;
        self.score += points;
        self.best = self.best.max(self.score);
        self.spawn();
        Reply::Redraw
    }

    fn stuck(&self) -> bool { (0..4).all(|turns| moved(&self.board, turns).0 == self.board) }

    fn button(&self, index: i32) -> Rect { Rect::new(self.size.0 - 16 - 44 * (2 - index) + 4, 20, 40, 40) }

    fn step_back(&mut self) -> Reply {
        let Some((board, score)) = self.undo.take() else { return Reply::Idle; };
        self.board = board;
        self.score = score;
        Reply::Redraw
    }
}

impl WindowApp for Puzzle {
    fn title(&self) -> String { String::from("2048") }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let small = font::small();
        for (index, (name, value)) in [("SCORE", self.score), ("BEST", self.best)].into_iter().enumerate() {
            let card = Rect::new(16 + index as i32 * 124, 14, 116, 54);
            widgets::card(surface, card, Look::Normal);
            widgets::label(surface, small, Rect::new(card.x, card.y + 4, card.width, 18), name, tokens::SECONDARY);
            widgets::label(surface, font::title(), Rect::new(card.x, card.y + 22, card.width, 28), &format!("{}", value), tokens::PRIMARY);
        }
        widgets::icon_button(surface, self.button(0), Icon::ChevronLeft, "", Look::Normal);
        widgets::icon_button(surface, self.button(1), Icon::Refresh, "", Look::Normal);
        let side = (surface.width - 32).min(surface.height - 100);
        let board = Rect::new((surface.width - side) / 2, 84 + (surface.height - 100 - side) / 2, side, side);
        surface.fill_round_rect(board, 14, tokens::FIELD);
        let gap = 10;
        let cell = (side - 5 * gap) / 4;
        for y in 0..4 {
            for x in 0..4 {
                let value = self.board[y][x];
                let rect = Rect::new(board.x + gap + x as i32 * (cell + gap), board.y + gap + y as i32 * (cell + gap), cell, cell);
                if value == 0 {
                    surface.fill_round_rect(rect, 8, 0x0EFF_FFFF);
                    continue;
                }
                // Tiles get lighter up to 2048.
                let shade = (0x2A + value.min(11) as u32 * 0x13).min(0xF6);
                surface.fill_round_rect(rect, 8, 0xFF00_0000 | shade << 16 | shade << 8 | shade);
                let text = format!("{}", 1u32 << value);
                let face = if font::big().text_width(&text) < cell - 12 { font::big() } else { font::title() };
                widgets::label(surface, face, rect, &text, if shade > 0x88 { tokens::BASE } else { tokens::PRIMARY });
            }
        }
        if self.stuck() {
            surface.fill_round_rect(board, 14, 0xD000_0000);
            widgets::label(surface, font::big(), Rect::new(board.x, board.y, board.width, board.height - 40), "Game over", tokens::PRIMARY);
            widgets::label(surface, font::ui(), Rect::new(board.x, board.y + 40, board.width, board.height), "Press N for a new game", tokens::SECONDARY);
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Left | Key::Char(b'a') => self.play(0),
            Key::Down | Key::Char(b's') => self.play(1),
            Key::Right | Key::Char(b'd') => self.play(2),
            Key::Up | Key::Char(b'w') => self.play(3),
            Key::Char(b'n') => { self.restart(); Reply::Redraw }
            Key::Char(b'u') | Key::Backspace => self.step_back(),
            _ => Reply::Idle,
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        if self.button(0).contains(x, y) { return self.step_back(); }
        if self.button(1).contains(x, y) { self.restart(); return Reply::Redraw; }
        self.grab = (y > 84).then_some((x, y));
        Reply::Idle
    }

    fn drag(&mut self, x: i32, y: i32) -> Reply {
        let Some((from_x, from_y)) = self.grab else { return Reply::Idle; };
        let (dx, dy) = (x - from_x, y - from_y);
        if dx.abs().max(dy.abs()) < 48 { return Reply::Idle; }
        self.grab = None;
        self.play(if dx.abs() > dy.abs() { if dx < 0 { 0 } else { 2 } } else if dy > 0 { 1 } else { 3 })
    }

    fn release(&mut self) -> Reply { self.grab = None; Reply::Idle }
}
