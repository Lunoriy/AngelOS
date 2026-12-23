//! Small session notification broker for trusted kernel UI events.

use crate::gfx::wm::NOTES;
use crate::sync::SpinLock;

struct State {
    enabled: bool,
    /// Newest first.
    notes: [Option<&'static str>; NOTES],
    /// Grows with every accepted message, so a reader sees a repeated text.
    sequence: u64,
}

static STATE: SpinLock<State> = SpinLock::new(State { enabled: true, notes: [None; NOTES], sequence: 0 });

pub fn enabled() -> bool { STATE.lock().enabled }

/// The newest messages, newest first.
pub fn recent() -> [Option<&'static str>; NOTES] { STATE.lock().notes }

/// Number of messages accepted so far.
pub fn sequence() -> u64 { STATE.lock().sequence }

pub fn set_enabled(enabled: bool) { STATE.lock().enabled = enabled; }

pub fn clear() { STATE.lock().notes = [None; NOTES]; }

pub fn reset() {
    let mut state = STATE.lock();
    state.enabled = true;
    state.notes = [None; NOTES];
}

pub fn post(message: &'static str) {
    let mut state = STATE.lock();
    if !state.enabled { return; }
    if state.notes[0] != Some(message) {
        state.notes.rotate_right(1);
        state.notes[0] = Some(message);
    }
    state.sequence += 1;
}
