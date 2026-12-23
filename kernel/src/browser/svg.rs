//! SVG: paths and simple shapes, drawn into a picture.
//!
//! Enough for the icons, logos and charts of ordinary pages: view boxes,
//! groups, transforms, `<use>`, fills and strokes. Text, filters and animation are left out.

use super::css::{self, Media, Pointer, Styles};
use super::html::Document;
use super::image::Image;
use super::raster::Path;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

/// A number at the start of `text`, as 1/256.
pub fn fixed(text: &str) -> i32 { let mut rest = text; (next_number(&mut rest).unwrap_or(0.0) * 256.0) as i32 }

/// Read one number and move `rest` behind it. SVG allows `1.5.5-2`.
fn next_number(rest: &mut &str) -> Option<f64> {
    let text = rest.trim_start_matches([' ', ',', '\n', '\t', '\r']);
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) { end = 1; }
    let (first, mut dot) = (end, false);
    while let Some(byte) = bytes.get(end) {
        if *byte == b'.' && !dot { dot = true; } else if !byte.is_ascii_digit() { break; }
        end += 1;
    }
    if end == first { return None; }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        if matches!(bytes.get(exponent), Some(b'+' | b'-')) { exponent += 1; }
        if bytes.get(exponent).is_some_and(u8::is_ascii_digit) { while bytes.get(exponent).is_some_and(u8::is_ascii_digit) { exponent += 1; } end = exponent; }
    }
    let value = text[..end].trim_start_matches('+').parse().ok()?;
    *rest = &text[end..];
    Some(value)
}

fn numbers(text: &str) -> Vec<f64> {
    let mut rest = text;
    let mut out = Vec::new();
    while let Some(value) = next_number(&mut rest) { out.push(value); rest = rest.trim_start_matches(['p', 'x', '%']); }
    out
}

fn sqrt(value: f64) -> f64 {
    if value <= 0.0 { return 0.0; }
    let mut guess = if value > 1.0 { value } else { 1.0 };
    for _ in 0..60 { let next = (guess + value / guess) / 2.0; if next >= guess { break; } guess = next; }
    guess
}

/// `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy)]
struct Matrix([f64; 6]);

impl Matrix {
    fn then(self, inner: Matrix) -> Matrix {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (self.0, inner.0);
        Matrix([a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f])
    }
    fn at(&self, x: f64, y: f64) -> (f64, f64) { let [a, b, c, d, e, f] = self.0; (a * x + c * y + e, b * x + d * y + f) }
    fn inverse(&self) -> Option<Matrix> {
        let [a, b, c, d, e, f] = self.0;
        let area = a * d - b * c;
        if area == 0.0 { return None; }
        let (a, b, c, d) = (d / area, -b / area, -c / area, a / area);
        Some(Matrix([a, b, c, d, -(a * e + c * f), -(b * e + d * f)]))
    }
    fn scale(&self) -> f64 { let [a, b, c, d, ..] = self.0; let area = a * d - b * c; sqrt(if area < 0.0 { -area } else { area }) }
}

fn transform(text: &str) -> Matrix {
    let mut out = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    for part in text.split(')') {
        let Some((name, inner)) = part.split_once('(') else { continue; };
        let list = numbers(inner);
        let value = |at: usize, default: f64| list.get(at).copied().unwrap_or(default);
        let matrix = match name.trim_matches([' ', ',', '\n', '\t']) {
            "translate" => Matrix([1.0, 0.0, 0.0, 1.0, value(0, 0.0), value(1, 0.0)]),
            "scale" => Matrix([value(0, 1.0), 0.0, 0.0, value(1, value(0, 1.0)), 0.0, 0.0]),
            "rotate" => {
                let (sin, cos) = (css::sine(value(0, 0.0) / 360.0), css::sine(value(0, 0.0) / 360.0 + 0.25));
                let (x, y) = (value(1, 0.0), value(2, 0.0));
                Matrix([cos, sin, -sin, cos, x - cos * x + sin * y, y - sin * x - cos * y])
            }
            "matrix" if list.len() == 6 => Matrix([list[0], list[1], list[2], list[3], list[4], list[5]]),
            _ => continue,
        };
        out = out.then(matrix);
    }
    out
}

