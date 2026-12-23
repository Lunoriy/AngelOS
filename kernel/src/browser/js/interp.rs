//! Tree-walking interpreter and DOM bridge for the browser JavaScript subset.

use super::super::face::Fonts;
use super::super::{css, html, image, layout};
use super::ast::*;
use super::parser;
use super::regex;
use super::value::*;
use super::{FetchedResource, JsError, Script, MAX_DEPTH, MAX_LOG_LINES, MAX_SCRIPT_BYTES, MAX_STEPS, MAX_TIMERS};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

struct Handler {
    node: usize,
    event: String,
    function: Rc<Function>,
    once: bool,
}

#[derive(Clone)]
struct FetchResource {
    body: String,
    status: f64,
    ok: bool,
    status_text: String,
    method: String,
    request_body: Option<String>,
    allow_origin: Option<String>,
    content_type: String,
    url: String,
}

impl FetchResource {
    fn from_fetched(resource: FetchedResource) -> Self {
        FetchResource {
            body: resource.body,
            status: resource.status as f64,
            ok: (200..300).contains(&resource.status),
            status_text: resource.status_text,
            method: resource.method.to_ascii_uppercase(),
            request_body: resource.request_body,
            allow_origin: resource.allow_origin,
            content_type: resource.content_type,
            url: resource.url,
        }
    }
}

/// A request of a script the page has to send.
pub struct PendingFetch { pub id: u32, pub url: String, pub method: String, pub body: Option<String> }

struct Microtask {
    handler: Option<Value>,
    arg: Value,
    is_reject: bool,
    next: PromiseRef,
}

struct PromiseResolver {
    promise: PromiseRef,
    is_reject: bool,
}

struct PromiseAllState {
    target: PromiseRef,
    values: Vec<Option<Value>>,
    remaining: usize,
}

enum TimerCallback {
    Function(Rc<Function>),
    Source(String),
}

struct Timer {
    id: u64,
    callback: TimerCallback,
    args: Vec<Value>,
    due_ms: u64,
    interval_ms: u64,
    repeat: bool,
}

struct AnimationFrame {
    id: u64,
    callback: Value,
}

struct EventState {
    prevented: bool,
    stopped: bool,
    immediate: bool,
}

enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
}

pub struct Runtime {
    pub document: html::Document,
    url: String,
    env: EnvRef,
    handlers: Vec<Handler>,
    timers: Vec<Timer>,
    animation_frames: Vec<AnimationFrame>,
    next_frame_id: u64,
    microtasks: Vec<Microtask>,
    responses: Vec<FetchResource>,
    resolvers: Vec<PromiseResolver>,
    promise_all: Vec<PromiseAllState>,
    fetch_map: Vec<(String, FetchResource)>,
    next_timer_id: u64,
    logs: Vec<String>,
    steps_left: usize,
    depth: usize,
    rng: u64,
    viewport_width: f64,
    viewport_height: f64,
    now_ms: u64,
    clock_ms: f64,
    storage: Vec<(String, String)>,
    document_cookie: String,
    events: Vec<EventState>,
    last_event_prevented: bool,
    fonts: Rc<Fonts>,
    /// Pictures of the page, by the address as written.
    pub images: layout::Images,
    /// Size of each video that has loaded, by node.
    pub media: BTreeMap<usize, (i32, i32)>,
    pointer: css::Pointer,
    dark: bool,
    pictures: core::cell::RefCell<layout::Pictures>,
    art: u64,
    cascade: Option<(u64, css::Cascade)>,
    page: Option<(u64, Rc<layout::Layout>)>,
    scroll_request: Option<i32>,
    scroll_now: i32,
    /// True while a browser answers requests that were not prefetched.
    pub online: bool,
    requests: Vec<PendingFetch>,
    waiting: Vec<(u32, PromiseRef)>,
    next_request: u32,
    navigation: Option<String>,
}

impl Runtime {
    pub fn new(document: html::Document, url: &str) -> Self {
        let mut runtime = Runtime {
            document,
            url: url.to_string(),
            env: Env::root(),
            handlers: Vec::new(),
            timers: Vec::new(),
            animation_frames: Vec::new(),
            next_frame_id: 1,
            microtasks: Vec::new(),
            responses: Vec::new(),
            resolvers: Vec::new(),
            promise_all: Vec::new(),
            fetch_map: Vec::new(),
            next_timer_id: 1,
            logs: Vec::new(),
            steps_left: MAX_STEPS,
            depth: 0,
            rng: 0x9e37_79b9_7f4a_7c15,
            viewport_width: 800.0,
            viewport_height: 600.0,
            now_ms: 0,
            clock_ms: 1_800_000_000_000.0,
            storage: Vec::new(),
            document_cookie: String::new(),
            events: Vec::new(),
            last_event_prevented: false,
            fonts: Rc::new(Fonts::new()),
            images: BTreeMap::new(),
            media: BTreeMap::new(),
            pointer: css::Pointer::default(),
            dark: false,
            pictures: Default::default(),
            art: 0,
            cascade: None,
            page: None,
            scroll_request: None,
            scroll_now: 0,
            online: false,
            requests: Vec::new(),
            waiting: Vec::new(),
            next_request: 1,
            navigation: None,
        };
        runtime.setup_globals();
        runtime
    }

    /// Supply a fetchable GET resource for offline pages and tests.
    pub fn add_fetch_resource(&mut self, url: &str, body: &str, status: u16) {
        self.add_fetched_resource(FetchedResource::get(url, body, status));
    }

    /// Supply one prefetched resource with method, body and CORS metadata.
    pub fn add_fetched_resource(&mut self, resource: FetchedResource) {
        self.fetch_map
            .push((resource.url.clone(), FetchResource::from_fetched(resource)));
    }

    /// Find the nearest ancestor `<a href>` for a click target.
    pub fn link_href(&self, node: usize) -> Option<String> {
        let mut current = Some(node);
        let mut guard = 0usize;
        while let Some(index) = current {
            guard += 1;
            if guard > 512 {
                break;
            }
            let entry = self.document.nodes.get(index)?;
            if entry.is_element && entry.tag == "a" {
                let href = self.document.attr(index, "href")?.trim();
                if !href.is_empty()
                    && !href.starts_with('#')
                    && !href.to_ascii_lowercase().starts_with("javascript:")
                    && !href.to_ascii_lowercase().starts_with("mailto:")
                    && !href.to_ascii_lowercase().starts_with("tel:")
                {
                    return Some(href.to_string());
                }
                return None;
            }
            current = entry.parent;
        }
        None
    }

    pub fn set_viewport(&mut self, width: usize, height: usize) {
        self.viewport_width = width.max(1) as f64;
        self.viewport_height = height.max(1) as f64;
        self.cascade = None;
        self.page = None;
        let global = self.global_env();
        Env::declare(&global, "innerWidth", Value::Number(self.viewport_width));
        Env::declare(&global, "innerHeight", Value::Number(self.viewport_height));
    }

    /// Add a picture under the address the page uses for it.
    pub fn add_image(&mut self, source: &str, image: Rc<image::Image>) {
        self.images.insert(source.to_string(), image);
        self.page = None;
    }

    /// Share the compiled-in faces between pages.
    pub fn set_fonts(&mut self, fonts: Rc<Fonts>) { self.fonts = fonts; }

    pub fn fonts(&self) -> Rc<Fonts> { Rc::clone(&self.fonts) }

    pub fn set_dark(&mut self, dark: bool) {
        if self.dark != dark { self.dark = dark; self.cascade = None; self.page = None; }
    }

    pub fn pointer(&self) -> css::Pointer { self.pointer }

    /// Move the pointer and the keyboard focus. The layout is only thrown away
    /// when a rule of the page looks at them.
    pub fn set_pointer(&mut self, pointer: css::Pointer) -> bool {
        if pointer == self.pointer { return false; }
        let hover = pointer.hover != self.pointer.hover && self.cascade.as_ref().is_none_or(|(_, cascade)| cascade.uses_hover());
        let focus = pointer.focus != self.pointer.focus;
        self.pointer = pointer;
        if hover || focus { self.page = None; }
        hover || focus
    }

    /// The width or height of a video became known.
    pub fn set_media(&mut self, node: usize, size: (i32, i32)) {
        if self.media.insert(node, size) != Some(size) { self.page = None; }
    }

    /// Address `location` was set to by a script.
    pub fn take_navigation(&mut self) -> Option<String> { self.navigation.take() }

    /// Requests scripts made since the last call.
    pub fn take_requests(&mut self) -> Vec<PendingFetch> { core::mem::take(&mut self.requests) }

    /// Settle the promise of one request.
    pub fn finish_request(&mut self, id: u32, result: Result<FetchedResource, String>) -> Vec<JsError> {
        let Some(index) = self.waiting.iter().position(|(known, _)| *known == id) else { return Vec::new(); };
        let (_, promise) = self.waiting.remove(index);
        self.steps_left = MAX_STEPS;
        self.depth = 0;
        let result = result.and_then(|resource| {
            let resource = FetchResource::from_fetched(resource);
            let url = resource.url.clone();
            if self.readable(&url, &resource) { Ok(resource) } else { Err(String::from("TypeError: CORS blocked cross-origin response")) }
        });
        match result {
            Ok(resource) => { let response = self.response_object(resource); self.resolve_promise(&promise, response); }
            Err(message) => self.reject_promise(&promise, Value::Error(message)),
        }
        let mut errors = self.run_microtasks();
        errors.extend(self.run_timers());
        errors
    }

    /// True while timers, animation frames or requests may still change the page.
    pub fn busy(&self) -> bool { !self.timers.is_empty() || !self.animation_frames.is_empty() || !self.waiting.is_empty() }

    /// Where the page is scrolled to, for `scrollTop`.
    pub fn set_scroll(&mut self, y: i32) { self.scroll_now = y; }

    pub fn set_clock_ms(&mut self, unix_ms: f64) {
        if unix_ms.is_finite() {
            self.clock_ms = unix_ms;
        }
    }

    pub fn scroll_request(&mut self) -> Option<i32> {
        self.scroll_request.take()
    }

    /// True when [`Self::layout`] has nothing to do.
    pub fn settled(&self) -> bool {
        self.page.as_ref().is_some_and(|(version, _)| *version == self.document.version)
    }

    /// The layout of the page as it is now.
    pub fn layout(&mut self) -> Rc<layout::Layout> {
        if let Some((version, page)) = &self.page {
            if *version == self.document.version { return Rc::clone(page); }
        }
        if self.art != self.document.art {
            self.art = self.document.art;
            self.pictures.borrow_mut().clear();
        }
        if self.cascade.as_ref().is_none_or(|(sheets, _)| *sheets != self.document.sheets) {
            let media = css::Media { width: self.viewport_width as i32, height: self.viewport_height as i32, dark: self.dark };
            self.cascade = Some((self.document.sheets, css::Cascade::of(&self.document, media)));
        }
        let (_, cascade) = self.cascade.as_ref().unwrap();
        let page = Rc::new(layout::Layout::new(&layout::Input {
            doc: &self.document, cascade, fonts: &self.fonts, images: &self.images, media: &self.media,
            pointer: self.pointer, pictures: &self.pictures,
        }));
        self.page = Some((self.document.version, Rc::clone(&page)));
        page
    }

    fn node_rect(&mut self, node: usize) -> Option<(i32, i32, i32, i32)> { self.layout().node_rect(node) }

    /// Remember an address a script wants to open.
    fn go(&mut self, target: &str) {
        if self.navigation.is_none() && !target.trim().is_empty() { self.navigation = Some(target.trim().to_string()); }
    }

    pub fn document(&self) -> &html::Document {
        &self.document
    }

    pub fn logs(&self) -> &[String] {
        &self.logs
    }

    pub fn take_logs(&mut self) -> Vec<String> {
        core::mem::take(&mut self.logs)
    }

    pub fn run_scripts(&mut self, scripts: &[Script]) -> Vec<JsError> {
        let mut errors = Vec::new();
        for script in scripts {
            if script.source.trim().is_empty() {
                continue;
            }
            if script.source.len() > MAX_SCRIPT_BYTES {
                let error = JsError::new(format!(
                    "script too large ({} bytes, limit {})",
                    script.source.len(),
                    MAX_SCRIPT_BYTES
                ));
                self.push_log(format!("ERROR: {}", error.message));
                errors.push(error);
                continue;
            }
            self.steps_left = MAX_STEPS;
            self.depth = 0;
            let result = match parser::parse(&script.source) {
                Ok(statements) => self.eval_program(&statements),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                self.push_log(format!("ERROR: {}", error.message));
                errors.push(error);
                // Keep later script files running; a broken script must not
                // stop an unrelated inline or external script in the page.
            }
        }
        errors.extend(self.run_microtasks());
        let timer_errors = self.run_due_timers(32);
        errors.extend(timer_errors);
        errors.extend(self.run_microtasks());
        let root = self.document.root;
        for event in ["DOMContentLoaded", "load"] {
            if let Err(error) = self.dispatch_event_inner(root, event, Vec::new()) {
                self.push_log(format!("ERROR: {}", error.message));
            }
        }
        errors.extend(self.run_microtasks());
        errors
    }

    /// Run timers whose due time has passed. Repeating timers stay queued.
    fn run_due_timers(&mut self, max_runs: usize) -> Vec<JsError> {
        let mut errors = Vec::new();
        let mut ran = 0usize;
        while ran < max_runs {
            let due_index = self
                .timers
                .iter()
                .enumerate()
                .filter(|(_, timer)| timer.due_ms <= self.now_ms)
                .min_by_key(|(index, timer)| (timer.due_ms, *index))
                .map(|(index, _)| index);
            let Some(index) = due_index else {
                break;
            };
            let mut timer = self.timers.remove(index);
            ran += 1;
            self.steps_left = MAX_STEPS;
            let callback = core::mem::replace(&mut timer.callback, TimerCallback::Source(String::new()));
            let args = core::mem::take(&mut timer.args);
            let result = match &callback {
                TimerCallback::Function(function) => {
                    self.call_function(function, Value::Undefined, args.clone())
                }
                TimerCallback::Source(source) => match parser::parse(source) {
                    Ok(statements) => self.eval_program(&statements),
                    Err(error) => Err(error),
                },
            };
            if timer.repeat && self.timers.len() < MAX_TIMERS {
                let step = timer.interval_ms.max(1);
                let next = self.now_ms.saturating_add(step);
                self.timers.push(Timer {
                    id: timer.id,
                    callback,
                    args,
                    due_ms: next,
                    interval_ms: step,
                    repeat: true,
                });
            }
            if let Err(error) = result {
                self.push_log(format!("ERROR: {}", error.message));
                errors.push(error);
                break;
            }
        }
        errors
    }

    pub fn run_timers(&mut self) -> Vec<JsError> {
        self.run_due_timers(32)
    }

    /// Advance the timer clock and run due timers and animation frames.
    pub fn advance_time(&mut self, delta_ms: u64) -> Vec<JsError> {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        self.clock_ms += delta_ms as f64;
        let mut errors = self.run_due_timers(32);
        errors.extend(self.run_microtasks());
        if !self.animation_frames.is_empty() {
            let frames = core::mem::take(&mut self.animation_frames);
            for frame in frames {
                self.steps_left = MAX_STEPS;
                if let Err(error) = self.call_value(
                    frame.callback,
                    Value::Undefined,
                    vec![Value::Number(self.now_ms as f64)],
                ) {
                    self.push_log(format!("ERROR: {}", error.message));
                    errors.push(error);
                }
            }
            errors.extend(self.run_microtasks());
        }
        errors
    }

    /// Find the element that should take focus for a click on `node`.
    pub fn click_target(&self, node: usize) -> Option<usize> {
        let mut current = Some(node);
        let mut fallback = None;
        let mut guard = 0usize;
        while let Some(index) = current {
            guard += 1;
            if guard > 512 {
                break;
            }
            let Some(entry) = self.document.nodes.get(index) else {
                break;
            };
            if entry.is_element && entry.tag != "#document" {
                if fallback.is_none() {
                    fallback = Some(index);
                }
                if self.node_has_click_handler(index)
                    || matches!(
                        entry.tag.as_str(),
                        "button" | "a" | "input" | "select" | "textarea"
                    )
                    || self.document.attr(index, "tabindex").is_some()
                {
                    return Some(index);
                }
            }
            current = entry.parent;
        }
        fallback
    }

    /// Run click handlers for `node`, bubbling up through its ancestors.
    pub fn dispatch_click(&mut self, node: usize) -> Vec<JsError> {
        self.dispatch_event(node, "click", None)
    }

    /// Dispatch an arbitrary event on `node` (bubbles to ancestors).
    pub fn dispatch_event(&mut self, node: usize, event: &str, value: Option<&str>) -> Vec<JsError> {
        self.steps_left = MAX_STEPS;
        self.depth = 0;
        let mut errors = Vec::new();
        let mut extra = Vec::new();
        if let Some(value) = value {
            extra.push(("value".to_string(), Value::String(value.to_string())));
            if event == "input" || event == "change" {
                extra.push(("data".to_string(), Value::String(value.to_string())));
            }
        }
        if let Err(error) = self.dispatch_event_inner(node, event, extra) {
            self.push_log(format!("ERROR: {}", error.message));
            errors.push(error);
        }
        errors.extend(self.run_microtasks());
        errors.extend(self.run_timers());
        errors
    }

    pub fn node_is_editable(&self, node: usize) -> bool {
        self.document
            .nodes
            .get(node)
            .map(|entry| entry.is_element && matches!(entry.tag.as_str(), "input" | "textarea"))
            .unwrap_or(false)
    }

    /// Handle a key while a DOM node has focus (form editing and activation).
    pub fn press_key(&mut self, node: usize, key: u8, _shift: bool) -> Vec<JsError> {
        self.steps_left = MAX_STEPS;
        self.depth = 0;
        let mut errors = Vec::new();
        let key_name = match key {
            8 | 127 => "Backspace".to_string(),
            13 => "Enter".to_string(),
            27 => "Escape".to_string(),
            9 => "Tab".to_string(),
            b if (32..=126).contains(&b) => (b as char).to_string(),
            _ => String::new(),
        };
        let editable = self.node_is_editable(node);
        if !key_name.is_empty() {
            let extra = vec![("key".to_string(), Value::String(key_name.clone()))];
            if let Err(error) = self.dispatch_event_inner(node, "keydown", extra.clone()) {
                self.push_log(format!("ERROR: {}", error.message));
                errors.push(error);
            }
            if editable {
                let tag = self
                    .document
                    .nodes
                    .get(node)
                    .map(|entry| entry.tag.clone())
                    .unwrap_or_default();
                let input_type = self
                    .document
                    .attr(node, "type")
                    .unwrap_or("text")
                    .to_ascii_lowercase();
                let is_text_field = tag == "textarea"
                    || !matches!(
                        input_type.as_str(),
                        "checkbox" | "radio" | "button" | "submit" | "reset" | "file" | "hidden"
                    );
                let mut edited = false;
                let mut new_value = if tag == "textarea" {
                    self.document.text_content(node)
                } else {
                    self.document.attr(node, "value").unwrap_or("").to_string()
                };
                if key == 8 || key == 127 {
                    if is_text_field {
                        new_value.pop();
                        edited = true;
                    }
                } else if (32..=126).contains(&key) && is_text_field {
                    new_value.push(key as char);
                    edited = true;
                }
                if edited {
                    if tag == "textarea" {
                        self.document.set_text_content(node, &new_value);
                    } else {
                        self.document.set_attr(node, "value", &new_value);
                    }
                    let extra = vec![
                        ("value".to_string(), Value::String(new_value.clone())),
                        ("inputType".to_string(), Value::String("insertText".to_string())),
                    ];
                    if let Err(error) = self.dispatch_event_inner(node, "input", extra) {
                        self.push_log(format!("ERROR: {}", error.message));
                        errors.push(error);
                    }
                }
                if key == 13 {
                    let _ = self.dispatch_event_inner(
                        node,
                        "change",
                        vec![("value".to_string(), Value::String(new_value))],
                    );
                    if let Some(form) = self.form_ancestor(node) {
                        let extra = vec![("submitter".to_string(), Value::Element(node))];
                        if let Err(error) = self.dispatch_event_inner(form, "submit", extra) {
                            self.push_log(format!("ERROR: {}", error.message));
                            errors.push(error);
                        }
                    }
                }
            } else if key == 13 {
                if let Err(error) = self.dispatch_event_inner(node, "click", Vec::new()) {
                    self.push_log(format!("ERROR: {}", error.message));
                    errors.push(error);
                }
            }
        }
        errors.extend(self.run_microtasks());
        errors.extend(self.run_timers());
        errors
    }

    /// Enter on the focused page element: activates buttons/links or submits fields.
    pub fn activate_focus(&mut self, node: usize) -> Vec<JsError> {
        if self.node_is_editable(node) {
            self.press_key(node, 13, false)
        } else {
            self.dispatch_click(node)
        }
    }

    fn node_has_click_handler(&self, node: usize) -> bool {
        self.node_has_handler(node, "click")
    }

    fn node_has_handler(&self, node: usize, event: &str) -> bool {
        if self
            .handlers
            .iter()
            .any(|handler| handler.node == node && handler.event == event)
        {
            return true;
        }
        let attr = format!("on{}", event);
        self.document
            .attr(node, &attr)
            .map(|code| !code.trim().is_empty())
            .unwrap_or(false)
    }

