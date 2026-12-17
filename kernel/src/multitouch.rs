//! Multi-touch contact tracking and the three-finger horizontal swipe gesture.
//!
//! The gesture is armed only after a HID report descriptor has declared a
//! multi-touch digitizer (contact ids, contact count and at least three
//! contacts). A plain mouse, an absolute tablet or the firmware GOP path never
//! promises a gesture.
//!
//! Three fingers have to move horizontally: a gesture commits at 80 px or at
//! 0.5 px/ms, but never with less than 40 px of movement. A lift before the
//! threshold cancels it. At most one workspace step is emitted per gesture;
//! a lift and a 200 ms cooldown are required before the next gesture, and
//! unplugging the device cancels everything immediately.

use crate::hid_report::{ReportLayout, TouchFrame, TouchGeometry, MAX_CONTACTS};

pub const SWIPE_COMMIT_PX: i32 = 80;
/// 0.5 px/ms == 500 px in 1000 ms.
pub const SWIPE_VELOCITY_PX_PER_S: i64 = 500;
pub const SWIPE_MIN_PX: i32 = 40;
pub const GESTURE_COOLDOWN_MS: u64 = 200;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Swipe {
    /// Finger moved left: the next workspace.
    Next,
    /// Finger moved right: the previous workspace.
    Previous,
}

#[derive(Clone, Copy)]
struct Contact {
    id: u8,
    x: i32,
    y: i32,
}

impl Contact {
    const EMPTY: Contact = Contact { id: 0, x: 0, y: 0 };
}

pub struct Gesture {
    available: bool,
    width: i32,
    height: i32,
    x_min: i32,
    x_max: i32,
    y_min: i32,
    y_max: i32,
    contacts: [Contact; MAX_CONTACTS],
    contact_count: usize,
    tracking: bool,
    committed: bool,
    latched: bool,
    start_x: i32,
    start_y: i32,
    start_ms: u64,
    cooldown_until: u64,
    reports: u32,
    gestures: u32,
}

impl Gesture {
    pub const fn new() -> Self {
        Gesture {
            available: false,
            width: 0,
            height: 0,
            x_min: 0,
            x_max: 0,
            y_min: 0,
            y_max: 0,
            contacts: [Contact::EMPTY; MAX_CONTACTS],
            contact_count: 0,
            tracking: false,
            committed: false,
            latched: false,
            start_x: 0,
            start_y: 0,
            start_ms: 0,
            cooldown_until: 0,
            reports: 0,
            gestures: 0,
        }
    }

    /// Arm the gesture from a parsed descriptor. Returns false and stays
    /// disarmed for a pointer, a single-touch digitizer or any descriptor that
    /// does not declare multi-touch.
    pub fn attach(&mut self, layout: &ReportLayout, width: i32, height: i32) -> bool {
        self.attach_geometry(&layout.geometry(), width, height)
    }

    /// Arm from the geometry the xHCI driver keeps for the attached touch
    /// device. A geometry without `multi_touch` never arms the gesture.
    pub fn attach_geometry(&mut self, geometry: &TouchGeometry, width: i32, height: i32) -> bool {
        self.reset();
        if !geometry.multi_touch {
            return false;
        }
        if width <= 1 || height <= 1 || geometry.x_max <= geometry.x_min || geometry.y_max <= geometry.y_min {
            return false;
        }
        self.width = width;
        self.height = height;
        self.x_min = geometry.x_min;
        self.x_max = geometry.x_max;
        self.y_min = geometry.y_min;
        self.y_max = geometry.y_max;
        self.available = true;
        true
    }

    /// Change the surface size after a mode or scale change; contacts are
    /// cleared and an active gesture is cancelled.
    pub fn resize(&mut self, width: i32, height: i32) {
        if width <= 1 || height <= 1 {
            return;
        }
        self.width = width;
        self.height = height;
        self.cancel();
    }

    /// Unplug cancels capture and any gesture in progress. A new device has to
    /// report multi-touch again before this gesture can be armed.
    pub fn detach(&mut self) {
        self.reset();
    }

    fn reset(&mut self) {
        self.available = false;
        self.contacts = [Contact::EMPTY; MAX_CONTACTS];
        self.contact_count = 0;
        self.tracking = false;
        self.committed = false;
        self.latched = false;
        self.cooldown_until = 0;
    }

    fn cancel(&mut self) {
        self.tracking = false;
        self.committed = false;
        self.latched = false;
        self.contacts = [Contact::EMPTY; MAX_CONTACTS];
        self.contact_count = 0;
    }