/// Collects an outline in user units and hands it on in 1/256 pixel.
struct Pen<'a> { path: &'a mut Path, matrix: Matrix, x: f64, y: f64, start: (f64, f64) }

impl Pen<'_> {
    fn map(&self, x: f64, y: f64) -> (i32, i32) { let (x, y) = self.matrix.at(x, y); ((x * 256.0) as i32, (y * 256.0) as i32) }
    fn go(&mut self, x: f64, y: f64) { let at = self.map(x, y); self.path.move_to(at.0, at.1); (self.x, self.y, self.start) = (x, y, (x, y)); }
    fn line(&mut self, x: f64, y: f64) { let at = self.map(x, y); self.path.line_to(at.0, at.1); (self.x, self.y) = (x, y); }
    fn curve(&mut self, c: [f64; 6]) {
        let (a, b, to) = (self.map(c[0], c[1]), self.map(c[2], c[3]), self.map(c[4], c[5]));
        self.path.cubic_to(a.0, a.1, b.0, b.1, to.0, to.1);
        (self.x, self.y) = (c[4], c[5]);
    }
    fn close(&mut self) { let (x, y) = self.start; self.line(x, y); }

    fn ellipse(&mut self, cx: f64, cy: f64, rx: f64, ry: f64) {
        let (kx, ky) = (rx * 0.5523, ry * 0.5523);
        self.go(cx + rx, cy);
        self.curve([cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry]);
        self.curve([cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy]);
        self.curve([cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry]);
        self.curve([cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy]);
    }

    #[allow(clippy::too_many_arguments)]
    fn arc(&mut self, rx: f64, ry: f64, turn: f64, large: bool, sweep: bool, x: f64, y: f64) {
        let abs = |value: f64| if value < 0.0 { -value } else { value };
        let (mut rx, mut ry) = (abs(rx), abs(ry));
        if rx == 0.0 || ry == 0.0 || (x == self.x && y == self.y) { self.line(x, y); return; }
        let (sin, cos) = (css::sine(turn / 360.0), css::sine(turn / 360.0 + 0.25));
        // Half the chord, turned so the axes of the ellipse are upright.
        let (dx, dy) = ((self.x - x) / 2.0, (self.y - y) / 2.0);
        let (px, py) = (cos * dx + sin * dy, cos * dy - sin * dx);
        let size = px * px / (rx * rx) + py * py / (ry * ry);
        if size > 1.0 { let grow = sqrt(size); rx *= grow; ry *= grow; }
        let (a, b) = (rx * rx * py * py + ry * ry * px * px, rx * rx * ry * ry);
        let mut k = sqrt((b - a) / a);
        if large == sweep { k = -k; }
        let (cx, cy) = (k * rx * py / ry, -k * ry * px / rx);
        let (mx, my) = ((self.x + x) / 2.0, (self.y + y) / 2.0);
        // Start and end as points on the unit circle, then halve the angle.
        let from = ((px - cx) / rx, (py - cy) / ry);
        let to = ((-px - cx) / rx, (-py - cy) / ry);
        let mut points = vec![from];
        bend(from, to, sweep, 0, &mut points);
        for (u, v) in points.into_iter().skip(1) {
            let (u, v) = (u * rx + cx, v * ry + cy);
            self.line(cos * u - sin * v + mx, sin * u + cos * v + my);
        }
        self.line(x, y);
    }
}

