//! A forgiving HTML parser that builds a small DOM arena for CSS and layout.
//!
//! It is not a full HTML5 tree builder. It handles the tags a real page uses
//! for structure and text, void elements, raw `<style>`/`<script>`/`<title>`
//! content, comments, entities and mismatched end tags without failing.

use super::text;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const MAX_NODES: usize = 60_000;

#[derive(Clone, Debug)]
pub struct Node {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub is_element: bool,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub nodes: Vec<Node>,
    pub root: usize,
    /// Counts every change, so a layout knows when it is out of date.
    pub version: u64,
    /// Counts changes to style sheets.
    pub sheets: u64,
    /// Counts changes inside inline SVG pictures.
    pub art: u64,
}

impl Document {
    pub fn attr(&self, node: usize, name: &str) -> Option<&str> {
        self.nodes
            .get(node)?
            .attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn find_tag(&self, tag: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| node.is_element && node.tag.eq_ignore_ascii_case(tag))
    }

    pub fn text_content(&self, node: usize) -> String {
        let mut out = String::new();
        self.collect_text(node, &mut out);
        out
    }

    fn collect_text(&self, node: usize, out: &mut String) {
        let Some(entry) = self.nodes.get(node) else {
            return;
        };
        if !entry.is_element {
            out.push_str(&entry.text);
            return;
        }
        for &child in &entry.children {
            self.collect_text(child, out);
        }
    }

    pub fn title(&self) -> Option<String> {
        let node = self.find_tag("title")?;
        let raw = self.text_content(node);
        let clean = raw.trim();
        if clean.is_empty() {
            None
        } else {
            Some(clean.chars().take(64).collect())
        }
    }

