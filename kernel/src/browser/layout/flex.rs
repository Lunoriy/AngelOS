//! Flexible boxes.

use super::super::css::{Align, Size};
use super::Engine;
use alloc::vec::Vec;

struct Item {
    id: usize,
    /// Margins before and after on the main axis, then on the cross axis.
    main: (i32, i32),
    cross: (i32, i32),
    base: i32,
    size: i32,
    low: i32,
    high: i32,
    frozen: bool,
    wide: i32,
}

/// Space before the first item and between items.
pub(super) fn distribute(align: Align, free: i32, count: i32) -> (i32, i32) {
    if count == 0 { return (0, 0); }
    match align {
        Align::Center => (free / 2, 0),
        Align::End => (free, 0),
        Align::Between if count > 1 && free > 0 => (0, free / (count - 1)),
        Align::Around if free > 0 => (free / count / 2, free / count),
        Align::Evenly if free > 0 => (free / (count + 1), free / (count + 1)),
        Align::Around | Align::Evenly => (free / 2, 0),
        _ => (0, 0),
    }
}

impl Engine<'_> {
    /// Items in the flow, sorted by `order`.
    pub(super) fn ordered(&self, id: usize) -> Vec<usize> {
        let mut kids: Vec<usize> = self.b[id].kids.iter().copied().filter(|kid| !self.b[*kid].style.out_of_flow()).collect();
        if kids.iter().any(|kid| self.b[*kid].style.order != 0) { kids.sort_by_key(|kid| self.b[*kid].style.order); }
        kids
    }

    pub(super) fn prefer_flex(&mut self, id: usize) -> (i32, i32) {
        let style = self.b[id].style.clone();
        let gap = style.column_gap.px;
        let (mut min, mut max, mut count) = (0, 0, 0);
        for kid in self.ordered(id) {
            let margin = self.margins(kid, 0);
            let (mut a, mut b) = self.prefer(kid);
            if !style.flex_column {
                // A fixed basis counts like a width.
                let (frame, _) = self.frame(kid, 0);
                if let Some(basis) = self.outer(kid, self.b[kid].style.basis, None, frame).filter(|basis| *basis > frame) { a = a.min(basis); b = if self.b[kid].style.grow > 0 { b.max(basis) } else { basis }; }
            }
            let side = margin[1] + margin[3];
            (a, b) = (a + side, b + side);
            if style.flex_column { min = min.max(a); max = max.max(b); }
            else { min = if style.flex_wrap { min.max(a) } else { min + a }; max += b; count += 1; }
        }
        let gaps = gap * (count - 1).max(0);
        (if style.flex_wrap || style.flex_column { min } else { min + gaps }, max + gaps)
    }

    pub(super) fn flex(&mut self, id: usize, ix: i32, iy: i32, w: i32, inner_h: Option<i32>, least: i32) -> i32 {
        let style = self.b[id].style.clone();
        let column = style.flex_column;
        let kids = self.ordered(id);
        let gap = if column { style.row_gap.resolve(inner_h.unwrap_or(0)) } else { style.column_gap.resolve(w) };
        let line_gap = if column { style.column_gap.resolve(w) } else { style.row_gap.resolve(inner_h.unwrap_or(0)) };
        let room = if column { inner_h } else { Some(w) };
        let mut items = Vec::with_capacity(kids.len());
        for kid in kids {
            let margin = self.margins(kid, w);
            let (frame_w, frame_h) = self.frame(kid, w);
            let own = self.b[kid].style.clone();
            let replaced = self.b[kid].kind.replaced();
            let hides = own.hide_x || own.hide_y;
            let item = if column {
                let wide = if replaced { let width = self.replaced(kid, w, inner_h).0; self.clamp_width(kid, width, w) }
                    else if self.align_of(id, kid) == Align::Stretch && own.width.is_auto() && !own.margin[1].is_auto() && !own.margin[3].is_auto() { self.clamp_width(kid, w - margin[1] - margin[3], w) }
                    else { self.shrink(kid, w) };
                let given = self.outer(kid, own.basis, inner_h, frame_h).or_else(|| if own.basis.is_auto() { self.outer(kid, own.height, inner_h, frame_h) } else { None });
                let low = self.outer(kid, own.min_height, inner_h, frame_h);
                let high = self.outer(kid, own.max_height, inner_h, frame_h).unwrap_or(i32::MAX);
                // Content height is only needed when nothing else decides.
                let content = if given.is_none() || (low.is_none() && !hides) { self.measure(kid, w, inner_h, wide) } else { 0 };
                let base = given.unwrap_or(content);
                let low = low.unwrap_or(if hides { frame_h } else { content.min(self.outer(kid, own.height, inner_h, frame_h).unwrap_or(content)) });
                Item { id: kid, main: (margin[0], margin[2]), cross: (margin[3], margin[1]), base, size: 0, low: low.min(high), high, frozen: false, wide }
            } else {
                let (min, max) = self.prefer(kid);
                let given = self.outer(kid, own.basis, Some(w), frame_w).or_else(|| match own.basis {
                    Size::Auto if replaced => Some(self.replaced(kid, w, inner_h).0),
                    Size::Auto if !own.width.is_auto() => Some(self.width_of(kid, own.width, w, frame_w)),
                    Size::MinContent => Some(min),
                    _ => None,
                });
                let high = if own.max_width.is_auto() { i32::MAX } else { self.width_of(kid, own.max_width, w, frame_w) };
                let low = if !own.min_width.is_auto() { self.width_of(kid, own.min_width, w, frame_w) } else if hides { frame_w }
                    else { let limit = if own.width.is_auto() { i32::MAX } else { self.width_of(kid, own.width, w, frame_w) }; min.min(limit) };
                Item { id: kid, main: (margin[3], margin[1]), cross: (margin[0], margin[2]), base: given.unwrap_or(max), size: 0, low: low.min(high), high, frozen: false, wide: 0 }
            };
            items.push(item);
        }
        // Lines.
        let mut lines: Vec<Vec<Item>> = Vec::new();
        let mut used = 0;
        for item in items {
            let size = item.base.min(item.high).max(item.low) + item.main.0 + item.main.1;
            let full = style.flex_wrap && room.is_some_and(|room| used + size > room) && lines.last().is_some_and(|line| !line.is_empty());
            if lines.is_empty() || full { lines.push(Vec::new()); used = 0; }
            used += size + gap;
            if let Some(line) = lines.last_mut() { line.push(item); }
        }
        let mut results = Vec::with_capacity(lines.len());
        for mut line in lines {
            let gaps = gap * (line.len() as i32 - 1);
            let total: i32 = line.iter().map(|item| item.base.min(item.high).max(item.low) + item.main.0 + item.main.1).sum::<i32>() + gaps;
            let target = room.unwrap_or_else(|| if column { total.max(least) } else { total });
            self.resolve(&mut line, target - gaps);
            // Cross sizes.
            let mut cross = 0;
            let (mut above, mut below) = (0, 0);
            for item in &mut line {
                let height = if column { item.wide } else { self.measure(item.id, w, inner_h, item.size) };
                if !column { item.wide = height; }
                if !column && self.align_of(id, item.id) == Align::Baseline {
                    let base = self.b[item.id].baseline.map_or(height, |(first, _)| first) + item.cross.0;
                    above = above.max(base);
                    below = below.max(height + item.cross.0 + item.cross.1 - base);
                }
                cross = cross.max(height + item.cross.0 + item.cross.1);
            }
            results.push((line, cross.max(above + below), above, target));
        }
        let count = results.len() as i32;
        let cross_room = if column { Some(w) } else { inner_h };
        if count == 1 && !style.flex_wrap { results[0].1 = cross_room.unwrap_or(results[0].1.max(if column { 0 } else { least })); }
        let sum: i32 = results.iter().map(|line| line.1).sum::<i32>() + line_gap * (count - 1).max(0);
        let free = (cross_room.unwrap_or(sum.max(if column { 0 } else { least })) - sum).max(0);
        let (before, between) = if matches!(style.align_content, Align::Auto | Align::Stretch) {
            for line in &mut results { line.1 += free / count.max(1); }
            (0, 0)
        } else { distribute(style.align_content, free, count) };
        if style.wrap_reverse { results.reverse(); }
        let mut cross_at = before;
        let mut extent = 0;
        for (line, cross, above, target) in &results {
            let count = line.len() as i32;
            let taken: i32 = line.iter().map(|item| item.size + item.main.0 + item.main.1).sum::<i32>() + gap * (count - 1);
            let mut free = target - taken;
            let (start, end) = if column { (0, 2) } else { (3, 1) };
            let autos: i32 = line.iter().map(|item| { let style = &self.b[item.id].style; style.margin[start].is_auto() as i32 + style.margin[end].is_auto() as i32 }).sum();
            let share = if autos > 0 { free.max(0) / autos } else { 0 };
            if autos > 0 { free = 0; }
            let align = match (style.justify_content, style.flex_reverse) { (Align::Auto | Align::Start | Align::Stretch, true) => Align::End, (Align::End, true) => Align::Start, (align, _) => align };
            let (mut at, between_items) = distribute(align, free, count);
            let order: Vec<&Item> = if style.flex_reverse { line.iter().rev().collect() } else { line.iter().collect() };
            for item in order {
                let own = self.b[item.id].style.clone();
                at += item.main.0 + if own.margin[start].is_auto() { share } else { 0 };
                let align = self.align_of(id, item.id);
                let (near, far) = if column { (own.margin[3], own.margin[1]) } else { (own.margin[0], own.margin[2]) };
                let auto = near.is_auto() || far.is_auto();
                if column {
                    self.layout(item.id, w, inner_h, Some(item.wide), Some(item.size), &mut super::Floats::default(), 0, 0);
                } else {
                    let stretch = align == Align::Stretch && own.height.is_auto() && !auto && !(self.b[item.id].kind.replaced() && own.aspect.is_some());
                    let height = if stretch { self.clamp_height(item.id, cross - item.cross.0 - item.cross.1, inner_h, w) } else { item.wide };
                    // The same height as measured needs no second pass.
                    let forced = if height == item.wide { None } else { Some(height) };
                    self.layout(item.id, w, inner_h, Some(item.size), forced, &mut super::Floats::default(), 0, 0);
                }
                let (width, height) = (self.b[item.id].w, self.b[item.id].h);
                let own_cross = if column { width } else { height };
                let rest = cross - own_cross - item.cross.0 - item.cross.1;
                let offset = if auto { match (near.is_auto(), far.is_auto()) { (true, true) => rest.max(0) / 2, (true, false) => rest.max(0), _ => 0 } } else {
                    match align {
                        Align::Center => rest / 2,
                        Align::End => rest,
                        Align::Baseline if !column => above - self.b[item.id].baseline.map_or(height, |(first, _)| first) - item.cross.0,
                        _ => if style.wrap_reverse { rest } else { 0 },
                    }
                };
                let across = cross_at + item.cross.0 + offset;
                let (x, y) = if column { (ix + across, iy + at) } else { (ix + at, iy + across) };
                (self.b[item.id].x, self.b[item.id].y) = (x, y);
                at += item.size + item.main.1 + if own.margin[end].is_auto() { share } else { 0 };
                extent = extent.max(if column { at } else { across + own_cross + item.cross.1 });
                at += gap + between_items;
                if self.b[id].baseline.is_none() { self.b[id].baseline = self.b[item.id].baseline.map(|(first, last)| (first + y, last + y)); }
            }
            cross_at += cross + line_gap + between;
        }
        for kid in self.b[id].kids.clone() {
            if !self.b[kid].style.out_of_flow() { continue; }
            // Without offsets an absolute child sits where a single item would.
            let width = self.shrink(kid, w);
            let height = if inner_h.is_some() { self.measure(kid, w, inner_h, width) } else { 0 };
            let place = |align: Align, free: i32| match align { Align::Center => free / 2, Align::End => free, _ => 0 };
            let (main, across) = (style.justify_content, self.align_of(id, kid));
            let (free_x, free_y) = (w - width, inner_h.map_or(0, |h| h - height));
            self.b[kid].stay = if column { (ix + place(across, free_x), iy + place(main, free_y)) } else { (ix + place(main, free_x), iy + place(across, free_y)) };
        }
        if column { extent } else { extent.max(cross_at - line_gap - between - before) }
    }

    /// Grow or shrink the items of a line to fill `room`.
    fn resolve(&mut self, line: &mut [Item], room: i32) {
        let outer: i32 = line.iter().map(|item| item.main.0 + item.main.1).sum();
        let hypothetical: i32 = line.iter().map(|item| item.base.min(item.high).max(item.low)).sum();
        let grow = hypothetical + outer < room;
        let factor = |engine: &Self, item: &Item| -> i64 {
            let style = &engine.b[item.id].style;
            if grow { style.grow as i64 } else { style.shrink as i64 * item.base as i64 / 64 }
        };
        for item in line.iter_mut() {
            item.size = item.base.min(item.high).max(item.low);
            item.frozen = factor(self, item) == 0 || (grow && item.base > item.size) || (!grow && item.base < item.size);
        }
        loop {
            let taken: i32 = line.iter().map(|item| if item.frozen { item.size } else { item.base }).sum::<i32>() + outer;
            let free = (room - taken) as i64;
            let sum: i64 = line.iter().filter(|item| !item.frozen).map(|item| factor(self, item)).sum();
            if sum == 0 { return; }
            // Growth factors below one take only that part of the space.
            let share = if grow && sum < 1000 { free * sum / 1000 } else { free };
            let (mut over, mut rest, mut left) = (0i64, share, sum);
            let mut violations: Vec<i32> = Vec::with_capacity(line.len());
            for item in line.iter_mut() {
                if item.frozen { violations.push(0); continue; }
                let weight = factor(self, item);
                // Handing out what is left avoids gaps from rounding.
                let part = if left > 0 { rest * weight / left } else { 0 };
                rest -= part;
                left -= weight;
                let wanted = item.base + part as i32;
                item.size = wanted.min(item.high).max(item.low);
                violations.push(item.size - wanted);
                over += (item.size - wanted) as i64;
            }
            for (item, violation) in line.iter_mut().zip(violations) {
                if !item.frozen && (over == 0 || (over > 0 && violation > 0) || (over < 0 && violation < 0)) { item.frozen = true; }
            }
            if line.iter().all(|item| item.frozen) { return; }
        }
    }
}
