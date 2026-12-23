//! CSS for the native browser: parser, selectors, cascade and computed styles.
//!
//! Lengths are kept in layout units (1/64 pixel) plus a percentage, so
//! `calc()` can mix both. Everything the engine does not know is
//! ignored, as the standard asks for. Rules are indexed by their last compound
//! selector; a page with thousands of rules still styles in one pass.

use super::face::{Family, Font, PX};
use super::html::Document;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// `px` layout units plus `percent` hundredths of a percent of the base.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Length { pub px: i32, pub percent: i32 }

impl Length {
    pub const ZERO: Length = Length { px: 0, percent: 0 };
    pub const fn px(value: i32) -> Self { Self { px: value * PX, percent: 0 } }
    pub fn resolve(self, base: i32) -> i32 {
        self.px.saturating_add((base as i64 * self.percent as i64 / 10_000) as i32)
    }
}

/// A box size: a length, or a keyword.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Size { #[default] Auto, Length(Length), MinContent, MaxContent, FitContent }

impl Size {
    /// The size in layout units. A percentage of an unknown base is `None`.
    pub fn resolve(self, base: Option<i32>) -> Option<i32> {
        match self {
            Size::Length(length) if length.percent == 0 => Some(length.px),
            Size::Length(length) => base.map(|base| length.resolve(base)),
            _ => None,
        }
    }
    pub fn is_auto(self) -> bool { self == Size::Auto }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Display {
    None, Contents, Inline, Block, InlineBlock, Flex, InlineFlex, Grid, InlineGrid, ListItem,
    Table, InlineTable, RowGroup, Row, Cell, Caption, Column,
}

impl Display {
    /// True when the box takes part in a line of text.
    pub fn inline_level(self) -> bool {
        matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position { Static, Relative, Absolute, Fixed, Sticky }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextAlign { Left, Center, Right, Justify }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ListStyle { Disc, Circle, Square, Decimal, LowerAlpha, UpperAlpha, LowerRoman, UpperRoman, None }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BorderStyle { None, Solid, Dashed, Dotted, Double }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WhiteSpace { Normal, NoWrap, Pre, PreWrap, PreLine }

impl WhiteSpace {
    pub fn wraps(self) -> bool { !matches!(self, WhiteSpace::NoWrap | WhiteSpace::Pre) }
    pub fn keeps_spaces(self) -> bool { matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap) }
    pub fn keeps_lines(self) -> bool { matches!(self, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Float { None, Left, Right }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clear { None, Left, Right, Both }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineHeight { Normal, Length(i32), /// Thousandths of the font size.
    Factor(i32) }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VerticalAlign { Baseline, Middle, Top, Bottom, TextTop, TextBottom, Sub, Super, Raise(Length) }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align { Auto, Stretch, Start, End, Center, Baseline, Between, Around, Evenly }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ObjectFit { Fill, Contain, Cover, None, ScaleDown }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Case { None, Upper, Lower, Capitalize }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Border { pub width: i32, pub style: BorderStyle, /// `None` is the text colour.
    pub color: Option<u32> }

impl Border {
    pub const NONE: Border = Border { width: 3 * PX, style: BorderStyle::None, color: None };
    pub fn used(&self) -> i32 { if self.style == BorderStyle::None { 0 } else { self.width } }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shadow { pub x: i32, pub y: i32, pub blur: i32, pub spread: i32, pub color: u32, pub inset: bool }

/// Position of a colour on a gradient line; `None` is spread evenly.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Stop { pub color: u32, pub at: Option<Length> }

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Paint {
    Url(String),
    /// Direction as a vector in 1/1024, or a corner when both are +-1024.
    Linear { x: i32, y: i32, corner: bool, stops: Vec<Stop>, repeat: bool },
    Radial { circle: bool, x: Length, y: Length, stops: Vec<Stop> },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackgroundSize { Auto, Cover, Contain, Size(Size, Size) }

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Layer {
    pub paint: Paint,
    pub size: BackgroundSize,
    pub x: Length,
    pub y: Length,
    pub repeat_x: bool,
    pub repeat_y: bool,
}

/// One grid track. `fr` counts thousandths of a fraction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Track { pub min: Size, pub max: Size, pub fr: i32 }

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Tracks {
    pub list: Vec<Track>,
    /// `repeat(auto-fill, ...)`: tracks from here on repeat to fill the width.
    pub repeat: Option<(usize, Vec<Track>, bool)>,
    pub names: Vec<(String, usize)>,
}

/// `grid-row`/`grid-column` edge.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Line { #[default] Auto, At(i32), Span(i32), Named(String) }

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GridStyle {
    pub columns: Tracks,
    pub rows: Tracks,
    pub auto_rows: Option<Track>,
    pub auto_columns: Option<Track>,
    pub areas: Vec<Vec<String>>,
    pub by_column: bool,
}

/// Text of `::before`, `::after` and `content`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Content { Text(String), Attr(String), Url(String), Counter(String) }

// ---------------------------------------------------------------------------
// Computed style
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub display: Display,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    /// top, right, bottom, left.
    pub inset: [Size; 4],
    pub z_index: Option<i32>,
    pub margin: [Size; 4],
    pub padding: [Length; 4],
    pub border: [Border; 4],
    pub radius: [Length; 4],
    pub border_box: bool,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: Size,
    pub max_height: Size,
    /// Width divided by height, thousandths.
    pub aspect: Option<i32>,
    pub hide_x: bool,
    pub hide_y: bool,
    /// `overflow: auto` or `scroll`.
    pub scrolls: bool,
    pub ellipsis: bool,
    pub line_clamp: i32,
    pub visible: bool,
    /// 0..=256.
    pub opacity: i32,
    /// `filter: blur()`.
    pub blur: i32,
    pub translate: (Length, Length),
    /// Thousandths; 1000 keeps the size.
    pub scale: i32,

    pub color: u32,
    pub background: u32,
    pub layers: Vec<Layer>,
    pub shadows: Vec<Shadow>,
    pub outline: Border,

    pub family: Family,
    pub font_size: i32,
    pub weight: i32,
    pub italic: bool,
    pub letter_spacing: i32,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub text_indent: Length,
    pub case: Case,
    pub white_space: WhiteSpace,
    pub break_words: bool,
    pub underline: bool,
    pub line_through: bool,
    pub overline: bool,
    pub decoration_color: Option<u32>,
    pub vertical_align: VerticalAlign,
    pub list_style: ListStyle,
    pub list_inside: bool,

    pub flex_column: bool,
    pub flex_reverse: bool,
    pub flex_wrap: bool,
    pub wrap_reverse: bool,
    /// Thousandths.
    pub grow: i32,
    pub shrink: i32,
    pub basis: Size,
    pub order: i32,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_content: Align,
    pub align_self: Align,
    pub justify_items: Align,
    pub justify_self: Align,
    pub row_gap: Length,
    pub column_gap: Length,
    pub grid: Option<Rc<GridStyle>>,
    /// row start, row end, column start, column end.
    pub place: Option<Rc<[Line; 4]>>,

    pub border_spacing: i32,
    pub collapse: bool,
    /// `table-layout: fixed`.
    pub even_columns: bool,
    pub object_fit: ObjectFit,
    pub content: Option<Rc<Vec<Content>>>,
    /// SVG paint. No fill given means black, no stroke given means none.
    pub fill: Option<u32>,
    pub stroke: Option<u32>,
    pub stroke_width: i32,
    /// Custom properties, inherited and shared until one changes.
    pub vars: Rc<BTreeMap<String, String>>,
}

impl Style {
    pub fn initial() -> Self {
        Style {
            display: Display::Inline, position: Position::Static, float: Float::None, clear: Clear::None,
            inset: [Size::Auto; 4], z_index: None, margin: [Size::Length(Length::ZERO); 4], padding: [Length::ZERO; 4],
            border: [Border::NONE; 4], radius: [Length::ZERO; 4], border_box: false,
            width: Size::Auto, height: Size::Auto, min_width: Size::Auto, min_height: Size::Auto,
            max_width: Size::Auto, max_height: Size::Auto, aspect: None, hide_x: false, hide_y: false, scrolls: false, fill: None, stroke: None, stroke_width: PX, ellipsis: false,
            line_clamp: 0, visible: true, opacity: 256, blur: 0, translate: (Length::ZERO, Length::ZERO), scale: 1000,
            color: 0xFF00_0000, background: 0, layers: Vec::new(), shadows: Vec::new(), outline: Border::NONE,
            family: Family::Serif, font_size: 16 * PX, weight: 400, italic: false, letter_spacing: 0,
            line_height: LineHeight::Normal, text_align: TextAlign::Left, text_indent: Length::ZERO, case: Case::None,
            white_space: WhiteSpace::Normal, break_words: false, underline: false, line_through: false, overline: false,
            decoration_color: None, vertical_align: VerticalAlign::Baseline, list_style: ListStyle::Disc, list_inside: false,
            flex_column: false, flex_reverse: false, flex_wrap: false, wrap_reverse: false, grow: 0, shrink: 1000,
            basis: Size::Auto, order: 0, justify_content: Align::Auto, align_items: Align::Auto, align_content: Align::Auto,
            align_self: Align::Auto, justify_items: Align::Auto, justify_self: Align::Auto,
            row_gap: Length::ZERO, column_gap: Length::ZERO, grid: None, place: None,
            border_spacing: 2 * PX, collapse: false, even_columns: false, object_fit: ObjectFit::Fill, content: None, vars: Rc::new(BTreeMap::new()),
        }
    }

    /// Style of a child before its own rules: inherited values only.
    pub fn inherit_from(parent: &Style) -> Self {
        Style {
            visible: parent.visible, color: parent.color, family: parent.family, font_size: parent.font_size,
            weight: parent.weight, italic: parent.italic, letter_spacing: parent.letter_spacing,
            line_height: parent.line_height, text_align: parent.text_align, text_indent: parent.text_indent, case: parent.case,
            white_space: parent.white_space, break_words: parent.break_words,
            // Decorations are not inherited but do run through the children.
            underline: parent.underline, line_through: parent.line_through, overline: parent.overline,
            decoration_color: parent.decoration_color,
            list_style: parent.list_style, list_inside: parent.list_inside, border_spacing: parent.border_spacing,
            collapse: parent.collapse, fill: parent.fill, stroke: parent.stroke, stroke_width: parent.stroke_width, vars: parent.vars.clone(),
            ..Style::initial()
        }
    }

    pub fn font(&self) -> Font {
        Font { family: self.family, bold: self.weight >= 600, italic: self.italic, size: self.font_size, letter_spacing: self.letter_spacing }
    }

    pub fn border_width(&self, side: usize) -> i32 { self.border[side].used() }
    pub fn positioned(&self) -> bool { self.position != Position::Static }
    pub fn out_of_flow(&self) -> bool { matches!(self.position, Position::Absolute | Position::Fixed) }
}

// ---------------------------------------------------------------------------
// Selectors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp { Present, Equals, Includes, Dash, Prefix, Suffix, Substring }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrSelector { pub name: String, pub op: AttrOp, pub value: String, pub ignore_case: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pseudo {
    Root, Empty, Link, Checked, Disabled, Enabled, Hover, Focus,
    /// `a` and `b` of `an+b`, counted from the end, counting only the same tag.
    Nth { a: i32, b: i32, last: bool, of_type: bool },
    OnlyChild, OnlyOfType,
    Is(Vec<Selector>), Not(Vec<Selector>), Has(Vec<Selector>),
    /// Known, but never true in this engine (`:visited`, `:active`, ...).
    Never,
}

/// Tag, id, classes, attributes and pseudo classes that hold for one element.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<Pseudo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator { Descendant, Child, Next, Later }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PseudoElement { Before, After, Marker, Placeholder }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    /// Left to right; the combinator joins a part with the one before it.
    pub parts: Vec<(Combinator, Compound)>,
    pub element: Option<PseudoElement>,
}

/// Elements the pointer and the keyboard are on, for `:hover` and `:focus`.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Pointer { pub hover: Option<usize>, pub focus: Option<usize> }

impl Selector {
    pub fn specificity(&self) -> (u32, u32, u32) {
        let mut sum = (0, 0, self.element.is_some() as u32);
        for (_, part) in &self.parts {
            sum.0 += part.id.is_some() as u32;
            sum.1 += (part.classes.len() + part.attrs.len()) as u32;
            sum.2 += part.tag.is_some() as u32;
            for pseudo in &part.pseudos {
                match pseudo {
                    Pseudo::Is(list) | Pseudo::Not(list) | Pseudo::Has(list) => {
                        let most = list.iter().map(|selector| selector.specificity()).max().unwrap_or_default();
                        sum = (sum.0 + most.0, sum.1 + most.1, sum.2 + most.2);
                    }
                    _ => sum.1 += 1,
                }
            }
        }
        sum
    }

    pub fn matches(&self, doc: &Document, node: usize) -> bool { self.matches_with(doc, node, Pointer::default()) }

    pub fn matches_with(&self, doc: &Document, node: usize, pointer: Pointer) -> bool {
        self.matches_from(doc, node, pointer, self.parts.len())
    }

    fn matches_from(&self, doc: &Document, node: usize, pointer: Pointer, count: usize) -> bool {
        let Some((combinator, part)) = count.checked_sub(1).and_then(|last| self.parts.get(last)) else { return false; };
        if !part.matches(doc, node, pointer) { return false; }
        if count == 1 { return true; }
        match combinator {
            Combinator::Child => parent(doc, node).is_some_and(|up| self.matches_from(doc, up, pointer, count - 1)),
            Combinator::Descendant => {
                let mut current = parent(doc, node);
                while let Some(up) = current {
                    if self.matches_from(doc, up, pointer, count - 1) { return true; }
                    current = parent(doc, up);
                }
                false
            }
            Combinator::Next => before(doc, node).next().is_some_and(|left| self.matches_from(doc, left, pointer, count - 1)),
            Combinator::Later => before(doc, node).any(|left| self.matches_from(doc, left, pointer, count - 1)),
        }
    }
}

fn parent(doc: &Document, node: usize) -> Option<usize> {
    doc.nodes[node].parent.filter(|up| *up != doc.root && doc.nodes[*up].is_element)
}

fn elements(doc: &Document, up: usize) -> impl DoubleEndedIterator<Item = usize> + '_ {
    doc.nodes[up].children.iter().copied().filter(|child| doc.nodes[*child].is_element)
}

/// Element siblings before `node`, nearest first.
fn before(doc: &Document, node: usize) -> impl Iterator<Item = usize> + '_ {
    let up = doc.nodes[node].parent;
    up.into_iter().flat_map(move |up| elements(doc, up).rev().skip_while(move |child| *child != node).skip(1))
}

/// True when `n` is `a*k + b` for a `k` that is not negative.
fn nth(a: i32, b: i32, n: i32) -> bool {
    let rest = n - b;
    if a == 0 { rest == 0 } else { rest % a == 0 && rest / a >= 0 }
}

impl Compound {
    fn matches(&self, doc: &Document, node: usize, pointer: Pointer) -> bool {
        let Some(element) = doc.nodes.get(node).filter(|entry| entry.is_element && node != doc.root) else { return false; };
        if self.tag.as_ref().is_some_and(|tag| !element.tag.eq_ignore_ascii_case(tag)) { return false; }
        if self.id.is_some() && doc.attr(node, "id") != self.id.as_deref() { return false; }
        if !self.classes.is_empty() {
            let Some(classes) = doc.attr(node, "class") else { return false; };
            if !self.classes.iter().all(|wanted| classes.split_ascii_whitespace().any(|class| class == wanted)) { return false; }
        }
        self.attrs.iter().all(|attr| attr.matches(doc, node)) && self.pseudos.iter().all(|pseudo| pseudo.matches(doc, node, pointer))
    }
}

impl AttrSelector {
    fn matches(&self, doc: &Document, node: usize) -> bool {
        let Some(actual) = doc.attr(node, &self.name) else { return false; };
        let lowered;
        let actual = if self.ignore_case { lowered = actual.to_ascii_lowercase(); lowered.as_str() } else { actual };
        let value = self.value.as_str();
        match self.op {
            AttrOp::Present => true,
            AttrOp::Equals => actual == value,
            AttrOp::Includes => actual.split_ascii_whitespace().any(|item| item == value),
            AttrOp::Dash => actual.strip_prefix(value).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')),
            AttrOp::Prefix => !value.is_empty() && actual.starts_with(value),
            AttrOp::Suffix => !value.is_empty() && actual.ends_with(value),
            AttrOp::Substring => !value.is_empty() && actual.contains(value),
        }
    }
}

impl Pseudo {
    fn matches(&self, doc: &Document, node: usize, pointer: Pointer) -> bool {
        let tag = &doc.nodes[node].tag;
        let inside = |target: Option<usize>| {
            let mut current = target;
            while let Some(at) = current { if at == node { return true; } current = doc.nodes.get(at).and_then(|entry| entry.parent); }
            false
        };
        let form = matches!(tag.as_str(), "input" | "button" | "select" | "textarea" | "option" | "fieldset");
        match self {
            Pseudo::Root => tag == "html",
            Pseudo::Empty => doc.nodes[node].children.is_empty(),
            Pseudo::Link => tag == "a" && doc.attr(node, "href").is_some(),
            Pseudo::Checked => doc.attr(node, "checked").is_some() || doc.attr(node, "selected").is_some(),
            Pseudo::Disabled => form && doc.attr(node, "disabled").is_some(),
            Pseudo::Enabled => form && doc.attr(node, "disabled").is_none(),
            Pseudo::Hover => inside(pointer.hover),
            Pseudo::Focus => pointer.focus == Some(node),
            Pseudo::Nth { a, b, last, of_type } => {
                let Some(up) = doc.nodes[node].parent else { return false; };
                let same = |child: &usize| !*of_type || doc.nodes[*child].tag == *tag;
                let position = if *last { elements(doc, up).rev().filter(same).position(|child| child == node) }
                    else { elements(doc, up).filter(same).position(|child| child == node) };
                position.is_some_and(|position| nth(*a, *b, position as i32 + 1))
            }
            Pseudo::OnlyChild => doc.nodes[node].parent.is_some_and(|up| elements(doc, up).count() == 1),
            Pseudo::OnlyOfType => doc.nodes[node].parent.is_some_and(|up| elements(doc, up).filter(|child| doc.nodes[*child].tag == *tag).count() == 1),
            Pseudo::Is(list) => list.iter().any(|selector| selector.matches_with(doc, node, pointer)),
            Pseudo::Not(list) => !list.iter().any(|selector| selector.matches_with(doc, node, pointer)),
            Pseudo::Has(list) => {
                let mut open: Vec<usize> = elements(doc, node).collect();
                while let Some(child) = open.pop() {
                    if list.iter().any(|selector| selector.matches_with(doc, child, pointer)) { return true; }
                    open.extend(elements(doc, child));
                }
                false
            }
            Pseudo::Never => false,
        }
    }
}

pub fn parse_selector(text: &str) -> Option<Selector> {
    let bytes = text.trim().as_bytes();
    let text = text.trim();
    let mut parts: Vec<(Combinator, Compound)> = Vec::new();
    let mut element = None;
    let mut combinator = Combinator::Descendant;
    let mut at = 0;
    while at < bytes.len() {
        while at < bytes.len() && (bytes[at].is_ascii_whitespace() || matches!(bytes[at], b'>' | b'+' | b'~')) {
            match bytes[at] {
                b'>' => combinator = Combinator::Child,
                b'+' => combinator = Combinator::Next,
                b'~' => combinator = Combinator::Later,
                _ => {}
            }
            at += 1;
        }
        if at >= bytes.len() || element.is_some() { return None; }
        let part = parse_compound(text, &mut at, &mut element)?;
        parts.push((combinator, part));
        combinator = Combinator::Descendant;
    }
    if parts.is_empty() { None } else { Some(Selector { parts, element }) }
}

/// Read a name; `\` escapes one character, as in Tailwind's `md\:flex`.
fn name(text: &str, at: &mut usize) -> String {
    let mut out = String::new();
    let mut chars = text[*at..].char_indices();
    let mut end = text.len();
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, next)) = chars.next() {
                if next.is_ascii_hexdigit() {
                    let mut code = next.to_digit(16).unwrap_or(0);
                    let mut look = chars.clone();
                    while let Some((_, digit)) = look.next() {
                        if let Some(value) = digit.to_digit(16) { code = (code * 16 + value).min(0x10_FFFF); chars = look.clone(); }
                        else { if digit == ' ' { chars = look.clone(); } break; }
                    }
                    out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                } else { out.push(next); }
            }
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') || !ch.is_ascii() {
            out.push(ch);
        } else { end = *at + offset; break; }
    }
    *at = end;
    out
}

