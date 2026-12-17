//! Restricted local document vocabulary. All parsing runs in user space.
const HTML: &str = include_str!("article.html");
const SCRIPT: &str = "document.getElementById('note').textContent = localStorage.getItem('note');";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Origin<'a> {
    host: &'a str,
    port: u16,
}
impl<'a> Origin<'a> {
    // Only canonical ASCII HTTPS fixture hosts. No wildcard, opaque or file origins.
    fn parse(url: &'a str) -> Option<(Self, &'a str)> {
        let (authority, path) = url.strip_prefix("https://")?.split_once('/')?;
        let (host, port) = match authority.split_once(':') {
            Some((host, p)) if p.bytes().all(|x| x.is_ascii_digit()) => (host, p.parse().ok()?),
            Some(_) => return None,
            None => (authority, 443),
        };
        if port == 0
            || host.len() > 253
            || host.split('.').any(|l| {
                l.is_empty()
                    || l.len() > 63
                    || l.starts_with('-')
                    || l.ends_with('-')
                    || !l
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        {
            return None;
        }
        Some((Self { host, port }, path))
    }
}

struct Context<'a> {
    origin: Origin<'a>,
    storage: [Option<(&'a str, &'a str)>; 8],
    script_allowed: bool,
}
impl<'a> Context<'a> {
    fn new(origin: Origin<'a>) -> Self {
        Self {
            origin,
            storage: [None; 8],
            script_allowed: false,
        }
    }
    fn set(&mut self, caller: Origin, key: &'a str, value: &'a str) -> Option<()> {
        if caller != self.origin || key.len() > 32 || value.len() > 128 {
            return None;
        }
        let slot = self
            .storage
            .iter()
            .position(|e| e.is_some_and(|(k, _)| k == key))
            .or_else(|| self.storage.iter().position(Option::is_none))?;
        self.storage[slot] = Some((key, value));
        Some(())
    }
    fn get(&self, caller: Origin, key: &str) -> Option<&'a str> {
        if caller != self.origin {
            return None;
        }
        self.storage
            .iter()
            .flatten()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }
    fn fetch(&self, url: &str) -> Option<&'static str> {
        let (origin, path) = Origin::parse(url)?;
        if origin != self.origin {
            return None;
        }
        match (origin.host, origin.port, path) {
            ("reader.invalid", 443, "article") => Some(HTML),
            ("reader.invalid", 443, "note") => Some("This article is stored locally."),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Display {
    Block,
    Inline,
    None,
}
#[derive(Clone, Copy)]
struct Node<'a> {
    tag: &'a str,
    id: &'a str,
    text: &'a str,
    display: Display,
}
const EMPTY: Node = Node {
    tag: "",
    id: "",
    text: "",
    display: Display::Block,
};
struct Document<'a> {
    nodes: [Node<'a>; 32],
    count: usize,
}
impl<'a> Document<'a> {
    // Flat article children. Unsupported markup fails the whole navigation.
    fn parse(html: &'a str) -> Option<Self> {
        if html.len() > 8192 || !html.is_ascii() {
            return None;
        }
        let mut body = html
            .trim()
            .strip_prefix("<article>")?
            .strip_suffix("</article>")?
            .trim();
        let mut doc = Self {
            nodes: [EMPTY; 32],
            count: 0,
        };
        while !body.is_empty() {
            let (head, rest) = body.strip_prefix('<')?.split_once('>')?;
            let (tag, id) = match head.split_once(" id=\"") {
                Some((tag, id)) => (tag, id.strip_suffix('"')?),
                None => (head, ""),
            };
            if !id.is_empty()
                && (!id.bytes().all(|b| b.is_ascii_alphanumeric())
                    || doc.nodes[..doc.count].iter().any(|n| n.id == id))
            {
                return None;
            }
            let display = match tag {
                "p" | "h1" => Display::Block,
                "span" => Display::Inline,
                _ => return None,
            };
            let (text, tail) = rest.split_once('<')?;
            body = tail
                .strip_prefix('/')?
                .strip_prefix(tag)?
                .strip_prefix('>')?
                .trim_start();
            *doc.nodes.get_mut(doc.count)? = Node {
                tag,
                id,
                text,
                display,
            };
            doc.count += 1;
        }
        Some(doc)
    }
    fn cascade(&mut self, css: &str) -> Option<()> {
        if css.len() > 2048 {
            return None;
        }
        let mut ranks = [0; 32];
        for rule in css.trim().strip_suffix('}')?.split('}') {
            let (sel, decl) = rule.split_once('{')?;
            let (prop, value) = decl.trim().trim_end_matches(';').split_once(':')?;
            if prop.trim() != "display" {
                return None;
            }
            let display = match value.trim() {
                "block" => Display::Block,
                "inline" => Display::Inline,
                "none" => Display::None,
                _ => return None,
            };
            for (i, n) in self.nodes[..self.count].iter_mut().enumerate() {
                let rank = match sel.trim() {
                    s if s == n.tag => 1,
                    s if !n.id.is_empty() && s.strip_prefix('#') == Some(n.id) => 2,
                    _ => continue,
                };
                if rank >= ranks[i] {
                    n.display = display;
                    ranks[i] = rank
                }
            }
        }
        Some(())
    }
    // One JS statement form, with no dynamic evaluation or host callbacks.
    fn assign(&mut self, ctx: &Context<'a>, caller: Origin, script: &str) -> Option<()> {
        if !ctx.script_allowed || script.len() > 256 {
            return None;
        }
        let (id, key) = script
            .strip_prefix("document.getElementById('")?
            .split_once("').textContent = localStorage.getItem('")?;
        let value = ctx.get(caller, key.strip_suffix("');")?)?;
        self.nodes[..self.count]
            .iter_mut()
            .find(|n| !id.is_empty() && n.id == id)?
            .text = value;
        Some(())
    }
    fn layout(&self, out: &mut [u8]) -> Option<usize> {
        let (mut used, mut col) = (0, 0);
        let mut block = true;
        for node in &self.nodes[..self.count] {
            if node.display == Display::None {
                continue;
            }
            block |= node.display == Display::Block;
            for word in node.text.split_ascii_whitespace() {
                if word.len() > 72 {
                    return None;
                }
                if used > 0 {
                    let wrap = block || col + 1 + word.len() > 72;
                    *out.get_mut(used)? = if wrap { b'\n' } else { b' ' };
                    used += 1;
                    col = if wrap { 0 } else { col + 1 };
                }
                out.get_mut(used..used + word.len())?
                    .copy_from_slice(word.as_bytes());
                used += word.len();
                col += word.len();
                block = false;
            }
            block |= node.display == Display::Block;
        }
        Some(used)
    }
}

pub fn article(out: &mut [u8]) -> Option<usize> {
    let (origin, _) = Origin::parse("https://reader.invalid/article")?;
    let mut ctx = Context::new(origin);
    let mut doc = Document::parse(ctx.fetch("https://reader.invalid/article")?)?;
    doc.cascade("#note { display: block; } span { display: inline; }")?;
    ctx.set(origin, "note", ctx.fetch("https://reader.invalid/note")?)?;
    ctx.script_allowed = true;
    doc.assign(&ctx, origin, SCRIPT)?;
    doc.layout(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origins_and_storage() {
        let (a, _) = Origin::parse("https://reader.invalid/").unwrap();
        let mut ctx = Context::new(a);
        ctx.set(a, "note", "first").unwrap();
        assert_eq!(ctx.get(a, "note"), Some("first"));
        assert!(Context::new(a).get(a, "note").is_none());
        for url in [
            "https://other.invalid/note",
            "https://reader.invalid:444/note",
            "https://sub.reader.invalid/note",
        ] {
            let (b, _) = Origin::parse(url).unwrap();
            assert!(ctx.get(b, "note").is_none());
            assert!(ctx.set(b, "note", "second").is_none());
            assert!(ctx.fetch(url).is_none());
        }
        for url in [
            "file:///note",
            "http://reader.invalid/note",
            "https://user@reader.invalid/note",
            "https://reader.invalid:0/note",
            "https://reader.invalid./note",
        ] {
            assert!(ctx.fetch(url).is_none());
        }
        assert_eq!(ctx.fetch("https://reader.invalid:443/article"), Some(HTML));
        let mut doc = Document::parse(HTML).unwrap();
        assert!(doc.assign(&ctx, a, SCRIPT).is_none());
        ctx.script_allowed = true;
        assert!(doc.assign(&ctx, a, "eval('x')").is_none());
        doc.assign(&ctx, a, SCRIPT).unwrap();
    }
    #[test]
    fn article_and_limits() {
        let mut out = [0; 1024];
        let n = article(&mut out).unwrap();
        let text = core::str::from_utf8(&out[..n]).unwrap();
        assert!(text.contains("\nThis article is stored locally."));
        assert!(text.lines().all(|l| l.len() <= 72));
        assert!(article(&mut out[..8]).is_none());
        for i in 0..HTML.len() {
            assert!(Document::parse(&HTML[..i]).is_none() || HTML[i..].trim().is_empty());
        }
        assert!(
            Document::parse(&format!("<article>{}</article>", "<p>x</p>".repeat(33))).is_none()
        );
    }
}
