//! Small backtracking regular-expression engine (no_std, no external crates).
//!
//! Supports literals, `.`, `*`, `+`, `?`, `{m,n}`, character classes,
//! `^`/`$`, `\d \w \s` (and negations), groups, non-capturing groups and
//! alternation. Flags: `i` (ASCII case fold), `g` (global, used by callers),
//! `m` (multiline anchors) and `s` (dot matches newline).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct Regex {
    pub pattern: String,
    pub flags: String,
    root: Node,
    groups: usize,
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: alloc::boxed::Box<Node>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Literal(char),
    Class(CharSet),
    Any,
    Group {
        index: Option<usize>,
        node: alloc::boxed::Box<Node>,
    },
    AnchorStart,
    AnchorEnd,
}

#[derive(Clone, Debug)]
struct CharSet {
    negated: bool,
    ranges: Vec<(char, char)>,
    digits: bool,
    words: bool,
    spaces: bool,
}

impl CharSet {
    fn new() -> Self {
        CharSet {
            negated: false,
            ranges: Vec::new(),
            digits: false,
            words: false,
            spaces: false,
        }
    }

    fn matches(&self, ch: char, fold: bool) -> bool {
        let mut hit = self.digits && ch.is_ascii_digit()
            || self.words && (ch.is_ascii_alphanumeric() || ch == '_')
            || self.spaces && ch.is_ascii_whitespace();
        if !hit {
            let test = if fold {
                ch.to_ascii_lowercase()
            } else {
                ch
            };
            for &(low, high) in &self.ranges {
                let (lo, hi) = if fold {
                    (low.to_ascii_lowercase(), high.to_ascii_lowercase())
                } else {
                    (low, high)
                };
                if test >= lo && test <= hi {
                    hit = true;
                    break;
                }
            }
        }
        if self.negated {
            !hit
        } else {
            hit
        }
    }
}

#[derive(Clone, Debug)]
struct MatchState {
    end: usize,
    caps: Vec<Option<(usize, usize)>>,
}

impl Regex {
    pub fn new(pattern: &str, flags: &str) -> Result<Self, String> {
        for flag in flags.chars() {
            if !matches!(flag, 'g' | 'i' | 'm' | 's') {
                return Err(format!("invalid regex flag '{}'", flag));
            }
        }
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = RegexParser {
            chars: &chars,
            pos: 0,
            groups: 0,
        };
        let root = parser.parse_alt()?;
        if parser.pos != chars.len() {
            return Err("unexpected ')' in regex".to_string());
        }
        Ok(Regex {
            pattern: pattern.to_string(),
            flags: flags.to_string(),
            root,
            groups: parser.groups,
        })
    }

    pub fn case_insensitive(&self) -> bool {
        self.flags.contains('i')
    }

    pub fn global(&self) -> bool {
        self.flags.contains('g')
    }

    pub fn source(&self) -> &str {
        &self.pattern
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    pub fn find(&self, text: &str) -> Option<(usize, usize)> {
        self.find_from(text, 0).map(|(start, end, _)| (start, end))
    }

    pub fn find_from(&self, text: &str, from: usize) -> Option<(usize, usize, Vec<Option<String>>)> {
        let chars: Vec<char> = text.chars().collect();
        if from > chars.len() {
            return None;
        }
        let fold = self.case_insensitive();
        let mut caps = vec![None; self.groups];
        for start in from..=chars.len() {
            let mut states = Vec::new();
            self.match_node(&self.root, &chars, start, &mut caps, 0, &mut states, fold, self.dot_all());
            if let Some(state) = states.into_iter().next() {
                let mut groups = Vec::new();
                for index in 1..=self.groups {
                    let group = state
                        .caps
                        .get(index - 1)
                        .and_then(|range| *range)
                        .map(|(a, b)| chars[a..b].iter().collect::<String>());
                    groups.push(group);
                }
                return Some((start, state.end, groups));
            }
        }
        None
    }

    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut cursor = 0usize;
        while cursor <= chars.len() {
            let Some((start, end, _)) = self.find_from(text, cursor) else {
                break;
            };
            out.push((start, end));
            if end == start {
                cursor = end + 1;
            } else {
                cursor = end;
            }
        }
        out
    }

    fn multiline(&self) -> bool {
        self.flags.contains('m')
    }

    fn dot_all(&self) -> bool {
        self.flags.contains('s')
    }