/// The text between the bracket at `*at` and its partner; `*at` moves past it.
fn bracketed<'a>(text: &'a str, at: &mut usize) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let (start, mut depth, mut quote) = (*at + 1, 0, 0u8);
    while *at < bytes.len() {
        let byte = bytes[*at];
        if quote != 0 { if byte == b'\\' { *at += 1; } else if byte == quote { quote = 0; } }
        else if matches!(byte, b'"' | b'\'') { quote = byte; }
        else if matches!(byte, b'(' | b'[') { depth += 1; }
        else if matches!(byte, b')' | b']') {
            depth -= 1;
            if depth == 0 { *at += 1; return text.get(start..*at - 1); }
        }
        *at += 1;
    }
    None
}

fn parse_compound(text: &str, at: &mut usize, element: &mut Option<PseudoElement>) -> Option<Compound> {
    let bytes = text.as_bytes();
    let start = *at;
    let mut part = Compound::default();
    if bytes[*at] == b'*' { *at += 1; }
    else if !matches!(bytes[*at], b'.' | b'#' | b'[' | b':') {
        let tag = name(text, at);
        if tag.is_empty() { return None; }
        part.tag = Some(tag.to_ascii_lowercase());
    }
    while *at < bytes.len() {
        match bytes[*at] {
            b'.' => { *at += 1; let class = name(text, at); if class.is_empty() { return None; } part.classes.push(class); }
            b'#' => { *at += 1; let id = name(text, at); if id.is_empty() { return None; } part.id = Some(id); }
            b'[' => part.attrs.push(parse_attr(bracketed(text, at)?)?),
            b':' => {
                *at += 1;
                let double = bytes.get(*at) == Some(&b':');
                if double { *at += 1; }
                let word = name(text, at).to_ascii_lowercase();
                let inner = if bytes.get(*at) == Some(&b'(') { Some(bracketed(text, at)?) } else { None };
                match word.as_str() {
                    "before" => *element = Some(PseudoElement::Before),
                    "after" => *element = Some(PseudoElement::After),
                    "marker" => *element = Some(PseudoElement::Marker),
                    "placeholder" => *element = Some(PseudoElement::Placeholder),
                    _ if double => return None,
                    _ => part.pseudos.push(parse_pseudo(&word, inner)?),
                }
            }
            byte if byte.is_ascii_whitespace() || matches!(byte, b'>' | b'+' | b'~') => break,
            _ => return None,
        }
    }
    if *at == start { None } else { Some(part) }
}

fn parse_attr(inner: &str) -> Option<AttrSelector> {
    let mut at = inner.len() - inner.trim_start().len();
    let name = name(inner, &mut at).to_ascii_lowercase();
    if name.is_empty() { return None; }
    let rest = inner[at..].trim();
    if rest.is_empty() { return Some(AttrSelector { name, op: AttrOp::Present, value: String::new(), ignore_case: false }); }
    let (op, value) = [("~=", AttrOp::Includes), ("|=", AttrOp::Dash), ("^=", AttrOp::Prefix), ("$=", AttrOp::Suffix),
        ("*=", AttrOp::Substring), ("=", AttrOp::Equals)].into_iter().find_map(|(sign, op)| rest.strip_prefix(sign).map(|value| (op, value.trim())))?;
    let quote = value.chars().next().filter(|ch| matches!(ch, '"' | '\''));
    let (value, flag) = match quote {
        Some(quote) => { let end = value[1..].find(quote)? + 1; (&value[1..end], value[end + 1..].trim()) }
        None => value.split_once(' ').unwrap_or((value, "")),
    };
    let ignore_case = flag.eq_ignore_ascii_case("i") || name == "type";
    let value = if ignore_case { value.to_ascii_lowercase() } else { value.to_string() };
    Some(AttrSelector { name, op, value, ignore_case })
}

fn parse_nth(text: &str) -> Option<(i32, i32)> {
    let text: String = text.split(" of ").next()?.chars().filter(|ch| !ch.is_whitespace()).collect::<String>().to_ascii_lowercase();
    match text.as_str() { "odd" => return Some((2, 1)), "even" => return Some((2, 0)), _ => {} }
    let number = |text: &str| match text { "" | "+" => Some(1), "-" => Some(-1), text => text.trim_start_matches('+').parse().ok() };
    match text.split_once('n') {
        Some((a, "")) => Some((number(a)?, 0)),
        Some((a, b)) => Some((number(a)?, number(b)?)),
        None => Some((0, text.parse().ok()?)),
    }
}

/// Selectors of a list; one that cannot be read is left out.
fn selector_list(text: &str) -> Vec<Selector> { split_top(text, b',').into_iter().filter_map(parse_selector).collect() }