    fn form_ancestor(&self, node: usize) -> Option<usize> {
        let mut current = self.document.nodes.get(node).and_then(|entry| entry.parent);
        let mut guard = 0usize;
        while let Some(index) = current {
            guard += 1;
            if guard > 512 {
                break;
            }
            let entry = self.document.nodes.get(index)?;
            if entry.is_element && entry.tag == "form" {
                return Some(index);
            }
            current = entry.parent;
        }
        None
    }

    fn make_event(
        &mut self,
        event: &str,
        target: usize,
        current: usize,
        extra: &[(String, Value)],
        state_id: usize,
    ) -> Value {
        let target_value = if target == self.document.root {
            Value::Document
        } else {
            Value::Element(target)
        };
        let current_value = if current == self.document.root {
            Value::Document
        } else {
            Value::Element(current)
        };
        let mut entries = vec![
            ("type".to_string(), Value::String(event.to_string())),
            ("target".to_string(), target_value),
            ("currentTarget".to_string(), current_value),
            ("defaultPrevented".to_string(), Value::Bool(false)),
            (
                "preventDefault".to_string(),
                Value::Native(NativeId::EventPreventDefault(state_id as u32)),
            ),
            (
                "stopPropagation".to_string(),
                Value::Native(NativeId::EventStopPropagation(state_id as u32)),
            ),
            (
                "stopImmediatePropagation".to_string(),
                Value::Native(NativeId::EventStopImmediate(state_id as u32)),
            ),
        ];
        for (key, value) in extra {
            entries.push((key.clone(), value.clone()));
        }
        Value::Object(Rc::new(core::cell::RefCell::new(entries)))
    }

    fn set_event_entry(event_value: &Value, key: &str, value: Value) {
        if let Value::Object(entries) = event_value {
            let mut borrowed = entries.borrow_mut();
            if let Some(pair) = borrowed.iter_mut().find(|(name, _)| name == key) {
                pair.1 = value;
            } else {
                borrowed.push((key.to_string(), value));
            }
        }
    }

    pub fn event_prevented(&self) -> bool {
        self.last_event_prevented
    }

    fn dispatch_event_inner(
        &mut self,
        node: usize,
        event: &str,
        extra: Vec<(String, Value)>,
    ) -> Result<(), JsError> {
        if node >= self.document.nodes.len() {
            return Ok(());
        }
        let state_id = self.events.len();
        self.events.push(EventState {
            prevented: false,
            stopped: false,
            immediate: false,
        });
        let mut chain = Vec::new();
        let mut current = Some(node);
        let mut guard = 0usize;
        while let Some(index) = current {
            guard += 1;
            if guard > 512 {
                break;
            }
            chain.push(index);
            current = self
                .document
                .nodes
                .get(index)
                .and_then(|entry| entry.parent);
        }
        let root = self.document.root;
        let event_attr = format!("on{}", event);
        let event_value = self.make_event(event, node, node, &extra, state_id);
        let mut handler_error: Option<JsError> = None;
        for index in chain {
            let is_root = index == root;
            let is_element = match self.document.nodes.get(index) {
                Some(entry) => entry.is_element,
                None => continue,
            };
            if !is_root && !is_element {
                continue;
            }
            Self::set_event_entry(
                &event_value,
                "currentTarget",
                if is_root {
                    Value::Document
                } else {
                    Value::Element(index)
                },
            );
            let this_value = if is_root {
                Value::Window
            } else {
                Value::Element(index)
            };
            let listener_list: Vec<(usize, Rc<Function>, bool)> = self
                .handlers
                .iter()
                .enumerate()
                .filter(|(_, handler)| handler.node == index && handler.event == event)
                .map(|(slot, handler)| (slot, Rc::clone(&handler.function), handler.once))
                .collect();
            let mut called_slots = Vec::new();
            for (slot, function, once) in listener_list {
                if called_slots
                    .iter()
                    .any(|(existing, _)| Rc::ptr_eq(existing, &function))
                {
                    continue;
                }
                called_slots.push((Rc::clone(&function), slot));
                let outcome = self.call_function(
                    &function,
                    Value::clone(&this_value),
                    vec![Value::clone(&event_value)],
                );
                if once {
                    if let Some(pos) = self.handlers.iter().position(|handler| {
                        handler.node == index && handler.event == event && Rc::ptr_eq(&handler.function, &function)
                    }) {
                        self.handlers.remove(pos);
                    }
                }
                if let Err(error) = outcome {
                    handler_error = Some(error);
                    break;
                }
                if self.events[state_id].immediate {
                    break;
                }
            }
            if handler_error.is_some() {
                break;
            }
            if is_root {
                let global = self.global_env();
                let prop = format!("on{}", event);
                if let Some(Value::Function(function)) = Env::get(&global, &prop) {
                    let outcome = self.call_function(
                        &function,
                        Value::Window,
                        vec![Value::clone(&event_value)],
                    );
                    if let Err(error) = outcome {
                        handler_error = Some(error);
                    }
                } else if let Some(code) = self.document.attr(index, &event_attr).map(|s| s.to_string()) {
                    if !code.trim().is_empty() {
                        let outcome = self.eval_source_with_event(
                            &code,
                            Value::Window,
                            Value::clone(&event_value),
                        );
                        if let Err(error) = outcome {
                            handler_error = Some(error);
                        } else if matches!(outcome, Ok(Value::Bool(false))) {
                            self.events[state_id].prevented = true;
                            Self::set_event_entry(&event_value, "defaultPrevented", Value::Bool(true));
                        }
                    }
                }
            } else if let Some(code) = self.document.attr(index, &event_attr).map(|s| s.to_string()) {
                if !code.trim().is_empty() {
                    let outcome = self.eval_source_with_event(
                        &code,
                        Value::clone(&this_value),
                        Value::clone(&event_value),
                    );
                    if let Err(error) = outcome {
                        handler_error = Some(error);
                    } else if matches!(outcome, Ok(Value::Bool(false))) {
                        self.events[state_id].prevented = true;
                        Self::set_event_entry(&event_value, "defaultPrevented", Value::Bool(true));
                    }
                }
            }
            if handler_error.is_some() || self.events[state_id].stopped || self.events[state_id].immediate {
                break;
            }
        }
        let prevented = self.events[state_id].prevented;
        self.last_event_prevented = prevented;
        let result = if let Some(error) = handler_error {
            self.events.pop();
            Err(error)
        } else {
            self.events.pop();
            if event == "click" && !prevented {
                self.click_default(node)?;
            }
            Ok(())
        };
        result
    }

    fn click_default(&mut self, node: usize) -> Result<(), JsError> {
        let Some(entry) = self.document.nodes.get(node) else {
            return Ok(());
        };
        let tag = entry.tag.clone();
        if tag == "input" {
            let input_type = self
                .document
                .attr(node, "type")
                .unwrap_or("text")
                .to_ascii_lowercase();
            if matches!(input_type.as_str(), "checkbox" | "radio") {
                let checked = self.document.attr(node, "checked").is_some();
                let now = if checked {
                    self.document.remove_attr(node, "checked");
                    false
                } else {
                    self.document.set_attr(node, "checked", "checked");
                    true
                };
                let extra = vec![
                    ("checked".to_string(), Value::Bool(now)),
                    ("value".to_string(), Value::String(self.document.attr(node, "value").unwrap_or("").to_string())),
                ];
                self.dispatch_event_inner(node, "input", extra.clone())?;
                self.dispatch_event_inner(node, "change", extra)?;
            }
            if matches!(input_type.as_str(), "submit" | "button" | "image" | "") {
                if let Some(form) = self.form_ancestor(node) {
                    let extra = vec![("submitter".to_string(), Value::Element(node))];
                    self.dispatch_event_inner(form, "submit", extra)?;
                }
            }
        } else if tag == "button" {
            let button_type = self
                .document
                .attr(node, "type")
                .unwrap_or("submit")
                .to_ascii_lowercase();
            if button_type != "button" {
                if let Some(form) = self.form_ancestor(node) {
                    let extra = vec![("submitter".to_string(), Value::Element(node))];
                    self.dispatch_event_inner(form, "submit", extra)?;
                }
            }
        }
        Ok(())
    }

    fn eval_source_with_this(&mut self, source: &str, this_value: Value) -> Result<Value, JsError> {
        self.eval_source_with_event(source, this_value, Value::Undefined)
    }

    fn eval_source_with_event(
        &mut self,
        source: &str,
        this_value: Value,
        event_value: Value,
    ) -> Result<Value, JsError> {
        let statements = parser::parse(source)?;
        let global = self.global_env();
        let old_this = global.borrow().vars.get("this").cloned();
        let old_event = global.borrow().vars.get("event").cloned();
        Env::declare(&global, "this", this_value);
        Env::declare(&global, "event", event_value);
        let result = self.eval_program(&statements);
        match old_this {
            Some(value) => Env::declare(&global, "this", value),
            None => {
                global.borrow_mut().vars.remove("this");
            }
        }
        match old_event {
            Some(value) => Env::declare(&global, "event", value),
            None => {
                global.borrow_mut().vars.remove("event");
            }
        }
        result
    }

    fn global_env(&self) -> EnvRef {
        let mut current = Rc::clone(&self.env);
        loop {
            let parent = current.borrow().parent.clone();
            match parent {
                Some(next) => current = next,
                None => return current,
            }
        }
    }

    fn setup_globals(&mut self) {
        let env = Rc::clone(&self.env);
        let math = Value::object(vec![
            ("PI".to_string(), Value::Number(3.141592653589793)),
            ("E".to_string(), Value::Number(2.718281828459045)),
            ("abs".to_string(), Value::Native(NativeId::MathAbs)),
            ("floor".to_string(), Value::Native(NativeId::MathFloor)),
            ("ceil".to_string(), Value::Native(NativeId::MathCeil)),
            ("round".to_string(), Value::Native(NativeId::MathRound)),
            ("max".to_string(), Value::Native(NativeId::MathMax)),
            ("min".to_string(), Value::Native(NativeId::MathMin)),
            ("pow".to_string(), Value::Native(NativeId::MathPow)),
            ("sqrt".to_string(), Value::Native(NativeId::MathSqrt)),
            ("random".to_string(), Value::Native(NativeId::MathRandom)),
            ("trunc".to_string(), Value::Native(NativeId::MathTrunc)),
        ]);
        let console = Value::object(vec![
            ("log".to_string(), Value::Native(NativeId::ConsoleLog)),
            ("warn".to_string(), Value::Native(NativeId::ConsoleWarn)),
            ("error".to_string(), Value::Native(NativeId::ConsoleError)),
        ]);
        let json = Value::object(vec![
            ("stringify".to_string(), Value::Native(NativeId::JsonStringify)),
            ("parse".to_string(), Value::Native(NativeId::JsonParse)),
        ]);
        let object = Value::object(vec![
            ("keys".to_string(), Value::Native(NativeId::ObjectKeys)),
            ("values".to_string(), Value::Native(NativeId::ObjectValues)),
            ("entries".to_string(), Value::Native(NativeId::ObjectEntries)),
            ("assign".to_string(), Value::Native(NativeId::ObjectAssign)),
            ("defineProperty".to_string(), Value::Native(NativeId::ObjectDefineProperty)),
            (
                "getOwnPropertyDescriptor".to_string(),
                Value::Native(NativeId::ObjectGetOwnPropertyDescriptor),
            ),
            ("create".to_string(), Value::Native(NativeId::ObjectCreate)),
        ]);
        let array_ctor = Value::object(vec![(
            "isArray".to_string(),
            Value::Native(NativeId::ArrayIsArray),
        )]);
        Env::declare(&env, "Math", math);
        Env::declare(&env, "console", console);
        Env::declare(&env, "JSON", json);
        Env::declare(&env, "Object", object);
        Env::declare(&env, "Array", array_ctor);
        Env::declare(&env, "navigator", Value::object(vec![
            ("languages".to_string(), Value::array(vec![Value::String("en-US".to_string()), Value::String("en".to_string())])),
            ("language".to_string(), Value::String("en-US".to_string())),
            ("userAgent".to_string(), Value::String("AngelOS Browser".to_string())),
        ]));
        Env::declare(&env, "Promise", Value::Native(NativeId::PromiseCtor));
        Env::declare(&env, "RegExp", Value::Native(NativeId::RegExpCtor));
        Env::declare(&env, "fetch", Value::Native(NativeId::Fetch));
        Env::declare(&env, "document", Value::Document);
        Env::declare(&env, "window", Value::Window);
        Env::declare(&env, "innerWidth", Value::Number(self.viewport_width));
        Env::declare(&env, "innerHeight", Value::Number(self.viewport_height));
        Env::declare(&env, "this", Value::Window);
        Env::declare(&env, "location", Value::Location(self.url.clone()));
        Env::declare(&env, "NaN", Value::Number(f64::NAN));
        Env::declare(&env, "Infinity", Value::Number(f64::INFINITY));
        let globals = [
            ("parseInt", NativeId::ParseInt),
            ("parseFloat", NativeId::ParseFloat),
            ("isNaN", NativeId::IsNaN),
            ("String", NativeId::StringFn),
            ("Number", NativeId::NumberFn),
            ("Boolean", NativeId::BooleanFn),
            ("Error", NativeId::ErrorFn),
            ("setTimeout", NativeId::SetTimeout),
            ("clearTimeout", NativeId::ClearTimeout),
            ("setInterval", NativeId::SetInterval),
            ("clearInterval", NativeId::ClearInterval),
            ("requestAnimationFrame", NativeId::RequestAnimationFrame),
            ("cancelAnimationFrame", NativeId::CancelAnimationFrame),
            ("Date", NativeId::DateCtor),
            ("alert", NativeId::Alert),
        ];
        let _ = math;
        for (name, id) in globals {
            Env::declare(&env, name, Value::Native(id));
        }
        Env::declare(&env, "localStorage", Value::Storage);
    }

    fn push_log(&mut self, line: String) {
        if self.logs.len() >= MAX_LOG_LINES {
            if self.logs.last().map(|last| last != "(console log limit reached)").unwrap_or(true) {
                self.logs.push("(console log limit reached)".to_string());
            }
            return;
        }
        let mut capped = line;
        if capped.chars().count() > 200 {
            capped = capped.chars().take(200).collect();
        }
        self.logs.push(capped);
    }

    fn tick(&mut self) -> Result<(), JsError> {
        if self.steps_left == 0 {
            return Err(JsError::step_limit());
        }
        self.steps_left -= 1;
        Ok(())
    }

    /// Charge extra instructions for expensive native work (DOM scans, large
    /// strings) so a script cannot buy a long operation with one call tick.
    fn charge(&mut self, cost: usize) -> Result<(), JsError> {
        if cost > self.steps_left {
            self.steps_left = 0;
            return Err(JsError::step_limit());
        }
        self.steps_left -= cost;
        Ok(())
    }

    fn hoist_functions(&mut self, statements: &[Stmt], env: &EnvRef) {
        for statement in statements {
            if let Stmt::FunctionDecl {
                name,
                params,
                body,
                is_async,
            } = statement
            {
                let function = Function::with_flags(
                    Some(name.clone()),
                    params.clone(),
                    Rc::new(body.clone()),
                    Rc::clone(env),
                    false,
                    false,
                    *is_async,
                );
                Env::declare(env, name, Value::Function(function));
            }
        }
    }

    fn eval_program(&mut self, statements: &[Stmt]) -> Result<Value, JsError> {
        let env = self.global_env();
        self.hoist_functions(statements, &env);
        for statement in statements {
            match self.exec_stmt(statement, &env)? {
                Flow::Normal => {}
                Flow::Return(value) => return Ok(value),
                Flow::Break | Flow::Continue => {}
            }
        }
        Ok(Value::Undefined)
    }