    pub fn style_texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.is_element && node.tag == "style" {
                out.push(self.text_content(index));
            }
        }
        out
    }

    /// `(src, alt)` for every `<img>` in document order.
    pub fn image_sources(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.is_element && node.tag == "img" {
                let src = self.attr(index, "src").unwrap_or("").trim().to_string();
                let alt = self.attr(index, "alt").unwrap_or("").trim().to_string();
                if !src.is_empty() {
                    out.push((src, alt));
                }
            }
        }
        out
    }

    /// Create an empty element node. Returns `None` at the node budget.
    pub fn create_element(&mut self, tag: &str) -> Option<usize> {
        if self.nodes.len() >= MAX_NODES || tag.is_empty() {
            return None;
        }
        let tag = tag.to_ascii_lowercase();
        let index = self.nodes.len();
        self.nodes.push(Node {
            tag,
            attrs: Vec::new(),
            text: String::new(),
            parent: None,
            children: Vec::new(),
            is_element: true,
        });
        Some(index)
    }

    /// Create a text node. Returns `None` at the node budget.
    pub fn create_text(&mut self, text: &str) -> Option<usize> {
        if self.nodes.len() >= MAX_NODES {
            return None;
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            tag: "#text".to_string(),
            attrs: Vec::new(),
            text: text.to_string(),
            parent: None,
            children: Vec::new(),
            is_element: false,
        });
        Some(index)
    }

    pub fn create_fragment(&mut self) -> Option<usize> {
        if self.nodes.len() >= MAX_NODES { return None; }
        let index = self.nodes.len();
        self.nodes.push(Node { tag: "#fragment".to_string(), attrs: Vec::new(), text: String::new(), parent: None, children: Vec::new(), is_element: true });
        Some(index)
    }

    /// Note a change at `node`; what it means depends on what is around it.
    fn touch(&mut self, node: usize) {
        self.version += 1;
        let mut at = Some(node);
        for _ in 0..512 {
            let Some(index) = at else { break; };
            let Some(entry) = self.nodes.get(index) else { break; };
            match entry.tag.as_str() {
                "style" | "link" => self.sheets += 1,
                "svg" => self.art += 1,
                _ => {}
            }
            at = entry.parent;
        }
    }

    /// Note a change of the whole subtree at `node`.
    fn touch_tree(&mut self, node: usize) {
        self.touch(node);
        let mut open: Vec<usize> = self.nodes.get(node).map(|entry| entry.children.clone()).unwrap_or_default();
        while let Some(index) = open.pop() {
            let entry = &self.nodes[index];
            match entry.tag.as_str() { "style" | "link" => self.sheets += 1, "svg" => self.art += 1, _ => {} }
            open.extend_from_slice(&entry.children);
        }
    }

    /// Detach a child from its current parent. Returns the old parent.
    fn detach(&mut self, child: usize) -> Option<usize> {
        let parent = self.nodes.get(child)?.parent?;
        if let Some(parent_node) = self.nodes.get_mut(parent) {
            if let Some(index) = parent_node.children.iter().position(|&c| c == child) {
                parent_node.children.remove(index);
            }
        }
        self.nodes[child].parent = None;
        Some(parent)
    }

    /// Append `child` under `parent`, detaching it from any old parent first.
    /// A document fragment moves its children, not itself. Refuses invalid
    /// indices, self-parenting and ancestor cycles.
    pub fn append_child(&mut self, parent: usize, child: usize) -> bool {
        if parent >= self.nodes.len()
            || child >= self.nodes.len()
            || parent == child
            || !self.nodes[parent].is_element
            || child == self.root
        {
            return false;
        }
        if self.nodes[child].tag == "#fragment" {
            if self.nodes[child].is_element {
                let pieces: Vec<usize> = self.nodes[child].children.clone();
                for piece in pieces {
                    if !self.append_child(parent, piece) {
                        return false;
                    }
                }
                return true;
            }
        }
        let mut walk = Some(parent);
        while let Some(node) = walk {
            if node == child {
                return false;
            }
            walk = self.nodes[node].parent;
        }
        if self.nodes[child].parent == Some(parent) {
            if let Some(list) = self.nodes.get_mut(parent) {{
                if let Some(index) = list.children.iter().position(|&c| c == child) {
                    list.children.remove(index);
                }
            }}
        } else {
            self.detach(child);
        }
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
        self.touch_tree(child);
        true
    }

    /// Insert `child` at a child index under `parent`. A fragment moves its
    /// children in order. Returns false for a cycle or missing node.
    pub fn insert_child_at(&mut self, parent: usize, index: usize, child: usize) -> bool {
        if parent >= self.nodes.len()
            || child >= self.nodes.len()
            || parent == child
            || !self.nodes[parent].is_element
            || child == self.root
        {
            return false;
        }
        if self.nodes[child].tag == "#fragment" && self.nodes[child].is_element {
            let pieces: Vec<usize> = self.nodes[child].children.clone();
            let mut offset = 0usize;
            for piece in pieces {
                let next = (index + offset).min(self.nodes[parent].children.len());
                if !self.insert_child_at(parent, next, piece) {
                    return false;
                }
                offset += 1;
            }
            return true;
        }
        let mut walk = Some(parent);
        while let Some(node) = walk {
            if node == child {
                return false;
            }
            walk = self.nodes[node].parent;
        }
        self.detach(child);
        let target = index.min(self.nodes[parent].children.len());
        self.nodes[parent].children.insert(target, child);
        self.nodes[child].parent = Some(parent);
        self.touch_tree(child);
        true
    }

    /// Replace `old` under `parent` with `new`. Returns the removed node.
    pub fn replace_child(&mut self, parent: usize, new: usize, old: usize) -> Option<usize> {
        if parent >= self.nodes.len() || old >= self.nodes.len() || new >= self.nodes.len() {
            return None;
        }
        let index = self.nodes[parent].children.iter().position(|&c| c == old)?;
        if new == old {
            return Some(old);
        }
        if !self.insert_child_at(parent, index, new) {
            return None;
        }
        let after = self.nodes[parent].children.iter().position(|&c| c == old)?;
        self.nodes[parent].children.remove(after);
        self.nodes[old].parent = None;
        Some(old)
    }

    /// Deep or shallow copy of a node without a parent.
    pub fn clone_node(&mut self, source: usize, deep: bool) -> Option<usize> {
        if source >= self.nodes.len() || self.nodes.len() >= MAX_NODES {
            return None;
        }
        let original = self.nodes[source].clone();
        let index = self.nodes.len();
        self.nodes.push(Node {
            tag: original.tag,
            attrs: original.attrs,
            text: original.text,
            parent: None,
            children: Vec::new(),
            is_element: original.is_element,
        });
        if deep {
            for child in original.children {
                let copy = self.clone_node(child, true)?;
                self.append_child(index, copy);
            }
        }
        Some(index)
    }

    pub fn has_attr(&self, node: usize, name: &str) -> bool {
        self.attr(node, name).is_some()
    }

    pub fn remove_child(&mut self, parent: usize, child: usize) -> bool {
        if parent >= self.nodes.len() || child >= self.nodes.len() {
            return false;
        }
        let Some(index) = self.nodes[parent]
            .children
            .iter()
            .position(|&c| c == child)
        else {
            return false;
        };
        self.touch_tree(child);
        self.nodes[parent].children.remove(index);
        self.nodes[child].parent = None;
        true
    }

    pub fn set_attr(&mut self, node: usize, name: &str, value: &str) {
        let Some(entry) = self.nodes.get_mut(node) else {
            return;
        };
        let name = name.to_ascii_lowercase();
        if let Some(pair) = entry.attrs.iter_mut().find(|(key, _)| key.eq_ignore_ascii_case(&name)) {
            pair.1 = value.to_string();
        } else {
            entry.attrs.push((name, value.to_string()));
        }
        self.touch(node);
    }

    pub fn remove_attr(&mut self, node: usize, name: &str) {
        if let Some(entry) = self.nodes.get_mut(node) {
            entry.attrs.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        }
        self.touch(node);
    }

    /// Replace an element's children with a single text node.
    pub fn set_text_content(&mut self, node: usize, text: &str) {
        let Some(entry) = self.nodes.get_mut(node) else {
            return;
        };
        if !entry.is_element {
            entry.text = text.to_string();
            self.touch(node);
            return;
        }
        let old = core::mem::take(&mut entry.children);
        for child in old {
            if let Some(child_node) = self.nodes.get_mut(child) {
                child_node.parent = None;
            }
        }
        self.touch(node);
        if text.is_empty() {
            return;
        }
        if let Some(text_node) = self.create_text(text) {
            self.append_child(node, text_node);
        }
    }

    /// Parse an HTML fragment and append its nodes under `parent`.
    pub fn parse_fragment_into(&mut self, parent: usize, fragment: &str) -> bool {
        let end = self
            .nodes
            .get(parent)
            .map(|node| node.children.len())
            .unwrap_or(0);
        self.parse_fragment_into_at(parent, end, fragment)
    }

    /// Parse an HTML fragment and insert its top-level nodes at `index`.
    pub fn parse_fragment_into_at(&mut self, parent: usize, index: usize, fragment: &str) -> bool {
        if parent >= self.nodes.len() || !self.nodes[parent].is_element {
            return false;
        }
        let parsed = parse(fragment);
        let count = parsed.nodes.len().saturating_sub(1);
        if count == 0 {
            return true;
        }
        if self.nodes.len() + count > MAX_NODES {
            return false;
        }
        let base = self.nodes.len();
        for original in parsed.nodes.iter().skip(1) {
            let mut node = original.clone();
            node.parent = None;
            node.children = Vec::new();
            self.nodes.push(node);
        }
        for (offset, original) in parsed.nodes.iter().enumerate().skip(1) {
            let mapped = base + offset - 1;
            let children: Vec<usize> = original
                .children
                .iter()
                .map(|&child| base + child - 1)
                .collect();
            let new_parent = original.parent.map(|p| if p == 0 { parent } else { base + p - 1 });
            self.nodes[mapped].children = children;
            self.nodes[mapped].parent = new_parent;
        }
        let root_children: Vec<usize> = parsed.nodes[parsed.root]
            .children
            .iter()
            .map(|&child| base + child - 1)
            .collect();
        let mut insert_at = index.min(self.nodes[parent].children.len());
        for child in root_children {
            self.nodes[parent].children.insert(insert_at, child);
            insert_at += 1;
        }
        self.touch_tree(parent);
        true
    }

    /// Serialize one node including the node itself.
    pub fn outer_html(&self, node: usize) -> String {
        let mut out = String::new();
        self.serialize_node(node, &mut out);
        out
    }

    /// All descendant elements of `root` in tree order, optionally including root.
    pub fn elements_in(&self, root: usize, include_root: bool) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = Vec::new();
        if let Some(entry) = self.nodes.get(root) {
            if include_root && entry.is_element {
                out.push(root);
            }
            for &child in entry.children.iter().rev() {
                stack.push(child);
            }
        }
        while let Some(node) = stack.pop() {
            if let Some(entry) = self.nodes.get(node) {
                if entry.is_element {
                    out.push(node);
                }
                for &child in entry.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        out
    }

    /// Serialize the children of `node` back to simple HTML (text-level innerHTML).
    pub fn inner_html(&self, node: usize) -> String {
        let mut out = String::new();
        let Some(entry) = self.nodes.get(node) else {
            return out;
        };
        for &child in &entry.children {
            self.serialize_node(child, &mut out);
        }
        out
    }

    fn serialize_node(&self, node: usize, out: &mut String) {
        let Some(entry) = self.nodes.get(node) else {
            return;
        };
        if !entry.is_element {
            for ch in entry.text.chars() {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    _ => out.push(ch),
                }
            }
            return;
        }
        out.push('<');
        out.push_str(&entry.tag);
        for (name, value) in &entry.attrs {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            for ch in value.chars() {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '"' => out.push_str("&quot;"),
                    '<' => out.push_str("&lt;"),
                    _ => out.push(ch),
                }
            }
            out.push('"');
        }
        out.push('>');
        if void_tag(&entry.tag) {
            return;
        }
        if matches!(entry.tag.as_str(), "script" | "style") {
            for &child in &entry.children {
                if let Some(child_node) = self.nodes.get(child) {
                    out.push_str(&child_node.text);
                }
            }
        } else {
            for &child in &entry.children {
                self.serialize_node(child, out);
            }
        }
        out.push_str("</");
        out.push_str(&entry.tag);
        out.push('>');
    }
}

