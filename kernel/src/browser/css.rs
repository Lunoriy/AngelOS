//! A small CSS parser, selector matcher and cascade for the native browser.
//!
//! The subset is deliberately useful rather than complete: tag, class, id and
//! descendant selectors; specificity and source order; inline `style`; the
//! properties the layout engine understands; and graceful ignoring of every
//! other property or malformed rule. There is no scripting and no external
//! stylesheet fetch.

use super::html::Document;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    None,
    Flex,
    Grid,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListStyle {
    Disc,
    Circle,
    Square,
    Decimal,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BorderStyle {
    None,
    Solid,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WhiteSpace {
    Normal,
    Pre,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Auto,
    Px(i32),
    Percent(i32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineHeight {
    Auto,
    Px(i32),
    Percent(i32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Float {
    None,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub display: Display,
    pub color: u32,
    pub background: Option<u32>,
    pub background_image: Option<String>,
    pub float: Float,
    pub clear: Clear,
    pub overflow_hidden: bool,
    pub font_size: i32,
    pub bold: bool,
    pub italic: bool,
    pub text_align: TextAlign,
    pub margin_top: i32,
    pub margin_right: i32,
    pub margin_bottom: i32,
    pub margin_left: i32,
    pub margin_left_auto: bool,
    pub margin_right_auto: bool,
    pub padding_top: i32,
    pub padding_right: i32,
    pub padding_bottom: i32,
    pub padding_left: i32,
    pub border_top: i32,
    pub border_right: i32,
    pub border_bottom: i32,
    pub border_left: i32,
    pub border_color: u32,
    pub border_style: BorderStyle,
    pub line_height: LineHeight,
    pub width: Size,
    pub height: Size,
    pub max_width: Option<Size>,
    pub list_style: ListStyle,
    pub white_space: WhiteSpace,
    pub underline: bool,
    pub flex_row: bool,
    pub gap: i32,
    pub grid_columns: usize,
}

impl Style {
    pub fn initial() -> Self {
        Style {
            display: Display::Inline,
            color: 0xff00_0000,
            background: None,
            background_image: None,
            float: Float::None,
            clear: Clear::None,
            overflow_hidden: false,
            font_size: 16,
            bold: false,
            italic: false,
            text_align: TextAlign::Left,
            margin_top: 0,
            margin_right: 0,
            margin_bottom: 0,
            margin_left: 0,
            margin_left_auto: false,
            margin_right_auto: false,
            padding_top: 0,
            padding_right: 0,
            padding_bottom: 0,
            padding_left: 0,
            border_top: 0,
            border_right: 0,
            border_bottom: 0,
            border_left: 0,
            border_color: 0xff88_8888,
            border_style: BorderStyle::Solid,
            line_height: LineHeight::Auto,
            width: Size::Auto,
            height: Size::Auto,
            max_width: None,
            list_style: ListStyle::None,
            white_space: WhiteSpace::Normal,
            underline: false,
            flex_row: true,
            gap: 0,
            grid_columns: 1,
        }
    }

    /// Line height in pixels. Auto is the font size plus a small leading.
    pub fn line_height_px(&self) -> i32 {
        let value = match self.line_height {
            LineHeight::Auto => self.font_size + 4,
            LineHeight::Px(px) => px,
            LineHeight::Percent(percent) => self.font_size * percent / 100,
        };
        value.max(1)
    }

    /// Integer glyph scale used by the fixed 8x16 bitmap font.
    pub fn text_scale(&self) -> i32 {
        if self.font_size >= 40 {
            3
        } else if self.font_size >= 28 {
            2
        } else {
            1
        }
    }

    pub(crate) fn inherit_from(parent: &Style) -> Self {
        let mut style = Style::initial();
        style.color = parent.color;
        style.font_size = parent.font_size;
        style.bold = parent.bold;
        style.italic = parent.italic;
        style.text_align = parent.text_align;
        style.line_height = parent.line_height;
        style.list_style = parent.list_style;
        style.white_space = parent.white_space;
        style.underline = parent.underline;
        style
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Present,
    Equals,
    Includes,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrSelector {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimpleSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    /// Descendant chain, left to right. The last part matches the element.
    pub parts: Vec<SimpleSelector>,
}

impl Selector {
    pub fn specificity(&self) -> (u32, u32, u32) {
        let mut ids = 0;
        let mut classes = 0;
        let mut tags = 0;
        for part in &self.parts {
            if part.id.is_some() {
                ids += 1;
            }
            classes += (part.classes.len() + part.attrs.len()) as u32;
            if part.tag.is_some() {
                tags += 1;
            }
        }
        (ids, classes, tags)
    }

    fn specificity_key(&self) -> u64 {
        let (ids, classes, tags) = self.specificity();
        (ids as u64) * 1_000_000 + (classes as u64) * 1_000 + tags as u64
    }

    pub fn matches(&self, doc: &Document, node: usize) -> bool {
        let Some(last) = self.parts.last() else {
            return false;
        };
        if !simple_matches(last, doc, node) {
            return false;
        }
        let mut current = doc.nodes[node].parent;
        let mut index = self.parts.len().saturating_sub(1);
        while index > 0 {
            index -= 1;
            let mut matched = false;
            while let Some(candidate) = current {
                if doc.nodes[candidate].is_element {
                    if simple_matches(&self.parts[index], doc, candidate) {
                        matched = true;
                        current = doc.nodes[candidate].parent;
                        break;
                    }
                }
                current = doc.nodes[candidate].parent;
            }
            if !matched {
                return false;
            }
        }
        true
    }
}

fn simple_matches(selector: &SimpleSelector, doc: &Document, node: usize) -> bool {
    let Some(element) = doc.nodes.get(node) else {
        return false;
    };
    if !element.is_element {
        return false;
    }
    if let Some(tag) = &selector.tag {
        if !element.tag.eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(id) = &selector.id {
        if doc.attr(node, "id") != Some(id.as_str()) {
            return false;
        }
    }
    if !selector.classes.is_empty() {
        let Some(classes) = doc.attr(node, "class") else {
            return false;
        };
        for wanted in &selector.classes {
            if !classes.split_whitespace().any(|class| class == wanted) {
                return false;
            }
        }
    }
    for attr in &selector.attrs {
        let Some(actual) = doc.attr(node, &attr.name) else {
            return false;
        };
        let matched = match attr.op {
            AttrOp::Present => true,
            AttrOp::Equals => actual == attr.value,
            AttrOp::Includes => actual.split_whitespace().any(|item| item == attr.value),
            AttrOp::Prefix => !attr.value.is_empty() && actual.starts_with(&attr.value),
            AttrOp::Suffix => !attr.value.is_empty() && actual.ends_with(&attr.value),
            AttrOp::Substring => !attr.value.is_empty() && actual.contains(&attr.value),
        };
        if !matched {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub property: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub selector: Selector,
    pub declarations: Vec<Declaration>,
    pub order: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
}

/// Strip `/* ... */` comments. An unterminated comment ends the input.
fn strip_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        let ch = css[index..].chars().next().unwrap_or(' ');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

pub fn parse_declarations(input: &str) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    for part in input.split(';') {
        let Some(colon) = part.find(':') else {
            continue;
        };
        let property = part[..colon].trim().to_ascii_lowercase();
        if property.is_empty() {
            continue;
        }
        let mut value = part[colon + 1..].trim().to_string();
        let lower = value.to_ascii_lowercase();
        if let Some(stripped) = lower.strip_suffix("!important") {
            let keep = stripped.trim_end().len();
            value = value[..keep].trim().to_string();
        }
        if value.is_empty() {
            continue;
        }
        declarations.push(Declaration { property, value });
    }
    declarations
}

pub fn parse_selector(text: &str) -> Option<Selector> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // Descendant combinator is whitespace. A child combinator is treated as a
    // descendant too; sibling and pseudo selectors are outside this subset.
    if text.contains('+') || text.contains('~') || text.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for raw in split_selector_parts(text)? {
        parts.push(parse_simple_selector(&raw)?);
    }
    if parts.is_empty() {
        None
    } else {
        Some(Selector { parts })
    }
}

fn split_selector_parts(text: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut bracket_depth = 0usize;
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        if let Some(active) = quote {
            current.push(ch);
            if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '[' => {
                bracket_depth += 1;
                current.push(ch);
            }
            ']' => {
                if bracket_depth == 0 {
                    return None;
                }
                bracket_depth -= 1;
                current.push(ch);
            }
            ' ' | '\t' | '\r' | '\n' | '>' if bracket_depth == 0 => {
                if !current.is_empty() {
                    parts.push(core::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() || bracket_depth != 0 {
        return None;
    }
    if !current.is_empty() {
        parts.push(current);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn parse_attr_selector(inner: &str) -> Option<AttrSelector> {
    let inner = inner.trim();
    if inner.is_empty() {
        return None;
    }
    let valid_name = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':')
    };
    for (token, op) in [
        ("~=", AttrOp::Includes),
        ("^=", AttrOp::Prefix),
        ("$=", AttrOp::Suffix),
        ("*=", AttrOp::Substring),
        ("|=", AttrOp::Equals),
        ("=", AttrOp::Equals),
    ] {
        if let Some(position) = inner.find(token) {
            let name = inner[..position].trim();
            if !valid_name(name) {
                return None;
            }
            let mut value = inner[position + token.len()..].trim();
            if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                value = &value[1..value.len() - 1];
            }
            if value.is_empty() && !matches!(op, AttrOp::Equals) {
                return None;
            }
            return Some(AttrSelector {
                name: name.to_ascii_lowercase(),
                op,
                value: value.to_string(),
            });
        }
    }
    if !valid_name(inner) {
        return None;
    }
    Some(AttrSelector {
        name: inner.to_ascii_lowercase(),
        op: AttrOp::Present,
        value: String::new(),
    })
}

fn parse_simple_selector(raw: &str) -> Option<SimpleSelector> {
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    let mut tag: Option<String> = None;
    let mut id: Option<String> = None;
    let mut classes = Vec::new();
    let mut attrs = Vec::new();
    while index < bytes.len() && bytes[index] != b'.' && bytes[index] != b'#' && bytes[index] != b'[' {
        index += 1;
    }
    if index > 0 {
        let name = &raw[..index];
        if name != "*" {
            if !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return None;
            }
            tag = Some(name.to_ascii_lowercase());
        }
    }
    while index < bytes.len() {
        let marker = bytes[index];
        if marker == b'[' {
            let start = index + 1;
            let mut cursor = start;
            let mut quote: Option<u8> = None;
            while cursor < bytes.len() {
                let byte = bytes[cursor];
                if let Some(active) = quote {
                    if byte == active {
                        quote = None;
                    }
                } else if byte == b'"' || byte == b'\'' {
                    quote = Some(byte);
                } else if byte == b']' {
                    break;
                }
                cursor += 1;
            }
            if cursor >= bytes.len() || quote.is_some() {
                return None;
            }
            attrs.push(parse_attr_selector(&raw[start..cursor])?);
            index = cursor + 1;
            continue;
        }
        if marker != b'.' && marker != b'#' {
            return None;
        }
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index] != b'.' && bytes[index] != b'#' && bytes[index] != b'[' {
            index += 1;
        }
        if start == index {
            return None;
        }
        let name = &raw[start..index];
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        if marker == b'.' {
            classes.push(name.to_string());
        } else {
            if id.is_some() {
                return None;
            }
            id = Some(name.to_string());
        }
    }
    if tag.is_none() && id.is_none() && classes.is_empty() && attrs.is_empty() {
        return None;
    }
    Some(SimpleSelector {
        tag,
        id,
        classes,
        attrs,
    })
}

/// Parse one stylesheet. `start_order` is the source order of its first rule.
pub fn parse_stylesheet(css: &str, start_order: usize) -> Stylesheet {
    let clean = strip_comments(css);
    let bytes = clean.as_bytes();
    let mut rules = Vec::new();
    let mut order = start_order;
    let mut index = 0usize;
    while index < bytes.len() {
        let Some(open_rel) = clean[index..].find('{') else {
            break;
        };
        let open = index + open_rel;
        let selector_text = clean[index..open].trim();
        let close = matching_brace(&clean, open).unwrap_or(clean.len().saturating_sub(1));
        let body = if close > open { &clean[open + 1..close] } else { "" };
        index = close + 1;
        if selector_text.starts_with('@') {
            continue;
        }
        let declarations = parse_declarations(body);
        if declarations.is_empty() {
            continue;
        }
        for selector_text in selector_text.split(',') {
            if let Some(selector) = parse_selector(selector_text) {
                rules.push(Rule {
                    selector,
                    declarations: declarations.clone(),
                    order,
                });
                order += 1;
            }
        }
    }
    Stylesheet { rules }
}

fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == active {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'{' {
            depth += 1;
        } else if byte == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn url_value(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let start = lower.find("url(")?;
    let after = &value[start + 4..];
    let end = after.find(')')?;
    let raw = after[..end].trim();
    let cleaned = raw.trim_matches(['\'', '"']).trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn default_display(tag: &str) -> Display {
    match tag {
        "head" | "title" | "style" | "script" | "meta" | "link" | "base" => Display::None,
        "img" => Display::InlineBlock,
        "span" | "a" | "b" | "strong" | "i" | "em" | "code" | "small" | "label"
        | "abbr" | "cite" | "q" | "sub" | "sup" | "u" | "s" | "br" => Display::Inline,
        _ => Display::Block,
    }
}

fn default_style(tag: &str, parent: &Style) -> Style {
    let mut style = Style::inherit_from(parent);
    style.display = default_display(tag);
    match tag {
        "body" => {
            style.margin_top = 8;
            style.margin_right = 8;
            style.margin_bottom = 8;
            style.margin_left = 8;
        }
        "h1" => {
            style.font_size = 32;
            style.bold = true;
            style.margin_top = 16;
            style.margin_bottom = 16;
        }
        "h2" => {
            style.font_size = 24;
            style.bold = true;
            style.margin_top = 14;
            style.margin_bottom = 14;
        }
        "h3" => {
            style.font_size = 20;
            style.bold = true;
            style.margin_top = 12;
            style.margin_bottom = 12;
        }
        "h4" => {
            style.font_size = 18;
            style.bold = true;
            style.margin_top = 10;
            style.margin_bottom = 10;
        }
        "h5" | "h6" => {
            style.font_size = 16;
            style.bold = true;
            style.margin_top = 8;
            style.margin_bottom = 8;
        }
        "p" => {
            style.margin_top = 12;
            style.margin_bottom = 12;
        }
        "ul" | "ol" => {
            style.margin_top = 12;
            style.margin_bottom = 12;
            style.padding_left = 24;
            style.list_style = if tag == "ol" {
                ListStyle::Decimal
            } else {
                ListStyle::Disc
            };
        }
        "li" => {
            style.margin_top = 2;
            style.margin_bottom = 2;
        }
        "pre" => {
            style.white_space = WhiteSpace::Pre;
            style.margin_top = 12;
            style.margin_bottom = 12;
        }
        "blockquote" => {
            style.margin_top = 12;
            style.margin_bottom = 12;
            style.margin_left = 24;
            style.margin_right = 24;
        }
        "hr" => {
            style.margin_top = 8;
            style.margin_bottom = 8;
            style.border_top = 1;
            style.border_color = 0xff99_9999;
            style.border_style = BorderStyle::Solid;
        }
        "table" => {
            style.margin_top = 8;
            style.margin_bottom = 8;
        }
        "td" | "th" => {
            style.display = Display::InlineBlock;
            style.padding_top = 4;
            style.padding_right = 4;
            style.padding_bottom = 4;
            style.padding_left = 4;
            style.border_top = 1;
            style.border_right = 1;
            style.border_bottom = 1;
            style.border_left = 1;
            style.border_color = 0xffcc_cccc;
            style.border_style = BorderStyle::Solid;
            if tag == "th" {
                style.bold = true;
            }
        }
        "a" => {
            style.color = 0xff00_00ee;
            style.underline = true;
        }
        "button" | "input" => {
            style.display = Display::InlineBlock;
            style.padding_top = 4;
            style.padding_right = 8;
            style.padding_bottom = 4;
            style.padding_left = 8;
            style.border_top = 1;
            style.border_right = 1;
            style.border_bottom = 1;
            style.border_left = 1;
            style.border_color = 0xff77_7777;
            style.background = Some(0xffe8_e8e8);
        }
        "strong" | "b" => style.bold = true,
        "em" | "i" => style.italic = true,
        _ => {}
    }
    style
}

/// Compute one style per DOM node. Text nodes inherit the parent element style.
pub fn compute_styles(doc: &Document, sheets: &[Stylesheet]) -> Vec<Style> {
    let mut styles = vec![Style::initial(); doc.nodes.len()];
    let root_style = Style::initial();
    compute_node(doc, sheets, doc.root, &root_style, &mut styles);
    styles
}

fn compute_node(
    doc: &Document,
    sheets: &[Stylesheet],
    node: usize,
    parent: &Style,
    styles: &mut [Style],
) {
    let Some(element) = doc.nodes.get(node) else {
        return;
    };
    if !element.is_element {
        styles[node] = Style::inherit_from(parent);
        return;
    }
    let mut style = default_style(&element.tag, parent);
    let mut matched: Vec<(u64, usize, &Rule)> = Vec::new();
    for sheet in sheets {
        for rule in &sheet.rules {
            if rule.selector.matches(doc, node) {
                matched.push((rule.selector.specificity_key(), rule.order, rule));
            }
        }
    }
    matched.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (_, _, rule) in matched {
        for declaration in &rule.declarations {
            apply_declaration(&mut style, &declaration.property, &declaration.value);
        }
    }
    if let Some(inline) = doc.attr(node, "style") {
        for declaration in parse_declarations(inline) {
            apply_declaration(&mut style, &declaration.property, &declaration.value);
        }
    }
    styles[node] = style.clone();
    for &child in &element.children {
        compute_node(doc, sheets, child, &style, styles);
    }
}

fn apply_declaration(style: &mut Style, property: &str, value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    match property {
        "display" => {
            style.display = match value.to_ascii_lowercase().as_str() {
                "block" | "table" | "list-item" | "flow-root" => Display::Block,
                "flex" | "inline-flex" => Display::Flex,
                "grid" | "inline-grid" => Display::Grid,
                "inline" => Display::Inline,
                "inline-block" | "table-cell" => {
                    Display::InlineBlock
                }
                "none" => Display::None,
                _ => style.display,
            };
        }
        "float" => {
            style.float = match value.to_ascii_lowercase().as_str() {
                "left" => Float::Left,
                "right" => Float::Right,
                "none" => Float::None,
                _ => style.float,
            };
        }
        "clear" => {
            style.clear = match value.to_ascii_lowercase().as_str() {
                "left" => Clear::Left,
                "right" => Clear::Right,
                "both" => Clear::Both,
                "none" => Clear::None,
                _ => style.clear,
            };
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            let lower = value.to_ascii_lowercase();
            if lower == "hidden" || lower == "clip" || lower == "scroll" || lower == "auto" {
                style.overflow_hidden = true;
            } else if lower == "visible" || lower == "initial" {
                style.overflow_hidden = false;
            }
        }
        "background-image" => {
            if value.eq_ignore_ascii_case("none") {
                style.background_image = None;
            } else if let Some(url) = url_value(value) {
                style.background_image = Some(url);
            }
        }
        "color" => {
            if let Some(color) = parse_color(value) {
                style.color = color;
            }
        }
        "background-color" => {
            if value.eq_ignore_ascii_case("transparent") {
                style.background = None;
            } else if let Some(color) = parse_color(value) {
                style.background = Some(color);
            }
        }
        "background" => {
            if let Some(url) = url_value(value) {
                style.background_image = Some(url);
            }
            if value.eq_ignore_ascii_case("transparent") || value.eq_ignore_ascii_case("none") {
                style.background = None;
            } else if let Some(color) = parse_color_token(value) {
                style.background = Some(color);
            }
        }
        "font-size" => {
            if let Some(size) = parse_font_size(value, style.font_size) {
                style.font_size = size;
            }
        }
        "font-weight" => {
            let lower = value.to_ascii_lowercase();
            style.bold = match lower.as_str() {
                "bold" | "bolder" => true,
                "normal" | "lighter" => false,
                _ => lower.parse::<u32>().map(|n| n >= 600).unwrap_or(style.bold),
            };
        }
        "font-style" => {
            let lower = value.to_ascii_lowercase();
            style.italic = matches!(lower.as_str(), "italic" | "oblique");
        }
        "flex-direction" => style.flex_row = !value.to_ascii_lowercase().starts_with("column"),
        "gap" | "grid-gap" | "row-gap" | "column-gap" => style.gap = parse_length_auto(value).0.max(0),
        "grid-template-columns" => {
            let count = value.split_whitespace().filter(|token| !token.eq_ignore_ascii_case("/"))
                .filter(|token| !matches!(token.to_ascii_lowercase().as_str(), "repeat(" | "minmax("))
                .count().max(1);
            style.grid_columns = count.min(12);
        }
        "text-align" => {
            style.text_align = match value.to_ascii_lowercase().as_str() {
                "center" => TextAlign::Center,
                "right" | "end" => TextAlign::Right,
                "left" | "start" => TextAlign::Left,
                _ => style.text_align,
            };
        }
        "line-height" => {
            if let Some(line_height) = parse_line_height(value, style.font_size) {
                style.line_height = line_height;
            }
        }
        "margin" => {
            let (top, right, bottom, left) = parse_box_shorthand(value);
            apply_margin(style, 0, top);
            apply_margin(style, 1, right);
            apply_margin(style, 2, bottom);
            apply_margin(style, 3, left);
        }
        "margin-top" => apply_margin(style, 0, parse_length_auto(value)),
        "margin-right" => apply_margin(style, 1, parse_length_auto(value)),
        "margin-bottom" => apply_margin(style, 2, parse_length_auto(value)),
        "margin-left" => apply_margin(style, 3, parse_length_auto(value)),
        "padding" => {
            let (top, right, bottom, left) = parse_box_shorthand(value);
            apply_padding(style, 0, top);
            apply_padding(style, 1, right);
            apply_padding(style, 2, bottom);
            apply_padding(style, 3, left);
        }
        "padding-top" => apply_padding(style, 0, parse_length_auto(value)),
        "padding-right" => apply_padding(style, 1, parse_length_auto(value)),
        "padding-bottom" => apply_padding(style, 2, parse_length_auto(value)),
        "padding-left" => apply_padding(style, 3, parse_length_auto(value)),
        "border" => {
            let (width, border_style, color) = parse_border(value, style.color);
            style.border_top = width;
            style.border_right = width;
            style.border_bottom = width;
            style.border_left = width;
            style.border_style = border_style;
            if let Some(color) = color {
                style.border_color = color;
            }
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let (width, border_style, color) = parse_border(value, style.color);
            match property {
                "border-top" => style.border_top = width,
                "border-right" => style.border_right = width,
                "border-bottom" => style.border_bottom = width,
                _ => style.border_left = width,
            }
            style.border_style = border_style;
            if let Some(color) = color {
                style.border_color = color;
            }
        }
        "border-width" => {
            let (top, right, bottom, left) = parse_box_shorthand(value);
            style.border_top = top.0.max(0);
            style.border_right = right.0.max(0);
            style.border_bottom = bottom.0.max(0);
            style.border_left = left.0.max(0);
        }
        "border-top-width" => style.border_top = parse_length_auto(value).0.max(0),
        "border-right-width" => style.border_right = parse_length_auto(value).0.max(0),
        "border-bottom-width" => style.border_bottom = parse_length_auto(value).0.max(0),
        "border-left-width" => style.border_left = parse_length_auto(value).0.max(0),
        "border-color" => {
            if let Some(color) = parse_color(value) {
                style.border_color = color;
            }
        }
        "border-style" => {
            style.border_style = match value.to_ascii_lowercase().as_str() {
                "none" | "hidden" => BorderStyle::None,
                _ => BorderStyle::Solid,
            };
        }
        "width" => {
            if let Some(size) = parse_size(value) {
                style.width = size;
            }
        }
        "height" => {
            if let Some(size) = parse_size(value) {
                style.height = size;
            }
        }
        "max-width" => {
            if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("auto") {
                style.max_width = None;
            } else if let Some(size) = parse_size(value) {
                if !matches!(size, Size::Auto) {
                    style.max_width = Some(size);
                }
            }
        }
        "list-style-type" | "list-style" => {
            let lower = value.to_ascii_lowercase();
            let token = if property == "list-style" {
                lower
                    .split_whitespace()
                    .find(|part| {
                        matches!(
                            *part,
                            "disc" | "circle" | "square" | "decimal" | "none"
                        )
                    })
                    .unwrap_or("")
            } else {
                lower.as_str()
            };
            style.list_style = match token {
                "disc" => ListStyle::Disc,
                "circle" => ListStyle::Circle,
                "square" => ListStyle::Square,
                "decimal" => ListStyle::Decimal,
                "none" => ListStyle::None,
                _ => style.list_style,
            };
        }
        "white-space" => {
            style.white_space = match value.to_ascii_lowercase().as_str() {
                "pre" | "pre-wrap" | "pre-line" => WhiteSpace::Pre,
                _ => WhiteSpace::Normal,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            let lower = value.to_ascii_lowercase();
            if lower.contains("underline") {
                style.underline = true;
            } else if lower.contains("none") {
                style.underline = false;
            }
        }
        _ => {}
    }
}

fn apply_margin(style: &mut Style, side: usize, value: (i32, bool)) {
    match side {
        0 => style.margin_top = value.0,
        1 => {
            style.margin_right = value.0;
            style.margin_right_auto = value.1;
        }
        2 => style.margin_bottom = value.0,
        _ => {
            style.margin_left = value.0;
            style.margin_left_auto = value.1;
        }
    }
}

fn apply_padding(style: &mut Style, side: usize, value: (i32, bool)) {
    let px = value.0.max(0);
    match side {
        0 => style.padding_top = px,
        1 => style.padding_right = px,
        2 => style.padding_bottom = px,
        _ => style.padding_left = px,
    }
}

fn parse_box_shorthand(value: &str) -> ((i32, bool), (i32, bool), (i32, bool), (i32, bool)) {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let parsed: Vec<(i32, bool)> = tokens
        .iter()
        .map(|token| parse_length_auto(token))
        .collect();
    match parsed.len() {
        1 => (parsed[0], parsed[0], parsed[0], parsed[0]),
        2 => (parsed[0], parsed[1], parsed[0], parsed[1]),
        3 => (parsed[0], parsed[1], parsed[2], parsed[1]),
        4 => (parsed[0], parsed[1], parsed[2], parsed[3]),
        _ => ((0, false), (0, false), (0, false), (0, false)),
    }
}

fn parse_length_auto(value: &str) -> (i32, bool) {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return (0, true);
    }
    (parse_px(value).unwrap_or(0), false)
}

fn parse_scaled(number: &str, multiplier: i32) -> Option<i32> {
    let number = number.trim();
    if number.is_empty() {
        return None;
    }
    let (sign, digits) = match number.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, number.strip_prefix('+').unwrap_or(number)),
    };
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (digits, ""),
    };
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut value = 0i64;
    if !whole.is_empty() {
        if !whole.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        value = whole.parse::<i64>().ok()?;
    }
    let mut scale = 1i64;
    for byte in fraction.bytes().take(3) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as i64)?;
        scale *= 10;
    }
    let result = sign * value * multiplier as i64 / scale;
    i32::try_from(result).ok()
}

fn parse_px(value: &str) -> Option<i32> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    if let Some(number) = lower.strip_suffix("px") {
        return parse_scaled(number, 1);
    }
    if let Some(number) = lower.strip_suffix("pt") {
        return parse_scaled(number, 4).map(|v| v / 3);
    }
    if let Some(number) = lower.strip_suffix("rem") {
        return parse_scaled(number, 16);
    }
    if let Some(number) = lower.strip_suffix("em") {
        return parse_scaled(number, 16);
    }
    parse_scaled(&lower, 1)
}

fn parse_size(value: &str) -> Option<Size> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Some(Size::Auto);
    }
    if let Some(number) = value.strip_suffix('%') {
        return number.trim().parse::<i32>().ok().map(|p| Size::Percent(p.clamp(0, 1000)));
    }
    parse_px(value).map(|px| Size::Px(px.max(0)))
}

fn parse_font_size(value: &str, parent_size: i32) -> Option<i32> {
    let lower = value.trim().to_ascii_lowercase();
    let size = match lower.as_str() {
        "xx-small" => 9,
        "x-small" => 10,
        "small" => 13,
        "medium" => 16,
        "large" => 18,
        "x-large" => 24,
        "xx-large" => 32,
        _ => {
            if let Some(number) = lower.strip_suffix("rem") {
                parse_scaled(number, 16)?
            } else if let Some(number) = lower.strip_suffix("em") {
                parse_scaled(number, parent_size)?
            } else if let Some(number) = lower.strip_suffix('%') {
                parse_scaled(number, parent_size)? / 100
            } else {
                parse_px(&lower)?
            }
        }
    };
    Some(size.clamp(8, 96))
}

fn parse_line_height(value: &str, font_size: i32) -> Option<LineHeight> {
    let lower = value.trim().to_ascii_lowercase();
    if lower == "normal" {
        return Some(LineHeight::Auto);
    }
    if let Some(number) = lower.strip_suffix('%') {
        return number
            .trim()
            .parse::<i32>()
            .ok()
            .map(|percent| LineHeight::Percent(percent.clamp(50, 500)));
    }
    if let Some(number) = lower.strip_suffix("px") {
        return number
            .trim()
            .parse::<i32>()
            .ok()
            .map(|px| LineHeight::Px(px.clamp(1, 512)));
    }
    if let Some(number) = lower.strip_suffix("em") {
        return number
            .trim()
            .parse::<i32>()
            .ok()
            .map(|em| LineHeight::Px((em * font_size).clamp(1, 512)));
    }
    parse_decimal_percent(&lower).map(|percent| LineHeight::Percent(percent.clamp(50, 500)))
}

/// Parse a unitless number such as `1.5` or `2` as a percentage (150, 200).
fn parse_decimal_percent(value: &str) -> Option<i32> {
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    let whole = if whole.is_empty() {
        0
    } else {
        whole.parse::<i32>().ok()?
    };
    let mut hundredths = 0i32;
    let mut digits = 0usize;
    for byte in fraction.bytes() {
        if !byte.is_ascii_digit() || digits >= 2 {
            break;
        }
        hundredths = hundredths * 10 + (byte - b'0') as i32;
        digits += 1;
    }
    while digits < 2 {
        hundredths *= 10;
        digits += 1;
    }
    Some(whole * 100 + hundredths)
}

fn parse_border(value: &str, current_color: u32) -> (i32, BorderStyle, Option<u32>) {
    let mut width = 0i32;
    let mut border_style = BorderStyle::Solid;
    let mut color = None;
    let mut saw_style = false;
    for token in value.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "none" | "hidden" => {
                border_style = BorderStyle::None;
                saw_style = true;
            }
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset"
            | "outset" => {
                border_style = BorderStyle::Solid;
                saw_style = true;
            }
            "thin" => width = 1,
            "medium" => width = 3,
            "thick" => width = 5,
            _ => {
                if let Some(px) = parse_px(&lower) {
                    width = px.max(0);
                } else if let Some(parsed) = parse_color(&lower) {
                    color = Some(parsed);
                }
            }
        }
    }
    if width > 0 && !saw_style {
        border_style = BorderStyle::Solid;
    }
    if border_style == BorderStyle::None {
        width = 0;
    }
    if color.is_none() && width > 0 {
        color = Some(current_color);
    }
    (width, border_style, color)
}

fn parse_color_token(value: &str) -> Option<u32> {
    for token in value.split_whitespace() {
        if let Some(color) = parse_color(token) {
            return Some(color);
        }
    }
    None
}

pub fn parse_color(value: &str) -> Option<u32> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value == "transparent" {
        return None;
    }
    if let Some(hex) = value.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = value.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').map(|part| part.trim()).collect();
        if parts.len() == 3 {
            let r = parts[0].parse::<u32>().ok()?;
            let g = parts[1].parse::<u32>().ok()?;
            let b = parts[2].parse::<u32>().ok()?;
            if r <= 255 && g <= 255 && b <= 255 {
                return Some(0xff00_0000 | (r << 16) | (g << 8) | b);
            }
        }
        return None;
    }
    let rgb = match value.as_str() {
        "black" => 0x000000,
        "white" => 0xffffff,
        "red" => 0xff0000,
        "green" => 0x008000,
        "lime" => 0x00ff00,
        "blue" => 0x0000ff,
        "yellow" => 0xffff00,
        "orange" => 0xffa500,
        "purple" => 0x800080,
        "gray" | "grey" => 0x808080,
        "silver" => 0xc0c0c0,
        "maroon" => 0x800000,
        "navy" => 0x000080,
        "teal" => 0x008080,
        "aqua" | "cyan" => 0x00ffff,
        "fuchsia" | "magenta" => 0xff00ff,
        "olive" => 0x808000,
        "brown" => 0xa52a2a,
        "pink" => 0xffc0cb,
        "gold" => 0xffd700,
        "darkgray" | "darkgrey" => 0xa9a9a9,
        "lightgray" | "lightgrey" => 0xd3d3d3,
        "darkblue" => 0x00008b,
        "darkgreen" => 0x006400,
        "darkred" => 0x8b0000,
        "steelblue" => 0x4682b4,
        "tomato" => 0xff6347,
        "indigo" => 0x4b0082,
        "beige" => 0xf5f5dc,
        "ivory" => 0xfffff0,
        _ => return None,
    };
    Some(0xff00_0000 | rgb)
}

fn parse_hex_color(hex: &str) -> Option<u32> {
    let bytes = hex.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex_digit(bytes[0])?;
            let g = hex_digit(bytes[1])?;
            let b = hex_digit(bytes[2])?;
            Some(0xff00_0000 | ((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
        }
        6 => {
            let r = (hex_digit(bytes[0])? << 4) | hex_digit(bytes[1])?;
            let g = (hex_digit(bytes[2])? << 4) | hex_digit(bytes[3])?;
            let b = (hex_digit(bytes[4])? << 4) | hex_digit(bytes[5])?;
            Some(0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32)
        }
        _ => None,
    }
}

fn hex_digit(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}