fn parse_pseudo(word: &str, inner: Option<&str>) -> Option<Pseudo> {
    let nth = |last, of_type| { let (a, b) = parse_nth(inner?)?; Some(Pseudo::Nth { a, b, last, of_type }) };
    Some(match word {
        "root" => Pseudo::Root,
        "empty" => Pseudo::Empty,
        "link" | "any-link" => Pseudo::Link,
        "checked" => Pseudo::Checked,
        "disabled" => Pseudo::Disabled,
        "enabled" => Pseudo::Enabled,
        "hover" => Pseudo::Hover,
        "focus" | "focus-visible" | "focus-within" => Pseudo::Focus,
        "first-child" => Pseudo::Nth { a: 0, b: 1, last: false, of_type: false },
        "last-child" => Pseudo::Nth { a: 0, b: 1, last: true, of_type: false },
        "first-of-type" => Pseudo::Nth { a: 0, b: 1, last: false, of_type: true },
        "last-of-type" => Pseudo::Nth { a: 0, b: 1, last: true, of_type: true },
        "only-child" => Pseudo::OnlyChild,
        "only-of-type" => Pseudo::OnlyOfType,
        "nth-child" => nth(false, false)?,
        "nth-last-child" => nth(true, false)?,
        "nth-of-type" => nth(false, true)?,
        "nth-last-of-type" => nth(true, true)?,
        "is" | "where" | "matches" | "-webkit-any" => Pseudo::Is(selector_list(inner?)),
        "not" => Pseudo::Not(selector_list(inner?)),
        "has" => Pseudo::Has(selector_list(inner?.trim_start_matches(['>', ' ']))),
        "visited" | "active" | "target" | "indeterminate" | "invalid" | "valid" | "required" | "optional" | "autofill"
        | "placeholder-shown" | "fullscreen" | "modal" | "popover-open" | "open" | "read-only" | "default" => Pseudo::Never,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Sheets
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration { pub property: String, pub value: String, pub important: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule { pub selector: Selector, pub declarations: Rc<Vec<Declaration>>, pub order: usize }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stylesheet { pub rules: Vec<Rule>, /// Initial values from `@property`.
    pub initial: Vec<(String, String)> }

/// The screen, as media queries and viewport units see it. Whole pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Media { pub width: i32, pub height: i32, pub dark: bool }

impl Default for Media {
    fn default() -> Self { Self { width: 1280, height: 800, dark: false } }
}

/// Drop comments; strings stay as they are.
fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        out.push_str(&rest[..at]);
        out.push(' ');
        rest = rest[at + 2..].find("*/").map_or("", |end| &rest[at + 2 + end + 2..]);
    }
    out.push_str(rest);
    out
}

/// Split at `mark` outside of brackets and strings.
fn split_top(text: &str, mark: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let (mut out, mut start, mut depth, mut quote, mut at) = (Vec::new(), 0, 0i32, 0u8, 0);
    while at < bytes.len() {
        let byte = bytes[at];
        if quote != 0 { if byte == b'\\' { at += 1; } else if byte == quote { quote = 0; } }
        else {
            match byte {
                b'"' | b'\'' => quote = byte,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'\\' => at += 1,
                _ if byte == mark && depth <= 0 => { out.push(&text[start..at]); start = at + 1; }
                _ => {}
            }
        }
        at += 1;
    }
    out.push(&text[start..]);
    out
}

/// Split at white space outside of brackets and strings.
fn words(text: &str) -> Vec<&str> {
    split_top(text, b' ').into_iter().flat_map(|part| if part.contains('(') || part.contains('"') || part.contains('\'') {
        vec![part.trim()] } else { part.split_ascii_whitespace().collect() }).filter(|part| !part.is_empty()).collect()
}

pub fn parse_declarations(input: &str) -> Vec<Declaration> {
    split_top(input, b';').into_iter().filter_map(|part| {
        let (property, value) = part.split_once(':')?;
        let property = property.trim();
        if property.is_empty() || property.contains(char::is_whitespace) { return None; }
        let property = if property.starts_with("--") { property.to_string() } else { property.to_ascii_lowercase() };
        let mut value = value.trim();
        let mut important = false;
        if let Some(at) = value.rfind('!') {
            if value[at + 1..].trim().eq_ignore_ascii_case("important") { important = true; value = value[..at].trim_end(); }
        }
        if value.is_empty() && !property.starts_with("--") { return None; }
        // One line and single spaces, so the value parsers can split at a blank.
        let value = if value.contains(['\n', '\t', '\r']) { value.replace(['\n', '\t', '\r'], " ") } else { value.to_string() };
        Some(Declaration { property, value, important })
    }).collect()
}

/// Parse one sheet for the default screen. `start_order` is the source order
/// of its first rule.
pub fn parse_stylesheet(css: &str, start_order: usize) -> Stylesheet { parse_stylesheet_for(css, start_order, Media::default()) }

pub fn parse_stylesheet_for(css: &str, start_order: usize, media: Media) -> Stylesheet {
    let clean = strip_comments(css);
    let mut sheet = Stylesheet::default();
    let mut order = start_order;
    rules(&clean, None, media, &mut sheet, &mut order, 0);
    sheet
}

/// The nested form of a selector: `&` is the parent rule's selector.
fn nested(parent: &str, own: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for up in split_top(parent, b',') {
        for part in split_top(own, b',') {
            let part = part.trim();
            out.push(if part.contains('&') { part.replace('&', up.trim()) } else { alloc::format!("{} {}", up.trim(), part) });
        }
    }
    out.join(",")
}

fn rules(css: &str, parent: Option<&str>, media: Media, sheet: &mut Stylesheet, order: &mut usize, depth: usize) {
    if depth > 8 { return; }
    let bytes = css.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        // The prelude ends at `{`, or at `;` for statements like @import.
        let start = at;
        let mut quote = 0u8;
        let mut round = 0;
        while at < bytes.len() {
            let byte = bytes[at];
            if quote != 0 { if byte == b'\\' { at += 1; } else if byte == quote { quote = 0; } }
            else if matches!(byte, b'"' | b'\'') { quote = byte; }
            else if byte == b'(' { round += 1; } else if byte == b')' { round -= 1; }
            else if byte == b'\\' { at += 1; }
            else if round <= 0 && matches!(byte, b'{' | b';' | b'}') { break; }
            at += 1;
        }
        if at >= bytes.len() { return; }
        let prelude = css[start..at].trim();
        if bytes[at] != b'{' { at += 1; continue; }
        let open = at + 1;
        let close = matching_brace(bytes, at);
        let body = css.get(open..close).unwrap_or("");
        at = close + 1;
        if let Some(rule) = prelude.strip_prefix('@') {
            let (word, condition) = rule.split_at(rule.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-').unwrap_or(rule.len()));
            let inside = match word.to_ascii_lowercase().as_str() {
                "media" => media_matches(condition, media),
                "supports" => !condition.trim_start().starts_with("not"),
                "layer" | "container" | "scope" | "starting-style" => word != "starting-style",
                _ => false,
            };
            if word == "property" {
                if let Some(item) = parse_declarations(body).into_iter().find(|item| item.property == "initial-value") { sheet.initial.push((condition.trim().to_string(), item.value)); }
            }
            if inside {
                if let Some(up) = parent { block(body, up, media, sheet, order, depth + 1); } else { rules(body, None, media, sheet, order, depth + 1); }
            }
            continue;
        }
        let selector = match parent { Some(up) => nested(up, prelude), None => prelude.to_string() };
        block(body, &selector, media, sheet, order, depth);
    }
}

/// The inside of a style rule: declarations, and rules nested in it.
fn block(body: &str, selector: &str, media: Media, sheet: &mut Stylesheet, order: &mut usize, depth: usize) {
    let mut own = String::new();
    let mut inner = String::new();
    if body.contains('{') {
        for part in split_after_blocks(body) { if part.contains('{') { inner.push_str(part); } else { own.push_str(part); own.push(';'); } }
    } else { own.push_str(body); }
    let declarations = Rc::new(parse_declarations(&own));
    if !declarations.is_empty() {
        for text in split_top(selector, b',') {
            if let Some(selector) = parse_selector(text) {
                sheet.rules.push(Rule { selector, declarations: declarations.clone(), order: *order });
            }
        }
        *order += 1;
    }
    if !inner.is_empty() { rules(&inner, Some(selector), media, sheet, order, depth + 1); }
}

/// Pieces of a block that end with `;` or with a nested `{...}`.
fn split_after_blocks(body: &str) -> Vec<&str> {
    let bytes = body.as_bytes();
    let (mut out, mut start, mut at) = (Vec::new(), 0, 0);
    while at < bytes.len() {
        match bytes[at] {
            b';' => { out.push(&body[start..at]); start = at + 1; }
            b'{' => { at = matching_brace(bytes, at); out.push(body.get(start..=at).unwrap_or("")); start = (at + 1).min(body.len()); }
            _ => {}
        }
        at += 1;
    }
    out.push(body.get(start..).unwrap_or(""));
    out
}

fn matching_brace(bytes: &[u8], open: usize) -> usize {
    let (mut depth, mut quote, mut at) = (0, 0u8, open);
    while at < bytes.len() {
        let byte = bytes[at];
        if quote != 0 { if byte == b'\\' { at += 1; } else if byte == quote || byte == b'\n' { quote = 0; } }
        else {
            match byte {
                b'"' | b'\'' => quote = byte,
                b'\\' => at += 1,
                b'{' => depth += 1,
                b'}' => { depth -= 1; if depth == 0 { return at; } }
                _ => {}
            }
        }
        at += 1;
    }
    bytes.len()
}

/// Evaluate a media query list.
pub fn media_matches(text: &str, media: Media) -> bool {
    let text = text.trim().to_ascii_lowercase();
    text.is_empty() || split_top(&text, b',').into_iter().any(|query| {
        let query = query.trim();
        let (negate, query) = match query.strip_prefix("not ") { Some(rest) => (true, rest), None => (false, query) };
        query.split(" and ").all(|part| {
            let part = part.trim().trim_start_matches("only ").trim();
            match part {
                "all" | "screen" => true,
                "print" | "speech" | "tty" | "tv" => false,
                part => part.split(" or ").any(|part| media_feature(part.trim().trim_start_matches('(').trim_end_matches(')').trim(), media)),
            }
        }) != negate
    })
}

fn media_feature(text: &str, media: Media) -> bool {
    let context = Context { font_size: 16 * PX, root_size: 16 * PX, media };
    let length = |text: &str| parse_length(text, &context).map_or(0, |length| length.px);
    let size = |name: &str| match name.trim() { "width" | "device-width" => Some(media.width * PX), "height" | "device-height" => Some(media.height * PX), _ => None };
    if let Some((feature, value)) = text.split_once(':') {
        let (feature, value) = (feature.trim(), value.trim());
        if let Some(size) = feature.strip_prefix("min-").and_then(size) { return size >= length(value); }
        if let Some(size) = feature.strip_prefix("max-").and_then(size) { return size <= length(value); }
        return match feature {
            "prefers-color-scheme" => (value == "dark") == media.dark,
            "prefers-reduced-motion" => value == "reduce",
            "orientation" => (value == "landscape") == (media.width >= media.height),
            "hover" | "any-hover" => value == "hover",
            "pointer" | "any-pointer" => value == "fine",
            "min-resolution" | "min-device-pixel-ratio" | "-webkit-min-device-pixel-ratio" => value.starts_with('1') && !value.starts_with("1.") && !value.starts_with("1d") || value == "1dppx",
            "max-resolution" => true,
            "scripting" => value == "enabled",
            _ => false,
        };
    }
    // Range form: `width >= 600px` or `400px <= width < 900px`.
    let mut parts: Vec<&str> = Vec::new();
    let mut signs: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['<', '>', '=']) {
        let end = if rest.as_bytes().get(at + 1) == Some(&b'=') { at + 2 } else { at + 1 };
        parts.push(rest[..at].trim());
        signs.push(&rest[at..end]);
        rest = &rest[end..];
    }
    parts.push(rest.trim());
    if signs.is_empty() { return matches!(text, "hover" | "color" | "width" | "height" | "scripting"); }
    let values: Vec<i32> = parts.iter().map(|part| size(part).unwrap_or_else(|| length(part))).collect();
    signs.iter().enumerate().all(|(index, sign)| {
        let (a, b) = (values[index], values[index + 1]);
        match *sign { "<" => a < b, "<=" => a <= b, ">" => a > b, ">=" => a >= b, _ => a == b }
    })
}

// ---------------------------------------------------------------------------
// Value parsing
// ---------------------------------------------------------------------------

/// What relative units refer to.
#[derive(Clone, Copy, Debug)]
pub struct Context { pub font_size: i32, pub root_size: i32, pub media: Media }

fn round(value: f64) -> i32 { (if value < 0.0 { value - 0.5 } else { value + 0.5 }) as i32 }

/// Number at the start of `text` and the rest behind it.
fn number(text: &str) -> Option<(f64, &str)> {
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) { end = 1; }
    let digits = end;
    while bytes.get(end).is_some_and(|b| b.is_ascii_digit() || *b == b'.') { end += 1; }
    if end == digits { return None; }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        if matches!(bytes.get(exponent), Some(b'+' | b'-')) { exponent += 1; }
        if bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
            while bytes.get(exponent).is_some_and(u8::is_ascii_digit) { exponent += 1; }
            end = exponent;
        }
    }
    Some((text[..end].trim_start_matches('+').parse().ok()?, &text[end..]))
}

fn plain_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.contains('(') { return Calc::parse(text, None).filter(|value| !value.length).map(|value| value.px); }
    number(text).filter(|(_, rest)| rest.is_empty()).map(|(value, _)| value)
}

/// Thousandths of a number.
fn milli(text: &str) -> Option<i32> { plain_number(text).map(|value| round(value * 1000.0)) }

/// A value inside `calc()`: a number, or a length with a percentage.
#[derive(Clone, Copy)]
struct Calc { px: f64, percent: f64, length: bool }

impl Calc {
    fn parse(text: &str, context: Option<&Context>) -> Option<Calc> {
        let mut rest = text.trim();
        let value = Self::sum(&mut rest, context, 0)?;
        if rest.trim().is_empty() { Some(value) } else { None }
    }

    fn sum(rest: &mut &str, context: Option<&Context>, depth: u8) -> Option<Calc> {
        if depth > 16 { return None; }
        let mut left = Self::product(rest, context, depth)?;
        loop {
            let next = rest.trim_start();
            let sign = match next.as_bytes().first() { Some(b'+') => 1.0, Some(b'-') => -1.0, _ => return Some(left) };
            *rest = &next[1..];
            let right = Self::product(rest, context, depth)?;
            left = Calc { px: left.px + sign * right.px, percent: left.percent + sign * right.percent, length: left.length || right.length };
        }
    }

    fn product(rest: &mut &str, context: Option<&Context>, depth: u8) -> Option<Calc> {
        let mut left = Self::atom(rest, context, depth)?;
        loop {
            let next = rest.trim_start();
            let divide = match next.as_bytes().first() { Some(b'*') => false, Some(b'/') => true, _ => return Some(left) };
            *rest = &next[1..];
            let mut right = Self::atom(rest, context, depth)?;
            if !divide && right.length { core::mem::swap(&mut left, &mut right); }
            let factor = if divide { if right.px == 0.0 { return None; } 1.0 / right.px } else { right.px };
            left = Calc { px: left.px * factor, percent: left.percent * factor, length: left.length };
        }
    }

    fn atom(rest: &mut &str, context: Option<&Context>, depth: u8) -> Option<Calc> {
        let text = rest.trim_start();
        if let Some(open) = text.find('(').filter(|open| text[..*open].chars().all(|ch| ch.is_ascii_alphabetic() || ch == '-')) {
            let function = text[..open].to_ascii_lowercase();
            let mut end = open;
            let inner = bracketed(text, &mut end)?;
            *rest = &text[end..];
            if function == "-" { let value = Self::inner(inner, context, depth)?; return Some(Calc { px: -value.px, percent: -value.percent, ..value }); }
            if matches!(function.as_str(), "" | "calc" | "-webkit-calc") { return Self::inner(inner, context, depth); }
            let values = split_top(inner, b',').into_iter().map(|part| Self::inner(part, context, depth)).collect::<Option<Vec<_>>>()?;
            // Percentages compare against the width of the window: the base is not known here.
            let base = context.map_or(0.0, |context| context.media.width as f64 * PX as f64);
            let size = |value: &Calc| value.px + value.percent * base / 100.0;
            let pick = |a: Calc, b: Calc, larger: bool| if (size(&a) >= size(&b)) == larger { a } else { b };
            return match function.as_str() {
                "min" => values.into_iter().reduce(|a, b| pick(a, b, false)),
                "max" => values.into_iter().reduce(|a, b| pick(a, b, true)),
                "clamp" if values.len() == 3 => Some(pick(values[0], pick(values[1], values[2], false), true)),
                "abs" => values.first().map(|value| if size(value) < 0.0 { Calc { px: -value.px, percent: -value.percent, ..*value } } else { *value }),
                "round" => values.into_iter().next(),
                _ => None,
            };
        }
        let (value, after) = number(text)?;
        let end = after.find(|ch: char| !ch.is_ascii_alphabetic() && ch != '%').unwrap_or(after.len());
        let unit = after[..end].to_ascii_lowercase();
        *rest = &after[end..];
        if unit.is_empty() { return Some(Calc { px: value, percent: 0.0, length: false }); }
        if unit == "%" { return Some(Calc { px: 0.0, percent: value, length: true }); }
        let context = context?;
        let (wide, high) = (context.media.width as f64 / 100.0, context.media.height as f64 / 100.0);
        let pixels = match unit.as_str() {
            "px" => 1.0,
            "em" => context.font_size as f64 / PX as f64,
            "rem" => context.root_size as f64 / PX as f64,
            "ex" | "ch" => context.font_size as f64 / PX as f64 * 0.55,
            "lh" => context.font_size as f64 / PX as f64 * 1.2,
            "rlh" => context.root_size as f64 / PX as f64 * 1.2,
            "vw" | "dvw" | "svw" | "lvw" | "vi" | "cqw" | "cqi" => wide,
            "vh" | "dvh" | "svh" | "lvh" | "vb" | "cqh" | "cqb" => high,
            "vmin" => if wide < high { wide } else { high },
            "vmax" => if wide > high { wide } else { high },
            "pt" => 4.0 / 3.0,
            "pc" => 16.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 9.6 / 2.54,
            "q" => 2.4 / 2.54,
            _ => return None,
        };
        Some(Calc { px: value * pixels * PX as f64, percent: 0.0, length: true })
    }