fn void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn raw_text_tag(tag: &str) -> bool {
    matches!(tag, "style" | "script" | "title" | "textarea")
}

struct Parser<'a> {
    html: &'a str,
    bytes: &'a [u8],
    nodes: Vec<Node>,
    stack: Vec<usize>,
}

impl<'a> Parser<'a> {
    fn new(html: &'a str) -> Self {
        let root = Node {
            tag: "#document".to_string(),
            attrs: Vec::new(),
            text: String::new(),
            parent: None,
            children: Vec::new(),
            is_element: true,
        };
        Parser {
            html,
            bytes: html.as_bytes(),
            nodes: vec![root],
            stack: vec![0],
        }
    }

    fn current(&self) -> usize {
        *self.stack.last().unwrap_or(&0)
    }

    fn add_node(&mut self, mut node: Node) -> Option<usize> {
        if self.nodes.len() >= MAX_NODES {
            return None;
        }
        let parent = self.current();
        node.parent = Some(parent);
        let index = self.nodes.len();
        self.nodes.push(node);
        self.nodes[parent].children.push(index);
        Some(index)
    }

    fn add_text(&mut self, raw: &str, decode: bool) {
        if raw.is_empty() {
            return;
        }
        let text = if decode {
            text::decode_entities(raw)
        } else {
            raw.to_string()
        };
        if text.is_empty() {
            return;
        }
        let parent = self.current();
        if let Some(&last) = self.nodes[parent].children.last() {
            if !self.nodes[last].is_element {
                self.nodes[last].text.push_str(&text);
                return;
            }
        }
        self.add_node(Node {
            tag: "#text".to_string(),
            attrs: Vec::new(),
            text,
            parent: None,
            children: Vec::new(),
            is_element: false,
        });
    }

