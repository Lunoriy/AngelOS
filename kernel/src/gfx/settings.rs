use super::{tokens, widget, Rect, Surface};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Values {
    pub opacity_pct: u8,
    pub blur_px: u8,
    pub floating_radius_px: u8,
    pub inner_gap_px: u8,
    pub outer_gap_px: u8,
}

impl Default for Values {
    fn default() -> Self {
        Self { opacity_pct: 88, blur_px: 24, floating_radius_px: 12,
            inner_gap_px: 0, outer_gap_px: 0 }
    }
}

impl Values {
    pub fn valid(self) -> bool {
        (80..=100).contains(&self.opacity_pct) && self.blur_px <= 24
            && self.floating_radius_px <= 16 && self.inner_gap_px <= 16
            && self.outer_gap_px <= 16 && self.inner_gap_px % 2 == 0
            && self.outer_gap_px % 2 == 0
    }

    pub fn alpha(self) -> u8 {
        ((self.opacity_pct as u16 * 255 + 50) / 100) as u8
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { None, Changed, Applied, Cancelled }

pub struct Panel {
    committed: Values,
    preview: Values,
    selected: usize,
}

impl Panel {
    pub fn new(values: Values) -> Self {
        Self { committed: values, preview: values, selected: 0 }
    }

    pub fn committed(&self) -> Values { self.committed }
    pub fn preview(&self) -> Values { self.preview }

    pub fn rollback(&mut self) -> Values {
        self.preview = self.committed;
        self.preview
    }

    pub fn reject_preview(&mut self) { self.preview = self.committed; }

    pub fn key(&mut self, byte: u8) -> Action {
        match byte {
            0x1b => { self.rollback(); Action::Cancelled }
            0x09 => { self.selected = (self.selected + 1) % 5; Action::None }
            b'+' | b'=' => self.adjust(1),
            b'-' => self.adjust(-1),
            b'\r' | b'\n' => {
                self.committed = self.preview;
                Action::Applied
            }
            b'c' | b'C' => { self.rollback(); Action::Cancelled }
            _ => Action::None,
        }
    }

    pub fn arrow(&mut self, code: u8) -> Action {
        match code {
            b'A' => { self.selected = self.selected.saturating_sub(1); Action::None }
            b'B' => { self.selected = (self.selected + 1).min(4); Action::None }
            b'C' => self.adjust(1),
            b'D' => self.adjust(-1),
            _ => Action::None,
        }
    }

    fn adjust(&mut self, direction: i32) -> Action {
        let mut next = self.preview;
        let (field, low, high, step) = match self.selected {
            0 => (&mut next.opacity_pct, 80, 100, 1),
            1 => (&mut next.blur_px, 0, 24, 1),
            2 => (&mut next.floating_radius_px, 0, 16, 1),
            3 => (&mut next.inner_gap_px, 0, 16, 2),
            _ => (&mut next.outer_gap_px, 0, 16, 2),
        };
        *field = (*field as i32 + direction * step).clamp(low, high) as u8;
        if next != self.preview { self.preview = next; Action::Changed }
        else { Action::None }
    }

    pub fn click(&mut self, rect: Rect, x: i32, y: i32) -> Action {
        let local_x = x - rect.x;
        let local_y = y - rect.y;
        if local_x < 0 || local_x >= rect.width || local_y < 0 || local_y >= rect.height {
            return Action::None;
        }
        if local_y >= rect.height - 48 {
            if local_x < rect.width / 2 {
                self.committed = self.preview;
                return Action::Applied;
            }
            self.rollback();
            return Action::Cancelled;
        }
        if (72..=296).contains(&local_y) {
            self.selected = ((local_y - 72) / 44).min(4) as usize;
            if local_x > rect.width - 92 { return self.adjust(1); }
            if local_x > rect.width - 148 { return self.adjust(-1); }
        }
        Action::None
    }

    pub fn paint(&self, surface: &mut Surface) {
        widget::glass(surface, self.preview.floating_radius_px as i32,
            self.preview.alpha());
        surface.fill_rect(Rect::new(0, 0, surface.width, 28), tokens::TOPBAR);
        widget::text(surface, 16, 6, "Settings", tokens::PRIMARY);
        widget::text(surface, 24, 40, "Desktop appearance", tokens::PRIMARY);
        let values = [self.preview.opacity_pct, self.preview.blur_px,
            self.preview.floating_radius_px, self.preview.inner_gap_px,
            self.preview.outer_gap_px];
        let labels = ["Opacity", "Blur", "Float radius", "Inner gap", "Outer gap"];
        for index in 0..5 {
            let y = 76 + index as i32 * 44;
            if index == self.selected {
                surface.fill_rect(Rect::new(16, y - 4, surface.width - 32, 28),
                    tokens::SELECTION);
            }
            widget::text(surface, 24, y, labels[index], tokens::PRIMARY);
            widget::text(surface, surface.width - 144, y, "-", tokens::PRIMARY);
            let mut digits = [b'0'; 3];
            let value = values[index];
            digits[0] = b'0' + value / 100;
            digits[1] = b'0' + (value / 10) % 10;
            digits[2] = b'0' + value % 10;
            let text = core::str::from_utf8(&digits).unwrap_or("000");
            widget::text(surface, surface.width - 112, y, text, tokens::SECONDARY);
            widget::text(surface, surface.width - 64, y, "+", tokens::PRIMARY);
        }
        widget::text(surface, 24, surface.height - 82,
            "Arrows: change   Enter: apply for session", tokens::SECONDARY);
        widget::text(surface, 24, surface.height - 56,
            "Apply (session)", tokens::PRIMARY);
        widget::text(surface, surface.width / 2 + 16, surface.height - 56,
            "Cancel", tokens::PRIMARY);
        surface.fill_rect(Rect::new(0, 0, surface.width, 1), tokens::FOCUS);
    }
}
