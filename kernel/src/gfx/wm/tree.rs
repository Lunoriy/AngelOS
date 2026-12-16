use alloc::boxed::Box;
use alloc::vec::Vec;

use super::super::Rect;

pub const MIN_TILE: MinSize = MinSize { width: 320, height: 240 };
pub const HALF: u16 = 32768;
const QUARTER: i32 = 16384;
const THREE_QUARTERS: i32 = 49152;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowId {
    pub slot: u8,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinSize {
    pub width: i32,
    pub height: i32,
}

impl MinSize {
    pub fn new(width: i32, height: i32) -> Self {
        Self { width: width.max(MIN_TILE.width), height: height.max(MIN_TILE.height) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    LeftRight,
    TopBottom,
}

impl Axis {
    pub fn other(self) -> Self {
        match self {
            Self::LeftRight => Self::TopBottom,
            Self::TopBottom => Self::LeftRight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeError {
    NotFound,
    Duplicate,
    NoSpace,
    BadGap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gaps {
    pub inner: i32,
    pub outer: i32,
}

impl Gaps {
    pub const NONE: Self = Self { inner: 0, outer: 0 };

    pub fn new(inner: i32, outer: i32) -> Result<Self, TreeError> {
        if (0..=16).contains(&inner) && inner % 2 == 0
            && (0..=16).contains(&outer) && outer % 2 == 0 {
            Ok(Self { inner, outer })
        } else {
            Err(TreeError::BadGap)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub id: WindowId,
    pub rect: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Leaf { id: WindowId, minimum: MinSize },
    Split { axis: Axis, ratio: u16, first: Box<Node>, second: Box<Node> },
}

impl Node {
    fn contains(&self, id: WindowId) -> bool {
        match self {
            Self::Leaf { id: leaf, .. } => *leaf == id,
            Self::Split { first, second, .. } => first.contains(id) || second.contains(id),
        }
    }

    fn ids(&self, out: &mut Vec<WindowId>) {
        match self {
            Self::Leaf { id, .. } => out.push(*id),
            Self::Split { first, second, .. } => {
                first.ids(out);
                second.ids(out);
            }
        }
    }

    fn minimum(&self, gap: i32) -> MinSize {
        match self {
            Self::Leaf { minimum, .. } => *minimum,
            Self::Split { axis, first, second, .. } => {
                let a = first.minimum(gap);
                let b = second.minimum(gap);
                match axis {
                    Axis::LeftRight => MinSize {
                        width: a.width.saturating_add(gap).saturating_add(b.width),
                        height: a.height.max(b.height),
                    },
                    Axis::TopBottom => MinSize {
                        width: a.width.max(b.width),
                        height: a.height.saturating_add(gap).saturating_add(b.height),
                    },
                }
            }
        }
    }

    fn replace_leaf(&self, target: WindowId, replacement: &Node) -> Result<Self, TreeError> {
        match self {
            Self::Leaf { id, .. } if *id == target => Ok(replacement.clone()),
            Self::Leaf { .. } => Err(TreeError::NotFound),
            Self::Split { axis, ratio, first, second } => {
                if first.contains(target) {
                    Ok(Self::Split { axis: *axis, ratio: *ratio,
                        first: Box::new(first.replace_leaf(target, replacement)?),
                        second: second.clone() })
                } else {
                    Ok(Self::Split { axis: *axis, ratio: *ratio,
                        first: first.clone(),
                        second: Box::new(second.replace_leaf(target, replacement)?) })
                }
            }
        }
    }

    fn without(&self, target: WindowId) -> Result<Option<Self>, TreeError> {
        match self {
            Self::Leaf { id, .. } if *id == target => Ok(None),
            Self::Leaf { .. } => Err(TreeError::NotFound),
            Self::Split { axis, ratio, first, second } => {
                if first.contains(target) {
                    match first.without(target)? {
                        None => Ok(Some((**second).clone())),
                        Some(next) => Ok(Some(Self::Split { axis: *axis, ratio: *ratio,
                            first: Box::new(next), second: second.clone() })),
                    }
                } else {
                    match second.without(target)? {
                        None => Ok(Some((**first).clone())),
                        Some(next) => Ok(Some(Self::Split { axis: *axis, ratio: *ratio,
                            first: first.clone(), second: Box::new(next) })),
                    }
                }
            }
        }
    }

    fn swapped(&self, a: WindowId, b: WindowId, left: &Node, right: &Node) -> Self {
        match self {
            Self::Leaf { id, .. } if *id == a => right.clone(),
            Self::Leaf { id, .. } if *id == b => left.clone(),
            Self::Leaf { .. } => self.clone(),
            Self::Split { axis, ratio, first, second } => Self::Split {
                axis: *axis, ratio: *ratio,
                first: Box::new(first.swapped(a, b, left, right)),
                second: Box::new(second.swapped(a, b, left, right)),
            },
        }
    }

    fn cut(&self, rect: Rect, gap: i32) -> Result<(Rect, Rect), TreeError> {
        let Self::Split { axis, ratio, first, second } = self else {
            return Err(TreeError::NotFound);
        };
        let a = first.minimum(gap);
        let b = second.minimum(gap);
        let available = match axis {
            Axis::LeftRight => rect.width - gap,
            Axis::TopBottom => rect.height - gap,
        };
        let (min_a, min_b, cross) = match axis {
            Axis::LeftRight => (a.width, b.width, rect.height >= a.height.max(b.height)),
            Axis::TopBottom => (a.height, b.height, rect.width >= a.width.max(b.width)),
        };
        if available <= 0 || !cross || min_a.saturating_add(min_b) > available {
            return Err(TreeError::NoSpace);
        }
        let low = min_a.max((available as i64 * QUARTER as i64 / 65536) as i32);
        let high = (available - min_b).min((available as i64 * THREE_QUARTERS as i64 / 65536) as i32);
        if low > high {
            return Err(TreeError::NoSpace);
        }
        let desired = (available as i64 * *ratio as i64 / 65536) as i32;
        let first_size = desired.clamp(low, high);
        Ok(match axis {
            Axis::LeftRight => (
                Rect::new(rect.x, rect.y, first_size, rect.height),
                Rect::new(rect.x + first_size + gap, rect.y, available - first_size, rect.height),
            ),
            Axis::TopBottom => (
                Rect::new(rect.x, rect.y, rect.width, first_size),
                Rect::new(rect.x, rect.y + first_size + gap, rect.width, available - first_size),
            ),
        })
    }

    fn layout(&self, rect: Rect, gap: i32, out: &mut Vec<Tile>) -> Result<(), TreeError> {
        match self {
            Self::Leaf { id, minimum } => {
                if rect.width < minimum.width || rect.height < minimum.height {
                    return Err(TreeError::NoSpace);
                }
                out.push(Tile { id: *id, rect });
                Ok(())
            }
            Self::Split { first, second, .. } => {
                let (a, b) = self.cut(rect, gap)?;
                first.layout(a, gap, out)?;
                second.layout(b, gap, out)
            }
        }
    }

    fn resize_near(&self, target: WindowId, axis: Axis, delta: i32, rect: Rect,
        gap: i32) -> Result<(Self, bool), TreeError> {
        let Self::Split { axis: own_axis, ratio, first, second } = self else {
            return Ok((self.clone(), false));
        };
        let (first_rect, second_rect) = self.cut(rect, gap)?;
        if first.contains(target) {
            let (next, found) = first.resize_near(target, axis, delta, first_rect, gap)?;
            if found {
                return Ok((Self::Split { axis: *own_axis, ratio: *ratio,
                    first: Box::new(next), second: second.clone() }, true));
            }
        } else if second.contains(target) {
            let (next, found) = second.resize_near(target, axis, delta, second_rect, gap)?;
            if found {
                return Ok((Self::Split { axis: *own_axis, ratio: *ratio,
                    first: first.clone(), second: Box::new(next) }, true));
            }
        } else {
            return Ok((self.clone(), false));
        }
        if *own_axis != axis {
            return Ok((self.clone(), false));
        }
        let available = match axis {
            Axis::LeftRight => rect.width - gap,
            Axis::TopBottom => rect.height - gap,
        };
        let a = first.minimum(gap);
        let b = second.minimum(gap);
        let min_a = if axis == Axis::LeftRight { a.width } else { a.height };
        let min_b = if axis == Axis::LeftRight { b.width } else { b.height };
        let low = min_a.max((available as i64 * QUARTER as i64 / 65536) as i32);
        let high = (available - min_b).min((available as i64 * THREE_QUARTERS as i64 / 65536) as i32);
        let old = if axis == Axis::LeftRight { first_rect.width } else { first_rect.height };
        let cut = old.saturating_add(delta).clamp(low, high);
        let next_ratio = ((cut as i64 * 65536 + available as i64 - 1)
            / available as i64).min(u16::MAX as i64) as u16;
        Ok((Self::Split { axis: *own_axis, ratio: next_ratio,
            first: first.clone(), second: second.clone() }, true))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SplitTree {
    pub root: Option<Node>,
}

impl SplitTree {
    pub fn new() -> Self { Self { root: None } }

    pub fn ids(&self) -> Vec<WindowId> {
        let mut ids = Vec::new();
        if let Some(root) = &self.root { root.ids(&mut ids); }
        ids
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.root.as_ref().is_some_and(|root| root.contains(id))
    }

    pub fn minimum(&self, gap: i32) -> MinSize {
        self.root.as_ref().map(|root| root.minimum(gap)).unwrap_or(MinSize { width: 0, height: 0 })
    }

    pub fn layout(&self, area: Rect, gaps: Gaps) -> Result<Vec<Tile>, TreeError> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            let rect = Rect::new(area.x + gaps.outer, area.y + gaps.outer,
                area.width - 2 * gaps.outer, area.height - 2 * gaps.outer);
            root.layout(rect, gaps.inner, &mut out)?;
        }
        Ok(out)
    }

    pub fn first(id: WindowId, minimum: MinSize, area: Rect, gaps: Gaps) -> Result<Self, TreeError> {
        let tree = Self { root: Some(Node::Leaf { id, minimum }) };
        tree.layout(area, gaps)?;
        Ok(tree)
    }

    pub fn split(&self, target: WindowId, id: WindowId, minimum: MinSize, axis: Axis,
        area: Rect, gaps: Gaps) -> Result<Self, TreeError> {
        if self.contains(id) { return Err(TreeError::Duplicate); }
        let root = self.root.as_ref().ok_or(TreeError::NotFound)?;
        let old = self.leaf(target).ok_or(TreeError::NotFound)?;
        let branch = Node::Split { axis, ratio: HALF,
            first: Box::new(old), second: Box::new(Node::Leaf { id, minimum }) };
        let tree = Self { root: Some(root.replace_leaf(target, &branch)?) };
        tree.layout(area, gaps)?;
        Ok(tree)
    }

    pub fn close(&self, target: WindowId) -> Result<Self, TreeError> {
        let root = self.root.as_ref().ok_or(TreeError::NotFound)?;
        Ok(Self { root: root.without(target)? })
    }

    pub fn resize(&self, target: WindowId, axis: Axis, delta: i32, area: Rect,
        gaps: Gaps) -> Result<Self, TreeError> {
        let root = self.root.as_ref().ok_or(TreeError::NotFound)?;
        let rect = Rect::new(area.x + gaps.outer, area.y + gaps.outer,
            area.width - 2 * gaps.outer, area.height - 2 * gaps.outer);
        let (next, found) = root.resize_near(target, axis, delta, rect, gaps.inner)?;
        if !found { return Err(TreeError::NotFound); }
        let tree = Self { root: Some(next) };
        tree.layout(area, gaps)?;
        Ok(tree)
    }

    pub fn set_minimum(&self, target: WindowId, minimum: MinSize, area: Rect,
        gaps: Gaps) -> Result<Self, TreeError> {
        let root = self.root.as_ref().ok_or(TreeError::NotFound)?;
        let tree = Self { root: Some(root.replace_leaf(target,
            &Node::Leaf { id: target, minimum })?) };
        tree.layout(area, gaps)?;
        Ok(tree)
    }

    pub fn leaf(&self, target: WindowId) -> Option<Node> {
        fn find(node: &Node, target: WindowId) -> Option<Node> {
            match node {
                Node::Leaf { id, .. } if *id == target => Some(node.clone()),
                Node::Leaf { .. } => None,
                Node::Split { first, second, .. } => find(first, target).or_else(|| find(second, target)),
            }
        }
        self.root.as_ref().and_then(|root| find(root, target))
    }

    pub fn swap(&self, a: WindowId, b: WindowId, area: Rect,
        gaps: Gaps) -> Result<Self, TreeError> {
        if a == b { return Ok(self.clone()); }
        let left = self.leaf(a).ok_or(TreeError::NotFound)?;
        let right = self.leaf(b).ok_or(TreeError::NotFound)?;
        let tree = Self { root: Some(self.root.as_ref().ok_or(TreeError::NotFound)?
            .swapped(a, b, &left, &right)) };
        tree.layout(area, gaps)?;
        Ok(tree)
    }
}