    /// Close elements whose end tag may be left out before `<tag>`.
    fn close_implied(&mut self, tag: &str) {
        // `closes`: open elements that end here. `limit`: do not look beyond.
        let (closes, limit): (&[&str], &[&str]) = match tag {
            "li" => (&["li"], &["ul", "ol", "menu"]),
            "dt" | "dd" => (&["dt", "dd"], &["dl"]),
            "option" => (&["option"], &["select", "datalist"]),
            "optgroup" => (&["option", "optgroup"], &["select"]),
            "td" | "th" => (&["td", "th"], &["tr", "table"]),
            "tr" => (&["tr", "td", "th"], &["table", "thead", "tbody", "tfoot"]),
            "tbody" | "thead" | "tfoot" => (&["tbody", "thead", "tfoot", "tr", "td", "th", "caption", "colgroup"], &["table"]),
            "rt" | "rp" => (&["rt", "rp"], &["ruby"]),
            "body" => (&["head"], &[]),
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "div" | "dl" | "fieldset" | "figure" | "footer" | "form"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "main" | "menu" | "nav" | "ol" | "p" | "pre" | "section" | "table" | "ul" => {
                (&["p"], &["button", "td", "th", "table", "caption", "object", "div", "li", "section", "article"])
            }
            _ => return,
        };
        loop {
            let found = self.stack.iter().enumerate().rev().take_while(|(_, node)| !limit.contains(&self.nodes[**node].tag.as_str()))
                .find(|(_, node)| closes.contains(&self.nodes[**node].tag.as_str())).map(|(position, _)| position);
            match found { Some(position) if position > 0 => self.stack.truncate(position), _ => return }
        }
    }