    fn inner(text: &str, context: Option<&Context>, depth: u8) -> Option<Calc> {
        let mut rest = text.trim();
        let value = Self::sum(&mut rest, context, depth + 1)?;
        if rest.trim().is_empty() { Some(value) } else { None }
    }
}

pub fn parse_length(text: &str, context: &Context) -> Option<Length> {
    let value = Calc::parse(text, Some(context))?;
    if !value.length && value.px != 0.0 { return None; }
    Some(Length { px: round(value.px), percent: round(value.percent * 100.0) })
}

fn parse_size(text: &str, context: &Context) -> Option<Size> {
    Some(match text.trim().to_ascii_lowercase().as_str() {
        "auto" | "none" | "normal" | "content" => Size::Auto,
        "min-content" | "-webkit-min-content" | "-moz-min-content" => Size::MinContent,
        "max-content" | "-webkit-max-content" | "-moz-max-content" | "intrinsic" => Size::MaxContent,
        "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => Size::FitContent,
        "stretch" | "-webkit-fill-available" | "-moz-available" => Size::Length(Length { px: 0, percent: 10_000 }),
        text => Size::Length(parse_length(text.strip_prefix("fit-content").unwrap_or(text), context)?),
    })
}

include!("css_colors.rs");


fn argb(red: f64, green: f64, blue: f64, alpha: f64) -> u32 {
    let byte = |value: f64| round(value * 255.0).clamp(0, 255) as u32;
    byte(alpha) << 24 | byte(red) << 16 | byte(green) << 8 | byte(blue)
}

fn hue(first: f64, second: f64, mut turn: f64) -> f64 {
    if turn < 0.0 { turn += 1.0; }
    if turn > 1.0 { turn -= 1.0; }
    if turn < 1.0 / 6.0 { first + (second - first) * 6.0 * turn }
    else if turn < 0.5 { second }
    else if turn < 2.0 / 3.0 { first + (second - first) * (2.0 / 3.0 - turn) * 6.0 }
    else { first }
}

fn hsl(turn: f64, saturation: f64, light: f64) -> (f64, f64, f64) {
    let second = if light < 0.5 { light * (1.0 + saturation) } else { light + saturation - light * saturation };
    let first = 2.0 * light - second;
    (hue(first, second, turn + 1.0 / 3.0), hue(first, second, turn), hue(first, second, turn - 1.0 / 3.0))
}

/// Sine for any angle in turns; good to 1e-5, which is plenty for a colour.
pub fn sine(turns: f64) -> f64 {
    let mut x = turns - (turns as i64) as f64;
    if x > 0.5 { x -= 1.0; }
    if x < -0.5 { x += 1.0; }
    if x > 0.25 { x = 0.5 - x; }
    if x < -0.25 { x = -0.5 - x; }
    let a = x * core::f64::consts::TAU;
    let s = a * a;
    a * (1.0 - s / 6.0 * (1.0 - s / 20.0 * (1.0 - s / 42.0 * (1.0 - s / 72.0))))
}

/// `value` to the power 1/n for values from 0 to about 1.
fn root(value: f64, n: i32) -> f64 {
    if value <= 0.0 { return 0.0; }
    let mut guess = 1.0f64;
    for _ in 0..40 {
        let mut power = 1.0;
        for _ in 1..n { power *= guess; }
        guess = ((n - 1) as f64 * guess + value / power) / n as f64;
    }
    guess
}

fn encode_srgb(linear: f64) -> f64 {
    // x^(1/2.4) = (x^5)^(1/12), taken as three small roots.
    if linear <= 0.003_130_8 { linear * 12.92 } else { 1.055 * root(root(root(linear * linear * linear * linear * linear, 2), 2), 3) - 0.055 }
}

fn oklab(light: f64, a: f64, b: f64, alpha: f64) -> u32 {
    let cube = |x: f64| x * x * x;
    let l = cube(light + 0.396_337_777_4 * a + 0.215_803_757_3 * b);
    let m = cube(light - 0.105_561_345_8 * a - 0.063_854_172_8 * b);
    let s = cube(light - 0.089_484_177_5 * a - 1.291_485_548 * b);
    argb(encode_srgb(4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s),
        encode_srgb(-1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s),
        encode_srgb(-0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s), alpha)
}

/// Mix two ARGB colours; `part` is the share of `b`, 0..=1000.
pub fn mix(a: u32, b: u32, part: i32) -> u32 {
    let (aa, ba) = ((a >> 24) as i64, (b >> 24) as i64);
    let part = part.clamp(0, 1000) as i64;
    let alpha = (aa * (1000 - part) + ba * part + 500) / 1000;
    if alpha == 0 { return 0; }
    // Colours are weighted with their alpha, so transparent has no colour.
    let channel = |shift: u32| {
        let (x, y) = (((a >> shift) & 255) as i64, ((b >> shift) & 255) as i64);
        let total = aa * (1000 - part) + ba * part;
        ((x * aa * (1000 - part) + y * ba * part + total / 2) / total) as u32
    };
    (alpha as u32) << 24 | channel(16) << 16 | channel(8) << 8 | channel(0)
}

/// Parse a colour to ARGB. `current` is what `currentColor` stands for.
pub fn parse_color(text: &str, current: u32) -> Option<u32> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let digits = hex.chars().map(|ch| ch.to_digit(16)).collect::<Option<Vec<u32>>>()?;
        let twice = |at: usize| digits[at] * 17;
        let pair = |at: usize| digits[at] * 16 + digits[at + 1];
        return Some(match digits.len() {
            3 => 0xFF00_0000 | twice(0) << 16 | twice(1) << 8 | twice(2),
            4 => twice(3) << 24 | twice(0) << 16 | twice(1) << 8 | twice(2),
            6 => 0xFF00_0000 | pair(0) << 16 | pair(2) << 8 | pair(4),
            8 => pair(6) << 24 | pair(0) << 16 | pair(2) << 8 | pair(4),
            _ => return None,
        });
    }
    let lower = text.to_ascii_lowercase();
    let Some(open) = lower.find('(') else {
        return match lower.as_str() {
            "transparent" => Some(0),
            "currentcolor" => Some(current),
            "canvas" | "field" | "buttonface" => Some(0xFFFF_FFFF),
            "canvastext" | "fieldtext" | "buttontext" => Some(0xFF00_0000),
            "linktext" => Some(0xFF00_00EE),
            "graytext" => Some(0xFF80_8080),
            "highlight" => Some(0xFF33_99FF),
            name => NAMES.binary_search_by(|(key, _)| (*key).cmp(name)).ok().map(|at| 0xFF00_0000 | NAMES[at].1),
        };
    };
    let mut end = open;
    let inner = bracketed(&lower, &mut end)?;
    let function = &lower[..open];
    if function == "light-dark" { return parse_color(split_top(inner, b',').first()?, current); }
    if function == "color-mix" {
        let parts = split_top(inner, b',');
        let color = |part: &str| {
            let list = words(part);
            let share = list.iter().find_map(|word| word.strip_suffix('%').and_then(plain_number));
            Some((parse_color(list.iter().find(|word| !word.ends_with('%'))?, current)?, share))
        };
        let (first, second) = (color(parts.get(1)?)?, color(parts.get(2)?)?);
        let share = match (first.1, second.1) { (_, Some(b)) => b, (Some(a), None) => 100.0 - a, _ => 50.0 };
        return Some(mix(first.0, second.0, round(share * 10.0)));
    }
    let cleaned = inner.replace([',', '/'], " ");
    let mut list = words(&cleaned);
    let space = if function == "color" { if list.is_empty() { return None; } list.remove(0) } else { "" };
    // `scale` is what 100 % stands for.
    let value = |at: usize, scale: f64| -> Option<f64> {
        let text = *list.get(at)?;
        if text == "none" { return Some(0.0); }
        match text.strip_suffix('%') { Some(percent) => plain_number(percent).map(|value| value * scale / 100.0), None => plain_number(text) }
    };
    let turn = |at: usize| -> Option<f64> {
        let text = *list.get(at)?;
        if text == "none" { return Some(0.0); }
        let (value, unit) = number(text)?;
        let turns = value / match unit { "turn" => 1.0, "rad" => core::f64::consts::TAU, "grad" => 400.0, _ => 360.0 };
        Some(turns - (turns as i64) as f64 + if turns < 0.0 { 1.0 } else { 0.0 })
    };
    let alpha = if list.len() > 3 { value(3, 1.0)? } else { 1.0 };
    match function {
        "rgb" | "rgba" => Some(argb(value(0, 255.0)? / 255.0, value(1, 255.0)? / 255.0, value(2, 255.0)? / 255.0, alpha)),
        "hsl" | "hsla" => {
            let percent = |at: usize| list.get(at).and_then(|text| plain_number(text.trim_end_matches('%'))).map(|value| (value / 100.0).clamp(0.0, 1.0));
            let (r, g, b) = hsl(turn(0)?, percent(1)?, percent(2)?);
            Some(argb(r, g, b, alpha))
        }
        "hwb" => {
            let (white, black) = (value(1, 1.0)?, value(2, 1.0)?);
            let (r, g, b) = hsl(turn(0)?, 1.0, 0.5);
            let mix = |channel: f64| channel * (1.0 - white - black) + white;
            Some(argb(mix(r), mix(g), mix(b), alpha))
        }
        "oklab" => Some(oklab(value(0, 1.0)?, value(1, 0.4)?, value(2, 0.4)?, alpha)),
        "oklch" => {
            let (chroma, turn) = (value(1, 0.4)?, turn(2)?);
            Some(oklab(value(0, 1.0)?, chroma * sine(turn + 0.25), chroma * sine(turn), alpha))
        }
        "color" if space.starts_with("srgb") || space == "display-p3" => Some(argb(value(0, 1.0)?, value(1, 1.0)?, value(2, 1.0)?, alpha)),
        // Lightness is a fair stand-in for the rarely used CIE forms.
        "lab" | "lch" => { let grey = value(0, 100.0)? / 100.0; Some(argb(grey, grey, grey, alpha)) }
        _ => None,
    }
}

/// Unwrap `url(...)`.
fn parse_url(text: &str) -> Option<String> {
    let inner = text.trim().strip_prefix("url(")?.strip_suffix(')')?.trim();
    Some(inner.trim_matches(['"', '\'']).to_string())
}

fn parse_stops(parts: &[&str], context: &Context, current: u32) -> Vec<Stop> {
    let mut stops = Vec::new();
    for part in parts {
        let list = words(part);
        let Some(color) = list.iter().find_map(|word| parse_color(word, current)) else { continue; };
        let places: Vec<Length> = list.iter().filter_map(|word| parse_length(word, context)).collect();
        if places.is_empty() { stops.push(Stop { color, at: None }); }
        for at in places { stops.push(Stop { color, at: Some(at) }); }
    }
    stops
}

fn parse_paint(text: &str, context: &Context, current: u32) -> Option<Paint> {
    let text = text.trim();
    if text.starts_with("url(") { return parse_url(text).map(Paint::Url); }
    let open = text.find('(')?;
    let function = text[..open].trim_start_matches("-webkit-").to_ascii_lowercase();
    let mut end = open;
    let inner = bracketed(text, &mut end)?;
    let mut parts = split_top(inner, b',');
    let repeat = function.starts_with("repeating-");
    match function.trim_start_matches("repeating-") {
        "linear-gradient" => {
            let first = parts.first()?.trim().to_ascii_lowercase();
            let (mut x, mut y, mut corner) = (0, 1024, false);
            if let Some(sides) = first.strip_prefix("to ") {
                x = if sides.contains("right") { 1024 } else if sides.contains("left") { -1024 } else { 0 };
                y = if sides.contains("bottom") { 1024 } else if sides.contains("top") { -1024 } else { 0 };
                corner = x != 0 && y != 0;
                parts.remove(0);
            } else if let Some((value, unit)) = number(&first).filter(|(_, unit)| matches!(*unit, "deg" | "turn" | "rad" | "grad")) {
                let turns = value / match unit { "turn" => 1.0, "rad" => core::f64::consts::TAU, "grad" => 400.0, _ => 360.0 };
                x = round(sine(turns) * 1024.0);
                y = round(-sine(turns + 0.25) * 1024.0);
                parts.remove(0);
            } else if first.starts_with("in ") { parts.remove(0); }
            Some(Paint::Linear { x, y, corner, stops: parse_stops(&parts, context, current), repeat })
        }
        "radial-gradient" | "conic-gradient" => {
            let first = parts.first()?.trim().to_ascii_lowercase();
            let half = Length { px: 0, percent: 5000 };
            let (mut circle, mut x, mut y) = (false, half, half);
            if parse_stops(&[&first], context, current).is_empty() {
                circle = first.contains("circle");
                if let Some((_, at)) = first.split_once("at ") { (x, y) = parse_position(&words(at), context); }
                parts.remove(0);
            }
            Some(Paint::Radial { circle, x, y, stops: parse_stops(&parts, context, current) })
        }
        "image-set" => parts.first().and_then(|part| parse_paint(words(part).first()?, context, current)),
        _ => None,
    }
}