    pub fn available(&self) -> bool { self.available }
    pub fn tracking(&self) -> bool { self.tracking }
    pub fn gestures(&self) -> u32 { self.gestures }
    pub fn reports(&self) -> u32 { self.reports }
    pub fn contacts(&self) -> usize { self.contact_count }

    fn scale(value: i32, min: i32, max: i32, extent: i32) -> i32 {
        let span = (max as i64 - min as i64).max(1);
        let clamped = value.clamp(min, max) as i64 - min as i64;
        ((clamped * (extent.max(2) as i64 - 1)) / span) as i32
    }

    fn remove_contact(&mut self, id: u8) {
        let mut index = 0usize;
        while index < self.contact_count {
            if self.contacts[index].id == id {
                let mut shift = index;
                while shift + 1 < self.contact_count {
                    self.contacts[shift] = self.contacts[shift + 1];
                    shift += 1;
                }
                self.contact_count -= 1;
                return;
            }
            index += 1;
        }
    }

    fn put_contact(&mut self, contact: Contact) {
        let mut index = 0usize;
        while index < self.contact_count {
            if self.contacts[index].id == contact.id {
                self.contacts[index] = contact;
                return;
            }
            index += 1;
        }
        if self.contact_count < MAX_CONTACTS {
            self.contacts[self.contact_count] = contact;
            self.contact_count += 1;
        }
    }

    fn centroid(&self) -> (i32, i32) {
        if self.contact_count == 0 {
            return (0, 0);
        }
        let mut sx = 0i64;
        let mut sy = 0i64;
        for contact in self.contacts[..self.contact_count].iter() {
            sx += contact.x as i64;
            sy += contact.y as i64;
        }
        let count = self.contact_count as i64;
        ((sx / count) as i32, (sy / count) as i32)
    }

    fn integrate(&mut self, frame: &TouchFrame) {
        if frame.len == 1 && frame.count > 1 {
            let contact = frame.contacts[0];
            let scaled = Contact {
                id: contact.id,
                x: Self::scale(contact.x, self.x_min, self.x_max, self.width),
                y: Self::scale(contact.y, self.y_min, self.y_max, self.height),
            };
            if contact.down {
                self.put_contact(scaled);
            } else {
                self.remove_contact(contact.id);
            }
            return;
        }
        // A full frame replaces the active contact set.
        let mut kept = [Contact::EMPTY; MAX_CONTACTS];
        let mut count = 0usize;
        for contact in frame.contacts[..frame.len.min(MAX_CONTACTS)].iter() {
            if !contact.down {
                continue;
            }
            if count < MAX_CONTACTS {
                kept[count] = Contact {
                    id: contact.id,
                    x: Self::scale(contact.x, self.x_min, self.x_max, self.width),
                    y: Self::scale(contact.y, self.y_min, self.y_max, self.height),
                };
                count += 1;
            }
        }
        self.contacts = kept;
        self.contact_count = count;
    }

    /// Feed one decoded touch report at `now_ms` on the same monotonic clock.
    /// Returns a swipe only on the report that crosses the commit threshold.
    pub fn feed(&mut self, frame: &TouchFrame, now_ms: u64) -> Option<Swipe> {
        if !self.available {
            return None;
        }
        self.reports = self.reports.saturating_add(1);
        self.integrate(frame);
        let active = self.contact_count;
        if active != 3 {
            if self.tracking {
                self.tracking = false;
                self.committed = false;
                self.cooldown_until = now_ms.saturating_add(GESTURE_COOLDOWN_MS);
            }
            if active == 0 {
                self.latched = false;
            }
            return None;
        }
        if self.latched {
            return None;
        }
        if now_ms < self.cooldown_until {
            return None;
        }
        let (cx, cy) = self.centroid();
        if !self.tracking {
            self.tracking = true;
            self.committed = false;
            self.start_x = cx;
            self.start_y = cy;
            self.start_ms = now_ms;
            return None;
        }
        let dx = cx - self.start_x;
        let dy = cy - self.start_y;
        let abs_x = dx.abs();
        if abs_x < SWIPE_MIN_PX || dy.abs() > abs_x {
            return None;
        }
        let elapsed = now_ms.saturating_sub(self.start_ms);
        let fast = elapsed > 0
            && (abs_x as i64) * 1000 >= SWIPE_VELOCITY_PX_PER_S * (elapsed as i64);
        if abs_x >= SWIPE_COMMIT_PX || fast {
            if self.committed {
                return None;
            }
            self.committed = true;
            self.latched = true;
            self.gestures = self.gestures.saturating_add(1);
            return Some(if dx < 0 { Swipe::Next } else { Swipe::Previous });
        }
        None
    }
}