/// Points on the unit circle from `a` to `b` in the given direction.
fn bend(a: (f64, f64), b: (f64, f64), sweep: bool, depth: u8, out: &mut Vec<(f64, f64)>) {
    let cross = a.0 * b.1 - a.1 * b.0;
    let dot = a.0 * b.0 + a.1 * b.1;
    // More than half a turn when the end lies on the other side.
    let far = if sweep { cross < 0.0 } else { cross > 0.0 };
    if depth >= 7 || (!far && dot > 0.99) { out.push(b); return; }
    let (mut x, mut y) = (a.0 + b.0, a.1 + b.1);
    let length = sqrt(x * x + y * y);
    if length < 1e-3 { (x, y) = if sweep { (-a.1, a.0) } else { (a.1, -a.0) }; }
    else { let sign = if far { -1.0 } else { 1.0 }; (x, y) = (sign * x / length, sign * y / length); }
    bend(a, (x, y), sweep, depth + 1, out);
    bend((x, y), b, sweep, depth + 1, out);
}

fn trace(data: &str, pen: &mut Pen) {
    let mut rest = data;
    let mut command = b' ';
    // Control point of the last curve, for the smooth commands.
    let mut control: Option<(f64, f64, bool)> = None;
    loop {
        rest = rest.trim_start_matches([' ', ',', '\n', '\t', '\r']);
        let Some(first) = rest.bytes().next() else { return; };
        if first.is_ascii_alphabetic() { command = first; rest = &rest[1..]; }
        let relative = command.is_ascii_lowercase();
        let (ox, oy) = if relative { (pen.x, pen.y) } else { (0.0, 0.0) };
        let count = match command.to_ascii_uppercase() { b'Z' => 0, b'H' | b'V' => 1, b'M' | b'L' | b'T' => 2, b'S' | b'Q' => 4, b'C' => 6, b'A' => 7, _ => return };
        let mut v = [0.0; 7];
        for (index, value) in v.iter_mut().enumerate().take(count) {
            if count == 7 && (index == 3 || index == 4) {
                // Arc flags may stand together, as in `a1 1 0 01.5.5`.
                rest = rest.trim_start_matches([' ', ',', '\n', '\t', '\r']);
                *value = match rest.bytes().next() { Some(b'0') => 0.0, Some(b'1') => 1.0, _ => return };
                rest = &rest[1..];
            } else { match next_number(&mut rest) { Some(number) => *value = number, None => return } }
        }
        let mut next = None;
        let mirrored = |cubic: bool| match control { Some((x, y, kind)) if kind == cubic => (2.0 * pen.x - x, 2.0 * pen.y - y), _ => (pen.x, pen.y) };
        let quad = |pen: &mut Pen, cx: f64, cy: f64, x: f64, y: f64| {
            let (sx, sy) = (pen.x, pen.y);
            pen.curve([sx + (cx - sx) * 2.0 / 3.0, sy + (cy - sy) * 2.0 / 3.0, x + (cx - x) * 2.0 / 3.0, y + (cy - y) * 2.0 / 3.0, x, y]);
        };
        match command.to_ascii_uppercase() {
            b'M' => { pen.go(v[0] + ox, v[1] + oy); command = if relative { b'l' } else { b'L' }; }
            b'L' => pen.line(v[0] + ox, v[1] + oy),
            b'H' => { let y = pen.y; pen.line(v[0] + ox, y); }
            b'V' => { let x = pen.x; pen.line(x, v[0] + oy); }
            b'C' => { pen.curve([v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy, v[4] + ox, v[5] + oy]); next = Some((v[2] + ox, v[3] + oy, true)); }
            b'S' => { let (a, b) = mirrored(true); pen.curve([a, b, v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy]); next = Some((v[0] + ox, v[1] + oy, true)); }
            b'Q' => { quad(pen, v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy); next = Some((v[0] + ox, v[1] + oy, false)); }
            b'T' => { let (a, b) = mirrored(false); quad(pen, a, b, v[0] + ox, v[1] + oy); next = Some((a, b, false)); }
            b'A' => pen.arc(v[0], v[1], v[2], v[3] != 0.0, v[4] != 0.0, v[5] + ox, v[6] + oy),
            _ => { pen.close(); command = b' '; }
        }
        control = next;
    }
}