fn parse_position(list: &[&str], context: &Context) -> (Length, Length) {
    let percent = |percent| Length { px: 0, percent };
    let (mut x, mut y) = (None, None);
    let mut index = 0;
    while index < list.len() {
        let offset = list.get(index + 1).and_then(|word| parse_length(word, context)).filter(|_| list.len() > 2);
        let edge = |far: bool, offset: Option<Length>| match (far, offset) {
            (false, offset) => offset.unwrap_or(percent(0)),
            (true, offset) => { let offset = offset.unwrap_or_default(); Length { px: -offset.px, percent: 10_000 - offset.percent } }
        };
        match list[index] {
            "left" => { x = Some(edge(false, offset)); index += offset.is_some() as usize; }
            "right" => { x = Some(edge(true, offset)); index += offset.is_some() as usize; }
            "top" => { y = Some(edge(false, offset)); index += offset.is_some() as usize; }
            "bottom" => { y = Some(edge(true, offset)); index += offset.is_some() as usize; }
            "center" => if x.is_none() && !matches!(list.get(index + 1), Some(&"left" | &"right")) { x = Some(percent(5000)); } else { y = Some(percent(5000)); },
            word => if let Some(length) = parse_length(word, context) { if x.is_none() { x = Some(length); } else { y = Some(length); } },
        }
        index += 1;
    }
    (x.unwrap_or(percent(5000)), y.unwrap_or(percent(5000)))
}

fn parse_background_size(text: &str, context: &Context) -> BackgroundSize {
    let list = words(text);
    match list.first().copied() {
        Some("cover") => BackgroundSize::Cover,
        Some("contain") => BackgroundSize::Contain,
        Some(first) => BackgroundSize::Size(parse_size(first, context).unwrap_or_default(),
            list.get(1).and_then(|text| parse_size(text, context)).unwrap_or_default()),
        None => BackgroundSize::Auto,
    }
}

fn parse_repeat(word: &str) -> Option<(bool, bool)> {
    Some(match word { "repeat" | "round" | "space" => (true, true), "no-repeat" => (false, false), "repeat-x" => (true, false), "repeat-y" => (false, true), _ => return None })
}

fn layer(paint: Paint) -> Layer {
    Layer { paint, size: BackgroundSize::Auto, x: Length::ZERO, y: Length::ZERO, repeat_x: true, repeat_y: true }
}

fn parse_shadows(text: &str, context: &Context, current: u32) -> Vec<Shadow> {
    if text == "none" { return Vec::new(); }
    split_top(text, b',').into_iter().filter_map(|part| {
        let list = words(part);
        let lengths: Vec<i32> = list.iter().filter_map(|word| parse_length(word, context)).map(|length| length.px).collect();
        let color = list.iter().find_map(|word| parse_color(word, current)).unwrap_or(current);
        let at = |index: usize| lengths.get(index).copied().unwrap_or(0);
        if lengths.len() < 2 || color >> 24 == 0 { return None; }
        Some(Shadow { x: at(0), y: at(1), blur: at(2).max(0), spread: at(3), color, inset: list.contains(&"inset") })
    }).collect()
}

fn parse_border_style(word: &str) -> Option<BorderStyle> {
    Some(match word {
        "none" | "hidden" => BorderStyle::None,
        "solid" | "inset" | "outset" | "groove" | "ridge" => BorderStyle::Solid,
        "dashed" => BorderStyle::Dashed, "dotted" => BorderStyle::Dotted, "double" => BorderStyle::Double,
        _ => return None,
    })
}

fn parse_border_width(word: &str, context: &Context) -> Option<i32> {
    match word { "thin" => Some(PX), "medium" => Some(3 * PX), "thick" => Some(5 * PX),
        // A border that is asked for is at least one pixel wide.
        word => parse_length(word, context).map(|length| if length.px > 0 { (length.px / PX * PX).max(PX) } else { 0 }) }
}

fn parse_border(text: &str, context: &Context, current: u32) -> Border {
    let mut border = Border::NONE;
    for word in words(text) {
        if let Some(style) = parse_border_style(word) { border.style = style; }
        else if let Some(width) = parse_border_width(word, context) { border.width = width; }
        else if word != "currentcolor" { border.color = parse_color(word, current); }
    }
    border
}

fn parse_align(text: &str) -> Option<Align> {
    let text = text.trim().trim_start_matches("safe ").trim_start_matches("unsafe ").trim_start_matches("first ");
    Some(match text {
        "auto" | "normal" => Align::Auto, "stretch" => Align::Stretch,
        "start" | "flex-start" | "self-start" | "left" => Align::Start, "end" | "flex-end" | "self-end" | "right" => Align::End,
        "center" => Align::Center, "baseline" | "last baseline" => Align::Baseline,
        "space-between" => Align::Between, "space-around" => Align::Around, "space-evenly" => Align::Evenly,
        _ => return None,
    })
}

fn parse_family(text: &str) -> Family {
    for name in split_top(text, b',') {
        let name = name.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
        let has = |list: &[&str]| list.iter().any(|part| name.contains(part));
        if has(&["mono", "courier", "consol", "menlo", "monaco", "code"]) { return Family::Mono; }
        if has(&["sans", "arial", "helvetica", "system", "segoe", "roboto", "inter", "verdana", "tahoma", "ubuntu", "lato", "ui-rounded", "trebuchet"]) { return Family::Sans; }
        if has(&["serif", "georgia", "times", "garamond", "palatino", "charter", "cambria", "merriweather", "baskerville", "libertin"]) { return Family::Serif; }
    }
    Family::Sans
}

fn parse_track(text: &str, context: &Context) -> Option<Track> {
    let text = text.trim();
    if let Some(value) = text.strip_suffix("fr") { return Some(Track { min: Size::Auto, max: Size::Auto, fr: milli(value)?.max(1) }); }
    if let Some(inner) = text.strip_prefix("minmax(").and_then(|text| text.strip_suffix(')')) {
        let parts = split_top(inner, b',');
        let max = parse_track(parts.get(1)?, context)?;
        return Some(Track { min: parse_size(parts[0], context)?, max: max.max, fr: max.fr });
    }
    let size = parse_size(text, context)?;
    Some(Track { min: size, max: size, fr: 0 })
}

fn parse_tracks(text: &str, context: &Context) -> Tracks {
    let mut tracks = Tracks::default();
    if text == "none" || text == "subgrid" { return tracks; }
    for word in words(text) {
        if let Some(names) = word.strip_prefix('[') {
            for name in names.trim_end_matches(']').split_ascii_whitespace() { tracks.names.push((name.to_string(), tracks.list.len())); }
        } else if let Some(inner) = word.strip_prefix("repeat(").and_then(|word| word.strip_suffix(')')) {
            let Some((count, body)) = inner.split_once(',') else { continue; };
            let list: Vec<Track> = words(body).into_iter().filter(|word| !word.starts_with('[')).filter_map(|word| parse_track(word, context)).collect();
            match count.trim() {
                count @ ("auto-fill" | "auto-fit") => tracks.repeat = Some((tracks.list.len(), list, count == "auto-fit")),
                count => for _ in 0..count.parse::<usize>().unwrap_or(0).min(200) { tracks.list.extend(list.iter().copied()); },
            }
        } else if let Some(track) = parse_track(word, context) { tracks.list.push(track); }
    }
    tracks
}

fn parse_line(text: &str) -> Line {
    let list = words(text);
    let number = list.iter().find_map(|word| word.parse::<i32>().ok());
    if list.contains(&"span") { return Line::Span(number.unwrap_or(1).max(1)); }
    match (number, list.first()) {
        (Some(number), _) => Line::At(number),
        (None, None | Some(&"auto")) => Line::Auto,
        (None, Some(name)) => Line::Named((*name).to_string()),
    }
}

// ---------------------------------------------------------------------------
// Applying declarations
// ---------------------------------------------------------------------------

/// Copy one property, for `inherit` and `initial`.
fn copy_property(to: &mut Style, from: &Style, property: &str) {
    macro_rules! copy { ($($name:pat => $($field:ident).+),* $(,)?) => { match property {
        $($name => to.$($field).+ = from.$($field).+.clone(),)*
        "font" => { to.family = from.family; to.font_size = from.font_size; to.weight = from.weight; to.italic = from.italic; to.line_height = from.line_height; }
        "border" | "border-width" | "border-style" | "border-color" => to.border = from.border,
        "background" => { to.background = from.background; to.layers = from.layers.clone(); }
        "text-decoration" | "text-decoration-line" => { to.underline = from.underline; to.line_through = from.line_through; to.overline = from.overline; }
        "list-style" | "list-style-type" => to.list_style = from.list_style,
        "margin-top" => to.margin[0] = from.margin[0], "margin-right" => to.margin[1] = from.margin[1],
        "margin-bottom" => to.margin[2] = from.margin[2], "margin-left" => to.margin[3] = from.margin[3],
        _ => {}
    } } }
    copy! {
        "color" => color, "background-color" => background, "background-image" => layers, "display" => display, "position" => position,
        "font-family" => family, "font-size" => font_size, "font-weight" => weight, "font-style" => italic, "line-height" => line_height,
        "letter-spacing" => letter_spacing, "text-align" => text_align, "text-transform" => case, "white-space" => white_space,
        "visibility" => visible, "width" => width, "height" => height, "min-width" => min_width, "min-height" => min_height,
        "max-width" => max_width, "max-height" => max_height, "margin" => margin, "padding" => padding, "border-radius" => radius,
        "box-shadow" => shadows, "opacity" => opacity, "float" => float, "clear" => clear, "vertical-align" => vertical_align,
        "z-index" => z_index, "text-indent" => text_indent, "outline" => outline, "border-top" => border, "content" => content,
        "inset" => inset, "justify-self" => justify_self, "align-self" => align_self,
    }
}

fn inherited(property: &str) -> bool {
    matches!(property, "color" | "font" | "font-family" | "font-size" | "font-weight" | "font-style" | "line-height" | "letter-spacing"
        | "text-align" | "text-transform" | "white-space" | "visibility" | "text-indent" | "list-style" | "list-style-type")
}

/// One to four values for top, right, bottom, left.
fn sides<T: Copy>(values: &[T]) -> Option<[T; 4]> {
    Some(match *values { [a] => [a; 4], [a, b] => [a, b, a, b], [a, b, c] => [a, b, c, b], [a, b, c, d, ..] => [a, b, c, d], [] => return None })
}

/// `-top`, `-inline-start`, ... to an index, for a left-to-right page.
fn side_index(name: &str) -> Option<usize> {
    Some(match name { "top" | "block-start" => 0, "right" | "inline-end" => 1, "bottom" | "block-end" => 2, "left" | "inline-start" => 3, _ => return None })
}

