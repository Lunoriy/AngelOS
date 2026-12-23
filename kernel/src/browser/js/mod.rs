//! A small JavaScript subset for web pages, written from scratch for no_std.
//!
//! The engine has a lexer, a recursive-descent parser, a tree-walking
//! interpreter with closures and a hard instruction/depth budget, and a small
//! DOM bridge over `html::Document`. It never allocates through external
//! crates and every script, event handler or timer runs with a fresh budget.

pub mod ast;
mod interp;
pub mod lexer;
pub mod parser;
pub mod regex;
pub mod value;

use alloc::format;
use alloc::string::String;

pub use interp::{PendingFetch, Runtime};

pub const MAX_STEPS: usize = 400_000;
pub const MAX_DEPTH: usize = 32;
pub const MAX_SCRIPT_BYTES: usize = 512 * 1024;
pub const MAX_TIMERS: usize = 64;
pub const MAX_LOG_LINES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsError {
    pub message: String,
}

impl JsError {
    pub fn new(message: impl Into<String>) -> Self {
        JsError {
            message: message.into(),
        }
    }

    pub fn step_limit() -> Self {
        JsError::new(format!(
            "step limit reached ({} instructions)",
            MAX_STEPS
        ))
    }

    pub fn depth_limit() -> Self {
        JsError::new(format!("call depth limit reached ({} calls)", MAX_DEPTH))
    }
}

/// One prefetched network resource available to `fetch()`. The browser fills
/// these from network requests; offline tests use `Runtime::add_fetch_resource`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedResource {
    pub url: String,
    pub body: String,
    pub status: u16,
    pub status_text: String,
    pub method: String,
    pub request_body: Option<String>,
    pub allow_origin: Option<String>,
    pub content_type: String,
}

impl FetchedResource {
    pub fn get(url: impl Into<String>, body: impl Into<String>, status: u16) -> Self {
        FetchedResource {
            url: url.into(),
            body: body.into(),
            status,
            status_text: if (200..300).contains(&status) {
                "OK".into()
            } else {
                "Error".into()
            },
            method: "GET".into(),
            request_body: None,
            allow_origin: None,
            content_type: String::new(),
        }
    }
}

/// One script in document order: inline, or fetched from an HTTPS `src`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Script {
    pub source: String,
    pub src: Option<String>,
}

impl Script {
    pub fn inline(source: impl Into<String>) -> Self {
        Script {
            source: source.into(),
            src: None,
        }
    }

    pub fn external(src: impl Into<String>, source: impl Into<String>) -> Self {
        Script {
            source: source.into(),
            src: Some(src.into()),
        }
    }
}