    fn exec_block(&mut self, statements: &[Stmt], parent: &EnvRef) -> Result<Flow, JsError> {
        let env = Env::child(parent, false);
        self.hoist_functions(statements, &env);
        for statement in statements {
            let flow = self.exec_stmt(statement, &env)?;
            if !matches!(flow, Flow::Normal) {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_stmt(&mut self, statement: &Stmt, env: &EnvRef) -> Result<Flow, JsError> {
        self.tick()?;
        match statement {
            Stmt::Empty => Ok(Flow::Normal),
            Stmt::Block(statements) => self.exec_block(statements, env),
            Stmt::VarDecl { kind, decls } => {
                for (name, init) in decls {
                    let value = match init {
                        Some(expr) => self.eval_expr(expr, env)?,
                        None => Value::Undefined,
                    };
                    if matches!(kind, VarKind::Var) {
                        Env::declare_to_function_scope(env, name, value);
                    } else {
                        Env::declare(env, name, value);
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::Expr(expr) => {
                self.eval_expr(expr, env)?;
                Ok(Flow::Normal)
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(cond, env)?.is_truthy() {
                    self.exec_stmt(then_branch, env)
                } else if let Some(branch) = else_branch {
                    self.exec_stmt(branch, env)
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::While { cond, body } => {
                loop {
                    self.tick()?;
                    if !self.eval_expr(cond, env)?.is_truthy() {
                        break;
                    }
                    match self.exec_stmt(body, env)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                let loop_env = Env::child(env, false);
                if let Some(init_stmt) = init {
                    self.exec_stmt(init_stmt, &loop_env)?;
                }
                loop {
                    self.tick()?;
                    if let Some(condition) = cond {
                        if !self.eval_expr(condition, &loop_env)?.is_truthy() {
                            break;
                        }
                    }
                    match self.exec_stmt(body, &loop_env)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                    }
                    if let Some(update_expr) = update {
                        self.eval_expr(update_expr, &loop_env)?;
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::ForOf {
                kind,
                name,
                iterable,
                body,
            } => {
                let value = self.eval_expr(iterable, env)?;
                let items: Vec<Value> = match value {
                    Value::Array(items) => items.borrow().clone(),
                    Value::String(text) => text
                        .chars()
                        .map(|ch| Value::String(ch.to_string()))
                        .collect(),
                    other => {
                        return Err(JsError::new(format!(
                            "TypeError: {} is not iterable",
                            other.type_name()
                        )))
                    }
                };
                for item in items {
                    self.tick()?;
                    let loop_env = Env::child(env, false);
                    if let Some(kind) = kind {
                        if matches!(kind, VarKind::Var) {
                            Env::declare_to_function_scope(env, name, item);
                        } else {
                            Env::declare(&loop_env, name, item);
                        }
                    } else {
                        Env::assign(env, name, item);
                    }
                    match self.exec_stmt(body, &loop_env)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(value) => return Ok(Flow::Return(value)),
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::FunctionDecl {
                name,
                params,
                body,
                is_async,
            } => {
                let function = Function::with_flags(
                    Some(name.clone()),
                    params.clone(),
                    Rc::new(body.clone()),
                    Rc::clone(env),
                    false,
                    false,
                    *is_async,
                );
                Env::declare(env, name, Value::Function(function));
                Ok(Flow::Normal)
            }
            Stmt::ClassDecl {
                name,
                super_class,
                methods,
                fields,
            } => {
                let class = self.make_class(
                    Some(name.clone()),
                    super_class.as_deref(),
                    methods,
                    fields,
                    env,
                )?;
                Env::declare(env, name, class);
                Ok(Flow::Normal)
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let value = self.eval_expr(discriminant, env)?;
                let switch_env = Env::child(env, false);
                let mut start = None;
                let mut default_index = None;
                for (index, case) in cases.iter().enumerate() {
                    match &case.test {
                        Some(test) => {
                            let test_value = self.eval_expr(test, &switch_env)?;
                            if test_value.strict_eq(&value) {
                                start = Some(index);
                                break;
                            }
                        }
                        None => default_index = Some(index),
                    }
                }
                let Some(index) = start.or(default_index) else {
                    return Ok(Flow::Normal);
                };
                for case in &cases[index..] {
                    self.hoist_functions(&case.body, &switch_env);
                    for statement in &case.body {
                        match self.exec_stmt(statement, &switch_env)? {
                            Flow::Normal => {}
                            Flow::Break => return Ok(Flow::Normal),
                            Flow::Continue => return Ok(Flow::Continue),
                            Flow::Return(value) => return Ok(Flow::Return(value)),
                        }
                    }
                }
                Ok(Flow::Normal)
            }
            Stmt::TryCatch {
                try_block,
                catch_name,
                catch_block,
                finally_block,
            } => {
                let mut result = match self.exec_block(try_block, env) {
                    Ok(flow) => Ok(flow),
                    Err(error) => {
                        if catch_block.is_empty() && catch_name.is_none() {
                            Err(error)
                        } else {
                            let catch_env = Env::child(env, false);
                            if let Some(name) = catch_name {
                                Env::declare(&catch_env, name, Value::Error(error.message));
                            }
                            self.hoist_functions(catch_block, &catch_env);
                            let mut flow = Flow::Normal;
                            let mut caught_error = None;
                            for statement in catch_block {
                                match self.exec_stmt(statement, &catch_env) {
                                    Ok(Flow::Normal) => {}
                                    Ok(other) => {
                                        flow = other;
                                        break;
                                    }
                                    Err(failure) => {
                                        caught_error = Some(failure);
                                        break;
                                    }
                                }
                            }
                            match caught_error {
                                Some(failure) => Err(failure),
                                None => Ok(flow),
                            }
                        }
                    }
                };
                if let Some(finally_statements) = finally_block {
                    let finally_env = Env::child(env, false);
                    self.hoist_functions(finally_statements, &finally_env);
                    let mut override_flow = None;
                    let mut override_error = None;
                    for statement in finally_statements {
                        match self.exec_stmt(statement, &finally_env) {
                            Ok(Flow::Normal) => {}
                            Ok(flow) => {
                                override_flow = Some(flow);
                                break;
                            }
                            Err(error) => {
                                override_error = Some(error);
                                break;
                            }
                        }
                    }
                    if let Some(error) = override_error {
                        result = Err(error);
                    } else if let Some(flow) = override_flow {
                        result = Ok(flow);
                    }
                }
                result
            }
            Stmt::Throw(expr) => {
                let value = self.eval_expr(expr, env)?;
                Err(JsError::new(value.to_display()))
            }
            Stmt::Return(expr) => {
                let value = match expr {
                    Some(expr) => self.eval_expr(expr, env)?,
                    None => Value::Undefined,
                };
                Ok(Flow::Return(value))
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
        }
    }

    fn eval_expr(&mut self, expr: &Expr, env: &EnvRef) -> Result<Value, JsError> {
        self.tick()?;
        match expr {
            Expr::Number(value) => Ok(Value::Number(*value)),
            Expr::String(value) => Ok(Value::String(value.clone())),
            Expr::Regex { pattern, flags } => regex::Regex::new(pattern, flags)
                .map(|compiled| Value::RegExp(Rc::new(compiled)))
                .map_err(|reason| JsError::new(format!("SyntaxError: {}", reason))),
            Expr::Template { parts, exprs } => {
                let mut out = String::new();
                for (index, part) in parts.iter().enumerate() {
                    out.push_str(part);
                    if let Some(expr) = exprs.get(index) {
                        let value = self.eval_expr(expr, env)?;
                        out.push_str(&value.to_display());
                    }
                }
                self.charge(out.len() / 64 + 1)?;
                Ok(Value::String(out))
            }
            Expr::Bool(value) => Ok(Value::Bool(*value)),
            Expr::Null => Ok(Value::Null),
            Expr::Undefined => Ok(Value::Undefined),
            Expr::Ident(name) => Ok(Env::get(env, name).unwrap_or(Value::Undefined)),
            Expr::Array(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items {
                    if let Expr::Spread(inner) = item {
                        let spread = self.eval_expr(inner, env)?;
                        self.extend_spread(&mut values, spread)?;
                    } else {
                        values.push(self.eval_expr(item, env)?);
                    }
                }
                Ok(Value::array(values))
            }
            Expr::Spread(_) => Err(JsError::new("SyntaxError: unexpected spread")),
            Expr::Object(entries) => {
                let mut object: Vec<(String, Value)> = Vec::with_capacity(entries.len());
                for (key, expr) in entries {
                    let value = self.eval_expr(expr, env)?;
                    if let Some(pair) = object.iter_mut().find(|(name, _)| name == key) {
                        pair.1 = value;
                    } else {
                        object.push((key.clone(), value));
                    }
                }
                Ok(Value::object(object))
            }
            Expr::Unary { op, expr } => {
                let value = self.eval_expr(expr, env)?;
                Ok(match op {
                    UnaryOp::Neg => Value::Number(-value.to_number()),
                    UnaryOp::Pos => Value::Number(value.to_number()),
                    UnaryOp::Not => Value::Bool(!value.is_truthy()),
                    UnaryOp::Typeof => Value::String(value.type_name().to_string()),
                    UnaryOp::Void => Value::Undefined,
                    UnaryOp::Await => self.await_value(value)?,
                })
            }
            Expr::Binary { op, left, right } => {
                let left = self.eval_expr(left, env)?;
                let right = self.eval_expr(right, env)?;
                if matches!(op, BinOp::InstanceOf) {
                    return self.eval_instanceof(&left, &right);
                }
                if matches!(op, BinOp::Add) {
                    let extra = match (&left, &right) {
                        (Value::String(a), Value::String(b)) => (a.len() + b.len()) / 64 + 1,
                        (Value::String(a), _) | (_, Value::String(a)) => a.len() / 64 + 1,
                        _ => 0,
                    };
                    if extra > 0 {
                        self.charge(extra)?;
                    }
                }
                Ok(apply_binary(*op, &left, &right))
            }
            Expr::Logical { op, left, right } => {
                let left = self.eval_expr(left, env)?;
                match op {
                    LogicalOp::And => {
                        if left.is_truthy() {
                            self.eval_expr(right, env)
                        } else {
                            Ok(left)
                        }
                    }
                    LogicalOp::Or => {
                        if left.is_truthy() {
                            Ok(left)
                        } else {
                            self.eval_expr(right, env)
                        }
                    }
                    LogicalOp::Nullish => {
                        if matches!(left, Value::Undefined | Value::Null) {
                            self.eval_expr(right, env)
                        } else {
                            Ok(left)
                        }
                    }
                }
            }
            Expr::Assign { op, target, value } => {
                if matches!(op, AssignOp::Set) {
                    let value = self.eval_expr(value, env)?;
                    self.assign_target(target, env, value)
                } else {
                    let old = self.read_target(target, env)?;
                    let rhs = self.eval_expr(value, env)?;
                    let bin = match op {
                        AssignOp::Add => BinOp::Add,
                        AssignOp::Sub => BinOp::Sub,
                        AssignOp::Mul => BinOp::Mul,
                        AssignOp::Div => BinOp::Div,
                        AssignOp::Mod => BinOp::Mod,
                        AssignOp::Set => BinOp::Add,
                    };
                    let updated = apply_binary(bin, &old, &rhs);
                    self.assign_target(target, env, updated)
                }
            }
            Expr::Update {
                target,
                delta,
                prefix,
            } => {
                let old = self.read_target(target, env)?;
                let old_number = old.to_number();
                let updated = Value::Number(old_number + delta);
                let result = self.assign_target(target, env, updated)?;
                if *prefix {
                    Ok(result)
                } else {
                    Ok(Value::Number(old_number))
                }
            }
            Expr::Conditional {
                cond,
                then_expr,
                else_expr,
            } => {
                if self.eval_expr(cond, env)?.is_truthy() {
                    self.eval_expr(then_expr, env)
                } else {
                    self.eval_expr(else_expr, env)
                }
            }
            Expr::Member {
                object,
                property,
                optional,
            } => {
                let receiver = self.eval_expr(object, env)?;
                if *optional && matches!(receiver, Value::Undefined | Value::Null) {
                    return Ok(Value::Undefined);
                }
                let key = self.member_key(property, env)?;
                self.get_property(&receiver, &key)
            }
            Expr::Call {
                callee,
                args,
                optional,
            } => {
                if let Expr::Member {
                    object,
                    property,
                    optional: member_optional,
                } = callee.as_ref()
                {
                    let receiver = self.eval_expr(object, env)?;
                    if *member_optional && matches!(receiver, Value::Undefined | Value::Null) {
                        return Ok(Value::Undefined);
                    }
                    let key = self.member_key(property, env)?;
                    let method = self.get_property(&receiver, &key)?;
                    if (*optional || *member_optional)
                        && matches!(method, Value::Undefined | Value::Null)
                    {
                        return Ok(Value::Undefined);
                    }
                    let values = self.eval_args(args, env)?;
                    self.call_method(receiver, &key, values)
                } else if let Expr::SuperMember {
                    property,
                    optional: super_optional,
                } = callee.as_ref()
                {
                    let receiver = Env::get(env, "this").unwrap_or(Value::Undefined);
                    let method = self.eval_super_member(env, property, *super_optional)?;
                    if *optional && matches!(method, Value::Undefined | Value::Null) {
                        return Ok(Value::Undefined);
                    }
                    let values = self.eval_args(args, env)?;
                    self.call_value(method, receiver, values)
                } else {
                    let callable = self.eval_expr(callee, env)?;
                    if *optional && matches!(callable, Value::Undefined | Value::Null) {
                        return Ok(Value::Undefined);
                    }
                    let values = self.eval_args(args, env)?;
                    self.call_value(callable, Value::Undefined, values)
                }
            }
            Expr::Function {
                name,
                params,
                body,
                is_async,
                is_arrow,
            } => Ok(Value::Function(Function::with_flags(
                name.clone(),
                params.clone(),
                Rc::new(body.clone()),
                Rc::clone(env),
                false,
                *is_arrow,
                *is_async,
            ))),
            Expr::Class {
                name,
                super_class,
                methods,
                fields,
            } => self.make_class(
                name.clone(),
                super_class.as_deref(),
                methods,
                fields,
                env,
            ),
            Expr::Await(inner) => {
                let value = self.eval_expr(inner, env)?;
                self.await_value(value)
            }
            Expr::SuperCall(args) => {
                let values = self.eval_args(args, env)?;
                let receiver = Env::get(env, "this").unwrap_or(Value::Undefined);
                let super_ctor = match Env::get(env, "__super_ctor") {
                    Some(Value::Function(function)) => function,
                    _ => return Err(JsError::new("ReferenceError: super() outside derived class")),
                };
                let result = self.call_function(&super_ctor, receiver, values)?;
                match result {
                    Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
                    other => return Ok(other),
                }
                Ok(Value::Undefined)
            }
            Expr::SuperMember {
                property,
                optional,
            } => self.eval_super_member(env, property, *optional),
            Expr::New { callee, args } => {
                let callable = self.eval_expr(callee, env)?;
                let values = self.eval_args(args, env)?;
                self.construct_value(callable, values)
            }
        }
    }

    fn eval_args(&mut self, args: &[Expr], env: &EnvRef) -> Result<Vec<Value>, JsError> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            if let Expr::Spread(inner) = arg {
                let spread = self.eval_expr(inner, env)?;
                self.extend_spread(&mut values, spread)?;
            } else {
                values.push(self.eval_expr(arg, env)?);
            }
        }
        Ok(values)
    }

    fn extend_spread(&mut self, values: &mut Vec<Value>, spread: Value) -> Result<(), JsError> {
        match spread {
            Value::Array(items) => {
                let snapshot = items.borrow().clone();
                if values.len() + snapshot.len() > 4096 {
                    return Err(JsError::new("spread limit reached"));
                }
                values.extend(snapshot);
            }
            Value::String(text) => {
                for ch in text.chars() {
                    if values.len() >= 4096 {
                        return Err(JsError::new("spread limit reached"));
                    }
                    values.push(Value::String(ch.to_string()));
                }
            }
            other => {
                return Err(JsError::new(format!(
                    "TypeError: {} is not spreadable",
                    other.type_name()
                )));
            }
        }
        Ok(())
    }

    fn eval_super_member(
        &mut self,
        env: &EnvRef,
        property: &Expr,
        optional: bool,
    ) -> Result<Value, JsError> {
        let key = self.member_key(property, env)?;
        let Some(Value::Object(proto)) = Env::get(env, "__super_proto") else {
            if optional {
                return Ok(Value::Undefined);
            }
            return Err(JsError::new("ReferenceError: super outside derived class"));
        };
        let mut current = Some(proto);
        let mut guard = 0usize;
        while let Some(object) = current {
            guard += 1;
            if guard > 64 {
                break;
            }
            let borrowed = object.borrow();
            if let Some((_, value)) = borrowed.iter().rev().find(|(name, _)| name == &key) {
                return Ok(value.clone());
            }
            current = borrowed.iter().rev().find(|(name, _)| name == "__proto__").and_then(
                |(_, value)| match value {
                    Value::Object(parent) => Some(Rc::clone(parent)),
                    _ => None,
                },
            );
        }
        if optional {
            Ok(Value::Undefined)
        } else {
            Err(JsError::new(format!(
                "TypeError: super has no method '{}'",
                key
            )))
        }
    }

    fn eval_instanceof(&mut self, left: &Value, right: &Value) -> Result<Value, JsError> {
        if let Value::Function(function) = right {
            let wanted = Rc::clone(&function.prototype.borrow());
            let mut current = match left {
                Value::Instance { prototype, .. } => Some(Rc::clone(prototype)),
                _ => None,
            };
            let mut guard = 0usize;
            while let Some(proto) = current {
                guard += 1;
                if guard > 64 {
                    break;
                }
                if Rc::ptr_eq(&proto, &wanted) {
                    return Ok(Value::Bool(true));
                }
                let next = proto
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(name, _)| name == "__proto__")
                    .and_then(|(_, value)| match value {
                        Value::Object(parent) => Some(Rc::clone(parent)),
                        _ => None,
                    });
                current = next;
            }
            return Ok(Value::Bool(false));
        }
        if let Value::Native(id) = right {
            let result = match id {
                NativeId::ErrorFn => matches!(left, Value::Error(_)),
                NativeId::RegExpCtor => matches!(left, Value::RegExp(_)),
                NativeId::PromiseCtor => matches!(left, Value::Promise(_)),
                NativeId::ArrayIsArray => matches!(left, Value::Array(_)),
                _ => false,
            };
            return Ok(Value::Bool(result));
        }
        if let Value::Object(entries) = right {
            let entries = entries.borrow();
            let is_array_ctor = entries.iter().any(|(name, value)| {
                name == "isArray" && matches!(value, Value::Native(NativeId::ArrayIsArray))
            });
            if is_array_ctor {
                return Ok(Value::Bool(matches!(left, Value::Array(_))));
            }
            let is_object_ctor = entries.iter().any(|(name, _)| name == "keys");
            if is_object_ctor {
                return Ok(Value::Bool(matches!(
                    left,
                    Value::Array(_)
                        | Value::Object(_)
                        | Value::Instance { .. }
                        | Value::Function(_)
                        | Value::RegExp(_)
                        | Value::Promise(_)
                        | Value::Error(_)
                )));
            }
        }
        Ok(Value::Bool(false))
    }

    fn await_value(&mut self, value: Value) -> Result<Value, JsError> {
        if let Value::Promise(promise) = value {
            let mut guard = 0usize;
            loop {
                let state = promise.borrow().state.clone();
                match state {
                    PromiseState::Fulfilled(value) => return Ok(value),
                    PromiseState::Rejected(error) => {
                        return Err(JsError::new(error.to_display()))
                    }
                    PromiseState::Pending => {
                        guard += 1;
                        if guard > 64 {
                            return Err(JsError::new("await: promise never settled"));
                        }
                        if self.microtasks.is_empty() {
                            if self.timers.is_empty() {
                                return Err(JsError::new("await: promise is still pending"));
                            }
                            let errors = self.run_timers();
                            if let Some(error) = errors.into_iter().next() {
                                return Err(error);
                            }
                        } else {
                            let errors = self.run_microtasks();
                            if let Some(error) = errors.into_iter().next() {
                                return Err(error);
                            }
                        }
                    }
                }
            }
        } else {
            Ok(value)
        }
    }

    fn make_class(
        &mut self,
        name: Option<String>,
        super_class: Option<&Expr>,
        methods: &[ClassMethod],
        fields: &[ClassField],
        env: &EnvRef,
    ) -> Result<Value, JsError> {
        let mut super_ctor = None;
        let mut super_proto = None;
        if let Some(expr) = super_class {
            let value = self.eval_expr(expr, env)?;
            match value {
                Value::Function(function) => {
                    super_proto = Some(Rc::clone(&function.prototype.borrow()));
                    super_ctor = Some(function);
                }
                _ => {
                    return Err(JsError::new(
                        "TypeError: class extends value is not a constructor",
                    ))
                }
            }
        }
        let mut params = Vec::new();
        let mut body = Rc::new(Vec::new());
        let mut prototype: Vec<(String, Value)> = Vec::new();
        if let Some(parent) = &super_proto {
            prototype.push(("__proto__".to_string(), Value::Object(Rc::clone(parent))));
        }
        let mut statics = Vec::new();
        let class_label = name.clone().unwrap_or_else(|| "class".to_string());
        for method in methods {
            let mut function = Function::with_flags(
                Some(format!("{}.{}", class_label, method.name)),
                method.params.clone(),
                Rc::new(method.body.clone()),
                Rc::clone(env),
                false,
                false,
                method.is_async,
            );
            if let Some(inner) = Rc::get_mut(&mut function) {
                inner.super_ctor = super_ctor.clone();
                inner.super_proto = super_proto.clone();
            }
            if method.is_static {
                statics.push((method.name.clone(), Value::Function(function)));
            } else if method.name == "constructor" {
                params = method.params.clone();
                body = Rc::new(method.body.clone());
            } else {
                prototype.push((method.name.clone(), Value::Function(function)));
            }
        }
        for field in fields.iter().filter(|field| field.is_static) {
            let value = match &field.value {
                Some(expr) => self.eval_expr(expr, env)?,
                None => Value::Undefined,
            };
            statics.retain(|(key, _)| key != &field.name);
            statics.push((field.name.clone(), value));
        }
        let instance_fields: Vec<ClassField> = fields
            .iter()
            .filter(|field| !field.is_static)
            .cloned()
            .collect();
        let prototype = Rc::new(core::cell::RefCell::new(prototype));
        let function = Function::class_full(
            name,
            params,
            body,
            Rc::clone(env),
            prototype,
            statics,
            super_ctor,
            super_proto,
            instance_fields,
        );
        function.prototype.borrow().borrow_mut().push((
            "constructor".to_string(),
            Value::Function(Rc::clone(&function)),
        ));
        Ok(Value::Function(function))
    }

    fn init_instance_fields(
        &mut self,
        function: &Rc<Function>,
        this: &Value,
        env: &EnvRef,
    ) -> Result<(), JsError> {
        if function.instance_fields.is_empty() {
            return Ok(());
        }
        if let Value::Instance { props, .. } = this {
            for field in &function.instance_fields {
                let value = match &field.value {
                    Some(expr) => self.eval_expr(expr, env)?,
                    None => Value::Undefined,
                };
                let mut entries = props.borrow_mut();
                if let Some(pair) = entries.iter_mut().find(|(name, _)| name == &field.name) {
                    pair.1 = value;
                } else {
                    entries.push((field.name.clone(), value));
                }
            }
        }
        Ok(())
    }

    fn construct_value(&mut self, callable: Value, args: Vec<Value>) -> Result<Value, JsError> {
        match callable {
            Value::Function(function) => {
                if function.is_arrow {
                    return Err(JsError::new("TypeError: arrow functions cannot be constructors"));
                }
                if self.depth >= MAX_DEPTH {
                    return Err(JsError::depth_limit());
                }
                use core::cell::RefCell;
                let props: ObjectRef = Rc::new(RefCell::new(Vec::new()));
                let prototype = Rc::clone(&function.prototype.borrow());
                let instance = Value::Instance {
                    props: Rc::clone(&props),
                    prototype,
                };
                self.depth += 1;
                let result = if function.is_class && function.body.is_empty() {
                    let mut outcome = Ok(Value::Undefined);
                    if let Some(parent) = function.super_ctor.clone() {
                        match self.call_function_body(&parent, instance.clone(), args) {
                            Ok(value) => {
                                if !matches!(
                                    value,
                                    Value::Undefined
                                        | Value::Null
                                        | Value::Bool(_)
                                        | Value::Number(_)
                                        | Value::String(_)
                                ) {
                                    outcome = Ok(value);
                                }
                            }
                            Err(error) => outcome = Err(error),
                        }
                    }
                    if outcome.is_ok() {
                        let field_env = Env::child(&function.closure, true);
                        Env::declare(&field_env, "this", instance.clone());
                        if let Err(error) = self.init_instance_fields(&function, &instance, &field_env) {
                            outcome = Err(error);
                        }
                    }
                    outcome
                } else {
                    self.call_function_body(&function, instance.clone(), args)
                };
                self.depth -= 1;
                let result = result?;
                match result {
                    Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
                        Ok(instance)
                    }
                    other => Ok(other),
                }
            }
            Value::Native(NativeId::ErrorFn) => self.call_native(NativeId::ErrorFn, Value::Undefined, args),
            Value::Native(NativeId::PromiseCtor) => self.construct_promise(args),
            Value::Native(NativeId::RegExpCtor) => {
                self.call_native(NativeId::RegExpCtor, Value::Undefined, args)
            }
            Value::Native(NativeId::DateCtor) => {
                self.call_native(NativeId::DateCtor, Value::Undefined, args)
            }
            other => Err(JsError::new(format!(
                "TypeError: {} is not a constructor",
                other.to_display()
            ))),
        }
    }

    fn member_key(&mut self, property: &Expr, env: &EnvRef) -> Result<String, JsError> {
        let value = self.eval_expr(property, env)?;
        Ok(match value {
            Value::String(text) => text,
            Value::Number(number) => number_to_string(number),
            _ => value.to_display(),
        })
    }

    fn read_target(&mut self, target: &Expr, env: &EnvRef) -> Result<Value, JsError> {
        match target {
            Expr::Ident(name) => Ok(Env::get(env, name).unwrap_or(Value::Undefined)),
            Expr::Member {
                object, property, ..
            } => {
                let receiver = self.eval_expr(object, env)?;
                let key = self.member_key(property, env)?;
                self.get_property(&receiver, &key)
            }
            _ => Err(JsError::new("invalid assignment target")),
        }
    }

    fn assign_target(
        &mut self,
        target: &Expr,
        env: &EnvRef,
        value: Value,
    ) -> Result<Value, JsError> {
        match target {
            Expr::Ident(name) => {
                Env::assign(env, name, value.clone());
                Ok(value)
            }
            Expr::Member {
                object, property, ..
            } => {
                let receiver = self.eval_expr(object, env)?;
                let key = self.member_key(property, env)?;
                self.set_property(&receiver, &key, value)
            }
            _ => Err(JsError::new("invalid assignment target")),
        }
    }

    fn call_value(
        &mut self,
        callable: Value,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        match callable {
            Value::Function(function) => {
                if function.is_class {
                    return Err(JsError::new(
                        "TypeError: class constructor cannot be invoked without 'new'",
                    ));
                }
                self.call_function(&function, this, args)
            }
            Value::Native(id) => self.call_native(id, this, args),
            other => Err(JsError::new(format!(
                "TypeError: {} is not a function",
                other.to_display()
            ))),
        }
    }

    fn call_function(
        &mut self,
        function: &Rc<Function>,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        if self.depth >= MAX_DEPTH {
            return Err(JsError::depth_limit());
        }
        self.depth += 1;
        let result = self.call_function_body(function, this, args);
        self.depth -= 1;
        result
    }

    fn call_function_body(
        &mut self,
        function: &Rc<Function>,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        if function.is_async {
            let promise = PromiseData::new_ref();
            let result = self.call_function_sync(function, this, args);
            match result {
                Ok(value) => self.resolve_promise(&promise, value),
                Err(error) => self.reject_promise(&promise, Value::Error(error.message)),
            }
            return Ok(Value::Promise(promise));
        }
        self.call_function_sync(function, this, args)
    }

    fn call_function_sync(
        &mut self,
        function: &Rc<Function>,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        let call_env = Env::child(&function.closure, true);
        let effective_this = if function.is_arrow {
            Env::get(&function.closure, "this").unwrap_or(this)
        } else {
            this
        };
        Env::declare(&call_env, "this", effective_this.clone());
        if let Some(name) = &function.name {
            Env::declare(&call_env, name, Value::Function(Rc::clone(function)));
        }
        let argc = args.len();
        let mut arg_index = 0usize;
        for param in function.params.iter() {
            if param.rest {
                let rest = if arg_index < argc {
                    args[arg_index..].to_vec()
                } else {
                    Vec::new()
                };
                Env::declare(&call_env, &param.name, Value::array(rest));
                arg_index = argc;
            } else {
                let mut value = args
                    .get(arg_index)
                    .cloned()
                    .unwrap_or(Value::Undefined);
                arg_index += 1;
                if matches!(value, Value::Undefined) {
                    if let Some(default) = &param.default {
                        value = self.eval_expr(default, &call_env)?;
                    }
                }
                Env::declare(&call_env, &param.name, value);
            }
        }
        Env::declare(&call_env, "arguments", Value::array(args));
        if let Some(super_ctor) = &function.super_ctor {
            Env::declare(
                &call_env,
                "__super_ctor",
                Value::Function(Rc::clone(super_ctor)),
            );
        }
        if let Some(super_proto) = &function.super_proto {
            Env::declare(
                &call_env,
                "__super_proto",
                Value::Object(Rc::clone(super_proto)),
            );
        }
        if function.is_class && !function.is_arrow {
            self.init_instance_fields(function, &effective_this, &call_env)?;
        }
        let body = Rc::clone(&function.body);
        self.hoist_functions(&body, &call_env);
        for statement in body.iter() {
            match self.exec_stmt(statement, &call_env)? {
                Flow::Normal => {}
                Flow::Return(value) => return Ok(value),
                Flow::Break | Flow::Continue => {}
            }
        }
        Ok(Value::Undefined)
    }

    fn construct_promise(&mut self, args: Vec<Value>) -> Result<Value, JsError> {
        let promise = PromiseData::new_ref();
        let executor = arg_at(&args, 0);
        if matches!(executor, Value::Function(_) | Value::Native(_)) {
            let resolve_id = self.resolvers.len() as u32;
            self.resolvers.push(PromiseResolver {
                promise: Rc::clone(&promise),
                is_reject: false,
            });
            let reject_id = self.resolvers.len() as u32;
            self.resolvers.push(PromiseResolver {
                promise: Rc::clone(&promise),
                is_reject: true,
            });
            let result = self.call_value(
                executor,
                Value::Undefined,
                vec![
                    Value::Native(NativeId::PromiseResolveFn(resolve_id)),
                    Value::Native(NativeId::PromiseRejectFn(reject_id)),
                ],
            );
            if let Err(error) = result {
                self.reject_promise(&promise, Value::Error(error.message));
            }
        } else if !matches!(executor, Value::Undefined) {
            return Err(JsError::new("TypeError: Promise resolver is not a function"));
        }
        Ok(Value::Promise(promise))
    }

    fn fulfill_promise(&mut self, promise: &PromiseRef, value: Value) {
        let reactions = {
            let mut data = promise.borrow_mut();
            if !matches!(data.state, PromiseState::Pending) {
                return;
            }
            data.state = PromiseState::Fulfilled(value.clone());
            core::mem::take(&mut data.reactions)
        };
        for reaction in reactions {
            self.enqueue_reaction(reaction, value.clone(), false);
        }
    }

    fn reject_promise(&mut self, promise: &PromiseRef, value: Value) {
        let reactions = {
            let mut data = promise.borrow_mut();
            if !matches!(data.state, PromiseState::Pending) {
                return;
            }
            data.state = PromiseState::Rejected(value.clone());
            core::mem::take(&mut data.reactions)
        };
        for reaction in reactions {
            self.enqueue_reaction(reaction, value.clone(), true);
        }
    }

    fn enqueue_reaction(&mut self, reaction: PromiseReaction, value: Value, is_reject: bool) {
        let handler = if is_reject {
            reaction.on_rejected
        } else {
            reaction.on_fulfilled
        };
        self.microtasks.push(Microtask {
            handler,
            arg: value,
            is_reject,
            next: reaction.next,
        });
    }

    fn resolve_promise(&mut self, promise: &PromiseRef, value: Value) {
        if let Value::Promise(other) = &value {
            if Rc::ptr_eq(promise, other) {
                self.fulfill_promise(promise, Value::Undefined);
                return;
            }
            let state = other.borrow().state.clone();
            match state {
                PromiseState::Fulfilled(inner) => self.resolve_promise(promise, inner),
                PromiseState::Rejected(error) => self.reject_promise(promise, error),
                PromiseState::Pending => {
                    let mut data = other.borrow_mut();
                    if matches!(data.state, PromiseState::Pending) {
                        data.reactions.push(PromiseReaction {
                            on_fulfilled: None,
                            on_rejected: None,
                            next: Rc::clone(promise),
                        });
                        return;
                    }
                    drop(data);
                    let state = other.borrow().state.clone();
                    match state {
                        PromiseState::Fulfilled(inner) => self.resolve_promise(promise, inner),
                        PromiseState::Rejected(error) => self.reject_promise(promise, error),
                        PromiseState::Pending => {}
                    }
                }
            }
            return;
        }
        self.fulfill_promise(promise, value);
    }

    fn promise_then(
        &mut self,
        promise: &PromiseRef,
        on_fulfilled: Value,
        on_rejected: Value,
    ) -> Value {
        let next = PromiseData::new_ref();
        let reaction = PromiseReaction {
            on_fulfilled: match on_fulfilled {
                Value::Undefined | Value::Null => None,
                other => Some(other),
            },
            on_rejected: match on_rejected {
                Value::Undefined | Value::Null => None,
                other => Some(other),
            },
            next: Rc::clone(&next),
        };
        let state = promise.borrow().state.clone();
        match state {
            PromiseState::Pending => {
                promise.borrow_mut().reactions.push(reaction);
            }
            PromiseState::Fulfilled(value) => self.enqueue_reaction(reaction, value, false),
            PromiseState::Rejected(error) => self.enqueue_reaction(reaction, error, true),
        }
        Value::Promise(next)
    }

    fn run_microtasks(&mut self) -> Vec<JsError> {
        let errors = Vec::new();
        let mut ran = 0usize;
        while !self.microtasks.is_empty() && ran < 256 {
            let task = self.microtasks.remove(0);
            ran += 1;
            self.steps_left = MAX_STEPS;
            if let Some(handler) = task.handler {
                match self.call_value(handler, Value::Undefined, vec![task.arg.clone()]) {
                    Ok(value) => self.resolve_promise(&task.next, value),
                    Err(error) => {
                        let message = error.message.clone();
                        self.reject_promise(&task.next, Value::Error(message));
                    }
                }
            } else if task.is_reject {
                self.reject_promise(&task.next, task.arg);
            } else {
                self.resolve_promise(&task.next, task.arg);
            }
        }
        errors
    }

    fn construct_fetch(&mut self, args: Vec<Value>) -> Result<Value, JsError> {
        let promise = PromiseData::new_ref();
        if args.is_empty() {
            self.reject_promise(&promise, Value::Error("TypeError: fetch requires a URL".to_string()));
            return Ok(Value::Promise(promise));
        }
        let url = arg_at(&args, 0).to_display();
        let mut method = String::from("GET");
        let mut body: Option<String> = None;
        if args.len() >= 2 && !matches!(arg_at(&args, 1), Value::Undefined | Value::Null) {
            let options = arg_at(&args, 1);
            if !matches!(options, Value::Object(_) | Value::Instance { .. }) {
                self.reject_promise(
                    &promise,
                    Value::Error("TypeError: fetch options must be an object".to_string()),
                );
                return Ok(Value::Promise(promise));
            }
            match self.get_property(&options, "method") {
                Ok(Value::Undefined) | Ok(Value::Null) => {}
                Ok(value) => method = value.to_display().to_ascii_uppercase(),
                Err(error) => {
                    self.reject_promise(&promise, Value::Error(error.message));
                    return Ok(Value::Promise(promise));
                }
            }
            match self.get_property(&options, "headers") {
                Ok(Value::Object(_)) | Ok(Value::Instance { .. }) | Ok(Value::Undefined) | Ok(Value::Null) => {}
                _ => {
                    self.reject_promise(
                        &promise,
                        Value::Error("TypeError: fetch headers must be an object".to_string()),
                    );
                    return Ok(Value::Promise(promise));
                }
            }
            match self.get_property(&options, "body") {
                Ok(Value::Undefined) | Ok(Value::Null) => {}
                Ok(Value::String(text)) => body = Some(text),
                Ok(other) => {
                    self.reject_promise(
                        &promise,
                        Value::Error(format!(
                            "TypeError: fetch body is {}",
                            other.type_name()
                        )),
                    );
                    return Ok(Value::Promise(promise));
                }
                Err(error) => {
                    self.reject_promise(&promise, Value::Error(error.message));
                    return Ok(Value::Promise(promise));
                }
            }
        }
        if method != "GET" && method != "POST" {
            self.reject_promise(
                &promise,
                Value::Error(format!("TypeError: fetch method {} is not supported", method)),
            );
            return Ok(Value::Promise(promise));
        }
        if method == "GET" {
            body = None;
        }
        match self.fetch_resource(&url, &method, body.as_deref()) {
            Ok(resource) => {
                let response = self.response_object(resource);
                self.resolve_promise(&promise, response);
            }
            Err(error) if self.online && self.waiting.len() < 32 && error.message.starts_with("Failed to fetch: ") => {
                let id = self.next_request;
                self.next_request += 1;
                self.requests.push(PendingFetch { id, url: resolve_url(&self.url, &url), method, body });
                self.waiting.push((id, Rc::clone(&promise)));
            }
            Err(error) => {
                self.reject_promise(&promise, Value::Error(error.message));
            }
        }
        Ok(Value::Promise(promise))
    }

    fn response_object(&mut self, resource: FetchResource) -> Value {
        let id = self.responses.len() as u32;
        let object = Value::object(vec![
            ("ok".to_string(), Value::Bool(resource.ok)),
            ("status".to_string(), Value::Number(resource.status)),
            ("statusText".to_string(), Value::String(resource.status_text.clone())),
            ("url".to_string(), Value::String(resource.url.clone())),
            ("json".to_string(), Value::Native(NativeId::ResponseJson(id))),
            ("text".to_string(), Value::Native(NativeId::ResponseText(id))),
        ]);
        self.responses.push(resource);
        object
    }

    /// May a script of this page read an answer from `url`?
    fn readable(&self, url: &str, resource: &FetchResource) -> bool {
        let origin = url_origin(&self.url).unwrap_or_default();
        if !origin.is_empty() && origin == url_origin(url).unwrap_or_default() { return true; }
        resource.allow_origin.as_deref().is_some_and(|value| {
            let value = value.trim();
            value == "*" || value.eq_ignore_ascii_case(&origin) || value.eq_ignore_ascii_case(&origin.replace(":443", ""))
        })
    }

    fn fetch_resource(
        &self,
        url: &str,
        method: &str,
        body: Option<&str>,
    ) -> Result<FetchResource, JsError> {
        let resolved = resolve_url(&self.url, url);
        if let Some(rest) = resolved.strip_prefix("data:") {
            if method != "GET" {
                return Err(JsError::new("TypeError: data URLs only support GET"));
            }
            let Some((meta, payload)) = rest.split_once(',') else {
                return Err(JsError::new("TypeError: malformed data URL"));
            };
            let body = if meta.contains(";base64") {
                decode_base64(payload)
            } else {
                percent_decode(payload)
            };
            return Ok(FetchResource {
                body,
                status: 200.0,
                ok: true,
                status_text: "OK".to_string(),
                method: "GET".to_string(),
                request_body: None,
                allow_origin: None,
                content_type: "text/plain".to_string(),
                url: resolved.clone(),
            });
        }
        if resolved.starts_with("http://") || !resolved.starts_with("https://") {
            return Err(JsError::new(format!(
                "TypeError: only HTTPS fetch is allowed: {}",
                resolved
            )));
        }
        let origin = url_origin(&self.url).unwrap_or_default();
        let target_origin = url_origin(&resolved).unwrap_or_default();
        let cross_origin = origin.is_empty() || origin != target_origin;
        if cross_origin && method != "GET" {
            return Err(JsError::new(
                "TypeError: CORS blocked cross-origin non-GET fetch".to_string(),
            ));
        }
        let found = self.fetch_map.iter().rev().find(|(key, resource)| {
            if key != &resolved && key != url {
                return false;
            }
            if resource.method != method {
                return false;
            }
            if method != "GET" {
                match (&resource.request_body, body) {
                    (Some(expected), Some(actual)) => {
                        if expected != actual {
                            return false;
                        }
                    }
                    (Some(_), None) => return false,
                    _ => {}
                }
            }
            true
        });
        let Some((_, resource)) = found else {
            return Err(JsError::new(format!("Failed to fetch: {}", resolved)));
        };
        if !self.readable(&resolved, resource) {
            return Err(JsError::new(
                "TypeError: CORS blocked cross-origin response".to_string(),
            ));
        }
        Ok(resource.clone())
    }

    fn call_native(
        &mut self,
        id: NativeId,
        this: Value,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        let value = match id {
            NativeId::ParseInt => {
                let text = arg_at(&args, 0).to_display();
                let radix_value = arg_at(&args, 1).to_number();
                let radix = if radix_value.is_finite() {
                    radix_value as i32
                } else {
                    10
                };
                Value::Number(parse_int_js(&text, radix))
            }
            NativeId::ParseFloat => Value::Number(parse_float_js(&arg_at(&args, 0).to_display())),
            NativeId::IsNaN => Value::Bool(arg_at(&args, 0).to_number().is_nan()),
            NativeId::StringFn => {
                let out = if args.is_empty() {
                    String::new()
                } else {
                    arg_at(&args, 0).to_display()
                };
                Value::String(out)
            }
            NativeId::NumberFn => {
                let number = if args.is_empty() {
                    0.0
                } else {
                    arg_at(&args, 0).to_number()
                };
                Value::Number(number)
            }
            NativeId::BooleanFn => Value::Bool(arg_at(&args, 0).is_truthy()),
            NativeId::Alert => {
                let text = args
                    .iter()
                    .map(|value| value.to_display())
                    .collect::<Vec<String>>()
                    .join(" ");
                self.push_log(format!("alert: {}", text));
                Value::Undefined
            }
            NativeId::ConsoleLog | NativeId::ConsoleWarn | NativeId::ConsoleError => {
                let text = args
                    .iter()
                    .map(|value| value.to_display())
                    .collect::<Vec<String>>()
                    .join(" ");
                let prefix = if matches!(id, NativeId::ConsoleWarn) {
                    "WARN: "
                } else if matches!(id, NativeId::ConsoleError) {
                    "ERROR: "
                } else {
                    ""
                };
                self.push_log(format!("{}{}", prefix, text));
                Value::Undefined
            }
            NativeId::JsonStringify => match json_stringify(&arg_at(&args, 0)) {
                Some(text) => Value::String(text),
                None => Value::Undefined,
            },
            NativeId::JsonParse => {
                let text = arg_at(&args, 0).to_display();
                match json_parse(&text) {
                    Ok(value) => value,
                    Err(reason) => {
                        return Err(JsError::new(format!("SyntaxError: JSON.parse: {}", reason)));
                    }
                }
            }
            NativeId::SetTimeout => {
                let callback = arg_at(&args, 0);
                let timer_callback = match callback {
                    Value::Function(function) => TimerCallback::Function(function),
                    Value::String(source) => TimerCallback::Source(source),
                    other => {
                        return Err(JsError::new(format!(
                            "TypeError: setTimeout callback is {}",
                            other.type_name()
                        )));
                    }
                };
                if self.timers.len() >= MAX_TIMERS {
                    return Err(JsError::new("timer queue limit reached"));
                }
                let id = self.next_timer_id;
                self.next_timer_id = self.next_timer_id.wrapping_add(1).max(1);
                let callback_args = if args.len() > 2 { args[2..].to_vec() } else { Vec::new() };
                let delay = arg_at(&args, 1).to_number();
                let delay_ms = if delay.is_finite() && delay > 0.0 {
                    (delay as u64).min(60_000)
                } else {
                    0
                };
                self.timers.push(Timer {
                    id,
                    callback: timer_callback,
                    args: callback_args,
                    due_ms: self.now_ms.saturating_add(delay_ms),
                    interval_ms: delay_ms,
                    repeat: false,
                });
                Value::Number(id as f64)
            }
            NativeId::SetInterval => {
                let callback = arg_at(&args, 0);
                let timer_callback = match callback {
                    Value::Function(function) => TimerCallback::Function(function),
                    Value::String(source) => TimerCallback::Source(source),
                    other => {
                        return Err(JsError::new(format!(
                            "TypeError: setInterval callback is {}",
                            other.type_name()
                        )));
                    }
                };
                if self.timers.len() >= MAX_TIMERS {
                    return Err(JsError::new("timer queue limit reached"));
                }
                let delay = arg_at(&args, 1).to_number();
                let delay_ms = if delay.is_finite() && delay > 0.0 {
                    (delay as u64).min(60_000)
                } else {
                    1
                };
                let id = self.next_timer_id;
                self.next_timer_id = self.next_timer_id.wrapping_add(1).max(1);
                let callback_args = if args.len() > 2 { args[2..].to_vec() } else { Vec::new() };
                self.timers.push(Timer {
                    id,
                    callback: timer_callback,
                    args: callback_args,
                    due_ms: self.now_ms.saturating_add(delay_ms),
                    interval_ms: delay_ms,
                    repeat: true,
                });
                Value::Number(id as f64)
            }
            NativeId::ClearTimeout | NativeId::ClearInterval => {
                let id = arg_at(&args, 0).to_number();
                self.timers.retain(|timer| timer.id as f64 != id);
                Value::Undefined
            }
            NativeId::RequestAnimationFrame => {
                let callback = arg_at(&args, 0);
                if !matches!(callback, Value::Function(_) | Value::Native(_)) {
                    return Err(JsError::new("TypeError: requestAnimationFrame callback is not a function"));
                }
                if self.animation_frames.len() >= MAX_TIMERS {
                    return Err(JsError::new("animation frame queue limit reached"));
                }
                let id = self.next_frame_id;
                self.next_frame_id = self.next_frame_id.wrapping_add(1).max(1);
                self.animation_frames.push(AnimationFrame { id, callback });
                Value::Number(id as f64)
            }
            NativeId::CancelAnimationFrame => {
                let id = arg_at(&args, 0).to_number();
                self.animation_frames.retain(|frame| frame.id as f64 != id);
                Value::Undefined
            }
            NativeId::DateNow => Value::Number(self.clock_ms),
            NativeId::DateCtor => {
                let time = if args.is_empty() {
                    self.clock_ms
                } else {
                    arg_at(&args, 0).to_number()
                };
                Value::Date(if time.is_finite() { time } else { f64::NAN })
            }
            NativeId::ObjectDefineProperty => {
                let target = arg_at(&args, 0);
                let key = arg_at(&args, 1).to_display();
                let descriptor = arg_at(&args, 2);
                let mut get_value = Value::Undefined;
                let mut set_value = Value::Undefined;
                let mut data_value = Value::Undefined;
                let mut has_data = false;
                if let Value::Object(_) | Value::Instance { .. } = &descriptor {
                    get_value = self.get_property(&descriptor, "get")?;
                    set_value = self.get_property(&descriptor, "set")?;
                    let value = self.get_property(&descriptor, "value")?;
                    if !matches!(value, Value::Undefined) {
                        data_value = value;
                        has_data = true;
                    }
                }
                let store: Option<ObjectRef> = match &target {
                    Value::Object(entries) => Some(Rc::clone(entries)),
                    Value::Instance { props, .. } => Some(Rc::clone(props)),
                    _ => None,
                };
                if let Some(store) = store {
                    let mut entries = store.borrow_mut();
                    if matches!(get_value, Value::Function(_)) {
                        let gkey = accessor_get_key(&key);
                        entries.retain(|(name, _)| name != &gkey);
                        entries.push((gkey, get_value));
                    }
                    if matches!(set_value, Value::Function(_)) {
                        let skey = accessor_set_key(&key);
                        entries.retain(|(name, _)| name != &skey);
                        entries.push((skey, set_value));
                    }
                    if has_data {
                        entries.retain(|(name, _)| name != &key);
                        entries.push((key, data_value));
                    }
                }
                target
            }
            NativeId::ObjectGetOwnPropertyDescriptor => {
                let target = arg_at(&args, 0);
                let key = arg_at(&args, 1).to_display();
                let entries = match &target {
                    Value::Object(entries) => Some(Rc::clone(entries)),
                    Value::Instance { props, .. } => Some(Rc::clone(props)),
                    _ => None,
                };
                let mut result = Vec::new();
                if let Some(entries) = entries {
                    let borrowed = entries.borrow();
                    if let Some((_, value)) = borrowed.iter().rev().find(|(name, _)| name == &key) {
                        result.push(("value".to_string(), value.clone()));
                        result.push(("writable".to_string(), Value::Bool(true)));
                    }
                    if let Some((_, value)) = borrowed
                        .iter()
                        .rev()
                        .find(|(name, _)| name == &accessor_get_key(&key))
                    {
                        result.push(("get".to_string(), value.clone()));
                    }
                    if let Some((_, value)) = borrowed
                        .iter()
                        .rev()
                        .find(|(name, _)| name == &accessor_set_key(&key))
                    {
                        result.push(("set".to_string(), value.clone()));
                    }
                }
                if result.is_empty() {
                    Value::Undefined
                } else {
                    Value::object(result)
                }
            }
            NativeId::ObjectCreate => {
                let proto = arg_at(&args, 0);
                let mut entries = Vec::new();
                if let Value::Object(parent) = proto {
                    entries.push(("__proto__".to_string(), Value::Object(parent)));
                }
                Value::object(entries)
            }
            NativeId::EventPreventDefault(state_id) => {
                if let Some(state) = self.events.get_mut(state_id as usize) {
                    state.prevented = true;
                }
                Self::set_event_entry(&this, "defaultPrevented", Value::Bool(true));
                Value::Undefined
            }
            NativeId::EventStopPropagation(state_id) => {
                if let Some(state) = self.events.get_mut(state_id as usize) {
                    state.stopped = true;
                }
                Value::Undefined
            }
            NativeId::EventStopImmediate(state_id) => {
                if let Some(state) = self.events.get_mut(state_id as usize) {
                    state.stopped = true;
                    state.immediate = true;
                }
                Value::Undefined
            }
            NativeId::MathAbs => Value::Number(f64::from_bits(arg_at(&args, 0).to_number().to_bits() & 0x7fff_ffff_ffff_ffff)),
            NativeId::MathFloor => Value::Number(floor_f64(arg_at(&args, 0).to_number())),
            NativeId::MathCeil => Value::Number(ceil_f64(arg_at(&args, 0).to_number())),
            NativeId::MathRound => Value::Number(round_f64(arg_at(&args, 0).to_number())),
            NativeId::MathTrunc => Value::Number(trunc_f64(arg_at(&args, 0).to_number())),
            NativeId::MathMax => {
                if args.is_empty() {
                    Value::Number(f64::NEG_INFINITY)
                } else {
                    let mut best = arg_at(&args, 0).to_number();
                    for value in args.iter().skip(1) {
                        let number = value.to_number();
                        if number.is_nan() {
                            best = f64::NAN;
                            break;
                        }
                        if number > best {
                            best = number;
                        }
                    }
                    Value::Number(best)
                }
            }
            NativeId::MathMin => {
                if args.is_empty() {
                    Value::Number(f64::INFINITY)
                } else {
                    let mut best = arg_at(&args, 0).to_number();
                    for value in args.iter().skip(1) {
                        let number = value.to_number();
                        if number.is_nan() {
                            best = f64::NAN;
                            break;
                        }
                        if number < best {
                            best = number;
                        }
                    }
                    Value::Number(best)
                }
            }
            NativeId::MathPow => Value::Number(pow_f64(arg_at(&args, 0).to_number(), arg_at(&args, 1).to_number())),
            NativeId::MathSqrt => Value::Number(sqrt_f64(arg_at(&args, 0).to_number())),
            NativeId::MathRandom => {
                let mut state = self.rng;
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                self.rng = state;
                Value::Number((state >> 11) as f64 / (1u64 << 53) as f64)
            }
            NativeId::ObjectKeys => object_collect(&arg_at(&args, 0), 0),
            NativeId::ObjectValues => object_collect(&arg_at(&args, 0), 1),
            NativeId::ObjectEntries => object_collect(&arg_at(&args, 0), 2),
            NativeId::ErrorFn => Value::Error(if args.is_empty() {
                "Error".to_string()
            } else {
                arg_at(&args, 0).to_display()
            }),
            NativeId::PromiseCtor => return self.construct_promise(args),
            NativeId::PromiseResolve => {
                let value = arg_at(&args, 0);
                if matches!(value, Value::Promise(_)) {
                    value
                } else {
                    let promise = PromiseData::new_ref();
                    self.resolve_promise(&promise, value);
                    Value::Promise(promise)
                }
            }
            NativeId::PromiseReject => {
                let promise = PromiseData::new_ref();
                self.reject_promise(&promise, arg_at(&args, 0));
                Value::Promise(promise)
            }
            NativeId::PromiseAll => {
                let target = PromiseData::new_ref();
                let items = match arg_at(&args, 0) {
                    Value::Array(items) => items.borrow().clone(),
                    Value::String(text) => text
                        .chars()
                        .map(|ch| Value::String(ch.to_string()))
                        .collect(),
                    other => vec![other],
                };
                if items.is_empty() {
                    self.resolve_promise(&target, Value::array(Vec::new()));
                    return Ok(Value::Promise(target));
                }
                let group_id = self.promise_all.len() as u32;
                let mut state = PromiseAllState {
                    target: Rc::clone(&target),
                    values: vec![None; items.len()],
                    remaining: items.len(),
                };
                for (index, item) in items.into_iter().enumerate() {
                    match item {
                        Value::Promise(promise) => {
                            let reaction = PromiseReaction {
                                on_fulfilled: Some(Value::Native(NativeId::PromiseAllFulfill(
                                    group_id,
                                    index as u32,
                                ))),
                                on_rejected: Some(Value::Native(NativeId::PromiseAllReject(group_id))),
                                next: PromiseData::new_ref(),
                            };
                            let current = promise.borrow().state.clone();
                            match current {
                                PromiseState::Pending => {
                                    promise.borrow_mut().reactions.push(reaction);
                                }
                                PromiseState::Fulfilled(value) => {
                                    self.enqueue_reaction(reaction, value, false);
                                }
                                PromiseState::Rejected(error) => {
                                    self.enqueue_reaction(reaction, error, true);
                                }
                            }
                        }
                        other => {
                            state.values[index] = Some(other);
                            state.remaining -= 1;
                        }
                    }
                }
                let ready = state.remaining == 0;
                let initial = if ready {
                    Some(state.values.clone())
                } else {
                    None
                };
                self.promise_all.push(state);
                if let Some(values) = initial {
                    let values: Vec<Value> = values
                        .into_iter()
                        .map(|value| value.unwrap_or(Value::Undefined))
                        .collect();
                    self.resolve_promise(&target, Value::array(values));
                }
                Value::Promise(target)
            }
            NativeId::PromiseAllFulfill(group, index) => {
                let mut ready = None;
                if let Some(state) = self.promise_all.get_mut(group as usize) {
                    if let Some(slot) = state.values.get_mut(index as usize) {
                        *slot = Some(arg_at(&args, 0));
                    }
                    if state.remaining > 0 {
                        state.remaining -= 1;
                    }
                    if state.remaining == 0 {
                        ready = Some((Rc::clone(&state.target), state.values.clone()));
                    }
                }
                if let Some((target, values)) = ready {
                    let values: Vec<Value> = values
                        .into_iter()
                        .map(|value| value.unwrap_or(Value::Undefined))
                        .collect();
                    self.resolve_promise(&target, Value::array(values));
                }
                Value::Undefined
            }
            NativeId::PromiseAllReject(group) => {
                let target = self
                    .promise_all
                    .get_mut(group as usize)
                    .map(|state| {
                        state.remaining = 0;
                        Rc::clone(&state.target)
                    });
                if let Some(target) = target {
                    self.reject_promise(&target, arg_at(&args, 0));
                }
                Value::Undefined
            }
            NativeId::Fetch => return self.construct_fetch(args),
            NativeId::ResponseJson(id) => {
                let body = self
                    .responses
                    .get(id as usize)
                    .map(|resource| resource.body.clone())
                    .unwrap_or_default();
                match json_parse(&body) {
                    Ok(value) => value,
                    Err(reason) => {
                        return Err(JsError::new(format!("SyntaxError: JSON.parse: {}", reason)));
                    }
                }
            }
            NativeId::ResponseText(id) => Value::String(
                self.responses
                    .get(id as usize)
                    .map(|resource| resource.body.clone())
                    .unwrap_or_default(),
            ),
            NativeId::ResponseOk(id) => Value::Bool(
                self.responses
                    .get(id as usize)
                    .map(|resource| resource.ok)
                    .unwrap_or(false),
            ),
            NativeId::ResponseStatus(id) => Value::Number(
                self.responses
                    .get(id as usize)
                    .map(|resource| resource.status)
                    .unwrap_or(0.0),
            ),
            NativeId::PromiseResolveFn(id) => {
                let target = self
                    .resolvers
                    .get(id as usize)
                    .map(|resolver| (Rc::clone(&resolver.promise), resolver.is_reject));
                if let Some((promise, reject)) = target {
                    if reject {
                        self.reject_promise(&promise, arg_at(&args, 0));
                    } else {
                        self.resolve_promise(&promise, arg_at(&args, 0));
                    }
                }
                Value::Undefined
            }
            NativeId::PromiseRejectFn(id) => {
                let target = self
                    .resolvers
                    .get(id as usize)
                    .map(|resolver| Rc::clone(&resolver.promise));
                if let Some(promise) = target {
                    self.reject_promise(&promise, arg_at(&args, 0));
                }
                Value::Undefined
            }
            NativeId::RegExpCtor => {
                let first = arg_at(&args, 0);
                if let Value::RegExp(existing) = &first {
                    if args.len() < 2 || matches!(arg_at(&args, 1), Value::Undefined) {
                        return Ok(Value::RegExp(Rc::clone(existing)));
                    }
                }
                let pattern = match &first {
                    Value::Undefined => String::new(),
                    _ => first.to_display(),
                };
                let flags = match arg_at(&args, 1) {
                    Value::Undefined => String::new(),
                    value => value.to_display(),
                };
                match regex::Regex::new(&pattern, &flags) {
                    Ok(compiled) => Value::RegExp(Rc::new(compiled)),
                    Err(reason) => {
                        return Err(JsError::new(format!("SyntaxError: {}", reason)));
                    }
                }
            }
            NativeId::ArrayIsArray => Value::Bool(matches!(arg_at(&args, 0), Value::Array(_))),
            NativeId::ObjectAssign => {
                let target = arg_at(&args, 0);
                if args.len() > 1 {
                    for source in args.iter().skip(1) {
                        if let Value::Object(entries) | Value::Instance { props: entries, .. } = source {
                            for (key, value) in entries.borrow().iter() {
                                self.set_property(&target, key, value.clone())?;
                            }
                        }
                    }
                }
                target
            }
            NativeId::Noop => Value::Undefined,
        };
        Ok(value)
    }

    fn getter_in(store: &ObjectRef, key: &str) -> Option<Value> {
        let gkey = accessor_get_key(key);
        store
            .borrow()
            .iter()
            .rev()
            .find(|(name, _)| name == &gkey)
            .map(|(_, value)| value.clone())
    }

    fn find_getter(&mut self, receiver: &Value, key: &str) -> Result<Option<Value>, JsError> {
        match receiver {
            Value::Object(entries) => Ok(Self::getter_in(entries, key)),
            Value::Instance { props, prototype } => {
                if let Some(getter) = Self::getter_in(props, key) {
                    return Ok(Some(getter));
                }
                let mut current = Some(Rc::clone(prototype));
                let mut guard = 0usize;
                while let Some(proto) = current {
                    guard += 1;
                    if guard > 64 {
                        break;
                    }
                    if let Some(getter) = Self::getter_in(&proto, key) {
                        return Ok(Some(getter));
                    }
                    current = proto
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(name, _)| name == "__proto__")
                        .and_then(|(_, value)| match value {
                            Value::Object(parent) => Some(Rc::clone(parent)),
                            _ => None,
                        });
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn find_setter(&mut self, receiver: &Value, key: &str) -> Option<Value> {
        let skey = accessor_set_key(key);
        match receiver {
            Value::Object(entries) => entries
                .borrow()
                .iter()
                .rev()
                .find(|(name, _)| name == &skey)
                .map(|(_, value)| value.clone()),
            Value::Instance { props, prototype } => {
                if let Some(setter) = props
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(name, _)| name == &skey)
                    .map(|(_, value)| value.clone())
                {
                    return Some(setter);
                }
                let mut current = Some(Rc::clone(prototype));
                let mut guard = 0usize;
                while let Some(proto) = current {
                    guard += 1;
                    if guard > 64 {
                        break;
                    }
                    let found = proto
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(name, _)| name == &skey)
                        .map(|(_, value)| value.clone());
                    if found.is_some() {
                        return found;
                    }
                    current = proto
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(name, _)| name == "__proto__")
                        .and_then(|(_, value)| match value {
                            Value::Object(parent) => Some(Rc::clone(parent)),
                            _ => None,
                        });
                }
                None
            }
            _ => None,
        }
    }

    fn dataset_attr_name(key: &str) -> String {
        let mut out = String::from("data-");
        for ch in key.chars() {
            if ch.is_ascii_uppercase() {
                out.push('-');
                out.push(ch.to_ascii_lowercase());
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn get_property(&mut self, receiver: &Value, key: &str) -> Result<Value, JsError> {
        if let Some(getter) = self.find_getter(receiver, key)? {
            let own_data = match receiver {
                Value::Object(entries) => entries
                    .borrow()
                    .iter()
                    .rev()
                    .any(|(name, _)| name == key),
                Value::Instance { props, .. } => props
                    .borrow()
                    .iter()
                    .rev()
                    .any(|(name, _)| name == key),
                _ => false,
            };
            if !own_data {
                return self.call_value(getter, Value::clone(receiver), Vec::new());
            }
        }
        match receiver {
            Value::Undefined | Value::Null => Err(JsError::new(format!(
                "TypeError: cannot read property '{}' of {}",
                key,
                receiver.type_name()
            ))),
            Value::String(text) => {
                if key == "length" {
                    Ok(Value::Number(text.chars().count() as f64))
                } else if let Ok(index) = key.parse::<usize>() {
                    Ok(text
                        .chars()
                        .nth(index)
                        .map(|ch| Value::String(ch.to_string()))
                        .unwrap_or(Value::Undefined))
                } else {
                    Ok(Value::Undefined)
                }
            }
            Value::Array(items) => {
                if key == "length" {
                    Ok(Value::Number(items.borrow().len() as f64))
                } else if let Ok(index) = key.parse::<usize>() {
                    Ok(items
                        .borrow()
                        .get(index)
                        .cloned()
                        .unwrap_or(Value::Undefined))
                } else {
                    Ok(Value::Undefined)
                }
            }
            Value::Object(entries) => Ok(entries
                .borrow()
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .unwrap_or(Value::Undefined)),
            Value::Instance { props, prototype } => {
                if let Some((_, value)) = props
                    .borrow()
                    .iter()
                    .rev()
                    .find(|(name, _)| name == key)
                {
                    Ok(value.clone())
                } else {
                    Ok(prototype_lookup(prototype, key).unwrap_or(Value::Undefined))
                }
            }
            Value::RegExp(compiled) => Ok(match key {
                "source" => Value::String(compiled.source().to_string()),
                "flags" => Value::String(compiled.flags.clone()),
                "global" => Value::Bool(compiled.global()),
                "ignoreCase" => Value::Bool(compiled.case_insensitive()),
                "lastIndex" => Value::Number(0.0),
                _ => Value::Undefined,
            }),
            Value::Promise(_) => Ok(Value::Undefined),
            Value::Native(id) => Ok(match id {
                NativeId::PromiseCtor => match key {
                    "resolve" => Value::Native(NativeId::PromiseResolve),
                    "reject" => Value::Native(NativeId::PromiseReject),
                    "all" => Value::Native(NativeId::PromiseAll),
                    _ => Value::Undefined,
                },
                NativeId::DateCtor => match key {
                    "now" => Value::Native(NativeId::DateNow),
                    "parse" => Value::Native(NativeId::ParseFloat),
                    _ => Value::Undefined,
                },
                NativeId::ErrorFn => match key {
                    "name" => Value::String("Error".to_string()),
                    _ => Value::Undefined,
                },
                _ => Value::Undefined,
            }),
            Value::ClassList(node) => Ok(match key {
                "length" => Value::Number(class_tokens(&self.document, *node).len() as f64),
                "value" => Value::String(
                    self.document.attr(*node, "class").unwrap_or("").to_string(),
                ),
                _ => Value::Undefined,
            }),
            Value::Dataset(node) => {
                let attr=dataset_attribute(key);
                Ok(self.document.attr(*node,&attr).map(|v|Value::String(v.to_string())).unwrap_or(Value::Undefined))
            }
            Value::Fragment(_) => Ok(Value::Undefined),
            Value::Storage => Ok(Value::Undefined),
            Value::Date(ms) => Ok(match key {
                "getTime" | "valueOf" => Value::Number(*ms),
                "toISOString" | "toJSON" | "toString" => Value::String(number_to_string(*ms)),
                _ => Value::Undefined,
            }),
            Value::Error(message) => Ok(match key {
                "message" => Value::String(message.clone()),
                "name" => Value::String("Error".to_string()),
                _ => Value::Undefined,
            }),
            Value::Window => match key {
                "location" => Ok(Value::Location(self.url.clone())),
                "document" => Ok(Value::Document),
                "window" | "self" | "globalThis" => Ok(Value::Window),
                "innerWidth" | "outerWidth" => Ok(Value::Number(self.viewport_width)),
                "innerHeight" | "outerHeight" => Ok(Value::Number(self.viewport_height)),
                _ => Ok(Env::get(&self.env, key).unwrap_or(Value::Undefined)),
            },
            Value::Location(url) => Ok(location_property(url, key)),
            Value::Document => match key {
                "body" => Ok(self
                    .document
                    .find_tag("body")
                    .map(Value::Element)
                    .unwrap_or(Value::Null)),
                "head" => Ok(self
                    .document
                    .find_tag("head")
                    .map(Value::Element)
                    .unwrap_or(Value::Null)),
                "documentElement" => Ok(self
                    .document
                    .find_tag("html")
                    .map(Value::Element)
                    .unwrap_or(Value::Null)),
                "title" => Ok(Value::String(self.document.title().unwrap_or_default())),
                "URL" | "documentURI" => Ok(Value::String(self.url.clone())),
                "location" => Ok(Value::Location(self.url.clone())),
                "readyState" => Ok(Value::String("complete".to_string())),
                "cookie" => Ok(Value::String(self.document_cookie.clone())),
                _ => Ok(Value::Undefined),
            },
            Value::Element(node) => {
                let Some(entry) = self.document.nodes.get(*node) else {
                    return Ok(Value::Undefined);
                };
                if !entry.is_element {
                    return Ok(match key {
                        "textContent" | "nodeValue" | "data" => Value::String(entry.text.clone()),
                        "nodeType" => Value::Number(3.0),
                        _ => Value::Undefined,
                    });
                }
                let node = *node;
                match key {
                    "id" => Ok(Value::String(self.document.attr(node, "id").unwrap_or("").to_string())),
                    "className" => Ok(Value::String(
                        self.document.attr(node, "class").unwrap_or("").to_string(),
                    )),
                    "tagName" | "nodeName" => Ok(Value::String(entry.tag.to_ascii_uppercase())),
                    "nodeType" => Ok(Value::Number(1.0)),
                    "textContent" | "innerText" => {
                        Ok(Value::String(self.document.text_content(node)))
                    }
                    "innerHTML" => Ok(Value::String(self.document.inner_html(node))),
                    "outerHTML" => Ok(Value::String(self.document.outer_html(node))),
                    "dataset" => Ok(Value::Dataset(node)),
                    "offsetWidth" | "clientWidth" | "offsetHeight" | "clientHeight" => {
                        let rect = self.node_rect(node).unwrap_or((0, 0, 0, 0));
                        Ok(Value::Number(if key.ends_with("Height") { rect.3 } else { rect.2 } as f64))
                    }
                    "scrollTop" => Ok(Value::Number(self.scroll_request.unwrap_or(self.scroll_now) as f64)),
                    "classList" => Ok(Value::ClassList(node)),
                    "style" => Ok(Value::Style(node)),
                    "value" => {
                        let value = if entry.tag == "textarea" {
                            self.document
                                .attr(node, "value")
                                .map(|text| text.to_string())
                                .unwrap_or_else(|| self.document.text_content(node))
                        } else {
                            self.document.attr(node, "value").unwrap_or("").to_string()
                        };
                        Ok(Value::String(value))
                    }
                    "href" => Ok(Value::String(
                        self.document.attr(node, "href").unwrap_or("").to_string(),
                    )),
                    "src" => Ok(Value::String(
                        self.document.attr(node, "src").unwrap_or("").to_string(),
                    )),
                    "type" => Ok(Value::String(
                        self.document.attr(node, "type").unwrap_or("").to_string(),
                    )),
                    "disabled" | "checked" | "hidden" | "selected" => {
                        Ok(Value::Bool(self.document.attr(node, key).is_some()))
                    }
                    "onclick" => Ok(self
                        .handlers
                        .iter()
                        .rev()
                        .find(|handler| handler.node == node && handler.event == "click")
                        .map(|handler| Value::Function(Rc::clone(&handler.function)))
                        .unwrap_or(Value::Null)),
                    "oninput" => Ok(self
                        .handlers
                        .iter()
                        .rev()
                        .find(|handler| handler.node == node && handler.event == "input")
                        .map(|handler| Value::Function(Rc::clone(&handler.function)))
                        .unwrap_or(Value::Null)),
                    "onchange" => Ok(self
                        .handlers
                        .iter()
                        .rev()
                        .find(|handler| handler.node == node && handler.event == "change")
                        .map(|handler| Value::Function(Rc::clone(&handler.function)))
                        .unwrap_or(Value::Null)),
                    "onsubmit" => Ok(self
                        .handlers
                        .iter()
                        .rev()
                        .find(|handler| handler.node == node && handler.event == "submit")
                        .map(|handler| Value::Function(Rc::clone(&handler.function)))
                        .unwrap_or(Value::Null)),
                    "children" => {
                        let children = entry
                            .children
                            .iter()
                            .filter(|&&child| {
                                self.document
                                    .nodes
                                    .get(child)
                                    .map(|node| node.is_element)
                                    .unwrap_or(false)
                            })
                            .map(|&child| Value::Element(child))
                            .collect();
                        Ok(Value::array(children))
                    }
                    "childElementCount" => Ok(Value::Number(
                        entry
                            .children
                            .iter()
                            .filter(|&&child| {
                                self.document
                                    .nodes
                                    .get(child)
                                    .map(|node| node.is_element)
                                    .unwrap_or(false)
                            })
                            .count() as f64,
                    )),
                    "parentNode" | "parentElement" => match entry.parent {
                        Some(parent) if parent != self.document.root => Ok(Value::Element(parent)),
                        _ => Ok(Value::Null),
                    },
                    "firstChild" | "lastChild" | "lastElementChild" | "nextElementSibling" | "previousElementSibling" => {
                        let candidate = if key == "firstChild" { entry.children.first().copied() }
                            else if key == "lastChild" { entry.children.last().copied() }
                            else if key == "lastElementChild" { entry.children.iter().rev().find(|&&c| self.document.nodes[c].is_element).copied() }
                            else { entry.parent.and_then(|parent| { let list=&self.document.nodes[parent].children; let pos=list.iter().position(|&c| c==node)?; if key == "nextElementSibling" { list.iter().skip(pos+1).find(|&&c| self.document.nodes[c].is_element).copied() } else { list.iter().take(pos).rev().find(|&&c| self.document.nodes[c].is_element).copied() } }) };
                        Ok(candidate.map(Value::Element).unwrap_or(Value::Null))
                    }
                    "firstElementChild" => Ok(entry
                        .children
                        .iter()
                        .find(|&&child| {
                            self.document
                                .nodes
                                .get(child)
                                .map(|node| node.is_element)
                                .unwrap_or(false)
                        })
                        .map(|&child| Value::Element(child))
                        .unwrap_or(Value::Null)),
                    _ => {
                        if let Some(attr) = self.document.attr(node, key) {
                            Ok(Value::String(attr.to_string()))
                        } else {
                            Ok(Value::Undefined)
                        }
                    }
                }
            }
            Value::Style(node) => {
                let node = *node;
                match key {
                    "cssText" => Ok(Value::String(
                        self.document.attr(node, "style").unwrap_or("").to_string(),
                    )),
                    "length" => Ok(Value::Number(0.0)),
                    _ => Ok(Value::String(style_get(&self.document, node, &kebab_name(key)))),
                }
            }
            Value::Number(number) => Ok(match key {
                "toString" => Value::String(number_to_string(*number)),
                _ => Value::Undefined,
            }),
            Value::Bool(flag) => Ok(match key {
                "toString" => Value::String(flag.to_string()),
                _ => Value::Undefined,
            }),
            Value::Function(function) => Ok(match key {
                "length" => Value::Number(function.params.len() as f64),
                "name" => Value::String(function.name.clone().unwrap_or_default()),
                "prototype" => Value::Object(Rc::clone(&function.prototype.borrow())),
                _ => {
                    if let Some(value) = function.get_static(key) {
                        value
                    } else if let Some(parent) = &function.super_ctor {
                        parent.get_static(key).unwrap_or(Value::Undefined)
                    } else {
                        Value::Undefined
                    }
                }
            }),
        }
    }

    fn set_property(
        &mut self,
        receiver: &Value,
        key: &str,
        value: Value,
    ) -> Result<Value, JsError> {
        if let Some(setter)=self.find_setter(receiver,key) {
            self.call_value(setter,Value::clone(receiver),vec![value.clone()])?;
            return Ok(value);
        }
        match receiver {
            Value::Undefined | Value::Null => Err(JsError::new(format!(
                "TypeError: cannot set property '{}' of {}",
                key,
                receiver.type_name()
            ))),
            Value::Window => {
                if key == "location" {
                    self.go(&value.to_display());
                    return Ok(value);
                }
                if key == "document" || key == "window" || key == "self" {
                    return Ok(value);
                }
                let global = self.global_env();
                Env::declare(&global, key, value.clone());
                Ok(value)
            }
            Value::Location(_) => {
                if key == "href" { self.go(&value.to_display()); }
                Ok(value)
            }
            Value::Document => {
                if key == "location" { self.go(&value.to_display()); }
                if key == "title" {
                    let text = value.to_display();
                    if let Some(title) = self.document.find_tag("title") {
                        self.document.set_text_content(title, &text);
                    }
                }
                if key == "cookie" { self.document_cookie=value.to_display(); }
                Ok(value)
            }
            Value::Element(node) => {
                let node = *node;
                if self.document.nodes.get(node).is_none() {
                    return Ok(value);
                }
                match key {
                    "style" => match &value {
                        Value::String(text) => self.document.set_attr(node, "style", text),
                        Value::Null | Value::Undefined => self.document.remove_attr(node, "style"),
                        _ => {}
                    },
                    "textContent" | "innerText" => {
                        self.document.set_text_content(node, &value.to_display());
                    }
                    "innerHTML" => {
                        self.document.set_text_content(node, "");
                        let text = value.to_display();
                        if !text.is_empty() {
                            self.charge(text.len() / 32 + 1)?;
                            if !self.document.parse_fragment_into(node, &text) {
                                return Err(JsError::new("DOM node limit reached"));
                            }
                        }
                    }
                    "scrollTop" => { let number=value.to_number(); self.scroll_request=Some(if number.is_finite(){number.max(0.0) as i32}else{0}); }
                    key if key.starts_with("on") && key.len() > 2 => {
                        let event = key[2..].to_string();
                        match value.clone() {
                            Value::Function(function) => {
                                self.set_handler(node, &event, Some(function));
                                self.document.remove_attr(node, key);
                            }
                            Value::String(code) => {
                                self.set_handler(node, &event, None);
                                self.document.set_attr(node, key, &code);
                            }
                            Value::Null | Value::Undefined => {
                                self.set_handler(node, &event, None);
                                self.document.remove_attr(node, key);
                            }
                            _ => {}
                        }
                    }
                    "id" | "title" | "href" | "src" | "type" | "name" | "value" | "placeholder"
                    | "alt" => {
                        let text = value.to_display();
                        self.document.set_attr(node, key, &text);
                    }
                    "className" | "class" => {
                        let text = value.to_display();
                        self.document.set_attr(node, "class", &text);
                    }
                    "disabled" | "checked" | "hidden" | "selected" => {
                        if value.is_truthy() {
                            self.document.set_attr(node, key, key);
                        } else {
                            self.document.remove_attr(node, key);
                        }
                    }
                    _ => match &value {
                        Value::Null | Value::Undefined => self.document.remove_attr(node, key),
                        _ => {
                            let text = value.to_display();
                            self.document.set_attr(node, key, &text);
                        }
                    },
                }
                Ok(value)
            }
            Value::Style(node) => {
                let node = *node;
                if key == "cssText" {
                    let text = value.to_display();
                    if text.is_empty() {
                        self.document.remove_attr(node, "style");
                    } else {
                        self.document.set_attr(node, "style", &text);
                    }
                } else if self
                    .document
                    .nodes
                    .get(node)
                    .map(|entry| entry.is_element)
                    .unwrap_or(false)
                {
                    style_set(
                        &mut self.document,
                        node,
                        &kebab_name(key),
                        &value.to_display(),
                    );
                }
                Ok(value)
            }
            Value::Dataset(node) => { let attr=dataset_attribute(key); self.document.set_attr(*node,&attr,&value.to_display()); Ok(value) }
            Value::Storage | Value::Date(_) | Value::Fragment(_) => Ok(value),
            Value::Array(items) => {
                if key == "length" {
                    let requested = value.to_number();
                    let length = if requested.is_finite() && requested > 0.0 {
                        requested as usize
                    } else {
                        0
                    };
                    let mut borrowed = items.borrow_mut();
                    if length < borrowed.len() {
                        borrowed.truncate(length);
                    } else {
                        while borrowed.len() < length {
                            borrowed.push(Value::Undefined);
                        }
                    }
                } else if let Ok(index) = key.parse::<usize>() {
                    let mut borrowed = items.borrow_mut();
                    while borrowed.len() <= index {
                        borrowed.push(Value::Undefined);
                    }
                    borrowed[index] = value.clone();
                }
                Ok(value)
            }
            Value::Object(entries) => {
                let mut borrowed = entries.borrow_mut();
                if let Some(pair) = borrowed.iter_mut().find(|(name, _)| name == key) {
                    pair.1 = value.clone();
                } else {
                    borrowed.push((key.to_string(), value.clone()));
                }
                Ok(value)
            }
            Value::Instance { props, .. } => {
                let mut borrowed = props.borrow_mut();
                if let Some(pair) = borrowed.iter_mut().find(|(name, _)| name == key) {
                    pair.1 = value.clone();
                } else {
                    borrowed.push((key.to_string(), value.clone()));
                }
                Ok(value)
            }
            Value::Function(function) => {
                if key == "prototype" {
                    if let Value::Object(entries) = &value {
                        *function.prototype.borrow_mut() = Rc::clone(entries);
                    }
                } else if key != "name" && key != "length" {
                    function.set_static(key, value.clone());
                }
                Ok(value)
            }
            Value::String(_)
            | Value::Number(_)
            | Value::Bool(_)
            | Value::Native(_)
            | Value::ClassList(_)
            | Value::Error(_)
            | Value::RegExp(_)
            | Value::Promise(_) => Ok(value),
        }
    }

    fn set_handler(&mut self, node: usize, event: &str, function: Option<Rc<Function>>) {
        self.handlers
            .retain(|handler| !(handler.node == node && handler.event == event));
        if let Some(function) = function {
            self.handlers.push(Handler {
                node,
                event: event.to_string(),
                function,
                once: false,
            });
        }
    }

    fn call_method(
        &mut self,
        receiver: Value,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        match &receiver {
            Value::Undefined | Value::Null => Err(JsError::new(format!(
                "TypeError: cannot call '{}' of {}",
                name,
                receiver.type_name()
            ))),
            Value::String(text) => {
                let extra = text.chars().count() / 64 + 1;
                self.charge(extra)?;
                call_string_method(text, name, &args)
            }
            Value::Array(items) => {
                let extra = items.borrow().len() / 16 + 1;
                self.charge(extra)?;
                let items = Rc::clone(items);
                self.call_array_method(items, name, args)
            }
            Value::Number(number) => match name {
                "toString" => Ok(Value::String(number_to_string(*number))),
                "toFixed" => {
                    let digits = arg_at(&args, 0).to_number();
                    let digits = if digits.is_finite() {
                        (digits as i32).clamp(0, 20) as usize
                    } else {
                        0
                    };
                    Ok(Value::String(format!("{:.*}", digits, number)))
                }
                "valueOf" => Ok(Value::Number(*number)),
                _ => Err(JsError::new(format!(
                    "TypeError: number has no method '{}'",
                    name
                ))),
            },
            Value::Bool(flag) => match name {
                "toString" => Ok(Value::String(flag.to_string())),
                "valueOf" => Ok(Value::Bool(*flag)),
                _ => Err(JsError::new(format!(
                    "TypeError: boolean has no method '{}'",
                    name
                ))),
            },
            Value::Document => self.call_document_method(name, args),
            Value::Element(node) => {
                let node = *node;
                self.call_element_method(node, name, args)
            }
            Value::Fragment(node) => {
                let node=*node;
                self.call_element_method(node,name,args)
            }
            Value::Style(node) => {
                let node = *node;
                match name {
                    "setProperty" => {
                        let property = arg_at(&args, 0).to_display();
                        let value = arg_at(&args, 1).to_display();
                        style_set(
                            &mut self.document,
                            node,
                            &kebab_name(&property),
                            &value,
                        );
                        Ok(Value::Undefined)
                    }
                    "removeProperty" => {
                        let property = arg_at(&args, 0).to_display();
                        style_set(&mut self.document, node, &kebab_name(&property), "");
                        Ok(Value::String(String::new()))
                    }
                    "getPropertyValue" => {
                        let property = arg_at(&args, 0).to_display();
                        Ok(Value::String(style_get(
                            &self.document,
                            node,
                            &kebab_name(&property),
                        )))
                    }
                    _ => Err(JsError::new(format!(
                        "TypeError: style has no method '{}'",
                        name
                    ))),
                }
            }
            Value::Promise(promise) => {
                let promise = Rc::clone(promise);
                match name {
                    "then" => Ok(self.promise_then(&promise, arg_at(&args, 0), arg_at(&args, 1))),
                    "catch" => Ok(self.promise_then(&promise, Value::Undefined, arg_at(&args, 0))),
                    "finally" => Ok(self.promise_then(&promise, Value::Undefined, Value::Undefined)),
                    _ => Err(JsError::new(format!(
                        "TypeError: promise has no method '{}'",
                        name
                    ))),
                }
            }
            Value::RegExp(compiled) => {
                let compiled = Rc::clone(compiled);
                match name {
                    "test" => Ok(Value::Bool(compiled.is_match(&arg_at(&args, 0).to_display()))),
                    "exec" => {
                        let text = arg_at(&args, 0).to_display();
                        match compiled.find_from(&text, 0) {
                            Some((start, end, groups)) => {
                                let chars: Vec<char> = text.chars().collect();
                                let mut out = vec![Value::String(chars[start..end].iter().collect())];
                                for group in groups {
                                    out.push(match group {
                                        Some(text) => Value::String(text),
                                        None => Value::Undefined,
                                    });
                                }
                                Ok(Value::array(out))
                            }
                            None => Ok(Value::Null),
                        }
                    }
                    "toString" => Ok(Value::String(format!(
                        "/{}/{}",
                        compiled.source(),
                        compiled.flags
                    ))),
                    _ => Err(JsError::new(format!(
                        "TypeError: regexp has no method '{}'",
                        name
                    ))),
                }
            }
            Value::Window if name == "addEventListener" || name == "removeEventListener" => {
                let root = self.document.root;
                self.event_listener_method(root, name, &args)
            }
            Value::Window | Value::Object(_) | Value::Instance { .. } => {
                let member = self.get_property(&receiver, name)?;
                if matches!(member, Value::Undefined) {
                    if name == "toString" {
                        return Ok(Value::String(receiver.to_display()));
                    }
                    return Err(JsError::new(format!(
                        "TypeError: object has no method '{}'",
                        name
                    )));
                }
                self.call_value(member, receiver.clone(), args)
            }
            Value::ClassList(node) => {
                let node = *node;
                self.call_class_list_method(node, name, args)
            }
            Value::Storage => match name {
                "getItem" => { let k=arg_at(&args,0).to_display(); Ok(self.storage.iter().find(|(key,_)|key==&k).map(|(_,v)|Value::String(v.clone())).unwrap_or(Value::Null)) }
                "setItem" => { let k=arg_at(&args,0).to_display(); let v=arg_at(&args,1).to_display(); if let Some(pair)=self.storage.iter_mut().find(|(key,_)|key==&k){pair.1=v;}else{self.storage.push((k,v));} Ok(Value::Undefined) }
                "removeItem" => { let k=arg_at(&args,0).to_display(); self.storage.retain(|(key,_)|key!=&k); Ok(Value::Undefined) }
                "clear" => { self.storage.clear(); Ok(Value::Undefined) }
                _ => Err(JsError::new(format!("TypeError: storage has no method '{}'",name))),
            },
            Value::Dataset(_) => Err(JsError::new(format!("TypeError: dataset has no method '{}'", name))),
            Value::Date(ms) => match name {
                "getTime" | "valueOf" => Ok(Value::Number(*ms)),
                "toISOString" | "toJSON" | "toString" => Ok(Value::String(number_to_string(*ms))),
                _ => Err(JsError::new(format!("TypeError: date has no method '{}'", name))),
            },
            Value::Error(message) => match name {
                "toString" | "valueOf" => Ok(Value::String(message.clone())),
                _ => Err(JsError::new(format!(
                    "TypeError: error has no method '{}'",
                    name
                ))),
            },
            Value::Location(url) => match name {
                "toString" | "valueOf" => Ok(Value::String(url.clone())),
                "assign" | "replace" => { self.go(&arg_at(&args, 0).to_display()); Ok(Value::Undefined) }
                "reload" => { self.navigation = Some(self.url.clone()); Ok(Value::Undefined) }
                _ => Err(JsError::new(format!(
                    "TypeError: location has no method '{}'",
                    name
                ))),
            },
            Value::Function(_) => match name {
                "call" => {
                    let this = arg_at(&args, 0);
                    let rest = if args.len() > 1 {
                        args[1..].to_vec()
                    } else {
                        Vec::new()
                    };
                    self.call_value(receiver.clone(), this, rest)
                }
                "apply" => {
                    let this = arg_at(&args, 0);
                    let rest = match arg_at(&args, 1) {
                        Value::Array(items) => items.borrow().clone(),
                        _ => Vec::new(),
                    };
                    self.call_value(receiver.clone(), this, rest)
                }
                "toString" => Ok(Value::String(receiver.to_display())),
                _ => {
                    let member = self.get_property(&receiver, name)?;
                    if !matches!(member, Value::Undefined) {
                        self.call_value(member, receiver.clone(), args)
                    } else {
                        Err(JsError::new(format!(
                            "TypeError: function has no method '{}'",
                            name
                        )))
                    }
                }
            },
            Value::Native(_) => {
                if name == "toString" {
                    return Ok(Value::String("function".to_string()));
                }
                let member = self.get_property(&receiver, name)?;
                if !matches!(member, Value::Undefined) {
                    self.call_value(member, receiver.clone(), args)
                } else {
                    Err(JsError::new(format!(
                        "TypeError: function has no method '{}'",
                        name
                    )))
                }
            }
        }
    }

    fn event_listener_method(
        &mut self,
        node: usize,
        name: &str,
        args: &[Value],
    ) -> Result<Value, JsError> {
        let event = arg_at(args, 0).to_display().to_ascii_lowercase();
        if name == "addEventListener" {
            let once = match args.get(2) {
                Some(Value::Object(options)) => options.borrow().iter().any(|(key, value)| key == "once" && value.is_truthy()),
                _ => false,
            };
            match arg_at(args, 1) {
                Value::Function(function) => {
                    self.handlers.push(Handler {
                        node,
                        event,
                        function,
                        once,
                    });
                    Ok(Value::Undefined)
                }
                other => Err(JsError::new(format!(
                    "TypeError: addEventListener callback is {}",
                    other.type_name()
                ))),
            }
        } else {
            match arg_at(args, 1) {
                Value::Function(function) => {
                    self.handlers.retain(|handler| {
                        !(handler.node == node
                            && handler.event == event
                            && Rc::ptr_eq(&handler.function, &function))
                    });
                }
                _ => {
                    self.handlers
                        .retain(|handler| !(handler.node == node && handler.event == event));
                }
            }
            Ok(Value::Undefined)
        }
    }

    fn call_document_method(&mut self, name: &str, args: Vec<Value>) -> Result<Value, JsError> {
        match name {
            "addEventListener" | "removeEventListener" => {
                let root = self.document.root;
                self.event_listener_method(root, name, &args)
            }
            "getElementById" => {
                let extra = self.document.nodes.len() / 32 + 1;
                self.charge(extra)?;
                let wanted = arg_at(&args, 0).to_display();
                for (index, node) in self.document.nodes.iter().enumerate() {
                    if node.is_element && self.document.attr(index, "id") == Some(wanted.as_str()) {
                        return Ok(Value::Element(index));
                    }
                }
                Ok(Value::Null)
            }
            "querySelector" => {
                let selector_text = arg_at(&args, 0).to_display();
                let matches = self.query_selector_nodes(self.document.root, &selector_text)?;
                Ok(matches
                    .first()
                    .map(|&node| Value::Element(node))
                    .unwrap_or(Value::Null))
            }
            "querySelectorAll" => {
                let selector_text = arg_at(&args, 0).to_display();
                let matches = self.query_selector_nodes(self.document.root, &selector_text)?;
                Ok(Value::array(
                    matches.into_iter().map(Value::Element).collect(),
                ))
            }
            "getElementsByTagName" => {
                let extra = self.document.nodes.len() / 16 + 1;
                self.charge(extra)?;
                let wanted = arg_at(&args, 0).to_display().to_ascii_lowercase();
                let mut out = Vec::new();
                for index in self.document.elements_in(self.document.root,false) {
                    let node=&self.document.nodes[index];
                    if node.is_element
                        && (wanted == "*" || node.tag.eq_ignore_ascii_case(&wanted))
                    {
                        out.push(Value::Element(index));
                    }
                }
                Ok(Value::array(out))
            }
            "getElementsByClassName" => {
                let wanted=arg_at(&args,0).to_display();
                let classes:Vec<String>=wanted.split_whitespace().map(ToString::to_string).collect();
                let out=self.document.elements_in(self.document.root,false).into_iter().filter(|&i| {
                    let attr=self.document.attr(i,"class").unwrap_or("");
                    classes.iter().all(|class|attr.split_whitespace().any(|item|item==class))
                }).map(Value::Element).collect();
                Ok(Value::array(out))
            }
            "createElement" => {
                let tag = arg_at(&args, 0).to_display();
                match self.document.create_element(&tag) {
                    Some(node) => Ok(Value::Element(node)),
                    None => Err(JsError::new("DOM node limit reached")),
                }
            }
            "createTextNode" => {
                let text = arg_at(&args, 0).to_display();
                match self.document.create_text(&text) {
                    Some(node) => Ok(Value::Element(node)),
                    None => Err(JsError::new("DOM node limit reached")),
                }
            }
            "createDocumentFragment" => self.document.create_fragment().map(Value::Fragment).ok_or_else(|| JsError::new("DOM node limit reached")),
            "write" | "writeln" => {
                let mut text = String::new();
                for value in &args {
                    text.push_str(&value.to_display());
                }
                if name == "writeln" {
                    text.push('\n');
                }
                self.charge(text.len() / 32 + 1)?;
                let parent = self
                    .document
                    .find_tag("body")
                    .unwrap_or(self.document.root);
                if !self.document.parse_fragment_into(parent, &text) {
                    return Err(JsError::new("DOM node limit reached"));
                }
                Ok(Value::Undefined)
            }
            _ => Err(JsError::new(format!(
                "TypeError: document has no method '{}'",
                name
            ))),
        }
    }

    fn call_element_method(
        &mut self,
        node: usize,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        match name {
            "appendChild" => {
                let child = match arg_at(&args, 0) {
                    Value::Element(child) | Value::Fragment(child) => child,
                    other => {
                        return Err(JsError::new(format!(
                            "TypeError: appendChild expected a node, got {}",
                            other.type_name()
                        )));
                    }
                };
                if self.document.append_child(node, child) {
                    Ok(Value::Element(child))
                } else {
                    Err(JsError::new("invalid appendChild (cycle or missing node)"))
                }
            }
            "prepend" | "append" | "before" | "after" | "replaceWith" => {
                let parent = if matches!(name, "before" | "after" | "replaceWith") { self.document.nodes.get(node).and_then(|entry| entry.parent) } else { Some(node) };
                let Some(parent) = parent else { return Ok(Value::Undefined); };
                let child_index = self.document.nodes[parent].children.iter().position(|&child| child == node).unwrap_or(0);
                let position = match name { "prepend" => 0, "after" => child_index + 1, "replaceWith" | "before" => child_index, _ => self.document.nodes[parent].children.len() };
                let mut cursor = position;
                for value in args {
                    let child = match value {
                        Value::Element(child) | Value::Fragment(child) => child,
                        other => self.document.create_text(&other.to_display()).ok_or_else(|| JsError::new("DOM node limit reached"))?,
                    };
                    if !self.document.insert_child_at(parent, cursor, child) { return Err(JsError::new("invalid DOM insertion")); }
                    cursor += 1;
                }
                if name == "replaceWith" { self.document.remove_child(parent, node); }
                Ok(Value::Undefined)
            }
            "insertAdjacentHTML" => {
                let position = arg_at(&args, 0).to_display().to_ascii_lowercase();
                let html = arg_at(&args, 1).to_display();
                let parent = self.document.nodes.get(node).and_then(|entry| entry.parent);
                let index = parent.and_then(|p| self.document.nodes[p].children.iter().position(|&child| child == node)).unwrap_or(0);
                let (target, at) = match position.as_str() {
                    "beforebegin" => (parent.unwrap_or(node), index),
                    "afterend" => (parent.unwrap_or(node), index + 1),
                    "afterbegin" => (node, 0),
                    "beforeend" => (node, self.document.nodes[node].children.len()),
                    _ => return Err(JsError::new("SyntaxError: invalid insertAdjacentHTML position")),
                };
                if !self.document.parse_fragment_into_at(target, at, &html) { return Err(JsError::new("DOM node limit reached")); }
                Ok(Value::Undefined)
            }
            "insertAdjacentText" => {
                let position = arg_at(&args, 0).to_display().to_ascii_lowercase();
                let text = arg_at(&args, 1).to_display();
                let parent = self.document.nodes.get(node).and_then(|entry| entry.parent);
                let index = parent.and_then(|p| self.document.nodes[p].children.iter().position(|&child| child == node)).unwrap_or(0);
                let (target, at) = match position.as_str() { "beforebegin" => (parent.unwrap_or(node), index), "afterend" => (parent.unwrap_or(node), index + 1), "afterbegin" => (node, 0), "beforeend" => (node, self.document.nodes[node].children.len()), _ => return Err(JsError::new("SyntaxError: invalid insertAdjacentText position")) };
                let child = self.document.create_text(&text).ok_or_else(|| JsError::new("DOM node limit reached"))?;
                self.document.insert_child_at(target, at, child);
                Ok(Value::Undefined)
            }
            "insertAdjacentElement" => {
                let position = arg_at(&args, 0).to_display().to_ascii_lowercase();
                let Value::Element(child) = arg_at(&args, 1) else { return Ok(Value::Null); };
                let parent = self.document.nodes.get(node).and_then(|entry| entry.parent);
                let index = parent.and_then(|p| self.document.nodes[p].children.iter().position(|&current| current == node)).unwrap_or(0);
                let (target, at) = match position.as_str() { "beforebegin" => (parent.unwrap_or(node), index), "afterend" => (parent.unwrap_or(node), index + 1), "afterbegin" => (node, 0), "beforeend" => (node, self.document.nodes[node].children.len()), _ => return Err(JsError::new("SyntaxError: invalid insertAdjacentElement position")) };
                if self.document.insert_child_at(target, at, child) { Ok(Value::Element(child)) } else { Ok(Value::Null) }
            }
            "removeChild" => {
                let child = match arg_at(&args, 0) {
                    Value::Element(child) => child,
                    other => {
                        return Err(JsError::new(format!(
                            "TypeError: removeChild expected a node, got {}",
                            other.type_name()
                        )));
                    }
                };
                if self.document.remove_child(node, child) {
                    Ok(Value::Element(child))
                } else {
                    Err(JsError::new("removeChild: node is not a child"))
                }
            }
            "setAttribute" => {
                let key = arg_at(&args, 0).to_display();
                let value = arg_at(&args, 1).to_display();
                self.document.set_attr(node, &key, &value);
                Ok(Value::Undefined)
            }
            "getAttribute" => {
                let key = arg_at(&args, 0).to_display();
                Ok(self
                    .document
                    .attr(node, &key)
                    .map(|value| Value::String(value.to_string()))
                    .unwrap_or(Value::Null))
            }
            "hasAttribute" => { let key=arg_at(&args,0).to_display(); Ok(Value::Bool(self.document.has_attr(node,&key))) }
            "toggleAttribute" => {
                let key=arg_at(&args,0).to_display();
                let present=self.document.has_attr(node,&key);
                let force=if args.len()>1 { Some(arg_at(&args,1).is_truthy()) } else { None };
                let next=force.unwrap_or(!present);
                if next { self.document.set_attr(node,&key,""); } else { self.document.remove_attr(node,&key); }
                Ok(Value::Bool(next))
            }
            "removeAttribute" => {
                let key = arg_at(&args, 0).to_display();
                self.document.remove_attr(node, &key);
                Ok(Value::Undefined)
            }
            "replaceChild" => {
                let (Value::Element(new),Value::Element(old))=(arg_at(&args,0),arg_at(&args,1)) else {return Err(JsError::new("TypeError: replaceChild expects nodes"));};
                self.document.replace_child(node,new,old).map(Value::Element).ok_or_else(||JsError::new("replaceChild: node is not a child"))
            }
            "cloneNode" => {
                let deep=arg_at(&args,0).is_truthy();
                self.document.clone_node(node,deep).map(Value::Element).ok_or_else(||JsError::new("DOM node limit reached"))
            }
            "getBoundingClientRect" => {
                let (left,top,width,height)=self.node_rect(node).unwrap_or((0,0,0,0));
                Ok(Value::object(vec![
                    ("x".to_string(),Value::Number(left as f64)),("y".to_string(),Value::Number(top as f64)),
                    ("left".to_string(),Value::Number(left as f64)),("top".to_string(),Value::Number(top as f64)),
                    ("right".to_string(),Value::Number((left+width) as f64)),("bottom".to_string(),Value::Number((top+height) as f64)),
                    ("width".to_string(),Value::Number(width as f64)),("height".to_string(),Value::Number(height as f64)),
                ]))
            }
            "contains" => {
                let child=match arg_at(&args,0){Value::Element(n)|Value::Fragment(n)=>Some(n),_=>None};
                let mut cur=child; let mut found=false; let mut guard=0;
                while let Some(index)=cur { if index==node {found=true;break;} guard+=1;if guard>512{break;}cur=self.document.nodes.get(index).and_then(|n|n.parent); }
                Ok(Value::Bool(found))
            }
            "matches" | "closest" => {
                let selector=arg_at(&args,0).to_display();
                let Some(parsed)=css::parse_selector(&selector) else {return Ok(if name=="matches"{Value::Bool(false)}else{Value::Null});};
                let mut current=Some(node);let mut found=None;let mut guard=0;
                while let Some(index)=current {guard+=1;if guard>512{break;} if parsed.matches(&self.document,index){found=Some(index);break;}if name=="matches"{break;}current=self.document.nodes[index].parent;}
                Ok(if name=="matches"{Value::Bool(found.is_some())}else{found.map(Value::Element).unwrap_or(Value::Null)})
            }
            "addEventListener" | "removeEventListener" => {
                self.event_listener_method(node, name, &args)
            }
            "click" => {
                self.dispatch_event_inner(node, "click", Vec::new())?;
                Ok(Value::Undefined)
            }
            "scrollIntoView" => { let rect=self.node_rect(node).unwrap_or((0,0,0,0)); self.scroll_request=Some(rect.1.max(0)); Ok(Value::Undefined) }
            "focus" => { self.dispatch_event_inner(node,"focus",Vec::new())?; Ok(Value::Undefined) }
            "blur" => { self.dispatch_event_inner(node,"blur",Vec::new())?; Ok(Value::Undefined) }
            "remove" => {
                let parent = self
                    .document
                    .nodes
                    .get(node)
                    .and_then(|entry| entry.parent);
                if let Some(parent) = parent {
                    self.document.remove_child(parent, node);
                }
                Ok(Value::Undefined)
            }
            "querySelector" => {
                let selector_text = arg_at(&args, 0).to_display();
                let matches = self.query_selector_nodes(node, &selector_text)?;
                Ok(matches
                    .first()
                    .map(|&found| Value::Element(found))
                    .unwrap_or(Value::Null))
            }
            "querySelectorAll" => {
                let selector_text = arg_at(&args, 0).to_display();
                let matches = self.query_selector_nodes(node, &selector_text)?;
                Ok(Value::array(
                    matches.into_iter().map(Value::Element).collect(),
                ))
            }
            _ => Err(JsError::new(format!(
                "TypeError: element has no method '{}'",
                name
            ))),
        }
    }

    fn call_array_method(
        &mut self,
        items: ArrayRef,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        match name {
            "push" => {
                let mut borrowed = items.borrow_mut();
                for value in args {
                    borrowed.push(value);
                }
                Ok(Value::Number(borrowed.len() as f64))
            }
            "pop" => {
                let mut borrowed = items.borrow_mut();
                Ok(borrowed.pop().unwrap_or(Value::Undefined))
            }
            "shift" => {
                let mut borrowed = items.borrow_mut();
                if borrowed.is_empty() {
                    Ok(Value::Undefined)
                } else {
                    Ok(borrowed.remove(0))
                }
            }
            "join" => {
                let separator = match args.first() {
                    None | Some(Value::Undefined) | Some(Value::Null) => ",".to_string(),
                    Some(value) => value.to_display(),
                };
                let borrowed = items.borrow();
                let mut out = String::new();
                for (index, value) in borrowed.iter().enumerate() {
                    if index > 0 {
                        out.push_str(&separator);
                    }
                    if !matches!(value, Value::Undefined | Value::Null) {
                        out.push_str(&value.to_display());
                    }
                }
                Ok(Value::String(out))
            }
            "indexOf" => {
                let wanted = arg_at(&args, 0);
                let borrowed = items.borrow();
                for (index, value) in borrowed.iter().enumerate() {
                    if value.strict_eq(&wanted) {
                        return Ok(Value::Number(index as f64));
                    }
                }
                Ok(Value::Number(-1.0))
            }
            "includes" => {
                let wanted = arg_at(&args, 0);
                let borrowed = items.borrow();
                Ok(Value::Bool(
                    borrowed.iter().any(|value| value.strict_eq(&wanted)),
                ))
            }
            "slice" => {
                let borrowed = items.borrow();
                let length = borrowed.len();
                let start = normalize_slice_index(arg_at(&args, 0).to_number(), length, 0.0);
                let end = normalize_slice_index(arg_at(&args, 1).to_number(), length, length as f64);
                let mut out = Vec::new();
                let mut index = start;
                while index < end && index < length {
                    out.push(borrowed[index].clone());
                    index += 1;
                }
                Ok(Value::array(out))
            }
            "forEach" => {
                let callback = arg_at(&args, 0);
                let snapshot = items.borrow().clone();
                let array_value = Value::Array(Rc::clone(&items));
                for (index, value) in snapshot.into_iter().enumerate() {
                    self.call_value(
                        callback.clone(),
                        Value::Undefined,
                        vec![value, Value::Number(index as f64), array_value.clone()],
                    )?;
                }
                Ok(Value::Undefined)
            }
            "reduce" => {
                let callback=arg_at(&args,0); let snapshot=items.borrow().clone();
                let mut index=0usize;
                let mut accumulator=if args.len()>1 {arg_at(&args,1)} else {let Some(first)=snapshot.first() else{return Ok(Value::Undefined)};index=1;first.clone()};
                while index<snapshot.len() {
                    accumulator=self.call_value(callback.clone(),Value::Undefined,vec![accumulator,snapshot[index].clone(),Value::Number(index as f64),Value::Array(Rc::clone(&items))])?;
                    index+=1;
                }
                Ok(accumulator)
            }
            "map" | "filter" | "some" | "every" | "find" => {
                let callback = arg_at(&args, 0);
                let snapshot = items.borrow().clone();
                let array_value = Value::Array(Rc::clone(&items));
                let mut out = Vec::new();
                for (index, value) in snapshot.into_iter().enumerate() {
                    let mapped = self.call_value(
                        callback.clone(),
                        Value::Undefined,
                        vec![value.clone(), Value::Number(index as f64), array_value.clone()],
                    )?;
                    if name == "map" {
                        out.push(mapped);
                    } else if mapped.is_truthy() {
                        if name == "filter" { out.push(value.clone()); }
                        if name == "some" { return Ok(Value::Bool(true)); }
                        if name == "find" { return Ok(value); }
                    } else if name == "every" {
                        return Ok(Value::Bool(false));
                    }
                }
                Ok(match name { "some" => Value::Bool(false), "every" => Value::Bool(true), "find" => Value::Undefined, _ => Value::array(out) })
            }
            "concat" => {
                let mut out = items.borrow().clone();
                for arg in args {
                    if let Value::Array(other) = arg {
                        out.extend(other.borrow().iter().cloned());
                    } else {
                        out.push(arg);
                    }
                }
                Ok(Value::array(out))
            }
            "splice" => {
                if args.is_empty() {
                    return Ok(Value::array(Vec::new()));
                }
                let length = items.borrow().len();
                let start = normalize_slice_index(arg_at(&args, 0).to_number(), length, 0.0);
                let delete_count = if args.len() < 2 {
                    length - start
                } else {
                    let requested = args[1].to_number();
                    if !requested.is_finite() || requested <= 0.0 {
                        0
                    } else {
                        (requested as usize).min(length - start)
                    }
                };
                let insertions = if args.len() > 2 {
                    args[2..].to_vec()
                } else {
                    Vec::new()
                };
                let removed: Vec<Value> = items
                    .borrow_mut()
                    .splice(start..start + delete_count, insertions)
                    .collect();
                Ok(Value::array(removed))
            }
            "toString" => {
                let borrowed = items.borrow();
                let mut out = String::new();
                for (index, value) in borrowed.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    if !matches!(value, Value::Undefined | Value::Null) {
                        out.push_str(&value.to_display());
                    }
                }
                Ok(Value::String(out))
            }
            _ => Err(JsError::new(format!(
                "TypeError: array has no method '{}'",
                name
            ))),
        }
    }

    fn call_class_list_method(
        &mut self,
        node: usize,
        name: &str,
        args: Vec<Value>,
    ) -> Result<Value, JsError> {
        let mut tokens = class_tokens(&self.document, node);
        match name {
            "contains" => {
                let token = arg_at(&args, 0).to_display();
                Ok(Value::Bool(tokens.iter().any(|item| item == &token)))
            }
            "add" => {
                for arg in &args {
                    let token = arg.to_display();
                    if !token.is_empty() && !tokens.iter().any(|item| item == &token) {
                        tokens.push(token);
                    }
                }
                set_class_tokens(&mut self.document, node, &tokens);
                Ok(Value::Undefined)
            }
            "remove" => {
                let remove: Vec<String> = args.iter().map(|arg| arg.to_display()).collect();
                tokens.retain(|item| !remove.iter().any(|gone| gone == item));
                set_class_tokens(&mut self.document, node, &tokens);
                Ok(Value::Undefined)
            }
            "toggle" => {
                let token = arg_at(&args, 0).to_display();
                let present = tokens.iter().any(|item| item == &token);
                let want = if args.len() > 1 {
                    args[1].is_truthy()
                } else {
                    !present
                };
                if want && !present && !token.is_empty() {
                    tokens.push(token);
                } else if !want && present {
                    tokens.retain(|item| item != &token);
                }
                set_class_tokens(&mut self.document, node, &tokens);
                Ok(Value::Bool(want))
            }
            "replace" => {
                let old = arg_at(&args, 0).to_display();
                let new = arg_at(&args, 1).to_display();
                let Some(position) = tokens.iter().position(|item| item == &old) else {
                    return Ok(Value::Bool(false));
                };
                tokens[position] = new.clone();
                let mut deduped: Vec<String> = Vec::new();
                for token in tokens {
                    if !deduped.iter().any(|item| item == &token) {
                        deduped.push(token);
                    }
                }
                set_class_tokens(&mut self.document, node, &deduped);
                Ok(Value::Bool(true))
            }
            "item" => {
                let index = arg_at(&args, 0).to_number();
                if !index.is_finite() || index < 0.0 {
                    return Ok(Value::Null);
                }
                Ok(tokens
                    .get(index as usize)
                    .cloned()
                    .map(Value::String)
                    .unwrap_or(Value::Null))
            }
            "toString" | "valueOf" => Ok(Value::String(tokens.join(" "))),
            _ => Err(JsError::new(format!(
                "TypeError: classList has no method '{}'",
                name
            ))),
        }
    }

    fn query_selector_nodes(
        &mut self,
        root: usize,
        selector_text: &str,
    ) -> Result<Vec<usize>, JsError> {
        let extra = self.document.nodes.len() / 16 + selector_text.len() / 32 + 1;
        self.charge(extra)?;
        let mut selectors = Vec::new();
        for part in selector_text.split(',') {
            if let Some(selector) = css::parse_selector(part) {
                selectors.push(selector);
            }
        }
        if selectors.is_empty() {
            return Ok(Vec::new());
        }
        let mut order = Vec::new();
        let mut stack = Vec::new();
        if let Some(entry) = self.document.nodes.get(root) {
            for &child in entry.children.iter().rev() {
                stack.push(child);
            }
        }
        while let Some(node) = stack.pop() {
            order.push(node);
            if let Some(entry) = self.document.nodes.get(node) {
                for &child in entry.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        let mut out = Vec::new();
        for node in order {
            if self.document.nodes[node].is_element
                && selectors
                    .iter()
                    .any(|selector| selector.matches(&self.document, node))
            {
                out.push(node);
            }
        }
        Ok(out)
    }
}

fn dataset_attribute(key: &str) -> String {
    let mut out=String::from("data-");
    for ch in key.chars() { if ch.is_ascii_uppercase(){out.push('-');out.push(ch.to_ascii_lowercase());}else{out.push(ch);} }
    out
}

fn arg_at(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn prototype_lookup(start: &ObjectRef, key: &str) -> Option<Value> {
    let mut current = Some(Rc::clone(start));
    let mut guard = 0usize;
    while let Some(object) = current {
        guard += 1;
        if guard > 64 {
            break;
        }
        let borrowed = object.borrow();
        if let Some((_, value)) = borrowed.iter().rev().find(|(name, _)| name == key) {
            return Some(value.clone());
        }
        current = borrowed
            .iter()
            .rev()
            .find(|(name, _)| name == "__proto__")
            .and_then(|(_, value)| match value {
                Value::Object(parent) => Some(Rc::clone(parent)),
                _ => None,
            });
    }
    None
}

fn url_origin(url: &str) -> Option<String> {
    let index = url.find("://")?;
    let scheme = url[..index].to_ascii_lowercase();
    let rest = &url[index + 3..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority.trim_end_matches('/');
    if authority.is_empty() {
        return None;
    }
    let normalized = if let Some((host, port)) = authority.rsplit_once(':') {
        if !host.contains(':') && port == "443" && scheme == "https" {
            host.to_ascii_lowercase()
        } else {
            authority.to_ascii_lowercase()
        }
    } else {
        authority.to_ascii_lowercase()
    };
    Some(format!("{}://{}", scheme, normalized))
}

fn resolve_url(base: &str, reference: &str) -> String {
    let reference = reference.trim();
    if reference.starts_with("https://")
        || reference.starts_with("http://")
        || reference.starts_with("data:")
    {
        return reference.to_string();
    }
    if reference.starts_with("//") {
        return format!("https:{}", reference);
    }
    if let Some(index) = base.find("://") {
        let scheme = &base[..index];
        let after = &base[index + 3..];
        let authority = after.split('/').next().unwrap_or(after);
        if reference.starts_with('/') {
            return format!("{}://{}{}", scheme, authority, reference);
        }
        let path = after.split(['?', '#']).next().unwrap_or("");
        let directory = match path.rfind('/') {
            Some(position) => &path[..=position],
            None => "/",
        };
        return format!("{}://{}{}{}", scheme, authority, directory, reference);
    }
    reference.to_string()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn decode_base64(input: &str) -> String {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => (byte - b'A') as u32,
            b'a'..=b'z' => (byte - b'a' + 26) as u32,
            b'0'..=b'9' => (byte - b'0' + 52) as u32,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn push_object_mode(out: &mut Vec<Value>, key: &str, value: Value, mode: u8) {
    match mode {
        0 => out.push(Value::String(key.to_string())),
        1 => out.push(value),
        _ => out.push(Value::array(vec![
            Value::String(key.to_string()),
            value,
        ])),
    }
}

fn object_collect(value: &Value, mode: u8) -> Value {
    let mut out = Vec::new();
    match value {
        Value::Object(entries) | Value::Instance { props: entries, .. } => {
            let borrowed = entries.borrow();
            let mut seen: Vec<String> = Vec::new();
            for (key, value) in borrowed.iter() {
                if is_accessor_key(key) {
                    continue;
                }
                if seen.iter().any(|existing| existing == key) {
                    continue;
                }
                seen.push(key.clone());
                let actual = borrowed
                    .iter()
                    .rev()
                    .find(|(name, _)| name == key)
                    .map(|(_, item)| item.clone())
                    .unwrap_or_else(|| value.clone());
                push_object_mode(&mut out, key, actual, mode);
            }
        }
        Value::Array(items) => {
            let borrowed = items.borrow();
            for (index, value) in borrowed.iter().enumerate() {
                push_object_mode(&mut out, &index.to_string(), value.clone(), mode);
            }
        }
        Value::String(text) => {
            for (index, ch) in text.chars().enumerate() {
                push_object_mode(
                    &mut out,
                    &index.to_string(),
                    Value::String(ch.to_string()),
                    mode,
                );
            }
        }
        _ => {}
    }
    Value::array(out)
}

fn class_tokens(doc: &html::Document, node: usize) -> Vec<String> {
    doc.attr(node, "class")
        .map(|text| {
            text.split_whitespace()
                .map(|token| token.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn set_class_tokens(doc: &mut html::Document, node: usize, tokens: &[String]) {
    let text = tokens.join(" ");
    if text.is_empty() {
        doc.remove_attr(node, "class");
    } else {
        doc.set_attr(node, "class", &text);
    }
}

fn apply_binary(op: BinOp, left: &Value, right: &Value) -> Value {
    match op {
        BinOp::Add => {
            if matches!(left, Value::String(_)) || matches!(right, Value::String(_)) {
                Value::String(format!("{}{}", left.to_display(), right.to_display()))
            } else {
                Value::Number(left.to_number() + right.to_number())
            }
        }
        BinOp::Sub => Value::Number(left.to_number() - right.to_number()),
        BinOp::Mul => Value::Number(left.to_number() * right.to_number()),
        BinOp::Div => Value::Number(left.to_number() / right.to_number()),
        BinOp::Mod => Value::Number(left.to_number() % right.to_number()),
        BinOp::Eq => Value::Bool(left.loose_eq(right)),
        BinOp::Ne => Value::Bool(!left.loose_eq(right)),
        BinOp::StrictEq => Value::Bool(left.strict_eq(right)),
        BinOp::StrictNe => Value::Bool(!left.strict_eq(right)),
        BinOp::InstanceOf => Value::Bool(false),
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let result = if let (Value::String(a), Value::String(b)) = (left, right) {
                match op {
                    BinOp::Lt => a < b,
                    BinOp::Le => a <= b,
                    BinOp::Gt => a > b,
                    BinOp::Ge => a >= b,
                    _ => false,
                }
            } else {
                let a = left.to_number();
                let b = right.to_number();
                match op {
                    BinOp::Lt => a < b,
                    BinOp::Le => a <= b,
                    BinOp::Gt => a > b,
                    BinOp::Ge => a >= b,
                    _ => false,
                }
            };
            Value::Bool(result)
        }
    }
}

fn kebab_name(name: &str) -> String {
    if name == "cssFloat" {
        return "float".to_string();
    }
    let mut out = String::new();
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn style_get(doc: &html::Document, node: usize, property: &str) -> String {
    let Some(inline) = doc.attr(node, "style") else {
        return String::new();
    };
    for declaration in css::parse_declarations(inline) {
        if declaration.property.eq_ignore_ascii_case(property) {
            return declaration.value;
        }
    }
    String::new()
}

fn style_set(doc: &mut html::Document, node: usize, property: &str, value: &str) {
    let current = doc.attr(node, "style").unwrap_or("").to_string();
    let mut declarations = css::parse_declarations(&current);
    declarations.retain(|declaration| !declaration.property.eq_ignore_ascii_case(property));
    if !value.trim().is_empty() {
        declarations.push(css::Declaration {
            property: property.to_ascii_lowercase(),
            value: value.trim().trim_end_matches("!important").trim_end().to_string(),
            important: value.contains("!important"),
        });
    }
    let mut out = String::new();
    for declaration in declarations {
        if !out.is_empty() {
            out.push_str("; ");
        }
        out.push_str(&declaration.property);
        out.push_str(": ");
        out.push_str(&declaration.value);
    }
    if out.is_empty() {
        doc.remove_attr(node, "style");
    } else {
        doc.set_attr(node, "style", &out);
    }
}

fn call_string_method(text: &str, name: &str, args: &[Value]) -> Result<Value, JsError> {
    let chars: Vec<char> = text.chars().collect();
    match name {
        "indexOf" => {
            let needle = arg_at(&args, 0).to_display();
            let needle_chars: Vec<char> = needle.chars().collect();
            let start_value = arg_at(&args, 1).to_number();
            let start = if start_value.is_finite() && start_value > 0.0 {
                (start_value as usize).min(chars.len())
            } else {
                0
            };
            if needle_chars.is_empty() {
                return Ok(Value::Number(start as f64));
            }
            if needle_chars.len() > chars.len() {
                return Ok(Value::Number(-1.0));
            }
            for index in start..=chars.len() - needle_chars.len() {
                if chars[index..index + needle_chars.len()] == needle_chars[..] {
                    return Ok(Value::Number(index as f64));
                }
            }
            Ok(Value::Number(-1.0))
        }
        "lastIndexOf" => {
            let needle = arg_at(&args, 0).to_display();
            let needle_chars: Vec<char> = needle.chars().collect();
            if needle_chars.is_empty() {
                return Ok(Value::Number(chars.len() as f64));
            }
            if needle_chars.len() > chars.len() {
                return Ok(Value::Number(-1.0));
            }
            for index in (0..=chars.len() - needle_chars.len()).rev() {
                if chars[index..index + needle_chars.len()] == needle_chars[..] {
                    return Ok(Value::Number(index as f64));
                }
            }
            Ok(Value::Number(-1.0))
        }
        "slice" => {
            let length = chars.len();
            let start = normalize_slice_index(arg_at(&args, 0).to_number(), length, 0.0);
            let end = normalize_slice_index(arg_at(&args, 1).to_number(), length, length as f64);
            let mut out = String::new();
            let mut index = start;
            while index < end && index < length {
                out.push(chars[index]);
                index += 1;
            }
            Ok(Value::String(out))
        }
        "substring" => {
            let length = chars.len();
            let mut start = clamp_substring_index(arg_at(&args, 0).to_number(), length, 0.0);
            let mut end = clamp_substring_index(arg_at(&args, 1).to_number(), length, length as f64);
            if start > end {
                core::mem::swap(&mut start, &mut end);
            }
            let mut out = String::new();
            for ch in chars.iter().take(end).skip(start) {
                out.push(*ch);
            }
            Ok(Value::String(out))
        }
        "charAt" => {
            let index = arg_at(&args, 0).to_number();
            if !index.is_finite() || index < 0.0 {
                return Ok(Value::String(String::new()));
            }
            Ok(Value::String(
                chars
                    .get(index as usize)
                    .map(|ch| ch.to_string())
                    .unwrap_or_default(),
            ))
        }
        "toUpperCase" => Ok(Value::String(text.to_uppercase())),
        "toLowerCase" => Ok(Value::String(text.to_lowercase())),
        "trim" => Ok(Value::String(text.trim().to_string())),
        "startsWith" => {
            let needle = arg_at(&args, 0).to_display();
            Ok(Value::Bool(text.starts_with(&needle)))
        }
        "endsWith" => {
            let needle = arg_at(&args, 0).to_display();
            Ok(Value::Bool(text.ends_with(&needle)))
        }
        "includes" => {
            let needle = arg_at(&args, 0).to_display();
            Ok(Value::Bool(text.contains(&needle)))
        }
        "charCodeAt" => {
            let index = arg_at(&args, 0).to_number();
            if !index.is_finite() || index < 0.0 {
                return Ok(Value::Number(f64::NAN));
            }
            Ok(Value::Number(
                chars
                    .get(index as usize)
                    .map(|ch| *ch as u32 as f64)
                    .unwrap_or(f64::NAN),
            ))
        }
        "split" => {
            let separator = arg_at(&args, 0);
            match separator {
                Value::Undefined => Ok(Value::array(vec![Value::String(text.to_string())])),
                Value::RegExp(compiled) => {
                    let mut out = Vec::new();
                    let mut last = 0usize;
                    for (start, end) in compiled.find_all(text) {
                        if start >= last {
                            out.push(Value::String(chars[last..start].iter().collect()));
                            last = end;
                        }
                    }
                    out.push(Value::String(chars[last..].iter().collect()));
                    Ok(Value::array(out))
                }
                _ => {
                    let separator = separator.to_display();
                    if separator.is_empty() {
                        Ok(Value::array(
                            chars
                                .iter()
                                .map(|ch| Value::String(ch.to_string()))
                                .collect(),
                        ))
                    } else {
                        Ok(Value::array(
                            text.split(&separator)
                                .map(|part| Value::String(part.to_string()))
                                .collect(),
                        ))
                    }
                }
            }
        }
        "match" => {
            let compiled = match arg_at(&args, 0) {
                Value::RegExp(compiled) => compiled,
                other => {
                    let pattern = other.to_display();
                    match regex::Regex::new(&pattern, "") {
                        Ok(compiled) => Rc::new(compiled),
                        Err(reason) => {
                            return Err(JsError::new(format!("SyntaxError: {}", reason)));
                        }
                    }
                }
            };
            if compiled.global() {
                let mut out = Vec::new();
                for (start, end) in compiled.find_all(text) {
                    out.push(Value::String(chars[start..end].iter().collect()));
                }
                if out.is_empty() {
                    Ok(Value::Null)
                } else {
                    Ok(Value::array(out))
                }
            } else if let Some((start, end, groups)) = compiled.find_from(text, 0) {
                let mut out = vec![Value::String(chars[start..end].iter().collect())];
                for group in groups {
                    out.push(match group {
                        Some(text) => Value::String(text),
                        None => Value::Undefined,
                    });
                }
                Ok(Value::array(out))
            } else {
                Ok(Value::Null)
            }
        }
        "search" => {
            let compiled = match arg_at(&args, 0) {
                Value::RegExp(compiled) => compiled,
                other => {
                    let pattern = other.to_display();
                    match regex::Regex::new(&pattern, "") {
                        Ok(compiled) => Rc::new(compiled),
                        Err(reason) => {
                            return Err(JsError::new(format!("SyntaxError: {}", reason)));
                        }
                    }
                }
            };
            Ok(Value::Number(
                compiled.find(text).map(|(start, _)| start as f64).unwrap_or(-1.0),
            ))
        }
        "replace" | "replaceAll" => {
            let first = arg_at(&args, 0);
            let replacement = arg_at(&args, 1).to_display();
            match first {
                Value::RegExp(compiled) => {
                    let all = name == "replaceAll" || compiled.global();
                    Ok(Value::String(regex_replace(text, &compiled, &replacement, all)))
                }
                _ => {
                    let needle = first.to_display();
                    let out = if name == "replaceAll" {
                        if needle.is_empty() {
                            let mut out = String::new();
                            for ch in &chars {
                                out.push_str(&replacement);
                                out.push(*ch);
                            }
                            out.push_str(&replacement);
                            out
                        } else {
                            text.replace(&needle, &replacement)
                        }
                    } else if needle.is_empty() {
                        format!("{}{}", replacement, text)
                    } else if let Some(position) = text.find(&needle) {
                        format!(
                            "{}{}{}",
                            &text[..position],
                            replacement,
                            &text[position + needle.len()..]
                        )
                    } else {
                        text.to_string()
                    };
                    Ok(Value::String(out))
                }
            }
        }
        "toString" | "valueOf" => Ok(Value::String(text.to_string())),
        "concat" => {
            let mut out = text.to_string();
            for value in args {
                out.push_str(&value.to_display());
            }
            Ok(Value::String(out))
        }
        _ => Err(JsError::new(format!(
            "TypeError: string has no method '{}'",
            name
        ))),
    }
}

fn regex_replace(text: &str, compiled: &regex::Regex, replacement: &str, all: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let rep_chars: Vec<char> = replacement.chars().collect();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut last = 0usize;
    let mut guard = 0usize;
    while cursor <= chars.len() && guard < 1024 && (all || guard == 0) {
        guard += 1;
        let Some((start, end, groups)) = compiled.find_from(text, cursor) else {
            break;
        };
        for ch in &chars[last..start] {
            out.push(*ch);
        }
        let mut index = 0usize;
        while index < rep_chars.len() {
            let ch = rep_chars[index];
            if ch == '$' && index + 1 < rep_chars.len() {
                let next = rep_chars[index + 1];
                match next {
                    '$' => {
                        out.push('$');
                        index += 2;
                    }
                    '&' => {
                        for matched in &chars[start..end] {
                            out.push(*matched);
                        }
                        index += 2;
                    }
                    digit if digit.is_ascii_digit() => {
                        let group = (digit as u8 - b'0') as usize;
                        if group == 0 {
                            for matched in &chars[start..end] {
                                out.push(*matched);
                            }
                        } else if let Some(Some(captured)) = groups.get(group - 1) {
                            out.push_str(captured);
                        }
                        index += 2;
                    }
                    _ => {
                        out.push('$');
                        index += 1;
                    }
                }
            } else {
                out.push(ch);
                index += 1;
            }
        }
        last = end;
        if !all {
            break;
        }
        if end == start {
            if end < chars.len() {
                out.push(chars[end]);
                last = end + 1;
                cursor = end + 1;
            } else {
                last = end;
                break;
            }
        } else {
            cursor = end;
        }
    }
    if last < chars.len() {
        for ch in &chars[last..] {
            out.push(*ch);
        }
    }
    out
}

fn normalize_slice_index(value: f64, length: usize, default: f64) -> usize {
    let number = if value.is_nan() { default } else { value };
    if number < 0.0 {
        let adjusted = length as f64 + trunc_f64(number);
        if adjusted <= 0.0 {
            0
        } else if adjusted >= length as f64 {
            length
        } else {
            adjusted as usize
        }
    } else if number >= length as f64 {
        length
    } else {
        number as usize
    }
}

fn clamp_substring_index(value: f64, length: usize, default: f64) -> usize {
    let number = if value.is_nan() { default } else { value };
    if number <= 0.0 {
        0
    } else if number >= length as f64 {
        length
    } else {
        number as usize
    }
}

fn location_property(url: &str, key: &str) -> Value {
    match key {
        "href" | "toString" => Value::String(url.to_string()),
        "protocol" => {
            if let Some(index) = url.find("://") {
                Value::String(url[..index + 1].to_string())
            } else {
                Value::String(String::new())
            }
        }
        "host" | "hostname" => {
            if let Some(rest) = url.strip_prefix("https://") {
                let authority = rest.split('/').next().unwrap_or(rest);
                if key == "hostname" {
                    Value::String(authority.split(':').next().unwrap_or(authority).to_string())
                } else {
                    Value::String(authority.to_string())
                }
            } else {
                Value::String(String::new())
            }
        }
        "pathname" => {
            if let Some(rest) = url.strip_prefix("https://") {
                let after = rest.find('/').map(|index| &rest[index..]).unwrap_or("/");
                let path = after.split(['?', '#']).next().unwrap_or("/");
                Value::String(path.to_string())
            } else {
                Value::String(String::new())
            }
        }
        "search" => {
            if let Some(index) = url.find('?') {
                let rest = &url[index..];
                Value::String(rest.split('#').next().unwrap_or(rest).to_string())
            } else {
                Value::String(String::new())
            }
        }
        "hash" => {
            if let Some(index) = url.find('#') {
                Value::String(url[index..].to_string())
            } else {
                Value::String(String::new())
            }
        }
        "origin" => {
            if let Some(index) = url.find("://") {
                let rest = &url[index + 3..];
                let authority = rest.split('/').next().unwrap_or(rest);
                Value::String(format!("{}://{}", &url[..index], authority))
            } else {
                Value::String(String::new())
            }
        }
        _ => Value::Undefined,
    }
}

fn parse_int_js(text: &str, radix_arg: i32) -> f64 {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return f64::NAN;
    }
    let mut sign = 1.0;
    let mut rest = trimmed;
    if let Some(stripped) = rest.strip_prefix('-') {
        sign = -1.0;
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix('+') {
        rest = stripped;
    }
    let mut radix = if radix_arg == 0 {
        10
    } else if (2..=36).contains(&radix_arg) {
        radix_arg as u32
    } else {
        return f64::NAN;
    };
    if radix == 16 && (rest.starts_with("0x") || rest.starts_with("0X")) {
        rest = &rest[2..];
    }
    if radix_arg == 0 && (rest.starts_with("0x") || rest.starts_with("0X")) {
        radix = 16;
        rest = &rest[2..];
    }
    let mut value = 0.0f64;
    let mut digits = 0usize;
    for byte in rest.bytes() {
        let digit = match byte {
            b'0'..=b'9' => (byte - b'0') as u32,
            b'a'..=b'z' => (byte - b'a' + 10) as u32,
            b'A'..=b'Z' => (byte - b'A' + 10) as u32,
            _ => break,
        };
        if digit >= radix {
            break;
        }
        value = value * radix as f64 + digit as f64;
        digits += 1;
        if digits > 64 {
            break;
        }
    }
    if digits == 0 {
        f64::NAN
    } else {
        sign * value
    }
}

fn parse_float_js(text: &str) -> f64 {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return f64::NAN;
    }
    let ascii: String = trimmed.chars().take_while(|ch| ch.is_ascii()).collect();
    let bytes = ascii.as_bytes();
    for end in (1..=bytes.len()).rev() {
        let mut prefix = &ascii[..end];
        if prefix.starts_with('.') {
            let padded = format!("0{}", prefix);
            if let Ok(value) = padded.parse::<f64>() {
                return value;
            }
        }
        if prefix.starts_with("-.") {
            let padded = format!("-0{}", &prefix[1..]);
            if let Ok(value) = padded.parse::<f64>() {
                return value;
            }
        }
        if prefix.starts_with("+.") {
            let padded = format!("0{}", &prefix[1..]);
            if let Ok(value) = padded.parse::<f64>() {
                return value;
            }
        }
        if let Ok(value) = prefix.parse::<f64>() {
            return value;
        }
        let _ = &mut prefix;
    }
    f64::NAN
}