fn apply(style: &mut Style, parent: &Style, context: &Context, property: &str, value: &str) {
    let property = property.strip_prefix("-webkit-").or_else(|| property.strip_prefix("-moz-")).unwrap_or(property);
    let lowered = value.to_ascii_lowercase();
    let word = lowered.as_str();
    match word {
        "inherit" => { copy_property(style, parent, property); return; }
        "initial" => { copy_property(style, &Style::initial(), property); return; }
        "unset" | "revert" | "revert-layer" if property != "all" => {
            if inherited(property) { copy_property(style, parent, property); } else { copy_property(style, &Style::initial(), property); }
            return;
        }
        _ => {}
    }
    let current = style.color;
    let length = |text: &str| parse_length(text, context);
    let size = |text: &str| parse_size(text, context);
    // Properties with a side in their name.
    if let Some(name) = property.strip_prefix("margin-") {
        match name {
            "inline" | "block" => { let list: Vec<Size> = words(word).into_iter().filter_map(size).collect();
                if let Some(first) = list.first() { let (a, b) = if name == "inline" { (3, 1) } else { (0, 2) }; style.margin[a] = *first; style.margin[b] = *list.get(1).unwrap_or(first); } }
            name => if let (Some(side), Some(value)) = (side_index(name), size(word)) { style.margin[side] = value; },
        }
        return;
    }
    if let Some(name) = property.strip_prefix("padding-") {
        match name {
            "inline" | "block" => { let list: Vec<Length> = words(word).into_iter().filter_map(length).collect();
                if let Some(first) = list.first() { let (a, b) = if name == "inline" { (3, 1) } else { (0, 2) }; style.padding[a] = *first; style.padding[b] = *list.get(1).unwrap_or(first); } }
            name => if let (Some(side), Some(value)) = (side_index(name), length(word)) { style.padding[side] = value; },
        }
        return;
    }
    if let Some(name) = property.strip_prefix("border-") {
        let corner = match name { "top-left-radius" | "start-start-radius" => 0, "top-right-radius" | "start-end-radius" => 1,
            "bottom-right-radius" | "end-end-radius" => 2, "bottom-left-radius" | "end-start-radius" => 3, _ => 4 };
        if corner < 4 { if let Some(value) = words(word).first().and_then(|text| length(text)) { style.radius[corner] = value; } return; }
        let (place, part) = ["-width", "-style", "-color"].into_iter().find_map(|part| name.strip_suffix(part).map(|place| (place, &part[1..]))).unwrap_or((name, ""));
        let targets: &[usize] = match place { "inline" => &[1, 3], "block" => &[0, 2], place => match side_index(place) { Some(0) => &[0], Some(1) => &[1], Some(2) => &[2], Some(3) => &[3], _ => &[] } };
        if !targets.is_empty() {
            for side in targets {
                match part {
                    "width" => if let Some(width) = parse_border_width(word, context) { style.border[*side].width = width; },
                    "style" => if let Some(kind) = parse_border_style(word) { style.border[*side].style = kind; },
                    "color" => style.border[*side].color = parse_color(word, current),
                    _ => style.border[*side] = parse_border(word, context, current),
                }
            }
            return;
        }
    }
    match property {
        "all" => { let vars = style.vars.clone(); *style = Style::inherit_from(parent); style.vars = vars; }
        "display" => style.display = match word {
            "none" => Display::None, "contents" => Display::Contents, "inline" => Display::Inline, "block" | "flow-root" => Display::Block,
            "inline-block" => Display::InlineBlock, "flex" | "box" => Display::Flex, "inline-flex" | "inline-box" => Display::InlineFlex, "grid" => Display::Grid,
            "inline-grid" => Display::InlineGrid, "list-item" => Display::ListItem, "table" => Display::Table, "inline-table" => Display::InlineTable,
            "table-row-group" | "table-header-group" | "table-footer-group" => Display::RowGroup, "table-row" => Display::Row,
            "table-cell" => Display::Cell, "table-caption" => Display::Caption, "table-column" | "table-column-group" => Display::Column,
            _ => return,
        },
        "position" => style.position = match word { "static" => Position::Static, "relative" => Position::Relative, "absolute" => Position::Absolute,
            "fixed" => Position::Fixed, "sticky" => Position::Sticky, _ => return },
        "float" => style.float = match word { "left" | "inline-start" => Float::Left, "right" | "inline-end" => Float::Right, _ => Float::None },
        "clear" => style.clear = match word { "left" => Clear::Left, "right" => Clear::Right, "both" => Clear::Both, _ => Clear::None },
        "top" => if let Some(value) = size(word) { style.inset[0] = value; },
        "right" | "inset-inline-end" => if let Some(value) = size(word) { style.inset[1] = value; },
        "bottom" => if let Some(value) = size(word) { style.inset[2] = value; },
        "left" | "inset-inline-start" => if let Some(value) = size(word) { style.inset[3] = value; },
        "inset" => if let Some(value) = sides(&words(word).into_iter().filter_map(size).collect::<Vec<_>>()) { style.inset = value; },
        "inset-inline" | "inset-block" => { let list: Vec<Size> = words(word).into_iter().filter_map(size).collect();
            if let Some(first) = list.first() { let (a, b) = if property == "inset-inline" { (3, 1) } else { (0, 2) }; style.inset[a] = *first; style.inset[b] = *list.get(1).unwrap_or(first); } }
        "z-index" => style.z_index = if word == "auto" { None } else { milli(word).map(|value| value / 1000) },
        "margin" => if let Some(value) = sides(&words(word).into_iter().filter_map(size).collect::<Vec<_>>()) { style.margin = value; },
        "padding" => if let Some(value) = sides(&words(word).into_iter().filter_map(length).collect::<Vec<_>>()) { style.padding = value; },
        "border" => style.border = [parse_border(word, context, current); 4],
        "border-width" => if let Some(value) = sides(&words(word).into_iter().filter_map(|word| parse_border_width(word, context)).collect::<Vec<_>>()) { for side in 0..4 { style.border[side].width = value[side]; } },
        "border-style" => if let Some(value) = sides(&words(word).into_iter().filter_map(parse_border_style).collect::<Vec<_>>()) { for side in 0..4 { style.border[side].style = value[side]; } },
        "border-color" => if let Some(value) = sides(&words(word).into_iter().filter_map(|word| parse_color(word, current)).collect::<Vec<_>>()) { for side in 0..4 { style.border[side].color = Some(value[side]); } },
        "border-radius" => if let Some(value) = sides(&words(word.split('/').next().unwrap_or("")).into_iter().filter_map(length).collect::<Vec<_>>()) { style.radius = value; },
        "border-spacing" => if let Some(value) = words(word).first().and_then(|word| length(word)) { style.border_spacing = value.px; },
        "table-layout" => style.even_columns = word == "fixed",
        "border-collapse" => style.collapse = word == "collapse",
        "outline" => style.outline = parse_border(word, context, current),
        "outline-width" => if let Some(width) = parse_border_width(word, context) { style.outline.width = width; },
        "outline-style" => if let Some(kind) = parse_border_style(word) { style.outline.style = kind; },
        "outline-color" => style.outline.color = parse_color(word, current),
        "box-sizing" => style.border_box = word == "border-box",
        "width" | "inline-size" => if let Some(value) = size(word) { style.width = value; },
        "height" | "block-size" => if let Some(value) = size(word) { style.height = value; },
        "min-width" | "min-inline-size" => if let Some(value) = size(word) { style.min_width = value; },
        "min-height" | "min-block-size" => if let Some(value) = size(word) { style.min_height = value; },
        "max-width" | "max-inline-size" => if let Some(value) = size(word) { style.max_width = value; },
        "max-height" | "max-block-size" => if let Some(value) = size(word) { style.max_height = value; },
        "aspect-ratio" => {
            let ratio = word.trim_start_matches("auto").trim();
            let (a, b) = ratio.split_once('/').unwrap_or((ratio, "1"));
            style.aspect = match (plain_number(a), plain_number(b)) { (Some(a), Some(b)) if a > 0.0 && b > 0.0 => Some(round(a / b * 1000.0).max(1)), _ => None };
        }
        "fill" => style.fill = if word == "none" { Some(0) } else { parse_color(word, current).or(style.fill) },
        "stroke" => style.stroke = if word == "none" { None } else { parse_color(word, current).or(style.stroke) },
        "stroke-width" => if let Some(value) = plain_number(word).map(|value| round(value * PX as f64)).or(length(word).map(|value| value.px)) { style.stroke_width = value; },
        "overflow" => { let list = words(word); style.scrolls = list.iter().any(|word| matches!(*word, "auto" | "scroll")); let hide = |word: Option<&&str>| word.is_some_and(|word| *word != "visible");
            style.hide_x = hide(list.first()); style.hide_y = hide(list.get(1).or(list.first())); }
        "overflow-x" => { style.hide_x = word != "visible"; style.scrolls |= matches!(word, "auto" | "scroll"); }
        "overflow-y" => { style.hide_y = word != "visible"; style.scrolls |= matches!(word, "auto" | "scroll"); }
        "text-overflow" => style.ellipsis = word.contains("ellipsis"),
        "line-clamp" => style.line_clamp = word.parse().unwrap_or(0),
        "visibility" => style.visible = word == "visible",
        "opacity" => if let Some(value) = word.strip_suffix('%').and_then(plain_number).map(|value| value / 100.0).or_else(|| plain_number(word)) { style.opacity = round(value * 256.0).clamp(0, 256); },
        "filter" => { style.blur = 0; for part in words(word) { if let Some(inner) = part.strip_prefix("blur(") { style.blur = length(inner.trim_end_matches(')')).map_or(0, |value| value.px); } } }
        "translate" => { let list: Vec<Length> = words(word).into_iter().filter_map(length).collect();
            style.translate = (list.first().copied().unwrap_or_default(), list.get(1).copied().unwrap_or_default()); }
        "scale" => style.scale = milli(words(word).first().unwrap_or(&"1")).unwrap_or(1000),
        "transform" => {
            style.translate = (Length::ZERO, Length::ZERO);
            style.scale = 1000;
            for part in words(word) {
                let Some((function, inner)) = part.split_once('(') else { continue; };
                let list = split_top(inner.trim_end_matches(')'), b',');
                let value = |at: usize| list.get(at).and_then(|text| length(text)).unwrap_or_default();
                let add = |a: Length, b: Length| Length { px: a.px + b.px, percent: a.percent + b.percent };
                match function {
                    "translate" | "translate3d" => style.translate = (add(style.translate.0, value(0)), add(style.translate.1, value(1))),
                    "translatex" => style.translate.0 = add(style.translate.0, value(0)),
                    "translatey" => style.translate.1 = add(style.translate.1, value(0)),
                    "scale" | "scale3d" | "scalex" | "scaley" => style.scale = list.first().and_then(|text| milli(text)).unwrap_or(1000),
                    _ => {}
                }
            }
        }
        "color" => if let Some(color) = parse_color(word, parent.color) { style.color = color; },
        "background-color" => if let Some(color) = parse_color(word, current) { style.background = color; },
        "background-image" => style.layers = split_top(value, b',').into_iter().filter_map(|part| parse_paint(part, context, current)).map(layer).collect(),
        "background" => {
            style.background = 0;
            style.layers.clear();
            for part in split_top(value, b',') {
                let list = words(part);
                let mut found = None;
                let (mut place, mut dimension, mut repeat, mut after) = (Vec::new(), Vec::new(), (true, true), false);
                // `position / size`, with or without blanks around the slash.
                let flat: Vec<&str> = list.iter().flat_map(|word| if word.contains('(') || !word.contains('/') { vec![*word] } else {
                    let (a, b) = word.split_once('/').unwrap_or((word, "")); vec![a, "/", b] }).filter(|word| !word.is_empty()).collect();
                for word in flat {
                    if word == "/" { after = true; }
                    else if let Some(paint) = parse_paint(word, context, current) { found = Some(paint); }
                    else if let Some(value) = parse_repeat(word) { repeat = value; }
                    else if let Some(color) = parse_color(word, current) { style.background = color; }
                    else if after && dimension.len() < 2 && (size(word).is_some() || matches!(word, "cover" | "contain")) { dimension.push(word); }
                    else if matches!(word, "left" | "right" | "top" | "bottom" | "center") || length(word).is_some() { place.push(word); }
                }
                if let Some(paint) = found {
                    let mut new = layer(paint);
                    (new.repeat_x, new.repeat_y) = repeat;
                    if !place.is_empty() { (new.x, new.y) = parse_position(&place, context); }
                    if !dimension.is_empty() { new.size = parse_background_size(&dimension.join(" "), context); }
                    style.layers.push(new);
                }
            }
        }
        "background-size" => { let list = split_top(word, b','); for (index, layer) in style.layers.iter_mut().enumerate() { layer.size = parse_background_size(list[index % list.len()], context); } }
        "background-position" => { let list = split_top(word, b','); for (index, layer) in style.layers.iter_mut().enumerate() { (layer.x, layer.y) = parse_position(&words(list[index % list.len()]), context); } }
        "background-repeat" => { let list = split_top(word, b','); for (index, layer) in style.layers.iter_mut().enumerate() {
            let value: Vec<(bool, bool)> = words(list[index % list.len()]).into_iter().filter_map(parse_repeat).collect();
            if let Some(first) = value.first() { (layer.repeat_x, layer.repeat_y) = (first.0, value.get(1).unwrap_or(first).1); } } }
        "background-clip" => if word == "text" && style.layers.iter().any(|layer| !matches!(layer.paint, Paint::Url(_))) {
            // Text painted with a gradient: its first colour is close enough.
            if let Some(Paint::Linear { stops, .. } | Paint::Radial { stops, .. }) = style.layers.first().map(|layer| &layer.paint) { if let Some(stop) = stops.first() { style.color = stop.color; } }
            style.layers.clear();
        },
        "text-fill-color" => if let Some(color) = parse_color(word, current).filter(|color| color >> 24 != 0) { style.color = color; },
        "box-shadow" => style.shadows = parse_shadows(word, context, current),
        "font" => {
            let list = words(value);
            let Some(at) = list.iter().position(|word| word.contains('/') || number(word).is_some_and(|(_, unit)| !unit.is_empty()) || matches!(*word, "small" | "medium" | "large" | "smaller" | "larger" | "x-small" | "x-large" | "xx-large")) else { return; };
            style.weight = 400;
            style.italic = false;
            style.line_height = LineHeight::Normal;
            for word in &list[..at] { apply(style, parent, context, if matches!(*word, "italic" | "oblique") { "font-style" } else { "font-weight" }, word); }
            let (dimension, line) = list[at].split_once('/').unwrap_or((list[at], ""));
            apply(style, parent, context, "font-size", dimension);
            let own = Context { font_size: style.font_size, ..*context };
            if !line.is_empty() { apply(style, parent, &own, "line-height", line); }
            apply(style, parent, context, "font-family", &list[at + 1..].join(" "));
        }
        "font-family" => style.family = parse_family(value),
        "font-size" => {
            let base = parent.font_size;
            let named = match word { "xx-small" => 9, "x-small" => 10, "small" => 13, "medium" => 16, "large" => 18, "x-large" => 24, "xx-large" => 32, "xxx-large" => 48, _ => 0 };
            let own = Context { font_size: base, ..*context };
            style.font_size = if named > 0 { named * PX } else if word == "smaller" { base * 5 / 6 } else if word == "larger" { base * 6 / 5 }
                else { match parse_length(word, &own) { Some(value) => value.resolve(base).clamp(0, 400 * PX), None => return } };
        }
        "font-weight" => style.weight = match word { "normal" => 400, "bold" => 700, "bolder" => if parent.weight >= 600 { 900 } else { 700 }, "lighter" => 400,
            word => match word.parse() { Ok(value) => value, Err(_) => return } },
        "font-style" => style.italic = word.starts_with("italic") || word.starts_with("oblique"),
        "letter-spacing" => style.letter_spacing = if word == "normal" { 0 } else { length(word).map_or(0, |value| value.px) },
        "line-height" => style.line_height = if word == "normal" { LineHeight::Normal } else if let Some(factor) = milli(word) { LineHeight::Factor(factor) }
            else if let Some(value) = length(word) { LineHeight::Length(value.resolve(context.font_size)) } else { return },
        "text-align" => style.text_align = match word { "center" | "-webkit-center" => TextAlign::Center, "right" | "end" | "-webkit-right" => TextAlign::Right, "justify" => TextAlign::Justify, _ => TextAlign::Left },
        "text-indent" => if let Some(value) = length(word) { style.text_indent = value; },
        "text-transform" => style.case = match word { "uppercase" => Case::Upper, "lowercase" => Case::Lower, "capitalize" => Case::Capitalize, _ => Case::None },
        "white-space" => style.white_space = match word { "normal" => WhiteSpace::Normal, "nowrap" => WhiteSpace::NoWrap, "pre" => WhiteSpace::Pre,
            "pre-wrap" | "break-spaces" => WhiteSpace::PreWrap, "pre-line" => WhiteSpace::PreLine, _ => return },
        "text-wrap" => if word == "nowrap" { style.white_space = WhiteSpace::NoWrap; } else if style.white_space == WhiteSpace::NoWrap { style.white_space = WhiteSpace::Normal; },
        "overflow-wrap" | "word-wrap" => style.break_words = matches!(word, "break-word" | "anywhere"),
        "word-break" => if matches!(word, "break-all" | "break-word") { style.break_words = true; },
        "text-decoration" | "text-decoration-line" => {
            let list = words(word);
            style.underline = list.contains(&"underline");
            style.line_through = list.contains(&"line-through");
            style.overline = list.contains(&"overline");
            if property == "text-decoration" { style.decoration_color = list.iter().find_map(|word| parse_color(word, current)); }
        }
        "text-decoration-color" => style.decoration_color = parse_color(word, current),
        "vertical-align" => style.vertical_align = match word { "baseline" => VerticalAlign::Baseline, "middle" => VerticalAlign::Middle, "top" => VerticalAlign::Top,
            "bottom" => VerticalAlign::Bottom, "text-top" => VerticalAlign::TextTop, "text-bottom" => VerticalAlign::TextBottom, "sub" => VerticalAlign::Sub, "super" => VerticalAlign::Super,
            word => match length(word) { Some(value) => VerticalAlign::Raise(value), None => return } },
        "list-style" | "list-style-type" | "list-style-position" => for word in words(word) {
            style.list_style = match word { "none" => ListStyle::None, "disc" => ListStyle::Disc, "circle" => ListStyle::Circle, "square" => ListStyle::Square,
                "decimal" | "decimal-leading-zero" => ListStyle::Decimal, "lower-alpha" | "lower-latin" => ListStyle::LowerAlpha, "upper-alpha" | "upper-latin" => ListStyle::UpperAlpha,
                "lower-roman" => ListStyle::LowerRoman, "upper-roman" => ListStyle::UpperRoman,
                "inside" => { style.list_inside = true; continue; } "outside" => { style.list_inside = false; continue; } _ => continue };
        },
        "flex-direction" => { style.flex_column = word.starts_with("column"); style.flex_reverse = word.ends_with("reverse"); }
        "flex-wrap" => { style.flex_wrap = word != "nowrap"; style.wrap_reverse = word == "wrap-reverse"; }
        "flex-flow" => for word in words(word) { apply(style, parent, context, if word.contains("wrap") { "flex-wrap" } else { "flex-direction" }, word); },
        "flex" => match word {
            "none" => { style.grow = 0; style.shrink = 0; style.basis = Size::Auto; }
            "auto" => { style.grow = 1000; style.shrink = 1000; style.basis = Size::Auto; }
            _ => {
                (style.grow, style.shrink, style.basis) = (1000, 1000, Size::Length(Length::ZERO));
                let mut numbers = 0;
                for word in words(word) {
                    if let Some(value) = milli(word) { if numbers == 0 { style.grow = value; } else if numbers == 1 { style.shrink = value; } else { style.basis = Size::Length(Length::ZERO); } numbers += 1; }
                    else if let Some(value) = size(word) { style.basis = value; }
                }
            }
        },
        "flex-grow" => if let Some(value) = milli(word) { style.grow = value.max(0); },
        "flex-shrink" => if let Some(value) = milli(word) { style.shrink = value.max(0); },
        "flex-basis" => if let Some(value) = size(word) { style.basis = value; },
        "order" => style.order = word.parse().unwrap_or(0),
        "justify-content" => if let Some(value) = parse_align(word) { style.justify_content = value; },
        "align-items" => if let Some(value) = parse_align(word) { style.align_items = value; },
        "align-content" => if let Some(value) = parse_align(word) { style.align_content = value; },
        "align-self" => if let Some(value) = parse_align(word) { style.align_self = value; },
        "justify-items" => if let Some(value) = parse_align(word) { style.justify_items = value; },
        "justify-self" => if let Some(value) = parse_align(word) { style.justify_self = value; },
        "place-items" | "place-content" | "place-self" => {
            let list: Vec<Align> = words(word).into_iter().filter_map(parse_align).collect();
            let Some(first) = list.first().copied() else { return; };
            let second = list.get(1).copied().unwrap_or(first);
            match property { "place-items" => { style.align_items = first; style.justify_items = second; }
                "place-content" => { style.align_content = first; style.justify_content = second; } _ => { style.align_self = first; style.justify_self = second; } }
        }
        "gap" | "grid-gap" => { let list: Vec<Length> = words(word).into_iter().filter_map(length).collect();
            if let Some(first) = list.first() { style.row_gap = *first; style.column_gap = *list.get(1).unwrap_or(first); } }
        "row-gap" | "grid-row-gap" => style.row_gap = length(word).unwrap_or_default(),
        "column-gap" | "grid-column-gap" => style.column_gap = length(word).unwrap_or_default(),
        "grid-template-columns" | "grid-template-rows" | "grid-template-areas" | "grid-template" | "grid" | "grid-auto-rows" | "grid-auto-columns" | "grid-auto-flow" => {
            let mut grid = style.grid.as_deref().cloned().unwrap_or_default();
            let areas = |text: &str| -> Vec<Vec<String>> { text.split(['"', '\'']).skip(1).step_by(2).map(|row| row.split_ascii_whitespace().map(ToString::to_string).collect()).collect() };
            match property {
                "grid-template-columns" => grid.columns = parse_tracks(value, context),
                "grid-template-rows" => grid.rows = parse_tracks(value, context),
                "grid-template-areas" => grid.areas = areas(value),
                "grid-auto-rows" => grid.auto_rows = parse_track(word, context),
                "grid-auto-columns" => grid.auto_columns = parse_track(word, context),
                "grid-auto-flow" => grid.by_column = word.contains("column"),
                _ => {
                    let (rows, columns) = value.split_once('/').unwrap_or((value, "none"));
                    if rows.contains(['"', '\'']) {
                        grid.areas = areas(rows);
                        // The size behind each row of names.
                        grid.rows = Tracks { list: rows.split(['"', '\'']).skip(2).step_by(2).map(|size| parse_track(size.trim(), context).unwrap_or(Track { min: Size::Auto, max: Size::Auto, fr: 0 })).collect(), ..Tracks::default() };
                    } else { grid.rows = parse_tracks(rows.trim(), context); }
                    grid.columns = parse_tracks(columns.trim(), context);
                }
            }
            style.grid = Some(Rc::new(grid));
        }
        "grid-row" | "grid-column" | "grid-area" | "grid-row-start" | "grid-row-end" | "grid-column-start" | "grid-column-end" => {
            let mut place = style.place.as_deref().cloned().unwrap_or_default();
            let parts: Vec<Line> = value.split('/').map(|part| parse_line(part.trim())).collect();
            let end = |index: usize, start: &Line| parts.get(index).cloned().unwrap_or_else(|| if let Line::Named(_) = start { start.clone() } else { Line::Auto });
            match property {
                "grid-row" => { place[0] = parts[0].clone(); place[1] = end(1, &parts[0]); }
                "grid-column" => { place[2] = parts[0].clone(); place[3] = end(1, &parts[0]); }
                "grid-area" => { place[0] = parts[0].clone(); place[2] = end(1, &parts[0]); place[1] = end(2, &parts[0]); place[3] = end(3, &place[2].clone()); }
                "grid-row-start" => place[0] = parts[0].clone(), "grid-row-end" => place[1] = parts[0].clone(),
                "grid-column-start" => place[2] = parts[0].clone(), _ => place[3] = parts[0].clone(),
            }
            style.place = Some(Rc::new(place));
        }
        "object-fit" => style.object_fit = match word { "contain" => ObjectFit::Contain, "cover" => ObjectFit::Cover, "none" => ObjectFit::None, "scale-down" => ObjectFit::ScaleDown, _ => ObjectFit::Fill },
        "content" => style.content = if matches!(word, "none" | "normal") { None } else { Some(Rc::new(parse_content(value))) },
        _ => {}
    }
}

