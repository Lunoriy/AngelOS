//! Grids and tables: both size columns first and rows second.

use super::super::css::{Align, Display, Line, Size, Track, Tracks, VerticalAlign};
use super::flex::distribute;
use super::{Engine, Floats, Kind};
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

const AUTO: Track = Track { min: Size::Auto, max: Size::Auto, fr: 0 };
/// Rows and columns a page may ask for.
const MAX_TRACKS: usize = 1000;

/// A child and the cells it covers.
#[derive(Clone, Copy)]
struct Cell { id: usize, row: usize, column: usize, rows: usize, columns: usize }

fn sum(sizes: &[i32], from: usize, count: usize, gap: i32) -> i32 {
    sizes.iter().skip(from).take(count).sum::<i32>() + gap * (count as i32 - 1).max(0)
}

impl Engine<'_> {
    /// The tracks of one axis with `auto-fill` expanded.
    fn expand(&self, tracks: &Tracks, room: Option<i32>, gap: i32, items: usize) -> Vec<Track> {
        let mut list = tracks.list.clone();
        if let Some((at, repeat, fit)) = &tracks.repeat {
            let size = |track: &Track| track.min.resolve(room).or(track.max.resolve(room)).unwrap_or(1).max(1);
            let one: i32 = repeat.iter().map(|track| size(track) + gap).sum();
            let fixed: i32 = tracks.list.iter().map(|track| size(track) + gap).sum();
            let mut count = room.map_or(1, |room| ((room + gap - fixed) / one.max(1)).max(1)) as usize;
            // `auto-fit` drops the columns that stay empty.
            if *fit { count = count.min(items.div_ceil(repeat.len().max(1)).max(1)); }
            let repeated: Vec<Track> = core::iter::repeat_n(repeat.iter().copied(), count.min(MAX_TRACKS)).flatten().collect();
            let at = (*at).min(list.len());
            list.splice(at..at, repeated);
        }
        list
    }

    /// Find a cell for every item. Returns the cells and the size of the grid.
    fn arrange(&self, id: usize, columns: usize, rows: usize) -> (Vec<Cell>, usize, usize) {
        let style = self.b[id].style.clone();
        let empty = super::super::css::GridStyle::default();
        let grid = style.grid.as_deref().unwrap_or(&empty);
        // An area name, or a named line, as a line number.
        let named = |name: &str, row: bool, end: bool| -> Option<usize> {
            let (mut first, mut last) = (usize::MAX, 0);
            for (y, line) in grid.areas.iter().enumerate() { for (x, area) in line.iter().enumerate() {
                if area == name { let at = if row { y } else { x }; first = first.min(at); last = last.max(at + 1); }
            } }
            if last > 0 { return Some(if end { last } else { first }); }
            let names = if row { &grid.rows.names } else { &grid.columns.names };
            let suffixed = name.to_string() + if end { "-end" } else { "-start" };
            names.iter().find(|(known, _)| *known == name || *known == suffixed).map(|(_, at)| *at)
        };
        let resolve = |start: &Line, end: &Line, count: usize, row: bool| -> (Option<usize>, usize) {
            let at = |line: &Line, end: bool| match line {
                Line::At(value) if *value > 0 => Some((*value as usize - 1).min(MAX_TRACKS)),
                Line::At(value) if *value < 0 => Some((count as i32 + 1 + value).max(0) as usize),
                Line::Named(name) => named(name, row, end),
                _ => None,
            };
            let span = |line: &Line| if let Line::Span(count) = line { (*count as usize).min(MAX_TRACKS) } else { 1 };
            match (at(start, false), at(end, true)) {
                (Some(a), Some(b)) if a != b => (Some(a.min(b)), a.abs_diff(b)),
                (Some(a), _) => (Some(a), span(end)),
                (None, Some(b)) => (Some(b.saturating_sub(span(start))), span(start)),
                (None, None) => (None, span(start).max(span(end))),
            }
        };
        let columns = columns.max(grid.areas.iter().map(Vec::len).max().unwrap_or(0)).max(1);
        let rows = rows.max(grid.areas.len());
        let mut wanted = Vec::new();
        for kid in self.ordered(id) {
            let auto: [Line; 4] = Default::default();
            let place = self.b[kid].style.place.clone();
            let place = place.as_deref().unwrap_or(&auto);
            wanted.push((kid, resolve(&place[0], &place[1], rows, true), resolve(&place[2], &place[3], columns, false)));
        }
        let by_column = grid.by_column;
        let mut width = wanted.iter().map(|(_, _, (at, span))| at.unwrap_or(0) + span).max().unwrap_or(1).max(columns);
        if by_column && grid.columns.list.is_empty() { width = width.max(wanted.len()); }
        let limit = if by_column { rows.max(1) } else { width };
        let mut taken: Vec<Vec<bool>> = Vec::new();
        let free = |taken: &Vec<Vec<bool>>, row: usize, column: usize, rows: usize, columns: usize| (row..row + rows).all(|y| (column..column + columns).all(|x| !taken.get(y).and_then(|line| line.get(x)).copied().unwrap_or(false)));
        let mut mark = |taken: &mut Vec<Vec<bool>>, cell: Cell| for y in cell.row..cell.row + cell.rows {
            while taken.len() <= y { taken.push(Vec::new()); }
            let line = &mut taken[y];
            if line.len() < cell.column + cell.columns { line.resize(cell.column + cell.columns, false); }
            line[cell.column..cell.column + cell.columns].fill(true);
        };
        let mut cells: Vec<Option<Cell>> = vec![None; wanted.len()];
        // Items with a fixed place first, the others flow around them.
        for (index, (kid, (row, rows), (column, columns))) in wanted.iter().enumerate() {
            if let (Some(row), Some(column)) = (row, column) {
                let cell = Cell { id: *kid, row: *row, column: *column, rows: *rows, columns: *columns };
                mark(&mut taken, cell);
                cells[index] = Some(cell);
            }
        }
        let (mut row, mut column) = (0, 0);
        for (index, (kid, (fixed_row, rows), (fixed_column, columns))) in wanted.iter().enumerate() {
            if cells[index].is_some() { continue; }
            let (rows, columns) = (*rows, *columns);
            match (fixed_row, fixed_column) {
                (Some(fixed), None) => { row = *fixed; column = 0; while column < MAX_TRACKS && !free(&taken, row, column, rows, columns) { column += 1; } }
                (None, Some(fixed)) => { if *fixed < column { row += 1; } column = *fixed; while row < MAX_TRACKS && !free(&taken, row, column, rows, columns) { row += 1; } }
                _ => while row < MAX_TRACKS && column < MAX_TRACKS {
                    let over = if by_column { row + rows > limit && row > 0 } else { column + columns > limit && column > 0 };
                    if over { if by_column { row = 0; column += 1; } else { column = 0; row += 1; } continue; }
                    if free(&taken, row, column, rows, columns) { break; }
                    if by_column { row += 1; } else { column += 1; }
                },
            }
            let cell = Cell { id: *kid, row, column, rows, columns };
            mark(&mut taken, cell);
            cells[index] = Some(cell);
        }
        let cells: Vec<Cell> = cells.into_iter().flatten().collect();
        let height = cells.iter().map(|cell| cell.row + cell.rows).max().unwrap_or(0).max(rows);
        let width = cells.iter().map(|cell| cell.column + cell.columns).max().unwrap_or(0).max(columns);
        (cells, width, height)
    }

    /// Track sizes. `needs` lists `(first, count, min, max)` of every item.
    fn sizes(&self, tracks: &[Track], needs: &[(usize, usize, i32, i32)], room: Option<i32>, gap: i32, stretch: bool) -> Vec<i32> {
        let gaps = gap * (tracks.len() as i32 - 1).max(0);
        let fixed = |size: Size| size.resolve(room);
        let mut low: Vec<i32> = tracks.iter().map(|track| fixed(track.min).unwrap_or(0)).collect();
        let mut high: Vec<i32> = tracks.iter().map(|track| if track.fr > 0 { 0 } else { fixed(track.max).unwrap_or(0) }).collect();
        let mut order: Vec<&(usize, usize, i32, i32)> = needs.iter().collect();
        order.sort_by_key(|need| need.1);
        for (first, count, min, max) in order {
            let range = *first..(*first + *count).min(tracks.len());
            let inner = gap * (range.len() as i32 - 1).max(0);
            // Share what the covered tracks do not offer yet among the flexible ones.
            for (list, want, grows) in [(&mut low, *min, true), (&mut high, *max, false)] {
                let open: Vec<usize> = range.clone().filter(|index| { let track = &tracks[*index]; if grows { fixed(track.min).is_none() } else { fixed(track.max).is_none() && track.fr == 0 } }).collect();
                if open.is_empty() { continue; }
                if *count > 1 && grows && range.clone().any(|index| tracks[index].fr > 0) { continue; }
                let missing = want - inner - range.clone().map(|index| list[index]).sum::<i32>();
                for (position, index) in open.iter().enumerate() { if missing > 0 { list[*index] += (missing + position as i32) / open.len() as i32; } }
            }
        }
        for index in 0..tracks.len() { high[index] = high[index].max(low[index]); }
        let Some(room) = room else {
            // No definite size: everything gets what it prefers.
            return tracks.iter().enumerate().map(|(index, track)| if track.fr > 0 {
                needs.iter().filter(|need| need.0 == index && need.1 == 1).map(|need| need.3).max().unwrap_or(0).max(low[index]) } else { high[index] }).collect();
        };
        let mut size = low.clone();
        let mut free = room - gaps - size.iter().enumerate().filter(|(index, _)| tracks[*index].fr == 0).map(|(_, size)| *size).sum::<i32>();
        // Grow up to the maximum, evenly.
        let mut open: Vec<usize> = (0..tracks.len()).filter(|index| tracks[*index].fr == 0 && high[*index] > size[*index]).collect();
        let has_fr = tracks.iter().any(|track| track.fr > 0);
        let floor: i32 = if has_fr { tracks.iter().enumerate().filter(|(_, track)| track.fr > 0).map(|(index, _)| low[index]).sum() } else { 0 };
        let mut spare = free - floor;
        while spare > 0 && !open.is_empty() {
            let part = (spare / open.len() as i32).max(1);
            for index in &open { let add = part.min(high[*index] - size[*index]).min(spare); size[*index] += add; spare -= add; free -= add; }
            open.retain(|index| high[*index] > size[*index]);
        }
        if has_fr {
            // Tracks whose content is larger than their share keep that size.
            let mut frozen = vec![false; tracks.len()];
            loop {
                let total: i64 = tracks.iter().zip(&frozen).filter(|(_, frozen)| !**frozen).map(|(track, _)| track.fr as i64).sum();
                let rest = free - tracks.iter().enumerate().filter(|(index, track)| track.fr > 0 && frozen[*index]).map(|(index, _)| low[index]).sum::<i32>();
                let mut again = false;
                for (index, track) in tracks.iter().enumerate().filter(|(_, track)| track.fr > 0) {
                    if frozen[index] { continue; }
                    size[index] = (rest.max(0) as i64 * track.fr as i64 / total.max(1000)) as i32;
                    if size[index] < low[index] { size[index] = low[index]; frozen[index] = true; again = true; break; }
                }
                if !again { break; }
            }
        } else if stretch && spare > 0 {
            let autos: Vec<usize> = (0..tracks.len()).filter(|index| tracks[*index].max.is_auto()).collect();
            for index in &autos { size[*index] += spare / autos.len() as i32; }
        }
        size
    }

    fn grid_columns(&mut self, id: usize, room: Option<i32>) -> (Vec<Cell>, Vec<i32>, usize, i32) {
        let style = self.b[id].style.clone();
        let grid = style.grid.clone().unwrap_or_default();
        let gap = style.column_gap.resolve(room.unwrap_or(0));
        let count = self.ordered(id).len();
        let mut tracks = self.expand(&grid.columns, room, gap, count);
        let (cells, width, height) = self.arrange(id, tracks.len(), grid.rows.list.len());
        tracks.resize(width, grid.auto_columns.unwrap_or(AUTO));
        let mut needs = Vec::with_capacity(cells.len());
        for cell in &cells {
            let margin = self.margins(cell.id, 0);
            let (min, max) = self.prefer(cell.id);
            let side = margin[1] + margin[3];
            let hides = self.b[cell.id].style.hide_x;
            // `min-width` replaces the automatic minimum, which is the content.
            let low = self.b[cell.id].style.min_width;
            let (frame, _) = self.frame(cell.id, 0);
            let least = if low.is_auto() { if hides { 0 } else { min } } else { self.outer(cell.id, low, Some(0), frame).unwrap_or(min).min(min) };
            needs.push((cell.column, cell.columns, least + side, max.max(least) + side));
        }
        let stretch = matches!(style.justify_content, Align::Auto | Align::Stretch);
        let sizes = self.sizes(&tracks, &needs, room, gap, stretch);
        (cells, sizes, height, gap)
    }

    pub(super) fn prefer_grid(&mut self, id: usize) -> (i32, i32) {
        let (cells, sizes, _, gap) = self.grid_columns(id, None);
        let max = sum(&sizes, 0, sizes.len(), gap);
        let mut min = 0;
        for cell in cells { min = min.max(self.prefer(cell.id).0); }
        (min.min(max), max)
    }

    pub(super) fn grid(&mut self, id: usize, ix: i32, iy: i32, w: i32, inner_h: Option<i32>, least: i32) -> i32 {
        let style = self.b[id].style.clone();
        let grid = style.grid.clone().unwrap_or_default();
        let (cells, columns, height, gap) = self.grid_columns(id, Some(w));
        let row_gap = style.row_gap.resolve(inner_h.unwrap_or(0));
        let mut tracks = self.expand(&grid.rows, inner_h, row_gap, 1);
        tracks.resize(height, grid.auto_rows.unwrap_or(AUTO));
        let mut needs = Vec::with_capacity(cells.len());
        let mut widths = Vec::with_capacity(cells.len());
        let justify = |engine: &Self, kid: usize| match (engine.b[kid].style.justify_self, style.justify_items) { (Align::Auto, Align::Auto) => Align::Stretch, (Align::Auto, align) => align, (align, _) => align };
        for cell in &cells {
            let area = sum(&columns, cell.column, cell.columns, gap);
            let margin = self.margins(cell.id, area);
            let own = self.b[cell.id].style.clone();
            let auto = own.margin[1].is_auto() || own.margin[3].is_auto();
            let width = if own.width.is_auto() && !auto && !self.b[cell.id].kind.replaced() && justify(self, cell.id) == Align::Stretch { self.clamp_width(cell.id, area - margin[1] - margin[3], area) } else { self.shrink(cell.id, area) };
            let need = self.measure(cell.id, area, None, width) + margin[0] + margin[2];
            widths.push((area, width));
            needs.push((cell.row, cell.rows, if own.hide_y { 0 } else { need }, need));
        }
        let stretch = matches!(style.align_content, Align::Auto | Align::Stretch);
        let mut rows = self.sizes(&tracks, &needs, inner_h, row_gap, stretch);
        if inner_h.is_none() && least > sum(&rows, 0, rows.len(), row_gap) { rows = self.sizes(&tracks, &needs, Some(least), row_gap, stretch); }
        let taken = sum(&columns, 0, columns.len(), gap);
        let (start_x, more_x) = distribute(style.justify_content, w - taken, columns.len() as i32);
        let total = sum(&rows, 0, rows.len(), row_gap);
        let (start_y, more_y) = distribute(style.align_content, inner_h.unwrap_or(total.max(least)) - total, rows.len() as i32);
        for (cell, (area_w, width)) in cells.iter().zip(widths) {
            let kid = cell.id;
            let x = ix + start_x + sum(&columns, 0, cell.column, gap) + if cell.column > 0 { gap } else { 0 } + more_x * cell.column as i32;
            let y = iy + start_y + sum(&rows, 0, cell.row, row_gap) + if cell.row > 0 { row_gap } else { 0 } + more_y * cell.row as i32;
            let (area_w, area_h) = (area_w + more_x * (cell.columns as i32 - 1), sum(&rows, cell.row, cell.rows, row_gap) + more_y * (cell.rows as i32 - 1));
            let own = self.b[kid].style.clone();
            let margin = self.b[kid].margin;
            let align = self.align_of(id, kid);
            let auto = own.margin[0].is_auto() || own.margin[2].is_auto();
            let forced = if align == Align::Stretch && own.height.is_auto() && !auto && own.aspect.is_none() && !self.b[kid].kind.replaced() { Some(self.clamp_height(kid, area_h - margin[0] - margin[2], Some(area_h), area_w)) } else { None };
            self.layout(kid, area_w, Some(area_h), Some(width), forced, &mut Floats::default(), 0, 0);
            let (free_x, free_y) = (area_w - self.b[kid].w - margin[1] - margin[3], area_h - self.b[kid].h - margin[0] - margin[2]);
            let place = |near: Size, far: Size, align: Align, free: i32| match (near.is_auto(), far.is_auto()) {
                (true, true) => free / 2, (true, false) => free, (false, true) => 0,
                _ => match align { Align::Center => free / 2, Align::End => free, _ => 0 },
            };
            self.b[kid].x = x + margin[3] + place(own.margin[3], own.margin[1], justify(self, kid), free_x);
            self.b[kid].y = y + margin[0] + place(own.margin[0], own.margin[2], align, free_y);
            if self.b[id].baseline.is_none() { let top = self.b[kid].y; self.b[id].baseline = self.b[kid].baseline.map(|(first, last)| (first + top, last + top)); }
        }
        for kid in self.b[id].kids.clone() { if self.b[kid].style.out_of_flow() { self.b[kid].stay = (ix, iy); } }
        total + more_y * (rows.len() as i32 - 1).max(0) + start_y.max(0)
    }

    // -- Tables ------------------------------------------------------------

    /// Rows of a table in order, and every cell with its place.
    fn table_cells(&self, id: usize) -> (Vec<usize>, Vec<Cell>, usize) {
        let mut rows = Vec::new();
        // Header groups come first and footers last, wherever they are written.
        let tag = |kid: usize| self.b[kid].node.map_or("", |node| self.input.doc.nodes[node].tag.as_str());
        let mut groups: Vec<usize> = self.b[id].kids.iter().copied().filter(|kid| matches!(self.b[*kid].kind, Kind::Row | Kind::RowGroup)).collect();
        groups.sort_by_key(|kid| match tag(*kid) { "thead" => 0, "tfoot" => 2, _ => 1 });
        for kid in groups {
            if self.b[kid].kind == Kind::Row { rows.push(kid); } else { rows.extend(self.b[kid].kids.iter().copied().filter(|row| self.b[*row].kind == Kind::Row)); }
        }
        let mut cells: Vec<Cell> = Vec::new();
        // For each column, the first row that is free again.
        let mut busy: Vec<usize> = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let mut column = 0;
            for kid in self.b[*row].kids.iter().filter(|kid| self.b[**kid].kind == Kind::Cell) {
                let span = |name: &str| self.b[*kid].node.and_then(|node| self.input.doc.attr(node, name)).and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, 200);
                let (columns, count) = (span("colspan"), span("rowspan").min(rows.len() - index));
                while busy.get(column).is_some_and(|until| *until > index) { column += 1; }
                if busy.len() < column + columns { busy.resize(column + columns, 0); }
                busy[column..column + columns].fill(index + count);
                cells.push(Cell { id: *kid, row: index, column, rows: count, columns });
                column += columns;
            }
        }
        (rows, cells, busy.len())
    }

    /// Space between cells. Collapsed borders lie on top of each other.
    fn spacing(&self, id: usize, cells: &[Cell]) -> i32 {
        if !self.b[id].style.collapse { return self.b[id].style.border_spacing; }
        -cells.iter().map(|cell| self.b[cell.id].style.border_width(3).min(self.b[cell.id].style.border_width(1))).max().unwrap_or(0)
    }

    /// Smallest and preferred width of every column.
    fn table_columns(&mut self, cells: &[Cell], count: usize, gap: i32) -> Vec<(i32, i32)> {
        let mut columns = vec![(0, 0); count];
        let mut order: Vec<&Cell> = cells.iter().collect();
        order.sort_by_key(|cell| cell.columns);
        for cell in order {
            let (min, mut max) = self.prefer(cell.id);
            if let Size::Length(length) = self.b[cell.id].style.width { if length.percent == 0 { max = max.max(min); } }
            let inner = gap * (cell.columns as i32 - 1);
            let range = cell.column..cell.column + cell.columns;
            let have = columns[range.clone()].iter().fold((0, 0), |sum: (i32, i32), column| (sum.0 + column.0, sum.1 + column.1));
            let missing = (min - inner - have.0, max - inner - have.1);
            for column in &mut columns[range] {
                if missing.0 > 0 { column.0 += missing.0 / cell.columns as i32; }
                if missing.1 > 0 { column.1 += missing.1 / cell.columns as i32; }
                column.1 = column.1.max(column.0);
            }
        }
        columns
    }

    pub(super) fn prefer_table(&mut self, id: usize) -> (i32, i32) {
        let (_, cells, count) = self.table_cells(id);
        let gap = self.spacing(id, &cells);
        let edges = if gap < 0 { gap * (count as i32 - 1).max(0) } else { gap * (count as i32 + 1) };
        let columns = self.table_columns(&cells, count, gap);
        let least = if self.b[id].style.even_columns { 0 } else { columns.iter().map(|column| column.0).sum::<i32>() };
        (least + edges, columns.iter().map(|column| column.1).sum::<i32>() + edges)
    }

    pub(super) fn table(&mut self, id: usize, ix: i32, iy: i32, w: i32, inner_h: Option<i32>) -> i32 {
        let (rows, cells, count) = self.table_cells(id);
        let gap = self.spacing(id, &cells);
        let edge = gap.max(0);
        let mut y = iy;
        let captions: Vec<usize> = self.b[id].kids.iter().copied().filter(|kid| self.b[*kid].style.display == Display::Caption).collect();
        for kid in captions {
            self.layout(kid, w, None, Some(w), None, &mut Floats::default(), 0, 0);
            (self.b[kid].x, self.b[kid].y) = (ix, y);
            y += self.b[kid].h;
        }
        if rows.is_empty() { return y - iy; }
        let room = w - gap * (count as i32 - 1) - 2 * edge;
        let wanted = self.table_columns(&cells, count, gap);
        // Percentages, then fixed widths, then content share the table width.
        let mut percent = vec![0; count];
        let mut fixed = vec![false; count];
        for cell in cells.iter().filter(|cell| cell.columns == 1) {
            if let Size::Length(length) = self.b[cell.id].style.width { if length.percent > 0 { percent[cell.column] = percent[cell.column].max(length.percent); } else { fixed[cell.column] = true; } }
        }
        let mut widths: Vec<i32> = wanted.iter().map(|column| column.0).collect();
        let mut free = room - widths.iter().sum::<i32>();
        for index in 0..count {
            if percent[index] == 0 || free <= 0 { continue; }
            let add = ((room as i64 * percent[index] as i64 / 10_000) as i32 - widths[index]).clamp(0, free);
            widths[index] += add;
            free -= add;
        }
        if self.b[id].style.even_columns && !self.b[id].style.width.is_auto() {
            // The first row decides, whatever the content needs.
            widths.fill(-1);
            for cell in cells.iter().filter(|cell| cell.row == 0 && cell.columns == 1) {
                let (frame, _) = self.frame(cell.id, 0);
                if let Some(width) = self.outer(cell.id, self.b[cell.id].style.width, Some(room), frame) { widths[cell.column] = width; }
            }
            let taken: i32 = widths.iter().filter(|width| **width >= 0).sum();
            let open = widths.iter().filter(|width| **width < 0).count() as i32;
            for width in &mut widths { if *width < 0 { *width = (room - taken).max(0) / open; } }
            free = 0;
        }
        for pass in [true, false] {
            let open: Vec<usize> = (0..count).filter(|index| percent[*index] == 0 && fixed[*index] == pass && wanted[*index].1 > widths[*index]).collect();
            let missing: i64 = open.iter().map(|index| (wanted[*index].1 - widths[*index]) as i64).sum();
            if missing == 0 || free <= 0 { continue; }
            let give = (free as i64).min(missing);
            for index in open { let add = ((wanted[index].1 - widths[index]) as i64 * give / missing) as i32; widths[index] += add; free -= add; }
        }
        if free > 0 {
            // More than anything needs: columns grow in proportion to their content.
            let mut open: Vec<usize> = (0..count).filter(|index| percent[*index] == 0 && !fixed[*index]).collect();
            if open.is_empty() { open = (0..count).collect(); }
            let total: i64 = open.iter().map(|index| wanted[*index].1.max(1) as i64).sum();
            let give = free as i64;
            for index in &open { let add = (wanted[*index].1.max(1) as i64 * give / total.max(1)) as i32; widths[*index] += add; free -= add; }
            if let Some(last) = open.last() { widths[*last] += free; }
        }
        let mut heights: Vec<i32> = rows.iter().map(|row| self.b[*row].style.height.resolve(None).unwrap_or(0)).collect();
        let mut order: Vec<&Cell> = cells.iter().collect();
        order.sort_by_key(|cell| cell.rows);
        for cell in order {
            let width = sum(&widths, cell.column, cell.columns, gap);
            let need = self.measure(cell.id, width, None, width);
            let missing = need - sum(&heights, cell.row, cell.rows, gap);
            if missing > 0 { heights[cell.row + cell.rows - 1] += missing; }
        }
        let total = sum(&heights, 0, heights.len(), gap) + 2 * edge;
        if let Some(target) = inner_h { let extra = (target - total - (y - iy)).max(0) / heights.len() as i32; for height in &mut heights { *height += extra; } }
        y += edge;
        let top = y;
        let mut tops = Vec::with_capacity(rows.len());
        for (row, height) in rows.iter().zip(&heights) {
            tops.push(y);
            let bx = &mut self.b[*row];
            (bx.x, bx.y, bx.w, bx.h) = (ix + edge, y, w - 2 * edge, *height);
            y += height + gap;
        }
        // Groups span their rows; rows are placed relative to them.
        for kid in self.b[id].kids.clone() {
            if self.b[kid].kind != Kind::RowGroup { continue; }
            let inside: Vec<usize> = self.b[kid].kids.iter().copied().filter(|row| self.b[*row].kind == Kind::Row).collect();
            let start = inside.iter().map(|row| self.b[*row].y).min().unwrap_or(top);
            let end = inside.iter().map(|row| self.b[*row].y + self.b[*row].h).max().unwrap_or(top);
            (self.b[kid].x, self.b[kid].y, self.b[kid].w, self.b[kid].h) = (ix + edge, start, w - 2 * edge, end - start);
            for row in inside { self.b[row].x = 0; self.b[row].y -= start; }
        }
        for cell in &cells {
            let width = sum(&widths, cell.column, cell.columns, gap);
            let height = sum(&heights, cell.row, cell.rows, gap);
            let natural = self.measure(cell.id, width, None, width);
            self.layout(cell.id, width, None, Some(width), Some(height), &mut Floats::default(), 0, 0);
            let offset = match self.b[cell.id].style.vertical_align { VerticalAlign::Middle => (height - natural) / 2, VerticalAlign::Bottom => height - natural, _ => 0 };
            // A cell with a height of its own was measured with it.
            self.shift(cell.id, offset.max(0));
            self.b[cell.id].last = None;
            self.b[cell.id].x = sum(&widths, 0, cell.column, gap) + if cell.column > 0 { gap } else { 0 };
            self.b[cell.id].y = 0;
        }
        self.b[id].baseline = cells.first().and_then(|cell| self.b[cell.id].baseline).map(|(first, last)| (first + top, last + top));
        y - gap + edge - iy
    }
}
