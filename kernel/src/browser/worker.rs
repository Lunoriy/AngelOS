//! One outstanding local render, exclusively owned by the authenticated UI.
//! Keep the slot reserved until exit has been observed and the reply consumed.
use super::local::{Browser, Page, Render};
use crate::{interrupts, process, sched, sync::SpinLock};
use core::sync::atomic::{AtomicUsize, Ordering};

pub(crate) static IMAGE: &[u8] = include_bytes!("../../../build/user/browser.elf");
static OWNER: AtomicUsize = AtomicUsize::new(usize::MAX);
static DETACHED: AtomicUsize = AtomicUsize::new(usize::MAX);
static OUTPUT: SpinLock<[u8; 1024]> = SpinLock::new([0; 1024]);

pub fn reserve(index: usize) -> bool {
    OWNER
        .compare_exchange(usize::MAX, index, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}
pub fn owns(index: usize) -> bool {
    OWNER.load(Ordering::Acquire) == index
}
pub fn release(index: usize) {
    let _ = OWNER.compare_exchange(index, usize::MAX, Ordering::AcqRel, Ordering::Acquire);
}
pub fn submit(bytes: &[u8]) -> bool {
    if !super::local::valid_output(bytes) {
        return false;
    }
    let mut output = OUTPUT.lock();
    output.fill(0);
    output[..bytes.len()].copy_from_slice(bytes);
    true
}

pub struct Job {
    index: usize,
    generation: u64,
    deadline: u64,
    discard: bool,
}
impl Job {
    fn cancel(&mut self) {
        if !self.discard {
            self.discard = true;
            process::request_kill(self.index, -2);
            sched::kill_process(self.index, -2);
        }
    }
    fn done(&self) -> bool {
        matches!(
            process::state(self.index),
            process::ZOMBIE | process::NOT_RESPONDING
        )
    }
    fn reap(&self) {
        OUTPUT.lock().fill(0);
        release(self.index);
        process::release(self.index);
    }
}

#[derive(Default)]
pub struct Renderer {
    job: Option<Job>,
}
impl Renderer {
    pub fn poll(&mut self, b: &mut Browser) -> bool {
        let now = interrupts::ticks();
        let mut changed = false;
        if let Some(job) = &mut self.job {
            let current =
                b.current().generation == job.generation && b.current().render == Render::Loading;
            if !current {
                for tab in &mut b.tabs {
                    if tab.generation == job.generation && tab.render == Render::Loading {
                        tab.render = Render::Pending;
                    }
                }
            }
            if !job.done() {
                if !current || now >= job.deadline {
                    job.cancel();
                    if current {
                        b.tab().render = Render::Failed;
                        changed = true;
                    }
                }
                return changed;
            }
            if current && !job.discard {
                if process::exit_code(job.index) == 0 && OUTPUT.lock()[0] != 0 {
                    b.tab().output.copy_from_slice(&*OUTPUT.lock());
                    b.tab().render = Render::Ready;
                } else {
                    b.tab().render = Render::Failed;
                }
                changed = true;
            }
            job.reap();
            self.job = None;
        }
        if b.current().page() == Page::Article && b.current().render == Render::Pending {
            if let Some(index) = crate::user::spawn_renderer() {
                self.job = Some(Job {
                    index,
                    generation: b.current().generation,
                    deadline: now.saturating_add(6 * interrupts::tick_hz().max(1) as u64),
                    discard: false,
                });
                b.tab().render = Render::Loading;
            } else {
                b.tab().render = Render::Failed;
            }
            changed = true;
        }
        changed
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        if let Some(job) = &mut self.job {
            if !job.done() {
                job.cancel();
            }
            if job.done() {
                job.reap();
            } else {
                DETACHED.store(job.index, Ordering::Release);
            }
        }
    }
}

// The shell resumes immediately on close. Poll only from its input loop.
pub fn reap_detached() {
    let index = DETACHED.load(Ordering::Acquire);
    if index < process::MAX_PROCESSES
        && matches!(
            process::state(index),
            process::ZOMBIE | process::NOT_RESPONDING
        )
        && DETACHED
            .compare_exchange(index, usize::MAX, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        OUTPUT.lock().fill(0);
        release(index);
        process::release(index);
    }
}