fn parse_content(value: &str) -> Vec<Content> {
    words(value).into_iter().take_while(|word| *word != "/").filter_map(|word| {
        if let Some(inner) = word.strip_prefix("attr(") { return Some(Content::Attr(inner.trim_end_matches(')').trim().to_string())); }
        if word.starts_with("url(") { return parse_url(word).map(Content::Url); }
        if let Some(inner) = word.strip_prefix("counter(") { return Some(Content::Counter(inner.trim_end_matches(')').trim().to_string())); }
        match word { "open-quote" => return Some(Content::Text("\u{201C}".to_string())), "close-quote" => return Some(Content::Text("\u{201D}".to_string())), _ => {} }
        let quote = word.chars().next().filter(|ch| matches!(ch, '"' | '\''))?;
        // The text after a slash is for screen readers.
        let inner = word[1..].split('/').next().unwrap_or("").trim_end();
        let inner = if inner.ends_with(quote) { inner } else { &word[1..] };
        Some(Content::Text(unescape(&inner[..inner.len().checked_sub(1)?])))
    }).collect()
}

/// Resolve `\2014` and `\"` in a CSS string.
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' { out.push(ch); continue; }
        let mut code = 0;
        let mut digits = 0;
        while let Some(value) = chars.peek().and_then(|ch| ch.to_digit(16)).filter(|_| digits < 6) { code = code * 16 + value; digits += 1; chars.next(); }
        if digits == 0 { if let Some(next) = chars.next() { out.push(next); } continue; }
        if chars.peek() == Some(&' ') { chars.next(); }
        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
    }
    out
}

/// Replace every `var()`; `None` when one has neither a value nor a fallback.
fn substitute(value: &str, vars: &BTreeMap<String, String>, depth: u8) -> Option<String> {
    if depth > 12 { return None; }
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find("var(") {
        out.push_str(&rest[..at]);
        let mut end = at + 3;
        let inner = bracketed(rest, &mut end)?;
        let (name, fallback) = match inner.split_once(',') { Some((name, fallback)) => (name.trim(), Some(fallback)), None => (inner.trim(), None) };
        let found = vars.get(name).and_then(|value| if value.contains("var(") { substitute(value, vars, depth + 1) } else { Some(value.clone()) });
        out.push_str(&match (found, fallback) { (Some(value), _) => value, (None, Some(fallback)) => substitute(fallback.trim(), vars, depth + 1)?, (None, None) => return None });
        rest = &rest[end..];
        if out.len() > 64 * 1024 { return None; }
    }
    out.push_str(rest);
    Some(out)
}

// ---------------------------------------------------------------------------
// Cascade
// ---------------------------------------------------------------------------