/// Outline of a line of `width` along `path`.
fn stroke(path: &Path, width: f64, round: bool, closed: bool) -> Path {
    let mut out = Path::new();
    let half = width / 2.0;
    let mut polygon = |points: &[(f64, f64)]| {
        // All pieces turn the same way, so overlaps do not cancel out.
        let area: f64 = points.iter().zip(points.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
        let mut put = |index: usize, point: &(f64, f64)| { let at = (point.0 as i32, point.1 as i32); if index == 0 { out.move_to(at.0, at.1); } else { out.line_to(at.0, at.1); } };
        if area >= 0.0 { points.iter().enumerate().for_each(|(index, point)| put(index, point)); } else { points.iter().rev().enumerate().for_each(|(index, point)| put(index, point)); }
    };
    for contour in path.contours() {
        let mut points: Vec<(f64, f64)> = Vec::with_capacity(contour.len() + 1);
        for point in contour { let point = (point.0 as f64, point.1 as f64); if points.last() != Some(&point) { points.push(point); } }
        let ends_meet = points.len() > 2 && points.first() == points.last();
        if closed && !ends_meet && points.len() > 2 { points.push(points[0]); }
        let looped = points.len() > 2 && points.first() == points.last();
        let normal = |a: (f64, f64), b: (f64, f64)| { let (dx, dy) = (b.0 - a.0, b.1 - a.1); let length = sqrt(dx * dx + dy * dy).max(1e-6); (-dy / length * half, dx / length * half) };
        for pair in points.windows(2) {
            let (a, b, n) = (pair[0], pair[1], normal(pair[0], pair[1]));
            polygon(&[(a.0 + n.0, a.1 + n.1), (b.0 + n.0, b.1 + n.1), (b.0 - n.0, b.1 - n.1), (a.0 - n.0, a.1 - n.1)]);
        }
        let mut joint = |before: (f64, f64), at: (f64, f64), after: (f64, f64)| {
            let (a, b) = (normal(before, at), normal(at, after));
            let cross = a.0 * b.1 - a.1 * b.0;
            let sign = if cross > 0.0 { -1.0 } else { 1.0 };
            let (a, b) = ((a.0 * sign, a.1 * sign), (b.0 * sign, b.1 * sign));
            let middle = (a.0 + b.0, a.1 + b.1);
            let size = middle.0 * middle.0 + middle.1 * middle.1;
            let mut list = vec![at, (at.0 + a.0, at.1 + a.1)];
            // The tip of a mitre, unless the corner is too sharp for one.
            let reach = 2.0 * half * half / size.max(1e-6);
            if !round && reach < 2.0 { list.push((at.0 + middle.0 * reach, at.1 + middle.1 * reach)); }
            list.push((at.0 + b.0, at.1 + b.1));
            polygon(&list);
        };
        for three in points.windows(3) { joint(three[0], three[1], three[2]); }
        if looped { joint(points[points.len() - 2], points[0], points[1]); }
        if round && half > 128.0 {
            let mut dots: Vec<(f64, f64)> = Vec::new();
            // Corners only: the points of a flattened curve are close together.
            for (index, point) in points.iter().enumerate() {
                let sharp = index == 0 || index + 1 == points.len() || { let (a, b) = (normal(points[index - 1], *point), normal(*point, points[index + 1])); a.0 * b.0 + a.1 * b.1 < half * half * 0.9 };
                if sharp { dots.push(*point); }
            }
            for dot in dots {
                let circle: Vec<(f64, f64)> = (0..16).map(|step| (dot.0 + half * css::sine(step as f64 / 16.0), dot.1 + half * css::sine(step as f64 / 16.0 + 0.25))).collect();
                polygon(&circle);
            }
        }
    }
    out
}

/// Straight alpha over straight alpha. `cover` scales the alpha of `color`.
fn over(pixel: &mut u32, color: u32, cover: u32) {
    let cover = cover * (color >> 24) / 255;
    if cover == 0 { return; }
    let below = *pixel >> 24;
    let alpha = cover + below * (255 - cover) / 255;
    let channel = |shift: u32| { let (new, old) = ((color >> shift) & 255, (*pixel >> shift) & 255); (new * cover * 255 + old * below * (255 - cover)) / (alpha * 255).max(1) };
    *pixel = alpha << 24 | channel(16) << 16 | channel(8) << 8 | channel(0);
}

/// Colour of a shape: one for all pixels, or a gradient.
enum Ink { Flat(u32), Gradient { stops: Vec<(f64, u32)>, back: Matrix, radial: bool } }

impl Ink {
    fn at(&self, x: i32, y: i32) -> u32 {
        match self {
            Ink::Flat(color) => *color,
            Ink::Gradient { stops, back, radial } => {
                let (u, v) = back.at(x as f64 + 0.5, y as f64 + 0.5);
                let at = if *radial { sqrt(u * u + v * v) } else { u };
                match stops.iter().position(|stop| stop.0 > at) {
                    Some(0) => stops[0].1,
                    None => stops[stops.len() - 1].1,
                    Some(next) => { let (a, b) = (stops[next - 1], stops[next]); css::mix(a.1, b.1, ((at - a.0) / (b.0 - a.0) * 1000.0) as i32) }
                }
            }
        }
    }
}

struct Target<'a> { doc: &'a Document, styles: &'a Styles, image: Image }

impl Target<'_> {
    fn blend(&mut self, path: &Path, even_odd: bool, ink: &Ink, factor: u32) {
        if matches!(ink, Ink::Flat(color) if color >> 24 == 0) || factor == 0 || path.is_empty() { return; }
        let Some(mask) = path.fill(even_odd, 4096) else { return; };
        for row in 0..mask.height {
            let y = mask.top + row;
            if y < 0 || y >= self.image.height as i32 { continue; }
            for column in 0..mask.width {
                let x = mask.left + column;
                if x < 0 || x >= self.image.width as i32 { continue; }
                let cover = mask.coverage[(row * mask.width + column) as usize] as u32;
                if cover == 0 { continue; }
                let color = ink.at(x, y);
                let cover = cover * (color >> 24) / 255 * factor / 256;
                if cover == 0 { continue; }
                over(&mut self.image.pixels[(y as u32 * self.image.width + x as u32) as usize], color | 0xFF00_0000, cover);
            }
        }
    }

    fn by_id(&self, id: &str) -> Option<usize> { (0..self.doc.nodes.len()).find(|index| self.doc.attr(*index, "id") == Some(id)) }

    /// The gradient `id` for a shape with the box `area` in its own units.
    fn gradient(&self, id: &str, matrix: Matrix, area: [f64; 4]) -> Option<Ink> {
        let doc = self.doc;
        let node = self.by_id(id)?;
        let linked = doc.attr(node, "href").or(doc.attr(node, "xlink:href")).and_then(|link| self.by_id(link.trim_start_matches('#')));
        let own = |node: usize| doc.elements_in(node, false).into_iter().filter(|child| doc.nodes[*child].tag == "stop").collect::<Vec<_>>();
        let mut list = own(node);
        if list.is_empty() { list = own(linked?); }
        let stops: Vec<(f64, u32)> = list.into_iter().map(|stop| {
            let inline = doc.attr(stop, "style").map(css::parse_declarations).unwrap_or_default();
            let value = |name: &str| inline.iter().find(|item| item.property == name).map(|item| item.value.as_str()).or(doc.attr(stop, name));
            let current = self.styles.nodes[stop].as_ref().map_or(0xFF00_0000, |style| style.color);
            let color = css::parse_color(value("stop-color").unwrap_or("black"), current).unwrap_or(0xFF00_0000);
            let alpha = (color >> 24) * value("stop-opacity").map_or(256, fixed).clamp(0, 256) as u32 / 256;
            let at = value("offset").unwrap_or("0");
            (numbers(at).first().copied().unwrap_or(0.0) / if at.contains('%') { 100.0 } else { 1.0 }, alpha << 24 | (color & 0xFF_FFFF))
        }).collect();
        if stops.is_empty() { return None; }
        let attr = |name: &str| doc.attr(node, name).or_else(|| linked.and_then(|link| doc.attr(link, name)));
        let value = |name: &str, default: f64| attr(name).and_then(|text| numbers(text).first().map(|number| if text.contains('%') { number / 100.0 } else { *number })).unwrap_or(default);
        let mut place = matrix;
        if attr("gradientunits") != Some("userSpaceOnUse") { place = place.then(Matrix([area[2] - area[0], 0.0, 0.0, area[3] - area[1], area[0], area[1]])); }
        if let Some(text) = attr("gradienttransform") { place = place.then(transform(text)); }
        // The gradient runs from 0 to 1 along x, or outwards from the origin.
        let radial = doc.nodes[node].tag == "radialgradient";
        let local = if radial { let r = value("r", 0.5); Matrix([r, 0.0, 0.0, r, value("cx", 0.5), value("cy", 0.5)]) } else {
            let (x, y) = (value("x1", 0.0), value("y1", 0.0));
            let (dx, dy) = (value("x2", 1.0) - x, value("y2", 0.0) - y);
            Matrix([dx, dy, -dy, dx, x, y])
        };
        Some(Ink::Gradient { stops, back: place.then(local).inverse()?, radial })
    }

    /// What a fill or stroke paints with; `plain` when it is no gradient.
    fn paint(&self, node: usize, name: &str, plain: Option<u32>, matrix: Matrix, area: [f64; 4]) -> Option<Ink> {
        let mut at = Some(node);
        while let Some(id) = at {
            if let Some(value) = self.doc.attr(id, name) {
                if let Some(target) = value.trim().strip_prefix("url(").and_then(|text| text.split(')').next()) {
                    let id = target.trim_matches(['#', '"', '\'']);
                    return self.gradient(id, matrix, area).or(plain.map(Ink::Flat));
                }
                break;
            }
            at = self.doc.nodes[id].parent;
        }
        plain.map(Ink::Flat)
    }

    fn draw(&mut self, node: usize, matrix: Matrix, depth: u8, room: (f64, f64)) {
        if depth > 24 || !self.doc.nodes[node].is_element { return; }
        let doc = self.doc;
        let attr = |name: &str| doc.attr(node, name).unwrap_or("");
        let value = |name: &str| numbers(attr(name)).first().copied().unwrap_or(0.0);
        let matrix = match doc.attr(node, "transform") { Some(text) => matrix.then(transform(text)), None => matrix };
        let tag = doc.nodes[node].tag.as_str();
        if matches!(tag, "defs" | "clippath" | "mask" | "lineargradient" | "radialgradient" | "pattern" | "title" | "desc" | "style" | "text" | "filter" | "metadata") || (tag == "symbol" && depth == 0) { return; }
        let style = self.styles.nodes[node].clone();
        let Some(style) = style else { return; };
        if style.display == css::Display::None || !style.visible { return; }
        let mut path = Path::new();
        {
            let mut pen = Pen { path: &mut path, matrix, x: 0.0, y: 0.0, start: (0.0, 0.0) };
            match tag {
                "path" => trace(attr("d"), &mut pen),
                "rect" => {
                    let (x, y, w, h) = (value("x"), value("y"), if attr("width").contains('%') { room.0 } else { value("width") }, if attr("height").contains('%') { room.1 } else { value("height") });
                    let radius = if doc.attr(node, "rx").is_some() { value("rx") } else { value("ry") };
                    let radius = if radius > w / 2.0 { w / 2.0 } else { radius };
                    let r = if radius > h / 2.0 { h / 2.0 } else { radius };
                    pen.go(x + r, y);
                    pen.line(x + w - r, y);
                    if r > 0.0 { pen.arc(r, r, 0.0, false, true, x + w, y + r); }
                    pen.line(x + w, y + h - r);
                    if r > 0.0 { pen.arc(r, r, 0.0, false, true, x + w - r, y + h); }
                    pen.line(x + r, y + h);
                    if r > 0.0 { pen.arc(r, r, 0.0, false, true, x, y + h - r); }
                    pen.line(x, y + r);
                    if r > 0.0 { pen.arc(r, r, 0.0, false, true, x + r, y); }
                    pen.close();
                }
                "circle" => pen.ellipse(value("cx"), value("cy"), value("r"), value("r")),
                "ellipse" => pen.ellipse(value("cx"), value("cy"), value("rx"), value("ry")),
                "line" => { pen.go(value("x1"), value("y1")); pen.line(value("x2"), value("y2")); }
                "polyline" | "polygon" => {
                    let list = numbers(attr("points"));
                    for (index, point) in list.chunks_exact(2).enumerate() { if index == 0 { pen.go(point[0], point[1]); } else { pen.line(point[0], point[1]); } }
                    if tag == "polygon" { pen.close(); }
                }
                "use" => {
                    let target = attr("href").to_string();
                    let target = if target.is_empty() { attr("xlink:href") } else { &target };
                    let Some(id) = target.strip_prefix('#') else { return; };
                    let Some(found) = (0..doc.nodes.len()).find(|index| doc.attr(*index, "id") == Some(id)) else { return; };
                    let mut inner = matrix.then(Matrix([1.0, 0.0, 0.0, 1.0, value("x"), value("y")]));
                    let own = (if value("width") > 0.0 { value("width") } else { room.0 }, if value("height") > 0.0 { value("height") } else { room.1 });
                    if doc.nodes[found].tag == "symbol" {
                        if let Some(view) = view_box(doc, found, own.0, own.1) { inner = inner.then(view); }
                        for child in &doc.nodes[found].children { self.draw(*child, inner, depth + 1, own); }
                    } else { self.draw(found, inner, depth + 1, own); }
                    return;
                }
                _ => {}
            }
        }
        if !path.is_empty() {
            let factor = |name: &str| doc.attr(node, name).map_or(256, fixed).clamp(0, 256) as u32 * style.opacity as u32 / 256;
            // Box of the shape in its own units, for gradients.
            let mut area = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            if let Some(back) = matrix.inverse() {
                for point in path.contours().flatten() {
                    let (x, y) = back.at(point.0 as f64 / 256.0, point.1 as f64 / 256.0);
                    if x < area[0] { area[0] = x; } if y < area[1] { area[1] = y; } if x > area[2] { area[2] = x; } if y > area[3] { area[3] = y; }
                }
            }
            let plain = if style.fill.is_none() { Some(0xFF00_0000) } else { style.fill };
            if tag != "line" {
                if let Some(ink) = self.paint(node, "fill", plain, matrix, area) { self.blend(&path, attr("fill-rule") == "evenodd" || attr("clip-rule") == "evenodd", &ink, factor("fill-opacity")); }
            }
            if let Some(ink) = self.paint(node, "stroke", style.stroke, matrix, area) {
                let width = style.stroke_width as f64 / 64.0 * matrix.scale() * 256.0;
                let inherited = |name: &str| { let mut at = Some(node); while let Some(id) = at { if let Some(found) = doc.attr(id, name) { return found; } at = doc.nodes[id].parent; } "" };
                let round = inherited("stroke-linejoin") == "round" || inherited("stroke-linecap") == "round";
                let line = stroke(&path, width.max(64.0), round, matches!(tag, "polygon" | "rect" | "circle" | "ellipse"));
                self.blend(&line, false, &ink, factor("stroke-opacity"));
            }
        }
        // A mask: draw the group on its own, then keep what the mask shows.
        let mask = doc.attr(node, "mask").and_then(|text| text.trim().strip_prefix("url(")).and_then(|text| text.split(')').next())
            .and_then(|id| self.by_id(id.trim_matches(['#', '"', '\''])));
        if let Some(mask) = mask.filter(|_| depth < 12) {
            let empty = Image { width: self.image.width, height: self.image.height, pixels: vec![0; self.image.pixels.len()] };
            let below = core::mem::replace(&mut self.image, empty.clone());
            for child in &doc.nodes[node].children { self.draw(*child, matrix, depth + 12, room); }
            let group = core::mem::replace(&mut self.image, empty);
            for child in &doc.nodes[mask].children { self.draw(*child, matrix, depth + 12, room); }
            let shown = core::mem::replace(&mut self.image, below);
            let by_alpha = doc.attr(mask, "style").is_some_and(|style| style.contains("alpha"));
            for ((pixel, color), show) in self.image.pixels.iter_mut().zip(group.pixels).zip(shown.pixels) {
                let light = if by_alpha { 255 } else { (((show >> 16) & 255) * 54 + ((show >> 8) & 255) * 183 + (show & 255) * 19) / 256 };
                over(pixel, color, (show >> 24) * light / 255);
            }
            return;
        }
        for child in &doc.nodes[node].children { self.draw(*child, matrix, depth + 1, room); }
    }
}

