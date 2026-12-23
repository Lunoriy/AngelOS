//! Calculator: a full expression with precedence, exact to twelve decimals.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Key, Reply, WindowApp};
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

/// Fixed point: twelve decimal places in an `i128`.
const ONE: i128 = 1_000_000_000_000;
const DECIMALS: usize = 12;
const MAX_INPUT: usize = 48;
/// Deepest nesting of parentheses.
const MAX_DEPTH: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault { Syntax, Zero, Range }

impl Fault {
    fn text(self) -> &'static str {
        match self {
            Fault::Syntax => "Incomplete",
            Fault::Zero => "Cannot divide by zero",
            Fault::Range => "Too large",
        }
    }
}

struct Parser<'a> { text: &'a [u8], at: usize, depth: usize }

impl Parser<'_> {
    fn peek(&self) -> Option<u8> { self.text.get(self.at).copied() }

    fn sum(&mut self) -> Result<i128, Fault> {
        let mut value = self.product()?;
        while let Some(sign @ (b'+' | b'-')) = self.peek() {
            self.at += 1;
            let right = self.product()?;
            value = if sign == b'+' { value.checked_add(right) } else { value.checked_sub(right) }
                .ok_or(Fault::Range)?;
        }
        Ok(value)
    }

    fn product(&mut self) -> Result<i128, Fault> {
        let mut value = self.factor()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.at += 1;
                    value = value.checked_mul(self.factor()?).ok_or(Fault::Range)? / ONE;
                }
                Some(b'/') => {
                    self.at += 1;
                    let right = self.factor()?;
                    if right == 0 { return Err(Fault::Zero); }
                    value = value.checked_mul(ONE).ok_or(Fault::Range)? / right;
                }
                // `2(3+4)` multiplies.
                Some(b'(') => value = value.checked_mul(self.factor()?).ok_or(Fault::Range)? / ONE,
                _ => return Ok(value),
            }
        }
    }

    fn factor(&mut self) -> Result<i128, Fault> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { return Err(Fault::Range); }
        let mut value = match self.peek().ok_or(Fault::Syntax)? {
            b'-' => { self.at += 1; -self.factor()? }
            b'r' => { self.at += 1; root(self.factor()?)? }
            b'(' => {
                self.at += 1;
                let value = self.sum()?;
                if self.peek() == Some(b')') { self.at += 1; }
                else if self.peek().is_some() { return Err(Fault::Syntax); }
                value
            }
            _ => self.number()?,
        };
        self.depth -= 1;
        while self.peek() == Some(b'%') { self.at += 1; value /= 100; }
        Ok(value)
    }

    fn number(&mut self) -> Result<i128, Fault> {
        let (mut value, mut scale, mut digits) = (0i128, 0i128, 0);
        while let Some(byte) = self.peek() {
            match byte {
                b'0'..=b'9' => {
                    let digit = (byte - b'0') as i128;
                    if scale == 0 {
                        value = value.checked_mul(10).and_then(|value| value.checked_add(digit * ONE)).ok_or(Fault::Range)?;
                    } else {
                        scale /= 10;
                        value += digit * scale;
                        // Past the last place further digits are cut.
                        if scale == 0 { scale = 1; }
                    }
                    digits += 1;
                }
                b'.' if scale == 0 => scale = ONE,
                _ => break,
            }
            self.at += 1;
        }
        if digits == 0 { Err(Fault::Syntax) } else { Ok(value) }
    }
}

/// Square root by Newton's method on the scaled integer.
fn root(value: i128) -> Result<i128, Fault> {
    if value < 0 { return Err(Fault::Range); }
    let target = value.checked_mul(ONE).ok_or(Fault::Range)?;
    if target == 0 { return Ok(0); }
    let mut guess = 1i128 << ((128 - target.leading_zeros()) / 2 + 1);
    loop {
        let next = (guess + target / guess) / 2;
        if next >= guess { return Ok(guess); }
        guess = next;
    }
}