    fn parse(mut self) -> Document {
        let mut index = 0usize;
        while index < self.bytes.len() {
            if self.bytes[index] != b'<' {
                let start = index;
                while index < self.bytes.len() && self.bytes[index] != b'<' {
                    index += 1;
                }
                self.add_text(&self.html[start..index], true);
                continue;
            }
            if self.html[index..].starts_with("<!--") {
                match self.html[index + 4..].find("-->") {
                    Some(found) => index += 4 + found + 3,
                    None => break,
                }
                continue;
            }
            if self.html[index..].starts_with("<!") || self.html[index..].starts_with("<?") {
                match self.html[index..].find('>') {
                    Some(found) => index += found + 1,
                    None => break,
                }
                continue;
            }
            if self.html[index..].starts_with("</") {
                let start = index + 2;
                let mut end = start;
                while end < self.bytes.len()
                    && !self.bytes[end].is_ascii_whitespace()
                    && self.bytes[end] != b'>'
                {
                    end += 1;
                }
                let name = self.html[start..end].to_ascii_lowercase();
                match self.html[end..].find('>') {
                    Some(found) => index = end + found + 1,
                    None => break,
                }
                if let Some(position) = self
                    .stack
                    .iter()
                    .rposition(|&node| self.nodes[node].tag == name)
                {
                    if position > 0 {
                        self.stack.truncate(position);
                    }
                }
                continue;
            }
            // Start tag.
            let mut cursor = index + 1;
            let name_start = cursor;
            while cursor < self.bytes.len()
                && !self.bytes[cursor].is_ascii_whitespace()
                && self.bytes[cursor] != b'>'
                && self.bytes[cursor] != b'/'
            {
                cursor += 1;
            }
            let tag = self.html[name_start..cursor].to_ascii_lowercase();
            if tag.is_empty() {
                index += 1;
                continue;
            }
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut self_closing = false;
            while cursor < self.bytes.len() {
                while cursor < self.bytes.len() && self.bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                if cursor >= self.bytes.len() {
                    break;
                }
                if self.bytes[cursor] == b'>' {
                    cursor += 1;
                    break;
                }
                if self.bytes[cursor] == b'/' {
                    self_closing = true;
                    cursor += 1;
                    continue;
                }
                let attr_start = cursor;
                while cursor < self.bytes.len()
                    && !self.bytes[cursor].is_ascii_whitespace()
                    && self.bytes[cursor] != b'='
                    && self.bytes[cursor] != b'>'
                    && self.bytes[cursor] != b'/'
                {
                    cursor += 1;
                }
                let attr_name = self.html[attr_start..cursor].to_ascii_lowercase();
                while cursor < self.bytes.len() && self.bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                let mut attr_value = String::new();
                if cursor < self.bytes.len() && self.bytes[cursor] == b'=' {
                    cursor += 1;
                    while cursor < self.bytes.len() && self.bytes[cursor].is_ascii_whitespace() {
                        cursor += 1;
                    }
                    if cursor < self.bytes.len()
                        && (self.bytes[cursor] == b'"' || self.bytes[cursor] == b'\'')
                    {
                        let quote = self.bytes[cursor];
                        cursor += 1;
                        let value_start = cursor;
                        while cursor < self.bytes.len() && self.bytes[cursor] != quote {
                            cursor += 1;
                        }
                        attr_value = text::decode_entities(&self.html[value_start..cursor]);
                        if cursor < self.bytes.len() {
                            cursor += 1;
                        }
                    } else {
                        let value_start = cursor;
                        while cursor < self.bytes.len()
                            && !self.bytes[cursor].is_ascii_whitespace()
                            && self.bytes[cursor] != b'>'
                        {
                            cursor += 1;
                        }
                        attr_value = text::decode_entities(&self.html[value_start..cursor]);
                    }
                }
                if !attr_name.is_empty() {
                    attrs.push((attr_name, attr_value));
                }
            }
            index = cursor;
            self.close_implied(&tag);
            // `<div/>` opens a div; only SVG and MathML elements close themselves.
            let foreign = matches!(tag.as_str(), "svg" | "math") || self.stack.iter().any(|node| matches!(self.nodes[*node].tag.as_str(), "svg" | "math"));
            let self_closing = self_closing && foreign;
            let element = Node {
                tag: tag.clone(),
                attrs,
                text: String::new(),
                parent: None,
                children: Vec::new(),
                is_element: true,
            };
            let Some(node) = self.add_node(element) else {
                break;
            };
            if raw_text_tag(&tag) && !self_closing && (!foreign || tag == "style") {
                let needle = alloc::format!("</{}", tag);
                let found = self.bytes[index..].windows(needle.len()).position(|part| part[0] == b'<' && part.eq_ignore_ascii_case(needle.as_bytes()));
                if let Some(found) = found {
                    let raw = &self.html[index..index + found];
                    self.stack.push(node);
                    self.add_text(raw, tag == "title" || tag == "textarea");
                    self.stack.pop();
                    let after = index + found + needle.len();
                    match self.html[after..].find('>') {
                        Some(close) => index = after + close + 1,
                        None => index = self.bytes.len(),
                    }
                } else {
                    let raw = &self.html[index..];
                    self.stack.push(node);
                    self.add_text(raw, tag == "title" || tag == "textarea");
                    self.stack.pop();
                    index = self.bytes.len();
                }
                continue;
            }
            if !self_closing && !void_tag(&tag) {
                self.stack.push(node);
            }
        }
        Document {
            nodes: self.nodes,
            root: 0,
            version: 0,
            sheets: 0,
            art: 0,
        }
    }
}

pub fn parse(html: &str) -> Document {
    Parser::new(html).parse()
}
