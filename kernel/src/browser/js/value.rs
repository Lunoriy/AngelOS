//! Values, scopes, functions and JSON helpers for the JavaScript subset.

use super::ast::{ClassField, Param, Stmt};
use super::regex;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

pub type EnvRef = Rc<RefCell<Env>>;
pub type ArrayRef = Rc<RefCell<Vec<Value>>>;
pub type ObjectRef = Rc<RefCell<Vec<(String, Value)>>>;
pub type PromiseRef = Rc<RefCell<PromiseData>>;

#[derive(Clone)]
pub enum PromiseState {
    Pending,
    Fulfilled(Value),
    Rejected(Value),
}

#[derive(Clone)]
pub struct PromiseReaction {
    pub on_fulfilled: Option<Value>,
    pub on_rejected: Option<Value>,
    pub next: PromiseRef,
}

#[derive(Clone)]
pub struct PromiseData {
    pub state: PromiseState,
    pub reactions: Vec<PromiseReaction>,
}

impl PromiseData {
    pub fn new_ref() -> PromiseRef {
        Rc::new(RefCell::new(PromiseData {
            state: PromiseState::Pending,
            reactions: Vec::new(),
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeId {
    ParseInt,
    ParseFloat,
    IsNaN,
    StringFn,
    NumberFn,
    BooleanFn,
    SetTimeout,
    ClearTimeout,
    Alert,
    ConsoleLog,
    JsonStringify,
    JsonParse,
    MathAbs,
    MathFloor,
    MathCeil,
    MathRound,
    MathMax,
    MathMin,
    MathPow,
    MathSqrt,
    MathRandom,
    MathTrunc,
    ObjectKeys,
    ObjectValues,
    ObjectEntries,
    ErrorFn,
    PromiseCtor,
    PromiseResolve,
    PromiseReject,
    PromiseAll,
    Fetch,
    ResponseJson(u32),
    ResponseText(u32),
    ResponseOk(u32),
    ResponseStatus(u32),
    PromiseResolveFn(u32),
    PromiseRejectFn(u32),
    PromiseAllFulfill(u32, u32),
    PromiseAllReject(u32),
    RegExpCtor,
    ArrayIsArray,
    ObjectAssign,
    SetInterval,
    ClearInterval,
    RequestAnimationFrame,
    CancelAnimationFrame,
    DateNow,
    DateCtor,
    ObjectDefineProperty,
    ObjectGetOwnPropertyDescriptor,
    ObjectCreate,
    ConsoleWarn,
    ConsoleError,
    EventPreventDefault(u32),
    EventStopPropagation(u32),
    EventStopImmediate(u32),
    Noop,
}

#[derive(Clone)]
pub struct Function {
    pub name: Option<String>,
    pub params: Vec<Param>,
    pub body: Rc<Vec<Stmt>>,
    pub closure: EnvRef,
    pub is_class: bool,
    pub is_arrow: bool,
    pub is_async: bool,
    pub prototype: RefCell<ObjectRef>,
    pub statics: RefCell<Vec<(String, Value)>>,
    pub super_ctor: Option<Rc<Function>>,
    pub super_proto: Option<ObjectRef>,
    pub instance_fields: Vec<ClassField>,
}

impl Function {
    pub fn plain(
        name: Option<String>,
        params: Vec<Param>,
        body: Rc<Vec<Stmt>>,
        closure: EnvRef,
    ) -> Rc<Function> {
        Function::with_flags(name, params, body, closure, false, false, false)
    }

    pub fn with_flags(
        name: Option<String>,
        params: Vec<Param>,
        body: Rc<Vec<Stmt>>,
        closure: EnvRef,
        is_class: bool,
        is_arrow: bool,
        is_async: bool,
    ) -> Rc<Function> {
        Rc::new(Function {
            name,
            params,
            body,
            closure,
            is_class,
            is_arrow,
            is_async,
            prototype: RefCell::new(Rc::new(RefCell::new(Vec::new()))),
            statics: RefCell::new(Vec::new()),
            super_ctor: None,
            super_proto: None,
            instance_fields: Vec::new(),
        })
    }

    pub fn class_full(
        name: Option<String>,
        params: Vec<Param>,
        body: Rc<Vec<Stmt>>,
        closure: EnvRef,
        prototype: ObjectRef,
        statics: Vec<(String, Value)>,
        super_ctor: Option<Rc<Function>>,
        super_proto: Option<ObjectRef>,
        instance_fields: Vec<ClassField>,
    ) -> Rc<Function> {
        Rc::new(Function {
            name,
            params,
            body,
            closure,
            is_class: true,
            is_arrow: false,
            is_async: false,
            prototype: RefCell::new(prototype),
            statics: RefCell::new(statics),
            super_ctor,
            super_proto,
            instance_fields,
        })
    }

    pub fn get_static(&self, key: &str) -> Option<Value> {
        self.statics
            .borrow()
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    pub fn set_static(&self, key: &str, value: Value) {
        let mut statics = self.statics.borrow_mut();
        if let Some(pair) = statics.iter_mut().find(|(name, _)| name == key) {
            pair.1 = value;
        } else {
            statics.push((key.to_string(), value));
        }
    }
}

pub struct Env {
    pub vars: BTreeMap<String, Value>,
    pub parent: Option<EnvRef>,
    pub is_function: bool,
}

impl Env {
    pub fn root() -> EnvRef {
        Rc::new(RefCell::new(Env {
            vars: BTreeMap::new(),
            parent: None,
            is_function: true,
        }))
    }

    pub fn child(parent: &EnvRef, is_function: bool) -> EnvRef {
        Rc::new(RefCell::new(Env {
            vars: BTreeMap::new(),
            parent: Some(Rc::clone(parent)),
            is_function,
        }))
    }

    pub fn function_scope(env: &EnvRef) -> EnvRef {
        let mut current = Rc::clone(env);
        loop {
            if current.borrow().is_function {
                return current;
            }
            let parent = current.borrow().parent.clone();
            match parent {
                Some(next) => current = next,
                None => return current,
            }
        }
    }

    pub fn get(env: &EnvRef, name: &str) -> Option<Value> {
        let mut current = Rc::clone(env);
        loop {
            if let Some(value) = current.borrow().vars.get(name) {
                return Some(value.clone());
            }
            let parent = current.borrow().parent.clone();
            match parent {
                Some(next) => current = next,
                None => return None,
            }
        }
    }

    pub fn declare(env: &EnvRef, name: &str, value: Value) {
        env.borrow_mut().vars.insert(name.to_string(), value);
    }

    pub fn assign(env: &EnvRef, name: &str, value: Value) {
        let mut current = Rc::clone(env);
        loop {
            if current.borrow().vars.contains_key(name) {
                current.borrow_mut().vars.insert(name.to_string(), value);
                return;
            }
            let parent = current.borrow().parent.clone();
            match parent {
                Some(next) => current = next,
                None => {
                    Env::declare(env, name, value);
                    return;
                }
            }
        }
    }

    pub fn declare_to_function_scope(env: &EnvRef, name: &str, value: Value) {
        let scope = Env::function_scope(env);
        Env::declare(&scope, name, value);
    }
}

#[derive(Clone)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(ArrayRef),
    Object(ObjectRef),
    Function(Rc<Function>),
    Native(NativeId),
    Instance { props: ObjectRef, prototype: ObjectRef },
    ClassList(usize),
    Dataset(usize),
    Fragment(usize),
    Error(String),
    Element(usize),
    Document,
    Window,
    Style(usize),
    Location(String),
    Storage,
    Date(f64),
    RegExp(Rc<regex::Regex>),
    Promise(PromiseRef),
}

pub const ACCESSOR_GET_PREFIX: &str = "\u{1}g:";
pub const ACCESSOR_SET_PREFIX: &str = "\u{1}s:";

pub fn accessor_get_key(name: &str) -> String {
    format!("{}{}", ACCESSOR_GET_PREFIX, name)
}

pub fn accessor_set_key(name: &str) -> String {
    format!("{}{}", ACCESSOR_SET_PREFIX, name)
}

pub fn accessor_name<'a>(key: &'a str, prefix: &str) -> Option<&'a str> {
    key.strip_prefix(prefix)
}

pub fn is_accessor_key(key: &str) -> bool {
    key.starts_with(ACCESSOR_GET_PREFIX) || key.starts_with(ACCESSOR_SET_PREFIX)
}

impl Value {
    pub fn array(items: Vec<Value>) -> Value {
        Value::Array(Rc::new(RefCell::new(items)))
    }

    pub fn object(entries: Vec<(String, Value)>) -> Value {
        Value::Object(Rc::new(RefCell::new(entries)))
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(value) => *value != 0.0 && !value.is_nan(),
            Value::String(value) => !value.is_empty(),
            _ => true,
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            Value::Number(value) => *value,
            Value::Bool(value) => {
                if *value {
                    1.0
                } else {
                    0.0
                }
            }
            Value::Null => 0.0,
            Value::Undefined => f64::NAN,
            Value::String(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    0.0
                } else {
                    trimmed.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            _ => f64::NAN,
        }
    }

    pub fn to_display(&self) -> String {
        match self {
            Value::Undefined => "undefined".to_string(),
            Value::Null => "null".to_string(),
            Value::Bool(value) => value.to_string(),
            Value::Number(value) => number_to_string(*value),
            Value::String(text) => text.clone(),
            Value::Array(items) => {
                let borrowed = items.borrow();
                let mut out = String::new();
                for (index, item) in borrowed.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    if !matches!(item, Value::Undefined | Value::Null) {
                        out.push_str(&item.to_display());
                    }
                }
                out
            }
            Value::Object(_) => "[object Object]".to_string(),
            Value::Function(function) => format!(
                "function {}",
                function.name.as_deref().unwrap_or("")
            ),
            Value::Native(_) => "function".to_string(),
            Value::Instance { .. } => "[object Object]".to_string(),
            Value::ClassList(_) => "[object DOMTokenList]".to_string(),
            Value::Dataset(_) => "[object DOMStringMap]".to_string(),
            Value::Error(message) => message.clone(),
            Value::Element(_) => "[object HTMLElement]".to_string(),
            Value::Fragment(_) => "[object DocumentFragment]".to_string(),
            Value::Document => "[object Document]".to_string(),
            Value::Window => "[object Window]".to_string(),
            Value::Style(_) => "[object CSSStyleDeclaration]".to_string(),
            Value::Location(url) => url.clone(),
            Value::Storage => "[object Storage]".to_string(),
            Value::Date(ms) => number_to_string(*ms),
            Value::RegExp(re) => format!("/{}/{}", re.source(), re.flags),
            Value::Promise(_) => "[object Promise]".to_string(),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Function(_) | Value::Native(_) => "function",
            _ => "object",
        }
    }

    pub fn strict_eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Rc::ptr_eq(a, b),
            (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
            (Value::Instance { props: a, .. }, Value::Instance { props: b, .. }) => {
                Rc::ptr_eq(a, b)
            }
            (Value::ClassList(a), Value::ClassList(b)) => a == b,
            (Value::Dataset(a), Value::Dataset(b)) => a == b,
            (Value::Fragment(a), Value::Fragment(b)) => a == b,
            (Value::Error(a), Value::Error(b)) => a == b,
            (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
            (Value::Native(a), Value::Native(b)) => a == b,
            (Value::Element(a), Value::Element(b)) => a == b,
            (Value::Document, Value::Document) => true,
            (Value::Window, Value::Window) => true,
            (Value::Style(a), Value::Style(b)) => a == b,
            (Value::Location(a), Value::Location(b)) => a == b,
            (Value::Storage, Value::Storage) => true,
            (Value::Date(a), Value::Date(b)) => a == b,
            (Value::RegExp(a), Value::RegExp(b)) => Rc::ptr_eq(a, b),
            (Value::Promise(a), Value::Promise(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn loose_eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Null) | (Value::Null, Value::Undefined) => true,
            (Value::Number(_), Value::String(_))
            | (Value::String(_), Value::Number(_))
            | (Value::Bool(_), Value::Number(_))
            | (Value::Number(_), Value::Bool(_))
            | (Value::Bool(_), Value::String(_))
            | (Value::String(_), Value::Bool(_)) => self.to_number() == other.to_number(),
            _ => self.strict_eq(other),
        }
    }
}

pub fn trunc_f64(value: f64) -> f64 {
    if !value.is_finite() || value > 9_000_000_000_000_000.0 || value < -9_000_000_000_000_000.0 {
        return value;
    }
    (value as i64) as f64
}

pub fn floor_f64(value: f64) -> f64 {
    if !value.is_finite() || value > 9_000_000_000_000_000.0 || value < -9_000_000_000_000_000.0 {
        return value;
    }
    let t = (value as i64) as f64;
    if value >= 0.0 || t == value {
        t
    } else {
        t - 1.0
    }
}

pub fn ceil_f64(value: f64) -> f64 {
    if !value.is_finite() || value > 9_000_000_000_000_000.0 || value < -9_000_000_000_000_000.0 {
        return value;
    }
    let t = (value as i64) as f64;
    if value <= 0.0 || t == value {
        t
    } else {
        t + 1.0
    }
}

pub fn round_f64(value: f64) -> f64 {
    if !value.is_finite() || value > 9_000_000_000_000_000.0 || value < -9_000_000_000_000_000.0 {
        return value;
    }
    if value >= 0.0 {
        floor_f64(value + 0.5)
    } else {
        ceil_f64(value - 0.5)
    }
}

pub fn sqrt_f64(value: f64) -> f64 {
    if value < 0.0 || value.is_nan() {
        return f64::NAN;
    }
    if value == 0.0 || value.is_infinite() {
        return value;
    }
    let mut guess = f64::from_bits((value.to_bits() >> 1) + 0x1ff8_0000_0000_0000);
    if !guess.is_finite() || guess <= 0.0 {
        guess = 1.0;
    }
    for _ in 0..10 {
        guess = 0.5 * (guess + value / guess);
    }
    guess
}

pub fn pow_f64(base: f64, exponent: f64) -> f64 {
    if exponent == 0.0 {
        return 1.0;
    }
    if exponent == 0.5 {
        return sqrt_f64(base);
    }
    if exponent == -0.5 {
        return 1.0 / sqrt_f64(base);
    }
    if exponent.is_finite() && exponent == trunc_f64(exponent) && exponent.abs_js() < 1024.0 {
        let negative = exponent < 0.0;
        let mut power = trunc_f64(exponent).abs_js() as u32;
        let mut result = 1.0f64;
        let mut factor = base;
        while power > 0 {
            if power & 1 != 0 {
                result *= factor;
            }
            factor *= factor;
            power >>= 1;
        }
        return if negative { 1.0 / result } else { result };
    }
    f64::NAN
}

trait FloatExt {
    fn abs_js(self) -> f64;
}

impl FloatExt for f64 {
    fn abs_js(self) -> f64 {
        f64::from_bits(self.to_bits() & 0x7fff_ffff_ffff_ffff)
    }
}

pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value == trunc_f64(value) && value.abs_js() < 9_000_000_000_000_000.0 {
        return format!("{}", value as i64);
    }
    format!("{}", value)
}

pub fn json_stringify(value: &Value) -> Option<String> {
    let mut out = String::new();
    if !write_json(value, &mut out, 0) {
        return None;
    }
    Some(out)
}

fn write_json(value: &Value, out: &mut String, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    match value {
        Value::Undefined
        | Value::Function(_)
        | Value::Native(_)
        | Value::ClassList(_)
        | Value::Dataset(_)
        | Value::Error(_) => false,
        Value::Date(ms) => {
            write_json_string(&number_to_string(*ms), out);
            true
        }
        Value::Storage => false,
        Value::Null => {
            out.push_str("null");
            true
        }
        Value::Bool(flag) => {
            out.push_str(if *flag { "true" } else { "false" });
            true
        }
        Value::Number(number) => {
            if number.is_finite() {
                out.push_str(&number_to_string(*number));
            } else {
                out.push_str("null");
            }
            true
        }
        Value::String(text) => {
            write_json_string(text, out);
            true
        }
        Value::Array(items) => {
            out.push('[');
            let borrowed = items.borrow();
            for (index, item) in borrowed.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                let before = out.len();
                if !write_json(item, out, depth + 1) {
                    out.truncate(before);
                    out.push_str("null");
                }
            }
            out.push(']');
            true
        }
        Value::Object(entries) | Value::Instance { props: entries, .. } => {
            out.push('{');
            let borrowed = entries.borrow();
            let mut first = true;
            for (key, item) in borrowed.iter() {
                if is_accessor_key(key) {
                    continue;
                }
                let mut rendered = String::new();
                if !write_json(item, &mut rendered, depth + 1) {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                write_json_string(key, out);
                out.push(':');
                out.push_str(&rendered);
            }
            out.push('}');
            true
        }
        _ => false,
    }
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

pub fn json_parse(input: &str) -> Result<Value, String> {
    let mut parser = JsonParser {
        input,
        bytes: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err("unexpected trailing characters".to_string());
    }
    Ok(value)
}

struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return Err("unexpected end of JSON".to_string());
        }
        self.depth += 1;
        if self.depth > 64 {
            return Err("JSON nested too deeply".to_string());
        }
        let byte = self.bytes[self.pos];
        let result = match byte {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(Value::String),
            b't' => self.parse_literal("true", Value::Bool(true)),
            b'f' => self.parse_literal("false", Value::Bool(false)),
            b'n' => self.parse_literal("null", Value::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected byte {}", byte)),
        };
        self.depth -= 1;
        result
    }

    fn parse_literal(&mut self, text: &str, value: Value) -> Result<Value, String> {
        if self.input[self.pos..].starts_with(text) {
            self.pos += text.len();
            Ok(value)
        } else {
            Err(format!("expected {}", text))
        }
    }

    fn parse_number(&mut self) -> Result<Value, String> {
        let start = self.pos;
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'-' {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit()
                || matches!(self.bytes[self.pos], b'.' | b'e' | b'E' | b'+' | b'-'))
        {
            self.pos += 1;
        }
        let text = &self.input[start..self.pos];
        text.parse::<f64>()
            .map(Value::Number)
            .map_err(|_| "bad JSON number".to_string())
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
            return Err("expected string".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if byte == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err("unterminated escape".to_string());
                }
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0c}'),
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("bad unicode escape".to_string());
                        }
                        let hex = &self.input[self.pos..self.pos + 4];
                        let value = u32::from_str_radix(hex, 16)
                            .map_err(|_| "bad unicode escape".to_string())?;
                        self.pos += 4;
                        out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
                    }
                    _ => return Err("bad escape".to_string()),
                }
                continue;
            }
            let ch = self.input[self.pos..].chars().next().unwrap_or('\0');
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        Err("unterminated string".to_string())
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_ws();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
            self.pos += 1;
            return Ok(Value::array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err("unterminated array".to_string());
            }
            if self.bytes[self.pos] == b',' {
                self.pos += 1;
                continue;
            }
            if self.bytes[self.pos] == b']' {
                self.pos += 1;
                return Ok(Value::array(items));
            }
            return Err("expected ',' or ']'".to_string());
        }
    }

    fn parse_object(&mut self) -> Result<Value, String> {
        self.pos += 1;
        let mut entries: Vec<(String, Value)> = Vec::new();
        self.skip_ws();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
            self.pos += 1;
            return Ok(Value::object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                return Err("expected ':'".to_string());
            }
            self.pos += 1;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err("unterminated object".to_string());
            }
            if self.bytes[self.pos] == b',' {
                self.pos += 1;
                continue;
            }
            if self.bytes[self.pos] == b'}' {
                self.pos += 1;
                return Ok(Value::object(entries));
            }
            return Err("expected ',' or '}'".to_string());
        }
    }
}