fn evaluate(text: &str) -> Result<i128, Fault> {
    let mut parser = Parser { text: text.as_bytes(), at: 0, depth: 0 };
    let value = parser.sum()?;
    if parser.at < text.len() { Err(Fault::Syntax) } else { Ok(value) }
}

fn number_text(value: i128) -> String {
    let magnitude = value.unsigned_abs();
    let mut text = format!("{}{}", if value < 0 { "-" } else { "" }, magnitude / ONE as u128);
    let part = magnitude % ONE as u128;
    if part > 0 {
        let digits = format!("{:0width$}", part, width = DECIMALS);
        text.push('.');
        text.push_str(digits.trim_end_matches('0'));
    }
    text
}

/// The expression as the display shows it.
fn pretty(text: &str) -> String {
    let mut out = String::new();
    for character in text.chars() {
        match character {
            '+' | '-' | '*' | '/' => { out.push(' '); out.push(character); out.push(' '); }
            'r' => out.push_str("sqrt "),
            _ => out.push(character),
        }
    }
    out
}

/// Keypad, row by row. `C` clears, `<` deletes one, `=` evaluates.
const KEYS: [[u8; 4]; 6] = [
    [b'C', b'(', b')', b'<'],
    [b'r', b'%', b'n', b'/'],
    [b'7', b'8', b'9', b'*'],
    [b'4', b'5', b'6', b'-'],
    [b'1', b'2', b'3', b'+'],
    [b'0', b'.', b'h', b'='],
];

pub struct Calculator {
    input: String,
    fault: Option<Fault>,
    /// The input is a result: a digit starts a new number, an operator goes on.
    fresh: bool,
    history: Vec<(String, String)>,
    pressed: Option<(usize, usize)>,
    size: (i32, i32),
}

impl Calculator {
    pub fn new() -> Self {
        Self { input: String::new(), fault: None, fresh: false, history: Vec::new(), pressed: None, size: (0, 0) }
    }

    fn enter(&mut self, key: u8) {
        self.fault = None;
        match key {
            b'C' => { if self.input.is_empty() { self.history.clear(); } self.input.clear(); self.fresh = false; }
            b'<' => { self.input.pop(); self.fresh = false; }
            b'=' => match evaluate(&self.input) {
                Ok(value) => {
                    let result = number_text(value);
                    if result != self.input {
                        self.history.push((core::mem::take(&mut self.input), result.clone()));
                        if self.history.len() > 12 { self.history.remove(0); }
                    }
                    self.input = result;
                    self.fresh = true;
                }
                Err(fault) => if !self.input.is_empty() { self.fault = Some(fault) },
            },
            // The last result again.
            b'h' => if let Some((_, result)) = self.history.last() {
                if self.fresh { self.input.clear(); }
                if self.input.len() + result.len() <= MAX_INPUT { self.input.push_str(result); }
                self.fresh = false;
            },
            b'n' => {
                if self.input.starts_with("-(") && self.input.ends_with(')') {
                    self.input = String::from(&self.input[2..self.input.len() - 1]);
                } else if !self.input.is_empty() {
                    self.input = format!("-({})", self.input);
                }
            }
            _ => {
                if self.fresh && matches!(key, b'0'..=b'9' | b'.' | b'(' | b'r') { self.input.clear(); }
                self.fresh = false;
                if self.input.len() < MAX_INPUT { self.input.push(key as char); }
            }
        }
    }

    fn keypad(&self) -> Rect {
        let height = (self.size.1 * 58 / 100).clamp(240, 420);
        Rect::new(12, self.size.1 - height - 12, self.size.0 - 24, height)
    }

    fn cell(pad: Rect, row: usize, column: usize) -> Rect {
        let (rows, columns) = (KEYS.len() as i32, 4);
        let left = pad.x + (pad.width + 8) * column as i32 / columns;
        let top = pad.y + (pad.height + 8) * row as i32 / rows;
        let right = pad.x + (pad.width + 8) * (column as i32 + 1) / columns - 8;
        let bottom = pad.y + (pad.height + 8) * (row as i32 + 1) / rows - 8;
        Rect::new(left, top, right - left, bottom - top)
    }
}

