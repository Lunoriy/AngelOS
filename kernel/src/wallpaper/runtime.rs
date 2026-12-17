//! Single display owner for decoded wallpaper frames. A ring-3 process may
//! submit complete frames, but never receives a compositor or framebuffer
//! pointer. The shell thread alone presents them.

use super::video::{VideoError, VideoQueue, VideoStats};
use crate::{gfx, interrupts, process, smp, sync::SpinLock, user};

struct State {
    producer: u32,
    producer_thread: u64,
    epoch_ms: u64,
    queue: Option<VideoQueue>,
    failure: Option<&'static str>,
    fallback_pending: bool,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    producer: 0, producer_thread: 0, epoch_ms: 0, queue: None,
    failure: None, fallback_pending: false,
});

pub fn now_ms() -> u64 {
    let hz = interrupts::tick_hz().max(1) as u64;
    interrupts::ticks().saturating_mul(1000) / hz
}

/// Launch only after successful login and desktop surface creation.
pub fn start(mode: &str, budget_bytes: usize) -> bool {
    if !gfx::desktop::active() { return false; }
    let argument: &[u8] = match mode {
        "good" => b"good",
        "bad" => b"bad",
        "malformed" => b"malformed",
        "drop" => b"drop",
        "lowmem" => b"lowmem",
        "crash" => b"crash",
        _ => return false,
    };
    let Some(pid) = user::spawn_with_args("video_decoder", process::current_pid(),
        smp::current_index(), &[argument], &[]) else { return false; };
    let mut state = STATE.lock();
    state.producer = pid;
    state.producer_thread = process::thread_identity(pid).unwrap_or(0);
    state.epoch_ms = now_ms();
    // The syscall stages at most one 1280x800 ARGB frame before queueing it.
    // Reserve that 3.91 MiB inside the 24 MiB video budget.
    let ingress_bytes = super::video::MAX_WIDTH as usize
        * super::video::MAX_HEIGHT as usize * 4;
    state.queue = Some(VideoQueue::new(budget_bytes.saturating_sub(ingress_bytes)));
    state.failure = None;
    state.fallback_pending = false;
    true
}

pub fn submit(pid: u32, width: u32, height: u32, pts_ms: u64,
    pixels: &[u32]) -> Result<(), VideoError> {
    let mut state = STATE.lock();
    if !is_producer(&state, pid) {
        return Err(VideoError::MalformedFrame);
    }
    let Some(queue) = state.queue.as_mut() else { return Err(VideoError::MalformedFrame); };
    queue.submit(width, height, pts_ms, pixels)
}

pub fn authorized(pid: u32) -> bool {
    is_producer(&STATE.lock(), pid)
}

fn is_producer(state: &State, pid: u32) -> bool {
    pid != 0 && state.producer == pid && state.producer_thread != 0
        && process::thread_identity(pid) == Some(state.producer_thread)
}

pub fn fail(pid: u32, reason: &'static str) -> bool {
    let mut state = STATE.lock();
    if !is_producer(&state, pid) { return false; }
    if let Some(queue) = state.queue.as_mut() { queue.stop(); }
    state.failure = Some(reason);
    state.fallback_pending = true;
    true
}

/// Fault path only records a flag; the display owner releases frames later.
pub fn fault(pid: u32) {
    let mut state = STATE.lock();
    if is_producer(&state, pid) {
        state.failure = Some("decoder process fault");
        state.fallback_pending = true;
    }
}

pub fn pause() {
    let mut state = STATE.lock();
    let elapsed = now_ms().saturating_sub(state.epoch_ms);
    if let Some(queue) = state.queue.as_mut() { queue.pause(elapsed); }
}

pub fn resume() {
    let mut state = STATE.lock();
    let elapsed = now_ms().saturating_sub(state.epoch_ms);
    if let Some(queue) = state.queue.as_mut() { queue.resume(elapsed); }
}

pub fn stats() -> (VideoStats, bool, Option<&'static str>) {
    let state = STATE.lock();
    let stats = state.queue.as_ref().map(VideoQueue::stats).unwrap_or_default();
    let paused = state.queue.as_ref().is_some_and(VideoQueue::paused);
    (stats, paused, state.failure)
}

/// Called by the same thread that owns input and composition. Decoder failure
/// restores the still wallpaper; otherwise the last good frame stays visible.
pub fn poll() {
    if super::player::poll() {
        return;
    }
    let (frame, failure) = {
        let mut state = STATE.lock();
        let elapsed = now_ms().saturating_sub(state.epoch_ms);
        let failure = state.fallback_pending;
        state.fallback_pending = false;
        let frame = if failure {
            if let Some(queue) = state.queue.as_mut() { queue.stop(); }
            None
        } else {
            state.queue.as_mut().and_then(|queue| queue.take_due(elapsed))
        };
        (frame, failure)
    };
    if failure {
        let _ = super::boot::restore_static();
    } else if let Some((width, height, pixels)) = frame {
        let _ = super::boot::present_frame(width, height, &pixels);
    }
}
