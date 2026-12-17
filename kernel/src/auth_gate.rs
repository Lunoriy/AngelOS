//! Login gate for user data and desktop surfaces.
//!
//! The gate starts locked on every boot. Only a successful login unlocks it.
//! Application access to user files and the creation of a desktop surface for
//! user data pass through the gate first. Installer and recovery operations use
//! their own scope and stay allowed before login. Serial and panic output never
//! call this module, so a locked gate cannot block them.
//!
//! This file is `no_std` and host-testable: `tests/auth_gate.rs` compiles it
//! without the rest of the kernel.

use core::sync::atomic::{AtomicBool, Ordering};

/// Operations the gate controls or exempts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// Listing, reading or changing user files for an application.
    UserFiles,
    /// Creating or painting a desktop surface that shows user data.
    DesktopSurface,
    /// Installer and recovery operations: allowed before login on their own path.
    Recovery,
}

impl Scope {
    /// True when this operation must wait for a successful login.
    pub const fn needs_login(self) -> bool {
        matches!(self, Scope::UserFiles | Scope::DesktopSurface)
    }
}

/// Why the gate refused an operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Denied {
    /// No successful login has happened since boot.
    LoginRequired,
}

/// A login gate. One instance lives in the kernel; host tests can create their
/// own instances without touching the kernel state.
pub struct Gate {
    unlocked: AtomicBool,
}

impl Gate {
    /// A locked gate, the state every boot starts in.
    pub const fn new() -> Self {
        Self {
            unlocked: AtomicBool::new(false),
        }
    }

    /// Open the gate after a successful login.
    pub fn unlock(&self) {
        self.unlocked.store(true, Ordering::Release);
    }

    pub fn lock(&self) { self.unlocked.store(false, Ordering::Release); }

    /// True after a successful login.
    pub fn is_unlocked(&self) -> bool {
        self.unlocked.load(Ordering::Acquire)
    }

    /// Check one operation against the current state.
    pub fn authorize(&self, scope: Scope) -> Result<(), Denied> {
        if scope.needs_login() && !self.is_unlocked() {
            Err(Denied::LoginRequired)
        } else {
            Ok(())
        }
    }

    /// Run `operation` only when `scope` is allowed. A refused operation never
    /// calls its closure, so it cannot list, read or create anything.
    pub fn run<T>(&self, scope: Scope, operation: impl FnOnce() -> T) -> Result<T, Denied> {
        self.authorize(scope)?;
        Ok(operation())
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

/// The gate for the current boot session.
static KERNEL_GATE: Gate = Gate::new();

/// Open the kernel gate after `login::run` returned true.
pub fn unlock_after_login() {
    KERNEL_GATE.unlock();
}

pub fn lock_after_logout() { KERNEL_GATE.lock(); }

/// True after a successful login in this boot session.
pub fn is_unlocked() -> bool {
    KERNEL_GATE.is_unlocked()
}

/// Check one operation against the kernel gate.
pub fn authorize(scope: Scope) -> Result<(), Denied> {
    KERNEL_GATE.authorize(scope)
}

/// Run a user-file operation, such as a directory listing or a file read.
pub fn user_files<T>(operation: impl FnOnce() -> T) -> Result<T, Denied> {
    KERNEL_GATE.run(Scope::UserFiles, operation)
}

/// Run an operation that creates or paints a desktop surface for user data.
pub fn desktop_surface<T>(operation: impl FnOnce() -> T) -> Result<T, Denied> {
    KERNEL_GATE.run(Scope::DesktopSurface, operation)
}

/// Run an installer or recovery operation. Allowed before login on its own path.
pub fn recovery<T>(operation: impl FnOnce() -> T) -> T {
    operation()
}