    fn match_node(
        &self,
        node: &Node,
        input: &[char],
        pos: usize,
        caps: &mut [Option<(usize, usize)>],
        depth: usize,
        out: &mut Vec<MatchState>,
        fold: bool,
        dot_all: bool,
    ) {
        if depth > 64 || out.len() > 256 {
            return;
        }
        match node {
            Node::Empty => out.push(MatchState {
                end: pos,
                caps: caps.to_vec(),
            }),
            Node::Literal(ch) => {
                if let Some(&actual) = input.get(pos) {
                    let matched = if fold {
                        actual.to_ascii_lowercase() == ch.to_ascii_lowercase()
                    } else {
                        actual == *ch
                    };
                    if matched {
                        out.push(MatchState {
                            end: pos + 1,
                            caps: caps.to_vec(),
                        });
                    }
                }
            }
            Node::Class(set) => {
                if let Some(&actual) = input.get(pos) {
                    if set.matches(actual, fold) {
                        out.push(MatchState {
                            end: pos + 1,
                            caps: caps.to_vec(),
                        });
                    }
                }
            }
            Node::Any => {
                if let Some(&actual) = input.get(pos) {
                    if dot_all || actual != '\n' {
                        out.push(MatchState {
                            end: pos + 1,
                            caps: caps.to_vec(),
                        });
                    }
                }
            }
            Node::AnchorStart => {
                let ok = pos == 0
                    || (self.multiline() && pos > 0 && input.get(pos - 1) == Some(&'\n'));
                if ok {
                    out.push(MatchState {
                        end: pos,
                        caps: caps.to_vec(),
                    });
                }
            }
            Node::AnchorEnd => {
                let ok = pos == input.len()
                    || (self.multiline() && input.get(pos) == Some(&'\n'));
                if ok {
                    out.push(MatchState {
                        end: pos,
                        caps: caps.to_vec(),
                    });
                }
            }
            Node::Seq(nodes) => {
                let mut states = vec![MatchState {
                    end: pos,
                    caps: caps.to_vec(),
                }];
                for child in nodes {
                    let mut next = Vec::new();
                    for state in states {
                        let mut child_caps = state.caps.clone();
                        let mut child_out = Vec::new();
                        self.match_node(
                            child,
                            input,
                            state.end,
                            &mut child_caps,
                            depth + 1,
                            &mut child_out,
                            fold,
                            dot_all,
                        );
                        for found in child_out {
                            if next.len() >= 256 {
                                break;
                            }
                            next.push(found);
                        }
                    }
                    states = next;
                    if states.is_empty() {
                        break;
                    }
                }
                out.extend(states);
            }
            Node::Alt(branches) => {
                for branch in branches {
                    self.match_node(branch, input, pos, caps, depth + 1, out, fold, dot_all);
                    if out.len() > 256 {
                        break;
                    }
                }
            }
            Node::Group { index, node } => {
                let mut inner = Vec::new();
                self.match_node(node, input, pos, caps, depth + 1, &mut inner, fold, dot_all);
                for mut state in inner {
                    if let Some(group) = index {
                        if *group > 0 && *group <= state.caps.len() {
                            state.caps[*group - 1] = Some((pos, state.end));
                        }
                    }
                    out.push(state);
                }
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => {
                let mut results: Vec<(usize, Vec<Option<(usize, usize)>>, usize)> = Vec::new();
                self.repeat_collect(
                    node,
                    input,
                    pos,
                    caps,
                    0,
                    *min,
                    *max,
                    *greedy,
                    depth,
                    &mut results,
                    fold,
                    dot_all,
                );
                if !*greedy {
                    results.reverse();
                }
                for (end, caps_out, _) in results.into_iter().take(128) {
                    out.push(MatchState {
                        end,
                        caps: caps_out,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat_collect(
        &self,
        node: &Node,
        input: &[char],
        pos: usize,
        caps: &[Option<(usize, usize)>],
        count: usize,
        min: usize,
        max: Option<usize>,
        greedy: bool,
        depth: usize,
        out: &mut Vec<(usize, Vec<Option<(usize, usize)>>, usize)>,
        fold: bool,
        dot_all: bool,
    ) {
        if out.len() > 256 || depth > 64 {
            return;
        }
        let can_more = max.map(|limit| count < limit).unwrap_or(true);
        if !greedy && count >= min {
            out.push((pos, caps.to_vec(), count));
        }
        if can_more {
            let mut next = Vec::new();
            self.match_node(node, input, pos, &mut caps.to_vec(), depth + 1, &mut next, fold, dot_all);
            for state in next.into_iter().take(64) {
                if state.end == pos && count >= min {
                    continue;
                }
                self.repeat_collect(
                    node,
                    input,
                    state.end,
                    &state.caps,
                    count + 1,
                    min,
                    max,
                    greedy,
                    depth + 1,
                    out,
                    fold,
                    dot_all,
                );
            }
        }
        if greedy && count >= min {
            out.push((pos, caps.to_vec(), count));
        }
    }
}

struct RegexParser<'a> {
    chars: &'a [char],
    pos: usize,
    groups: usize,
}

impl<'a> RegexParser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn take(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse_alt(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.remove(0))
        } else {
            Ok(Node::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Node, String> {
        let mut nodes = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            let mut node = atom;
            if let Some(q) = self.peek() {
                if matches!(q, '*' | '+' | '?' | '{') {
                    node = self.parse_quantifier(node)?;
                }
            }
            nodes.push(node);
        }
        match nodes.len() {
            0 => Ok(Node::Empty),
            1 => Ok(nodes.remove(0)),
            _ => Ok(Node::Seq(nodes)),
        }
    }

    fn parse_quantifier(&mut self, node: Node) -> Result<Node, String> {
        let (min, max) = match self.take() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let start = self.pos;
                let mut digits = String::new();
                while let Some(ch) = self.peek() {
                    if ch.is_ascii_digit() {
                        digits.push(ch);
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if digits.is_empty() {
                    self.pos = start;
                    return Ok(node);
                }
                let min: usize = digits.parse().unwrap_or(0);
                let max = match self.peek() {
                    Some('}') => {
                        self.pos += 1;
                        Some(min)
                    }
                    Some(',') => {
                        self.pos += 1;
                        let mut upper = String::new();
                        while let Some(ch) = self.peek() {
                            if ch.is_ascii_digit() {
                                upper.push(ch);
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        if self.take() != Some('}') {
                            return Err("unterminated regex quantifier".to_string());
                        }
                        if upper.is_empty() {
                            None
                        } else {
                            Some(upper.parse::<usize>().map_err(|_| "bad regex quantifier")?)
                        }
                    }
                    _ => {
                        self.pos = start;
                        return Ok(node);
                    }
                };
                (min, max)
            }
            _ => return Ok(node),
        };
        let greedy = if self.peek() == Some('?') {
            self.pos += 1;
            false
        } else {
            true
        };
        Ok(Node::Repeat {
            node: alloc::boxed::Box::new(node),
            min,
            max,
            greedy,
        })
    }

    fn parse_atom(&mut self) -> Result<Node, String> {
        let ch = self.take().ok_or_else(|| "unexpected end of regex".to_string())?;
        match ch {
            '.' => Ok(Node::Any),
            '^' => Ok(Node::AnchorStart),
            '$' => Ok(Node::AnchorEnd),
            '(' => {
                let index = if self.peek() == Some('?') {
                    self.pos += 1;
                    match self.take() {
                        Some(':') => None,
                        Some('=') | Some('!') => {
                            // Lookahead is not supported; parse and ignore safely as group.
                            None
                        }
                        _ => return Err("unsupported regex group".to_string()),
                    }
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                let inner = self.parse_alt()?;
                if self.take() != Some(')') {
                    return Err("unterminated regex group".to_string());
                }
                Ok(Node::Group {
                    index,
                    node: alloc::boxed::Box::new(inner),
                })
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            _ => Ok(Node::Literal(ch)),
        }
    }

    fn parse_escape(&mut self) -> Result<Node, String> {
        let Some(ch) = self.take() else {
            return Err("unterminated regex escape".to_string());
        };
        let mut set = CharSet::new();
        match ch {
            'd' => {
                set.digits = true;
                return Ok(Node::Class(set));
            }
            'D' => {
                set.digits = true;
                set.negated = true;
                return Ok(Node::Class(set));
            }
            'w' => {
                set.words = true;
                return Ok(Node::Class(set));
            }
            'W' => {
                set.words = true;
                set.negated = true;
                return Ok(Node::Class(set));
            }
            's' => {
                set.spaces = true;
                return Ok(Node::Class(set));
            }
            'S' => {
                set.spaces = true;
                set.negated = true;
                return Ok(Node::Class(set));
            }
            'n' => Ok(Node::Literal('\n')),
            'r' => Ok(Node::Literal('\r')),
            't' => Ok(Node::Literal('\t')),
            other => Ok(Node::Literal(other)),
        }
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let mut set = CharSet::new();
        if self.peek() == Some('^') {
            set.negated = true;
            self.pos += 1;
        }
        let mut first = true;
        while let Some(ch) = self.peek() {
            if ch == ']' && !first {
                self.pos += 1;
                return Ok(Node::Class(set));
            }
            first = false;
            self.pos += 1;
            let low = if ch == '\\' {
                match self.take() {
                    Some('d') => {
                        set.digits = true;
                        continue;
                    }
                    Some('D') => {
                        set.digits = true;
                        // A single negated class member is approximated by a full negated set.
                        set.negated = true;
                        continue;
                    }
                    Some('w') => {
                        set.words = true;
                        continue;
                    }
                    Some('s') => {
                        set.spaces = true;
                        continue;
                    }
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some(other) => other,
                    None => return Err("unterminated regex class".to_string()),
                }
            } else {
                ch
            };
            if self.peek() == Some('-')
                && self.chars.get(self.pos + 1).copied() != Some(']')
                && self.chars.get(self.pos + 1).is_some()
            {
                self.pos += 1;
                let mut high = self.take().ok_or_else(|| "bad regex range".to_string())?;
                if high == '\\' {
                    high = self.take().ok_or_else(|| "bad regex range".to_string())?;
                }
                if low <= high {
                    set.ranges.push((low, high));
                }
            } else {
                set.ranges.push((low, low));
            }
        }
        Err("unterminated regex class".to_string())
    }
}
