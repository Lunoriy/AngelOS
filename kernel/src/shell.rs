//! ANGEL SHELL — `angelos`, the shell of AngelOS!.
//!
//! Stage 1 provides the interactive core: line editing, history, tab
//! completion, a themed prompt and the system command set. It runs entirely on
//! the kernel's own console transport and never calls firmware.
//!
//! The command set outgrew a single file, so the body lives in twelve source
//! files that this module includes in order. They share one scope on purpose:
//! one shell state, one line buffer, one command table, and one `execute` that
//! every command is dispatched from.

mod ui;
mod config;
mod prompt;
mod repo;
use crate::terminal::palette::*;
use ui::{Ink, status};

include!("shell/part01.rs");
include!("shell/part02.rs");
include!("shell/part03.rs");
include!("shell/part04.rs");
include!("shell/part05.rs");
include!("shell/part06.rs");
include!("shell/part07.rs");
include!("shell/part08.rs");
include!("shell/part09.rs");
include!("shell/part10.rs");
include!("shell/part11.rs");
include!("shell/wget.rs");
include!("shell/part12.rs");
include!("shell/part13.rs");