/// What a page looks like before its own rules.
const AGENT: &str = "
html,address,article,aside,blockquote,body,center,dd,details,dialog,dir,div,dl,dt,fieldset,figcaption,figure,footer,form,h1,h2,h3,h4,h5,h6,header,hgroup,hr,legend,main,menu,nav,ol,p,pre,search,section,summary,ul,optgroup,option{display:block}
head,script,style,title,meta,link,base,template,noscript,param,source,track,area,datalist,dialog:not([open]),[hidden]:not([hidden=until-found]),input[type=hidden],rp,col,colgroup,noframes,audio:not([controls]){display:none}
body{margin:8px}
p,dl,blockquote,figure,ul,ol,menu,dir,pre{margin-top:1em;margin-bottom:1em}
blockquote,figure{margin-left:40px;margin-right:40px}
ul ul,ul ol,ol ul,ol ol,li ul,li ol{margin-top:0;margin-bottom:0}
ul,ol,menu,dir{padding-left:40px} dd{margin-left:40px} li{display:list-item}
ol{list-style-type:decimal} ul ul,ol ul{list-style-type:circle} ul ul ul,ol ul ul,ol ol ul,ul ol ul{list-style-type:square}
h1{font-size:2em;margin:.67em 0;font-weight:700} h2{font-size:1.5em;margin:.83em 0;font-weight:700} h3{font-size:1.17em;margin:1em 0;font-weight:700}
h4{margin:1.33em 0;font-weight:700} h5{font-size:.83em;margin:1.67em 0;font-weight:700} h6{font-size:.67em;margin:2.33em 0;font-weight:700}
b,strong{font-weight:bolder} th{font-weight:700;text-align:center} i,em,cite,var,dfn,address{font-style:italic}
pre,code,kbd,samp,tt{font-family:monospace;font-size:13px} pre{white-space:pre} pre code,pre kbd,pre samp,code code{font-size:inherit}
small{font-size:smaller} big{font-size:larger} sub{vertical-align:sub;font-size:smaller} sup{vertical-align:super;font-size:smaller}
u,ins{text-decoration:underline} s,strike,del{text-decoration:line-through} center{text-align:center} mark{background:yellow;color:black}
a[href]{color:#0000ee;text-decoration:underline} nobr{white-space:nowrap} q::before{content:open-quote} q::after{content:close-quote}
abbr[title]{text-decoration:underline} hr{border:1px solid #808080;margin:.5em auto;color:gray;height:0;box-sizing:content-box;overflow:hidden}
table{display:table;border-spacing:2px;box-sizing:border-box;text-indent:0;text-align:left} thead,tbody,tfoot{display:table-row-group;vertical-align:middle} tr{display:table-row}
td,th{display:table-cell;padding:1px;vertical-align:middle} caption{display:table-caption;text-align:center}
fieldset{margin:0 2px;padding:.35em .75em .625em;border:2px solid #c0c0c0} legend{padding:0 2px} dialog{position:absolute;left:0;right:0;margin:auto;border:2px solid;padding:1em;background:white;color:black;width:fit-content}
img,video,canvas,svg,iframe,object,embed,input,select,textarea,button,meter,progress,audio{display:inline-block}
svg{overflow:hidden} iframe{border:2px solid #c0c0c0;width:300px;height:150px} audio{width:300px;height:40px}
input,select,textarea,button{font:400 13.3333px sans-serif;letter-spacing:normal;text-transform:none;text-indent:0;color:black;text-align:left;box-sizing:border-box}
input,textarea{border:1px solid #767676;background:white;padding:1px 2px;border-radius:2px} input{overflow:hidden;white-space:pre;height:auto}
textarea{font-family:monospace;white-space:pre-wrap;overflow:auto;padding:2px}
select{border:1px solid #767676;background:white;border-radius:3px;padding:1px 4px;white-space:pre;height:19px}
button,input[type=submit],input[type=button],input[type=reset]{border:1px solid #767676;background:#efefef;border-radius:3px;padding:1px 6px;text-align:center;white-space:pre} button{white-space:normal}
input[type=submit],input[type=button],input[type=reset],input[type=file]{overflow:visible}
input[type=checkbox],input[type=radio]{width:13px;height:13px;margin:3px 3px 0 4px;border:1px solid #767676;border-radius:2px;padding:0} input[type=radio]{border-radius:50%}
input[type=range]{border:0;background:transparent;width:129px;height:16px;padding:0;margin:2px} input[type=color]{width:50px;height:27px} input[type=image]{border:0;padding:0;background:transparent}
input:focus,textarea:focus,select:focus{outline:2px solid #101010} button:focus{outline:2px solid #101010}
progress,meter{width:160px;height:16px;border-radius:8px;background:#e0e0e0;overflow:hidden;vertical-align:-3px}
::placeholder{color:#757575} input:disabled,button:disabled,select:disabled,textarea:disabled{color:#8a8a8a}
summary{display:list-item;list-style:disc inside} details:not([open])>:not(summary){display:none} ruby>rt{font-size:50%}
";

/// The rules of a page, indexed for matching.
#[derive(Default)]
pub struct Cascade {
    rules: Vec<Rule>,
    /// Rules before this index come from the browser itself.
    agent: usize,
    by_id: BTreeMap<String, Vec<u32>>,
    by_class: BTreeMap<String, Vec<u32>>,
    by_tag: BTreeMap<String, Vec<u32>>,
    other: Vec<u32>,
    initial: Vec<(String, String)>,
    pub media: Media,
}

/// Styles of a document, one entry per node.
pub struct Styles {
    pub nodes: Vec<Option<Rc<Style>>>,
    pub before: BTreeMap<usize, Rc<Style>>,
    pub after: BTreeMap<usize, Rc<Style>>,
}

impl Cascade {
    pub fn new(sheets: &[&str], media: Media) -> Self {
        let mut cascade = Cascade { media, ..Default::default() };
        cascade.rules = parse_stylesheet_for(AGENT, 0, media).rules;
        cascade.agent = cascade.rules.len();
        for sheet in sheets {
            let order = cascade.rules.last().map_or(0, |rule| rule.order + 1);
            let mut parsed = parse_stylesheet_for(sheet, order, media);
            cascade.rules.append(&mut parsed.rules);
            cascade.initial.append(&mut parsed.initial);
        }
        for (index, rule) in cascade.rules.iter().enumerate() {
            let Some((_, last)) = rule.selector.parts.last() else { continue; };
            let list = if let Some(id) = &last.id { cascade.by_id.entry(id.clone()).or_default() }
                else if let Some(class) = last.classes.first() { cascade.by_class.entry(class.clone()).or_default() }
                else if let Some(tag) = &last.tag { cascade.by_tag.entry(tag.clone()).or_default() }
                else { &mut cascade.other };
            list.push(index as u32);
        }
        cascade
    }

    /// `Cascade` for the style sheets of a document. The text of a fetched
    /// sheet stands inside its `<link>` element, so the order is right.
    pub fn of(doc: &Document, media: Media) -> Self {
        let sheets: Vec<String> = doc.nodes.iter().enumerate().filter(|(_, node)| node.is_element && !node.children.is_empty() && matches!(node.tag.as_str(), "style" | "link"))
            .filter(|(index, _)| doc.attr(*index, "media").is_none_or(|query| media_matches(query, media)))
            .map(|(index, _)| doc.text_content(index)).collect();
        Self::new(&sheets.iter().map(String::as_str).collect::<Vec<_>>(), media)
    }

    /// True when some rule depends on where the pointer is.
    pub fn uses_hover(&self) -> bool {
        self.rules.iter().any(|rule| rule.selector.parts.iter().any(|(_, part)| part.pseudos.contains(&Pseudo::Hover)))
    }

    pub fn styles(&self, doc: &Document, pointer: Pointer) -> Styles {
        let mut styles = Styles { nodes: vec![None; doc.nodes.len()], before: BTreeMap::new(), after: BTreeMap::new() };
        let root = Style { display: Display::Block, vars: Rc::new(self.initial.iter().cloned().collect()), ..Style::initial() };
        let mut root_size = root.font_size;
        // A stack instead of recursion: the DOM can be deep, the kernel stack is not.
        let root = Rc::new(root);
        styles.nodes[doc.root] = Some(root.clone());
        let mut open: Vec<(usize, Rc<Style>)> = doc.nodes[doc.root].children.iter().rev().map(|child| (*child, root.clone())).collect();
        while let Some((node, parent)) = open.pop() {
            if !doc.nodes[node].is_element { continue; }
            let (own, before, after) = self.element(doc, node, &parent, root_size, pointer);
            if doc.nodes[node].tag == "html" { root_size = own.font_size; }
            let own = Rc::new(own);
            if own.display != Display::None {
                if let Some(style) = before { styles.before.insert(node, Rc::new(style)); }
                if let Some(style) = after { styles.after.insert(node, Rc::new(style)); }
                open.extend(doc.nodes[node].children.iter().rev().map(|child| (*child, own.clone())));
            }
            styles.nodes[node] = Some(own);
        }
        styles
    }

    fn element(&self, doc: &Document, node: usize, parent: &Style, root_size: i32, pointer: Pointer) -> (Style, Option<Style>, Option<Style>) {
        let entry = &doc.nodes[node];
        let mut found: Vec<&Rule> = Vec::new();
        let (mut before, mut after): (Vec<&Rule>, Vec<&Rule>) = (Vec::new(), Vec::new());
        let mut agent = 0;
        let mut look = |list: Option<&Vec<u32>>| for index in list.into_iter().flatten() {
            let rule = &self.rules[*index as usize];
            if !rule.selector.matches_with(doc, node, pointer) { continue; }
            match rule.selector.element {
                None => { found.push(rule); if (*index as usize) < self.agent { agent += 1; } }
                Some(PseudoElement::Before) => before.push(rule),
                Some(PseudoElement::After) => after.push(rule),
                _ => {}
            }
        };
        if let Some(id) = doc.attr(node, "id") { look(self.by_id.get(id)); }
        if let Some(classes) = doc.attr(node, "class") {
            let list: Vec<&str> = classes.split_ascii_whitespace().collect();
            for (index, class) in list.iter().enumerate() { if !list[..index].contains(class) { look(self.by_class.get(*class)); } }
        }
        look(self.by_tag.get(&entry.tag));
        look(Some(&self.other));
        let last_agent = self.agent.checked_sub(1).map_or(0, |last| self.rules[last].order);
        let sort = |list: &mut Vec<&Rule>| list.sort_by_key(|rule| (rule.order > last_agent, rule.selector.specificity(), rule.order));
        sort(&mut found);
        let inline = doc.attr(node, "style").map(parse_declarations).unwrap_or_default();
        let hints = presentation(doc, node);
        let mut list: Vec<&Declaration> = Vec::new();
        for rule in &found[..agent] { list.extend(rule.declarations.iter().filter(|item| !item.important)); }
        list.extend(hints.iter());
        for rule in &found[agent..] { list.extend(rule.declarations.iter().filter(|item| !item.important)); }
        list.extend(inline.iter().filter(|item| !item.important));
        for rule in &found[agent..] { list.extend(rule.declarations.iter().filter(|item| item.important)); }
        list.extend(inline.iter().filter(|item| item.important));
        let mut style = self.compute(&list, parent, root_size);
        if parent.display != Display::None { blockify(&mut style, parent); }
        let mut pseudo = |rules: &mut Vec<&Rule>| {
            if rules.is_empty() || style.display == Display::None { return None; }
            sort(rules);
            let mut list: Vec<&Declaration> = Vec::new();
            for important in [false, true] { for rule in rules.iter() { list.extend(rule.declarations.iter().filter(|item| item.important == important)); } }
            let mut own = self.compute(&list, &style, root_size);
            own.content.as_ref()?;
            blockify(&mut own, &style);
            if own.display == Display::None { None } else { Some(own) }
        };
        let (before, after) = (pseudo(&mut before), pseudo(&mut after));
        (style, before, after)
    }

    fn compute(&self, list: &[&Declaration], parent: &Style, root_size: i32) -> Style {
        let mut style = Style::inherit_from(parent);
        // Custom properties come first: every other value may use them.
        let changed = |item: &&&Declaration| item.property.starts_with("--") && parent.vars.get(&item.property) != Some(&item.value);
        if list.iter().any(|item| changed(&item)) {
            let mut vars = (*parent.vars).clone();
            for item in list.iter().filter(|item| item.property.starts_with("--")) {
                match item.value.as_str() { "initial" => { vars.remove(&item.property); } "inherit" | "unset" => {} value => { vars.insert(item.property.clone(), value.to_string()); } }
            }
            // A value that names other properties means their values here.
            let open: Vec<String> = vars.iter().filter(|(_, value)| value.contains("var(")).map(|(name, _)| name.clone()).collect();
            for name in open { match substitute(&vars[&name].clone(), &vars, 0) { Some(value) => { vars.insert(name, value); } None => { vars.remove(&name); } } }
            style.vars = Rc::new(vars);
        }
        let mut context = Context { font_size: parent.font_size, root_size, media: self.media };
        // Then the font size and the colour, which units and `currentColor` need.
        for pass in 0..2 {
            for item in list {
                let property = item.property.as_str();
                if property.starts_with("--") || (pass == 0) != matches!(property, "font" | "font-size" | "color" | "all") { continue; }
                if item.value.contains("var(") {
                    let vars = style.vars.clone();
                    if let Some(value) = substitute(&item.value, &vars, 0) { apply(&mut style, parent, &context, property, value.trim()); }
                } else { apply(&mut style, parent, &context, property, &item.value); }
            }
            context.font_size = style.font_size;
        }
        style
    }
}

/// Floats, absolute boxes and flex items are blocks whatever `display` says.
fn blockify(style: &mut Style, parent: &Style) {
    let item = matches!(parent.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid);
    if style.float != Float::None || style.out_of_flow() || item {
        style.display = match style.display {
            Display::Inline | Display::InlineBlock | Display::Cell | Display::Row | Display::RowGroup | Display::Caption => Display::Block,
            Display::InlineFlex => Display::Flex, Display::InlineGrid => Display::Grid, Display::InlineTable => Display::Table,
            display => display,
        };
        if style.out_of_flow() || item { style.float = Float::None; }
    }
}

/// Old HTML attributes that stand for a declaration.
fn presentation(doc: &Document, node: usize) -> Vec<Declaration> {
    let entry = &doc.nodes[node];
    let mut out = Vec::new();
    let mut add = |property: &str, value: String| out.push(Declaration { property: property.to_string(), value, important: false });
    let dimension = |value: &str| { let value = value.trim(); number(value).map(|(size, rest)| if rest.starts_with('%') { alloc::format!("{}%", size) } else { alloc::format!("{}px", size) }) };
    let table = matches!(entry.tag.as_str(), "table" | "td" | "th" | "tr" | "tbody" | "thead" | "col");
    let sized = table || matches!(entry.tag.as_str(), "img" | "video" | "canvas" | "iframe" | "embed" | "object" | "hr" | "svg");
    for (name, value) in &entry.attrs {
        match name.as_str() {
            "width" | "height" if sized => if let Some(value) = dimension(value) { add(name, value); },
            "fill" | "stroke" | "stroke-width" | "opacity" => add(name, value.clone()),
            "bgcolor" => add("background-color", if value.starts_with('#') || parse_color(value, 0).is_some() { value.clone() } else { alloc::format!("#{}", value) }),
            "background" if table || entry.tag == "body" => add("background-image", alloc::format!("url({})", value)),
            "text" if entry.tag == "body" => add("color", value.clone()),
            "color" if entry.tag == "font" => add("color", value.clone()),
            "face" if entry.tag == "font" => add("font-family", value.clone()),
            "size" if entry.tag == "font" => {
                let size = match value.trim().parse::<i32>() { Ok(size) if value.starts_with(['+', '-']) => 3 + size, Ok(size) => size, Err(_) => 3 };
                add("font-size", ["10px", "13px", "16px", "18px", "24px", "32px", "48px"][(size.clamp(1, 7) - 1) as usize].to_string());
            }
            "align" => match (entry.tag.as_str(), value.to_ascii_lowercase().as_str()) {
                ("table", "center") => { add("margin-left", "auto".to_string()); add("margin-right", "auto".to_string()); }
                ("img" | "table", side @ ("left" | "right")) => add("float", side.to_string()),
                ("img", side) => add("vertical-align", side.to_string()),
                (_, side) => add("text-align", side.to_string()),
            },
            "valign" => add("vertical-align", value.to_ascii_lowercase()),
            "nowrap" => add("white-space", "nowrap".to_string()),
            "border" if entry.tag == "table" => { let width = value.trim().parse::<i32>().unwrap_or(1); if width > 0 { add("border", alloc::format!("{}px solid #808080", width)); } }
            "border" if entry.tag == "img" => if let Some(value) = dimension(value) { add("border", alloc::format!("{} solid", value)); },
            "cellspacing" => if let Some(value) = dimension(value) { add("border-spacing", value); },
            "hspace" => if let Some(value) = dimension(value) { add("margin-left", value.clone()); add("margin-right", value); },
            "vspace" => if let Some(value) = dimension(value) { add("margin-top", value.clone()); add("margin-bottom", value); },
            "type" if matches!(entry.tag.as_str(), "ol" | "ul" | "li") => add("list-style-type", match value.as_str() { "a" => "lower-alpha", "A" => "upper-alpha", "i" => "lower-roman", "I" => "upper-roman", "1" => "decimal", other => other }.to_string()),
            _ => {}
        }
    }
    if matches!(entry.tag.as_str(), "img" | "video" | "canvas") {
        let value = |name: &str| doc.attr(node, name).and_then(|value| value.trim().parse::<i32>().ok()).filter(|value| *value > 0);
        if let (Some(width), Some(height)) = (value("width"), value("height")) { add("aspect-ratio", alloc::format!("{} / {}", width, height)); }
    }
    if matches!(entry.tag.as_str(), "td" | "th") {
        let mut up = entry.parent;
        while let Some(at) = up {
            if doc.nodes[at].tag == "table" {
                if let Some(padding) = doc.attr(at, "cellpadding").and_then(dimension) { add("padding", padding); }
                if doc.attr(at, "border").is_some_and(|value| value.trim() != "0") { add("border", "1px solid #808080".to_string()); }
                break;
            }
            up = doc.nodes[at].parent;
        }
    }
    out
}

/// Styles of a document with its own `<style>` elements.
pub fn compute_styles(doc: &Document, media: Media) -> Styles { Cascade::of(doc, media).styles(doc, Pointer::default()) }