impl WindowApp for Calculator {
    fn title(&self) -> String { String::from("Calculator") }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let pad = self.keypad();
        let screen = Rect::new(12, 12, surface.width - 24, pad.y - 24);
        surface.fill_round_rect(screen, tokens::CARD_RADIUS, tokens::FIELD);
        widgets::outline(surface, screen, tokens::CARD_RADIUS, tokens::HAIRLINE);
        let text = pretty(&self.input);
        let shown = if text.is_empty() { "0" } else { text.as_str() };
        // Step down to a smaller face before the start of the input is cut.
        let face = [font::big(), font::title(), font::ui()].into_iter()
            .find(|face| face.text_width(shown) <= screen.width - 32).unwrap_or(font::ui());
        let clip = Rect::new(screen.x + 14, screen.y, screen.width - 28, screen.height);
        let baseline = screen.bottom() - 40;
        font::draw_clipped(surface, face, screen.right() - 16 - face.text_width(shown),
            baseline - face.height, shown, tokens::PRIMARY, clip);
        let preview = match (self.fault, evaluate(&self.input)) {
            (Some(fault), _) => String::from(fault.text()),
            (None, Ok(value)) if !self.fresh && self.input.bytes().any(|byte| !byte.is_ascii_digit() && byte != b'.') =>
                format!("= {}", number_text(value)),
            _ => String::new(),
        };
        font::draw_right(surface, font::ui(), screen.right() - 16, baseline + 6, &preview, tokens::SECONDARY);
        let mut y = baseline - font::BIG_LINE - 22;
        for (expression, result) in self.history.iter().rev() {
            if y < screen.y + 6 { break; }
            let line = format!("{} = {}", pretty(expression), result);
            font::draw_right(surface, font::small(), screen.right() - 16, y,
                &font::fit(font::small(), &line, screen.width - 32), tokens::DISABLED);
            y -= 20;
        }
        for (row, keys) in KEYS.iter().enumerate() {
            for (column, key) in keys.iter().enumerate() {
                let rect = Self::cell(pad, row, column);
                let look = if self.pressed == Some((row, column)) { Look::Focused }
                    else if *key == b'=' { Look::Active } else { Look::Normal };
                let digit = key.is_ascii_digit() || *key == b'.';
                if digit || look != Look::Normal { widgets::card(surface, rect, look); }
                else { surface.fill_round_rect(rect, tokens::CARD_RADIUS, 0x0CFF_FFFF); }
                let single = [*key];
                let label = match key {
                    b'r' => "sqrt", b'n' => "+/-", b'<' => "Del", b'h' => "Ans",
                    _ => core::str::from_utf8(&single).unwrap_or("?"),
                };
                let ink = if look == Look::Active { tokens::BASE } else if digit { tokens::PRIMARY } else { tokens::SECONDARY };
                widgets::label(surface, if label.len() == 1 { font::title() } else { font::ui() }, rect, label, ink);
            }
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Char(byte @ (b'0'..=b'9' | b'.' | b'+' | b'-' | b'*' | b'/' | b'(' | b')' | b'%' | b'=' | b'r')) => self.enter(byte),
            Key::Char(b',') => self.enter(b'.'),
            Key::Char(b'x') => self.enter(b'*'),
            Key::Enter => self.enter(b'='),
            Key::Backspace => self.enter(b'<'),
            Key::Escape | Key::Delete | Key::Char(b'c') => self.enter(b'C'),
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        let pad = self.keypad();
        for row in 0..KEYS.len() {
            for column in 0..4 {
                if Self::cell(pad, row, column).contains(x, y) {
                    self.pressed = Some((row, column));
                    self.enter(KEYS[row][column]);
                    return Reply::Redraw;
                }
            }
        }
        Reply::Idle
    }

    fn release(&mut self) -> Reply { Reply::redraw(self.pressed.take().is_some()) }
}
