//! Snake on a grid that fits the window.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;

use super::{Key, Random, Reply, WindowApp};
use crate::gfx::widgets;
use crate::gfx::{font, tokens, Rect, Surface};

const COLUMNS: i32 = 28;
const ROWS: i32 = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Ready, Running, Paused, Over }

pub struct Snake {
    random: Random,
    body: VecDeque<(i32, i32)>,
    heading: (i32, i32),
    /// Turns typed faster than the snake moves.
    turns: VecDeque<(i32, i32)>,
    food: (i32, i32),
    phase: Phase,
    score: u32,
    best: u32,
    next_step: u64,
}

impl Snake {
    pub fn new(seed: u64) -> Self {
        let mut game = Self { random: Random::new(seed), body: VecDeque::new(), heading: (1, 0),
            turns: VecDeque::new(), food: (0, 0), phase: Phase::Ready, score: 0, best: 0, next_step: 0 };
        game.restart();
        game
    }

    fn restart(&mut self) {
        self.body = (0..4).map(|index| (COLUMNS / 2 - index, ROWS / 2)).collect();
        self.heading = (1, 0);
        self.turns.clear();
        self.score = 0;
        self.phase = Phase::Ready;
        self.feed();
    }

    fn feed(&mut self) {
        let free = (COLUMNS * ROWS) as usize - self.body.len();
        let chosen = self.random.below(free);
        let body = &self.body;
        if let Some(food) = (0..ROWS).flat_map(|y| (0..COLUMNS).map(move |x| (x, y)))
            .filter(|at| !body.contains(at)).nth(chosen) { self.food = food; }
    }

    /// Milliseconds per step; faster with every fifth bite.
    fn pace(&self) -> u64 { 150 - (self.score as u64 / 5 * 10).min(90) }

    fn step(&mut self) {
        if let Some(turn) = self.turns.pop_front() { self.heading = turn; }
        let (x, y) = self.body[0];
        let head = (x + self.heading.0, y + self.heading.1);
        let eats = head == self.food;
        let tail = self.body[self.body.len() - 1];
        let bites = self.body.contains(&head) && (eats || head != tail);
        if bites || head.0 < 0 || head.1 < 0 || head.0 >= COLUMNS || head.1 >= ROWS {
            self.phase = Phase::Over;
            return;
        }
        self.body.push_front(head);
        if eats {
            self.score += 1;
            self.best = self.best.max(self.score);
            if self.body.len() as i32 == COLUMNS * ROWS { self.phase = Phase::Over; return; }
            self.feed();
        } else {
            self.body.pop_back();
        }
    }

    fn turn(&mut self, heading: (i32, i32)) {
        let last = self.turns.back().copied().unwrap_or(self.heading);
        if heading != last && (heading.0 + last.0, heading.1 + last.1) != (0, 0) && self.turns.len() < 3 {
            self.turns.push_back(heading);
        }
        if matches!(self.phase, Phase::Ready | Phase::Paused) { self.phase = Phase::Running; }
    }
}

impl WindowApp for Snake {
    fn title(&self) -> String { String::from("Snake") }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        font::draw(surface, font::title(), 20, 11, &format!("{}", self.score), tokens::PRIMARY);
        font::draw_right(surface, font::ui(), surface.width - 20, 14, &format!("Best {}", self.best), tokens::SECONDARY);
        let cell = ((surface.width - 32) / COLUMNS).min((surface.height - 68) / ROWS).max(6);
        let field = Rect::new((surface.width - cell * COLUMNS) / 2, 52 + (surface.height - 68 - cell * ROWS) / 2,
            cell * COLUMNS, cell * ROWS);
        let frame = Rect::new(field.x - 4, field.y - 4, field.width + 8, field.height + 8);
        surface.fill_round_rect(frame, 10, tokens::FIELD);
        widgets::outline(surface, frame, 10, tokens::HAIRLINE);
        for y in 0..ROWS {
            for x in 0..COLUMNS {
                surface.fill_rect(Rect::new(field.x + x * cell + cell / 2, field.y + y * cell + cell / 2, 1, 1), 0x30FF_FFFF);
            }
        }
        let place = |at: (i32, i32), inset: i32| Rect::new(field.x + at.0 * cell + inset, field.y + at.1 * cell + inset,
            cell - 2 * inset, cell - 2 * inset);
        let food = place(self.food, 2);
        surface.fill_round_rect(food, food.width / 2, tokens::FOCUS);
        let length = self.body.len() as u32;
        for (index, at) in self.body.iter().enumerate().rev() {
            // The tail fades out.
            let shade = 0xF2 - 0x90 * index as u32 / length.max(1);
            surface.fill_round_rect(place(*at, 1), cell / 3, 0xFF00_0000 | shade << 16 | shade << 8 | shade);
        }
        let (x, y) = self.body[0];
        let eye = Rect::new(field.x + x * cell + cell / 2 - 1 + self.heading.0 * cell / 5,
            field.y + y * cell + cell / 2 - 1 + self.heading.1 * cell / 5, 3, 3);
        surface.fill_rect(eye, tokens::BASE);
        let (title, hint) = match self.phase {
            Phase::Ready => ("Snake", "Arrow keys start the game"),
            Phase::Paused => ("Paused", "Space or an arrow key goes on"),
            Phase::Over => ("Game over", "Enter starts again"),
            Phase::Running => return,
        };
        surface.fill_round_rect(frame, 10, 0xA800_0000);
        widgets::label(surface, font::big(), Rect::new(field.x, field.y, field.width, field.height - 40), title, tokens::PRIMARY);
        widgets::label(surface, font::ui(), Rect::new(field.x, field.y + 36, field.width, field.height), hint, tokens::SECONDARY);
    }

    fn key(&mut self, key: Key) -> Reply {
        if self.phase == Phase::Over {
            if matches!(key, Key::Enter | Key::Char(b' ' | b'n')) { self.restart(); return Reply::Redraw; }
            return Reply::Idle;
        }
        match key {
            Key::Up | Key::Char(b'w') => self.turn((0, -1)),
            Key::Down | Key::Char(b's') => self.turn((0, 1)),
            Key::Left | Key::Char(b'a') => self.turn((-1, 0)),
            Key::Right | Key::Char(b'd') => self.turn((1, 0)),
            Key::Char(b' ') | Key::Escape => self.phase = match self.phase {
                Phase::Running => Phase::Paused,
                _ => Phase::Running,
            },
            Key::Char(b'n') => self.restart(),
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn press(&mut self, _x: i32, _y: i32, _double: bool) -> Reply {
        match self.phase {
            Phase::Over => self.restart(),
            Phase::Running => self.phase = Phase::Paused,
            _ => self.phase = Phase::Running,
        }
        Reply::Redraw
    }

    fn tick(&mut self, now_ms: u64) -> Reply {
        if self.phase != Phase::Running || now_ms < self.next_step { return Reply::Idle; }
        self.next_step = now_ms + self.pace();
        self.step();
        Reply::Redraw
    }
}