/// Matrix that fits the view box of `node` into `w` by `h` pixels.
fn view_box(doc: &Document, node: usize, w: f64, h: f64) -> Option<Matrix> {
    let view = numbers(doc.attr(node, "viewbox")?);
    if view.len() != 4 || view[2] <= 0.0 || view[3] <= 0.0 { return None; }
    let (sx, sy) = (w / view[2], h / view[3]);
    let (sx, sy) = if doc.attr(node, "preserveaspectratio").is_some_and(|value| value.contains("none")) { (sx, sy) } else { let s = if sx < sy { sx } else { sy }; (s, s) };
    Some(Matrix([sx, 0.0, 0.0, sy, (w - view[2] * sx) / 2.0 - view[0] * sx, (h - view[3] * sy) / 2.0 - view[1] * sy]))
}

/// Draw the `<svg>` element `node` with the given size in pixels.
pub fn render(doc: &Document, node: usize, styles: &Styles, width: i32, height: i32) -> Option<Image> {
    if width <= 0 || height <= 0 || width > 4096 || height > 4096 || width as i64 * height as i64 > 8_000_000 { return None; }
    let image = Image { width: width as u32, height: height as u32, pixels: vec![0; width as usize * height as usize] };
    let (w, h) = (width as f64, height as f64);
    let matrix = view_box(doc, node, w, h).unwrap_or(Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
    let mut target = Target { doc, styles, image };
    for child in &doc.nodes[node].children { target.draw(*child, matrix, 1, (w, h)); }
    Some(target.image)
}

/// Decode an SVG file as a picture. Small ones are drawn larger, so they stay
/// sharp when the page scales them up.
pub fn decode(bytes: &[u8]) -> Option<Image> {
    let text = core::str::from_utf8(bytes).ok()?;
    if !text.contains("<svg") { return None; }
    let doc = super::html::parse(text);
    let node = doc.find_tag("svg")?;
    let view = numbers(doc.attr(node, "viewbox").unwrap_or(""));
    let size = |name: &str, index: usize| numbers(doc.attr(node, name).filter(|value| !value.contains('%')).unwrap_or("")).first().copied().or(view.get(index).copied()).unwrap_or(300.0);
    let (w, h) = (size("width", 2), size("height", 3));
    if w <= 0.0 || h <= 0.0 { return None; }
    let styles = css::Cascade::of(&doc, Media::default()).styles(&doc, Pointer::default());
    render(&doc, node, &styles, (w + 0.5) as i32, (h + 0.5) as i32)
}
