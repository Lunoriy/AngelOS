use alloc::vec::Vec;

use super::output::MAX_OUTPUTS;
use super::Rect;

mod tree;
pub use tree::{Axis, Gaps, MinSize, Node, SplitTree, Tile, TreeError, WindowId, MIN_TILE};
mod ui;
pub use ui::{OutputUi, PanelAction, Status, Toast, NOTES};
mod apps;
pub use apps::{AppHost, AppKind, AppSurface};

pub const WORKSPACES: usize = 9;
pub const MAX_WINDOWS: usize = 32;
pub const MAX_VISIBLE: usize = 12;
pub const BAR_HEIGHT: i32 = 32;
pub const MIN_FLOAT: MinSize = MinSize { width: 240, height: 160 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction { Left, Right, Up, Down }

impl Direction {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::LeftRight,
            Self::Up | Self::Down => Axis::TopBottom,
        }
    }

    pub fn resize_delta(self) -> i32 {
        match self {
            Self::Left | Self::Up => -32,
            Self::Right | Self::Down => 32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WmError {
    InvalidWorkspace,
    InvalidOutput,
    StaleId,
    NoSpace,
    Full,
    NotTiled,
    NotFloating,
    BadGap,
}

impl From<TreeError> for WmError {
    fn from(value: TreeError) -> Self {
        match value {
            TreeError::BadGap => Self::BadGap,
            TreeError::NoSpace => Self::NoSpace,
            _ => Self::StaleId,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Tiled,
    Floating(Rect),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    pub workspace: u8,
    pub minimum: MinSize,
    pub mode: Mode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub tree: SplitTree,
    pub floats: Vec<WindowId>,
    pub focused: Option<WindowId>,
    pub mru: Vec<WindowId>,
    pub next_axis: Option<Axis>,
}

impl Workspace {
    fn new() -> Self {
        Self { tree: SplitTree::new(), floats: Vec::new(), focused: None,
            mru: Vec::new(), next_axis: None }
    }

    fn has(&self, id: WindowId) -> bool {
        self.tree.contains(id) || self.floats.contains(&id)
    }

    fn focus(&mut self, id: WindowId) {
        self.focused = Some(id);
        self.mru.retain(|entry| *entry != id);
        self.mru.insert(0, id);
        if let Some(position) = self.floats.iter().position(|entry| *entry == id) {
            self.floats.remove(position);
            self.floats.push(id);
        }
    }

    fn forget(&mut self, id: WindowId) {
        self.floats.retain(|entry| *entry != id);
        self.mru.retain(|entry| *entry != id);
        if self.focused == Some(id) {
            self.focused = self.mru.first().copied().or_else(|| self.tree.ids().first().copied());
        }
    }
}

/// State of one independent output: its place in the virtual canvas and its
/// own nine workspaces. Window numbers are kept per output, so workspace 2 on
/// the left output is a different workspace from workspace 2 on the right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputState {
    pub id: u8,
    pub rect: Rect,
    pub active: u8,
    pub workspaces: [Workspace; WORKSPACES],
}

impl OutputState {
    fn new(id: u8, rect: Rect) -> Self {
        Self { id, rect, active: 1,
            workspaces: core::array::from_fn(|_| Workspace::new()) }
    }

    pub fn workspace(&self, number: u8) -> Option<&Workspace> {
        if !(1..=WORKSPACES as u8).contains(&number) { return None; }
        self.workspaces.get((number - 1) as usize)
    }

    fn workspace_mut(&mut self, number: u8) -> Result<&mut Workspace, WmError> {
        if !(1..=WORKSPACES as u8).contains(&number) { return Err(WmError::InvalidWorkspace); }
        Ok(&mut self.workspaces[(number - 1) as usize])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FloatLayout {
    pub id: WindowId,
    pub rect: Rect,
    pub z: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputLayout {
    pub output: u8,
    pub bar: Rect,
    pub work: Rect,
    pub tiles: Vec<Tile>,
    pub floats: Vec<FloatLayout>,
    pub focused: Option<WindowId>,
    pub workspace: u8,
}

impl OutputLayout {
    pub fn rect(&self, id: WindowId) -> Option<Rect> {
        self.tiles.iter().find(|tile| tile.id == id).map(|tile| tile.rect)
            .or_else(|| self.floats.iter().find(|window| window.id == id).map(|window| window.rect))
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<WindowId> {
        self.floats.iter().rev().find(|window| window.rect.contains(x, y))
            .map(|window| window.id)
            .or_else(|| self.tiles.iter().find(|tile| tile.rect.contains(x, y)).map(|tile| tile.id))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    Key,
    PointerMove,
    PointerPress { x: i32, y: i32 },
    PointerRelease,
    Scroll,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowManager {
    outputs: Vec<OutputState>,
    active_output: u8,
    gaps: Gaps,
    windows: [Option<Window>; MAX_WINDOWS],
    generations: [u32; MAX_WINDOWS],
}

fn work_area_of(rect: Rect) -> Rect {
    Rect::new(rect.x, rect.y + BAR_HEIGHT, rect.width, rect.height - BAR_HEIGHT)
}

impl WindowManager {
    pub fn new(width: i32, height: i32) -> Result<Self, WmError> {
        if width <= 0 || height <= BAR_HEIGHT { return Err(WmError::InvalidOutput); }
        Ok(Self { outputs: alloc::vec![OutputState::new(0, Rect::new(0, 0, width, height))],
            active_output: 0, gaps: Gaps::NONE,
            windows: [None; MAX_WINDOWS], generations: [0; MAX_WINDOWS] })
    }

    pub fn output(&self) -> Rect { self.active_state().rect }
    pub fn outputs(&self) -> &[OutputState] { &self.outputs }
    pub fn active_output(&self) -> u8 { self.active_output }
    pub fn active_workspace(&self) -> u8 { self.active_state().active }

    fn active_index(&self) -> usize {
        self.output_index(self.active_output).unwrap_or(0)
    }

    fn active_state(&self) -> &OutputState {
        &self.outputs[self.active_index()]
    }

    fn active_state_mut(&mut self) -> &mut OutputState {
        let index = self.active_index();
        &mut self.outputs[index]
    }

    fn output_index(&self, id: u8) -> Result<usize, WmError> {
        self.outputs.iter().position(|output| output.id == id).ok_or(WmError::InvalidOutput)
    }

    pub fn workspace(&self, number: u8) -> Option<&Workspace> {
        self.active_state().workspace(number)
    }

    fn current(&self) -> &Workspace {
        let state = self.active_state();
        &state.workspaces[(state.active - 1) as usize]
    }

    fn current_mut(&mut self) -> &mut Workspace {
        let state = self.active_state_mut();
        &mut state.workspaces[(state.active - 1) as usize]
    }

    fn workspace_at(&self, index: usize, number: u8) -> Option<&Workspace> {
        self.outputs.get(index)?.workspace(number)
    }

    pub fn work_area(&self) -> Rect {
        work_area_of(self.active_state().rect)
    }

    pub fn window(&self, id: WindowId) -> Option<Window> {
        self.windows.get(id.slot as usize).and_then(|entry| *entry)
            .filter(|window| window.id == id)
    }

    pub fn ids(&self) -> Vec<WindowId> {
        self.windows.iter().filter_map(|entry| entry.map(|window| window.id)).collect()
    }

    fn next_id(&self) -> Result<WindowId, WmError> {
        let slot = self.windows.iter().enumerate()
            .position(|(slot, entry)| entry.is_none() && self.generations[slot] < u32::MAX)
            .ok_or(WmError::Full)?;
        let generation = self.generations[slot] + 1;
        Ok(WindowId { slot: slot as u8, generation })
    }

    fn register(&mut self, id: WindowId, minimum: MinSize, mode: Mode, workspace: u8) {
        self.generations[id.slot as usize] = id.generation;
        self.windows[id.slot as usize] = Some(Window { id, workspace, minimum, mode });
    }

    fn visible_count(&self) -> usize {
        let current = self.current();
        current.tree.ids().len() + current.floats.len()
    }

    fn layout_at(&self, index: usize, number: u8) -> Result<OutputLayout, WmError> {
        let output = self.outputs.get(index).ok_or(WmError::InvalidOutput)?;
        let workspace = output.workspace(number).ok_or(WmError::InvalidWorkspace)?;
        let work = work_area_of(output.rect);
        let tiles = workspace.tree.layout(work, self.gaps)?;
        let mut floats = Vec::new();
        for (z, id) in workspace.floats.iter().enumerate() {
            let Some(Window { mode: Mode::Floating(rect), .. }) = self.window(*id) else {
                return Err(WmError::StaleId);
            };
            floats.push(FloatLayout { id: *id, rect, z });
        }
        Ok(OutputLayout {
            output: output.id,
            bar: Rect::new(output.rect.x, output.rect.y, output.rect.width, BAR_HEIGHT),
            work, tiles, floats, focused: workspace.focused, workspace: number,
        })
    }

    pub fn layout(&self) -> Result<OutputLayout, WmError> {
        let index = self.active_index();
        let number = self.outputs[index].active;
        self.layout_at(index, number)
    }

    pub fn output_layout(&self, id: u8) -> Result<OutputLayout, WmError> {
        let index = self.output_index(id)?;
        let number = self.outputs[index].active;
        self.layout_at(index, number)
    }

    fn window_location(&self, id: WindowId) -> Option<(usize, u8)> {
        let window = self.window(id)?;
        for (index, output) in self.outputs.iter().enumerate() {
            if output.workspace(window.workspace).is_some_and(|workspace| workspace.has(id)) {
                return Some((index, window.workspace));
            }
        }
        None
    }

    /// Output a window currently belongs to, or `None` when the id is stale.
    pub fn window_output(&self, id: WindowId) -> Option<u8> {
        self.window_location(id).and_then(|(index, _)| self.outputs.get(index).map(|o| o.id))
    }

    /// Screen rectangle of a window when it is visible on its output's active
    /// workspace.
    pub fn visible_rect(&self, id: WindowId) -> Option<Rect> {
        let (index, number) = self.window_location(id)?;
        let output = self.outputs.get(index)?;
        if output.active != number { return None; }
        self.layout_at(index, number).ok()?.rect(id)
    }

    /// Add an independent output. Existing outputs keep their state and the
    /// active output, and therefore keyboard focus, does not change.
    pub fn add_output(&mut self, id: u8, rect: Rect) -> Result<(), WmError> {
        if rect.width <= 0 || rect.height <= BAR_HEIGHT || rect.x < 0 || rect.y < 0 {
            return Err(WmError::InvalidOutput);
        }
        if self.outputs.iter().any(|output| output.id == id) || self.outputs.len() >= MAX_OUTPUTS {
            return Err(WmError::InvalidOutput);
        }
        self.outputs.push(OutputState::new(id, rect));
        Ok(())
    }

    /// Change an output's rectangle. Floats move with their output and stay
    /// inside the new work area; the change is refused and nothing moves when
    /// a tiled workspace or float no longer fits.
    pub fn set_output_rect(&mut self, id: u8, rect: Rect) -> Result<(), WmError> {
        if rect.width <= 0 || rect.height <= BAR_HEIGHT || rect.x < 0 || rect.y < 0 {
            return Err(WmError::InvalidOutput);
        }
        let index = self.output_index(id)?;
        let old = self.outputs[index].rect;
        let dx = rect.x - old.x;
        let dy = rect.y - old.y;
        let new_work = work_area_of(rect);
        let gaps = self.gaps;
        let mut next = self.clone();
        let mut fitted: Vec<(WindowId, Rect)> = Vec::new();
        for number in 1..=WORKSPACES as u8 {
            let workspace = next.workspace_at(index, number).ok_or(WmError::InvalidWorkspace)?;
            workspace.tree.layout(new_work, gaps)?;
            for entry in &workspace.floats {
                let window = next.window(*entry).ok_or(WmError::StaleId)?;
                let Mode::Floating(old_rect) = window.mode else { return Err(WmError::NotFloating); };
                let moved = old_rect.translate(dx, dy);
                fitted.push((*entry, Self::fit_float_in(new_work, moved, window.minimum)?));
            }
        }
        for (entry, fitted_rect) in fitted {
            if let Some(window) = next.windows[entry.slot as usize].as_mut() {
                window.mode = Mode::Floating(fitted_rect);
            }
        }
        next.outputs[index].rect = rect;
        *self = next;
        Ok(())
    }

    /// Remove an output and migrate every one of its workspaces to the
    /// matching workspace number on one remaining output. Tile order is kept,
    /// floats keep their z-order and are clamped into the new work area, and
    /// no window is dropped.
    pub fn remove_output(&mut self, id: u8) -> Result<(), WmError> {
        let index = self.output_index(id)?;
        if self.outputs.len() <= 1 { return Err(WmError::InvalidOutput); }
        let active_index = self.active_index();
        let target_index = if index != active_index {
            active_index
        } else if index + 1 < self.outputs.len() {
            index + 1
        } else {
            index - 1
        };
        let target_id = self.outputs[target_index].id;
        for number in 1..=WORKSPACES as u8 {
            self.migrate_workspace(index, number, target_index)?;
        }
        self.outputs.remove(index);
        self.active_output = target_id;
        Ok(())
    }

    fn migrate_workspace(&mut self, source_index: usize, number: u8,
        target_index: usize) -> Result<(), WmError> {
        let source = self.outputs.get(source_index).ok_or(WmError::InvalidOutput)?
            .workspace(number).ok_or(WmError::InvalidWorkspace)?;
        let tile_ids = source.tree.ids();
        let float_ids = source.floats.clone();
        let source_mru = source.mru.clone();
        let source_focused = source.focused;
        let mut tiles: Vec<(WindowId, MinSize)> = Vec::new();
        for id in tile_ids {
            let window = self.window(id).ok_or(WmError::StaleId)?;
            tiles.push((id, window.minimum));
        }
        let mut floats: Vec<(WindowId, Rect, MinSize)> = Vec::new();
        for id in float_ids {
            let window = self.window(id).ok_or(WmError::StaleId)?;
            let Mode::Floating(rect) = window.mode else { return Err(WmError::NotFloating); };
            floats.push((id, rect, window.minimum));
        }
        let gaps = self.gaps;
        let target_rect = self.outputs.get(target_index).ok_or(WmError::InvalidOutput)?.rect;
        let target_work = work_area_of(target_rect);
        let target_output = &mut self.outputs[target_index];
        let workspace = &mut target_output.workspaces[(number - 1) as usize];
        let windows = &mut self.windows;
        for (id, minimum) in tiles {
            let tree = workspace.tree.clone();
            let next = if tree.root.is_none() {
                SplitTree::first(id, minimum, target_work, gaps)
            } else {
                let anchor = workspace.focused.filter(|entry| tree.contains(*entry))
                    .or_else(|| workspace.mru.iter().copied().find(|entry| tree.contains(*entry)))
                    .or_else(|| tree.ids().first().copied());
                match anchor {
                    Some(anchor) => tree.split(anchor, id, minimum, Axis::LeftRight, target_work, gaps)
                        .or_else(|_| tree.split(anchor, id, minimum, Axis::TopBottom, target_work, gaps)),
                    None => Err(TreeError::NoSpace),
                }
            };
            match next {
                Ok(tree) => {
                    workspace.tree = tree;
                    let window = windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?;
                    window.mode = Mode::Tiled;
                    window.workspace = number;
                }
                Err(_) => {
                    // No split space left: keep the window as a clamped float
                    // instead of losing it.
                    let wanted = Rect::new(target_work.x, target_work.y,
                        minimum.width.max(MIN_FLOAT.width),
                        minimum.height.max(MIN_FLOAT.height));
                    let fitted = Self::fit_float_relaxed(target_work, wanted, minimum);
                    let window = windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?;
                    window.mode = Mode::Floating(fitted);
                    window.workspace = number;
                    workspace.floats.push(id);
                }
            }
        }
        for (id, rect, minimum) in floats {
            let fitted = Self::fit_float_relaxed(target_work, rect, minimum);
            let window = windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?;
            window.mode = Mode::Floating(fitted);
            window.workspace = number;
            workspace.floats.push(id);
        }
        for id in source_mru {
            if workspace.has(id) && !workspace.mru.contains(&id) {
                workspace.mru.push(id);
            }
        }
        if workspace.focused.is_none() {
            workspace.focused = source_focused.filter(|id| workspace.has(*id))
                .or_else(|| workspace.mru.first().copied())
                .or_else(|| workspace.tree.ids().first().copied());
        }
        Ok(())
    }

    pub fn set_active_output(&mut self, id: u8) -> Result<(), WmError> {
        self.output_index(id)?;
        self.active_output = id;
        Ok(())
    }

    /// Previous or next output in left-to-right order, no wrap. Keyboard focus
    /// stays where it was on each output; the new active output's own focus is
    /// restored.
    pub fn cycle_output(&mut self, forward: bool) -> Option<u8> {
        if self.outputs.len() < 2 { return None; }
        let mut order: Vec<(i32, u8)> = self.outputs.iter().map(|o| (o.rect.x, o.id)).collect();
        order.sort();
        let current = order.iter().position(|(_, id)| *id == self.active_output)?;
        let next = if forward {
            if current + 1 >= order.len() { return None; }
            current + 1
        } else {
            if current == 0 { return None; }
            current - 1
        };
        let id = order[next].1;
        self.active_output = id;
        Some(id)
    }

    pub fn set_gaps(&mut self, inner: i32, outer: i32) -> Result<(), WmError> {
        let gaps = Gaps::new(inner, outer)?;
        let mut next = self.clone();
        for output in &next.outputs {
            let work = work_area_of(output.rect);
            for workspace in &output.workspaces {
                workspace.tree.layout(work, gaps)?;
            }
        }
        next.gaps = gaps;
        *self = next;
        Ok(())
    }

    pub fn resize_output(&mut self, width: i32, height: i32) -> Result<(), WmError> {
        if width <= 0 || height <= BAR_HEIGHT { return Err(WmError::InvalidOutput); }
        let rect = self.active_state().rect;
        self.set_output_rect(self.active_output, Rect::new(rect.x, rect.y, width, height))
    }

    pub fn open_tiled(&mut self, minimum: MinSize, explicit: Option<Axis>) -> Result<WindowId, WmError> {
        if self.visible_count() >= MAX_VISIBLE { return Err(WmError::Full); }
        let id = self.next_id()?;
        let minimum = MinSize::new(minimum.width, minimum.height);
        let area = self.work_area();
        let gaps = self.gaps;
        let layout = self.layout()?;
        let number = self.active_workspace();
        let workspace = self.current();
        let next = if workspace.tree.root.is_none() {
            SplitTree::first(id, minimum, area, gaps)?
        } else {
            let target = workspace.focused.filter(|focused| workspace.tree.contains(*focused))
                .or_else(|| workspace.mru.iter().copied().find(|entry| workspace.tree.contains(*entry)))
                .or_else(|| workspace.tree.ids().first().copied()).ok_or(WmError::StaleId)?;
            let target_rect = layout.rect(target).ok_or(WmError::StaleId)?;
            let axis = explicit.or(workspace.next_axis).unwrap_or_else(|| {
                if target_rect.width >= target_rect.height { Axis::LeftRight } else { Axis::TopBottom }
            });
            workspace.tree.split(target, id, minimum, axis, area, gaps)
                .or_else(|error| if error == TreeError::NoSpace && explicit.is_none() {
                    workspace.tree.split(target, id, minimum, axis.other(), area, gaps)
                } else { Err(error) })?
        };
        self.current_mut().tree = next;
        self.current_mut().focus(id);
        self.register(id, minimum, Mode::Tiled, number);
        Ok(id)
    }

    fn fit_float(&self, id: WindowId, rect: Rect, minimum: MinSize) -> Result<Rect, WmError> {
        let work = match self.window_location(id) {
            Some((index, _)) => work_area_of(self.outputs[index].rect),
            None => self.work_area(),
        };
        Self::fit_float_in(work, rect, minimum)
    }

    fn fit_float_in(work: Rect, rect: Rect, minimum: MinSize) -> Result<Rect, WmError> {
        let width = rect.width.max(minimum.width.max(MIN_FLOAT.width));
        let height = rect.height.max(minimum.height.max(MIN_FLOAT.height));
        if width > work.width || height > work.height { return Err(WmError::NoSpace); }
        Ok(Rect::new(rect.x.clamp(work.x, work.right() - width),
            rect.y.clamp(work.y, work.bottom() - height), width, height))
    }

    fn fit_float_relaxed(work: Rect, rect: Rect, minimum: MinSize) -> Rect {
        let width = rect.width.max(minimum.width.max(MIN_FLOAT.width)).min(work.width).max(1);
        let height = rect.height.max(minimum.height.max(MIN_FLOAT.height)).min(work.height).max(1);
        Rect::new(rect.x.clamp(work.x, work.right() - width),
            rect.y.clamp(work.y, work.bottom() - height), width, height)
    }

    pub fn open_float(&mut self, rect: Rect, minimum: MinSize) -> Result<WindowId, WmError> {
        if self.visible_count() >= MAX_VISIBLE { return Err(WmError::Full); }
        let id = self.next_id()?;
        let fitted = Self::fit_float_in(self.work_area(), rect, minimum)?;
        let number = self.active_workspace();
        let workspace = self.current_mut();
        workspace.floats.push(id);
        workspace.focus(id);
        self.register(id, minimum, Mode::Floating(fitted), number);
        Ok(id)
    }

    pub fn close(&mut self, id: WindowId) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        let (index, _) = self.window_location(id).ok_or(WmError::StaleId)?;
        let workspace = self.outputs[index].workspace_mut(window.workspace)?;
        if window.mode == Mode::Tiled { workspace.tree = workspace.tree.close(id)?; }
        workspace.forget(id);
        self.windows[id.slot as usize] = None;
        Ok(())
    }

    pub fn focus(&mut self, id: WindowId) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        let (index, _) = self.window_location(id).ok_or(WmError::StaleId)?;
        if self.outputs[index].active != window.workspace { return Err(WmError::StaleId); }
        self.outputs[index].workspace_mut(window.workspace)?.focus(id);
        Ok(())
    }

    pub fn focused(&self) -> Option<WindowId> { self.current().focused }
    pub fn route_owner(&self) -> Option<WindowId> { self.focused() }

    pub fn switch_workspace(&mut self, number: u8) -> Result<(), WmError> {
        if !(1..=WORKSPACES as u8).contains(&number) { return Err(WmError::InvalidWorkspace); }
        self.active_state_mut().active = number;
        Ok(())
    }

    pub fn set_next_axis(&mut self, axis: Option<Axis>) {
        self.current_mut().next_axis = axis;
    }

    pub fn swap_tiles(&mut self, a: WindowId, b: WindowId) -> Result<(), WmError> {
        let left = self.window(a).ok_or(WmError::StaleId)?;
        let right = self.window(b).ok_or(WmError::StaleId)?;
        let (left_index, _) = self.window_location(a).ok_or(WmError::StaleId)?;
        let (right_index, _) = self.window_location(b).ok_or(WmError::StaleId)?;
        if left_index != right_index || left.workspace != right.workspace
            || left.mode != Mode::Tiled || right.mode != Mode::Tiled {
            return Err(WmError::NotTiled);
        }
        let area = work_area_of(self.outputs[left_index].rect);
        let gaps = self.gaps;
        let workspace = self.outputs[left_index].workspace_mut(left.workspace)?;
        workspace.tree = workspace.tree.swap(a, b, area, gaps)?;
        Ok(())
    }

    pub fn move_to_workspace(&mut self, id: WindowId, number: u8) -> Result<(), WmError> {
        if !(1..=WORKSPACES as u8).contains(&number) { return Err(WmError::InvalidWorkspace); }
        let window = self.window(id).ok_or(WmError::StaleId)?;
        if window.workspace == number { return Ok(()); }
        let (index, _) = self.window_location(id).ok_or(WmError::StaleId)?;
        let mut next = self.clone();
        let area = work_area_of(next.outputs[index].rect);
        let gaps = next.gaps;
        {
            let old = next.outputs[index].workspace_mut(window.workspace)?;
            if window.mode == Mode::Tiled { old.tree = old.tree.close(id)?; }
            old.forget(id);
        }
        let target = next.outputs[index].workspace_mut(number)?;
        if target.tree.ids().len() + target.floats.len() >= MAX_VISIBLE { return Err(WmError::Full); }
        match window.mode {
            Mode::Tiled => {
                let minimum = MinSize::new(window.minimum.width, window.minimum.height);
                target.tree = if let Some(existing) = target.focused.filter(|entry| target.tree.contains(*entry))
                    .or_else(|| target.mru.iter().copied().find(|entry| target.tree.contains(*entry)))
                    .or_else(|| target.tree.ids().first().copied()) {
                    target.tree.split(existing, id, minimum, Axis::LeftRight, area, gaps)
                        .or_else(|_| target.tree.split(existing, id, minimum, Axis::TopBottom, area, gaps))?
                } else { SplitTree::first(id, minimum, area, gaps)? };
            }
            Mode::Floating(_) => target.floats.push(id),
        }
        target.focus(id);
        next.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.workspace = number;
        *self = next;
        Ok(())
    }

    pub fn set_minimum(&mut self, id: WindowId, minimum: MinSize) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        let minimum = if window.mode == Mode::Tiled {
            MinSize::new(minimum.width, minimum.height)
        } else { MinSize { width: minimum.width.max(MIN_FLOAT.width),
            height: minimum.height.max(MIN_FLOAT.height) } };
        let (index, _) = self.window_location(id).ok_or(WmError::StaleId)?;
        let area = work_area_of(self.outputs[index].rect);
        let gaps = self.gaps;
        if window.mode == Mode::Tiled {
            let workspace = self.outputs[index].workspace_mut(window.workspace)?;
            let tree = workspace.tree.set_minimum(id, minimum, area, gaps)?;
            workspace.tree = tree;
        } else if let Mode::Floating(rect) = window.mode {
            let fitted = Self::fit_float_in(area, rect, minimum)?;
            self.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.mode = Mode::Floating(fitted);
        }
        self.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.minimum = minimum;
        Ok(())
    }

    pub fn resize_divider(&mut self, id: WindowId, axis: Axis, delta: i32) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        if window.mode != Mode::Tiled { return Err(WmError::NotTiled); }
        let (index, _) = self.window_location(id).ok_or(WmError::StaleId)?;
        let area = work_area_of(self.outputs[index].rect);
        let gaps = self.gaps;
        let workspace = self.outputs[index].workspace_mut(window.workspace)?;
        workspace.tree = workspace.tree.resize(id, axis, delta, area, gaps)?;
        Ok(())
    }

    pub fn move_float(&mut self, id: WindowId, rect: Rect) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        if !matches!(window.mode, Mode::Floating(_)) { return Err(WmError::NotFloating); }
        let fitted = self.fit_float(id, rect, window.minimum)?;
        self.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.mode = Mode::Floating(fitted);
        Ok(())
    }

    pub fn toggle_float(&mut self, id: WindowId) -> Result<(), WmError> {
        let window = self.window(id).ok_or(WmError::StaleId)?;
        let mut next = self.clone();
        let (index, _) = next.window_location(id).ok_or(WmError::StaleId)?;
        let area = work_area_of(next.outputs[index].rect);
        let gaps = next.gaps;
        match window.mode {
            Mode::Tiled => {
                let rect = next.layout_at(index, window.workspace)?.rect(id).ok_or(WmError::StaleId)?;
                let workspace = next.outputs[index].workspace_mut(window.workspace)?;
                workspace.tree = workspace.tree.close(id)?;
                workspace.floats.push(id);
                workspace.focus(id);
                next.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.mode = Mode::Floating(rect);
            }
            Mode::Floating(_) => {
                let workspace = next.outputs[index].workspace_mut(window.workspace)?;
                let minimum = MinSize::new(window.minimum.width, window.minimum.height);
                let target = workspace.focused.filter(|entry| workspace.tree.contains(*entry))
                    .or_else(|| workspace.tree.ids().first().copied());
                let tree = if let Some(target) = target {
                    workspace.tree.split(target, id, minimum, Axis::LeftRight, area, gaps)
                        .or_else(|_| workspace.tree.split(target, id, minimum, Axis::TopBottom, area, gaps))?
                } else { SplitTree::first(id, minimum, area, gaps)? };
                workspace.tree = tree;
                workspace.floats.retain(|entry| *entry != id);
                workspace.focus(id);
                next.windows[id.slot as usize].as_mut().ok_or(WmError::StaleId)?.mode = Mode::Tiled;
            }
        }
        *self = next;
        Ok(())
    }

    pub fn focus_direction(&mut self, direction: Direction) -> Result<Option<WindowId>, WmError> {
        let layout = self.layout()?;
        let Some(current) = layout.focused else { return Ok(None); };
        let Some(origin) = layout.rect(current) else { return Err(WmError::StaleId); };
        let center = |rect: Rect| (rect.x as i64 * 2 + rect.width as i64,
            rect.y as i64 * 2 + rect.height as i64);
        let (cx, cy) = center(origin);
        let mut best: Option<(WindowId, (u8, i64, i64, usize, WindowId))> = None;
        let mru = &self.current().mru;
        for (id, rect) in layout.tiles.iter().map(|tile| (tile.id, tile.rect))
            .chain(layout.floats.iter().map(|float| (float.id, float.rect))) {
            if id == current { continue; }
            let (tx, ty) = center(rect);
            let ahead = match direction {
                Direction::Left => tx < cx,
                Direction::Right => tx > cx,
                Direction::Up => ty < cy,
                Direction::Down => ty > cy,
            };
            if !ahead { continue; }
            let overlap = match direction.axis() {
                Axis::LeftRight => origin.y < rect.bottom() && rect.y < origin.bottom(),
                Axis::TopBottom => origin.x < rect.right() && rect.x < origin.right(),
            };
            let edge = match direction {
                Direction::Left => (origin.x - rect.right()).max(0),
                Direction::Right => (rect.x - origin.right()).max(0),
                Direction::Up => (origin.y - rect.bottom()).max(0),
                Direction::Down => (rect.y - origin.bottom()).max(0),
            } as i64;
            let cross = match direction.axis() {
                Axis::LeftRight => (ty - cy).abs(),
                Axis::TopBottom => (tx - cx).abs(),
            };
            let rank = (u8::from(!overlap), edge, cross,
                mru.iter().position(|entry| *entry == id).unwrap_or(usize::MAX), id);
            if best.as_ref().is_none_or(|(_, old)| rank < *old) { best = Some((id, rank)); }
        }
        if let Some((id, _)) = best { self.focus(id)?; return Ok(Some(id)); }
        Ok(None)
    }

    pub fn focus_next(&mut self, backwards: bool) -> Option<WindowId> {
        let ids = self.current().mru.clone();
        if ids.is_empty() { return None; }
        let current = self.focused().and_then(|id| ids.iter().position(|entry| *entry == id)).unwrap_or(0);
        let next = if backwards { (current + ids.len() - 1) % ids.len() } else { (current + 1) % ids.len() };
        let id = ids[next];
        self.focus(id).ok()?;
        Some(id)
    }

    pub fn click(&mut self, x: i32, y: i32) -> Result<Option<WindowId>, WmError> {
        let Some(index) = self.outputs.iter().position(|output| output.rect.contains(x, y)) else {
            return Ok(None);
        };
        // A deliberate pointer click on an output makes it the active output.
        self.active_output = self.outputs[index].id;
        let layout = self.layout()?;
        if layout.bar.contains(x, y) {
            let start = layout.bar.x + 8;
            if y >= layout.bar.y + 2 && y < layout.bar.y + 30
                && x >= start && x < start + WORKSPACES as i32 * 28 {
                let number = ((x - start) / 28 + 1) as u8;
                self.switch_workspace(number)?;
            }
            return Ok(None);
        }
        let hit = layout.hit(x, y);
        if let Some(id) = hit { self.focus(id)?; }
        Ok(hit)
    }

    pub fn route_input(&mut self, event: InputEvent) -> Result<Option<WindowId>, WmError> {
        match event {
            InputEvent::PointerPress { x, y } => self.click(x, y),
            _ => Ok(self.focused()),
        }
    }
}
