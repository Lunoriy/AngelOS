//! Small session notification broker for trusted kernel UI events.

use crate::sync::SpinLock;

struct State { enabled: bool, latest: Option<&'static str> }
static STATE: SpinLock<State> = SpinLock::new(State { enabled: true, latest: None });

pub fn enabled() -> bool { STATE.lock().enabled }

pub fn latest() -> Option<&'static str> { STATE.lock().latest }

pub fn set_enabled(enabled: bool) {
    let mut state = STATE.lock();
    state.enabled = enabled;
    if !enabled { state.latest = None; }
}

pub fn reset() {
    let mut state = STATE.lock();
    state.enabled = true;
    state.latest = None;
}

pub fn post(message: &'static str) {
    let mut state = STATE.lock();
    if state.enabled { state.latest = Some(message); }
}
