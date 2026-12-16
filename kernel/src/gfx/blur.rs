use alloc::vec::Vec;

use super::{Rect, MAX_BLUR_RADIUS};

/// Columns the vertical blur pass handles at a time: sixteen 32-bit pixels make
/// one 64-byte cache line.
const BLUR_STRIP: usize = 16;

/// Index of a blurred sample, clamped to the rectangle.
///
/// Clamping instead of reading a neighbouring pixel keeps the blur inside the
/// rectangle it was asked for, so a damage-limited blur never reads memory the
/// caller does not own, and the edge keeps the colour it already has.
#[inline]
fn clamp_index(index: i32, length: i32) -> usize {
    index.clamp(0, length - 1) as usize
}

/// Smallest multiplier that turns `sum * reciprocal >> 32` into `sum / taps`.
#[inline]
fn box_reciprocal(taps: u32) -> u64 {
    (1u64 << 32) / taps as u64 + 1
}

/// One channel of a box average, rounded down, without a division.
#[inline]
fn box_average(sum: i32, reciprocal: u64) -> u32 {
    ((sum.max(0) as u64 * reciprocal) >> 32) as u32
}

/// Box-blur the back buffer inside `rect`, in place.
///
/// Separable and integer only: one horizontal pass into the scratch row buffer
/// and one vertical pass back into the back buffer. Both passes slide a window
/// of `2 * radius + 1` samples with one add and one subtract per pixel, so the
/// cost per pixel is two reads, one write and three multiplies whatever the
/// radius is: a 2 px blur costs what a 20 px blur costs. The only lever that
/// changes the price is the area, and the caller keeps that small by blurring
/// the damage rectangle, not the screen. Edge pixels are clamped, never
/// wrapped, so the blur has no bright seams at the border.
///
/// Returns the number of pixels blurred. Zero means the scratch buffer could
/// not be allocated, and the caller keeps a sharp backdrop instead.
pub(super) fn blur_region(
    back: &mut [u32],
    stride: i32,
    rect: Rect,
    radius: i32,
    scratch: &mut Vec<u32>,
) -> i64 {
    if rect.is_empty() {
        return 0;
    }
    let radius = radius.clamp(1, MAX_BLUR_RADIUS);
    let width = rect.width as usize;
    let height = rect.height as usize;
    let taps = (2 * radius + 1) as u32;
    let reciprocal = box_reciprocal(taps);
    // One row for the horizontal pass, or one strip of columns for the vertical
    // pass, whichever is larger.
    let strip_max = BLUR_STRIP.min(width);
    let needed = width.max(strip_max * height);
    if scratch.len() < needed {
        if scratch.try_reserve_exact(needed - scratch.len()).is_err() {
            return 0;
        }
        scratch.resize(needed, 0);
    }

    // The back buffer is opaque, so every blurred pixel is opaque too.
    const BLUR_ALPHA: u32 = 0xFF00_0000;
    let reach = radius as usize;
    let stride = stride as usize;
    let base_row = rect.y as usize;
    let base_column = rect.x as usize;

    // Horizontal pass: read the original row, write the blend into the scratch.
    for y in 0..height {
        let start = (base_row + y) * stride + base_column;
        let line = &back[start..start + width];
        let mut red = 0i32;
        let mut green = 0i32;
        let mut blue = 0i32;
        for offset in -radius..=radius {
            let pixel = line[clamp_index(offset, rect.width)];
            red += ((pixel >> 16) & 0xFF) as i32;
            green += ((pixel >> 8) & 0xFF) as i32;
            blue += (pixel & 0xFF) as i32;
        }
        for x in 0..width {
            scratch[x] = BLUR_ALPHA
                | (box_average(red, reciprocal) << 16)
                | (box_average(green, reciprocal) << 8)
                | box_average(blue, reciprocal);
            let leaving = line[if x >= reach { x - reach } else { 0 }];
            let entering = line[if x + reach + 1 < width { x + reach + 1 } else { width - 1 }];
            red += ((entering >> 16) & 0xFF) as i32 - ((leaving >> 16) & 0xFF) as i32;
            green += ((entering >> 8) & 0xFF) as i32 - ((leaving >> 8) & 0xFF) as i32;
            blue += (entering & 0xFF) as i32 - (leaving & 0xFF) as i32;
        }
        back[start..start + width].copy_from_slice(&scratch[..width]);
    }

    // Vertical pass, in strips of `BLUR_STRIP` columns. Sixteen pixels are one
    // 64-byte cache line, so a strip reads every line of the rectangle once and
    // keeps it; walking a single column instead would take a cache miss per
    // pixel and cost four times as much on a real screen.
    let mut x0 = 0usize;
    while x0 < width {
        let strip = strip_max.min(width - x0);
        for y in 0..height {
            let source = (base_row + y) * stride + base_column + x0;
            let destination = y * strip;
            scratch[destination..destination + strip]
                .copy_from_slice(&back[source..source + strip]);
        }
        for column in 0..strip {
            let mut red = 0i32;
            let mut green = 0i32;
            let mut blue = 0i32;
            for offset in -radius..=radius {
                let pixel = scratch[clamp_index(offset, rect.height) * strip + column];
                red += ((pixel >> 16) & 0xFF) as i32;
                green += ((pixel >> 8) & 0xFF) as i32;
                blue += (pixel & 0xFF) as i32;
            }
            for y in 0..height {
                let index = (base_row + y) * stride + base_column + x0 + column;
                back[index] = BLUR_ALPHA
                    | (box_average(red, reciprocal) << 16)
                    | (box_average(green, reciprocal) << 8)
                    | box_average(blue, reciprocal);
                let leaving = scratch[if y >= reach { y - reach } else { 0 } * strip + column];
                let entering = scratch
                    [if y + reach + 1 < height { y + reach + 1 } else { height - 1 } * strip + column];
                red += ((entering >> 16) & 0xFF) as i32 - ((leaving >> 16) & 0xFF) as i32;
                green += ((entering >> 8) & 0xFF) as i32 - ((leaving >> 8) & 0xFF) as i32;
                blue += (entering & 0xFF) as i32 - (leaving & 0xFF) as i32;
            }
        }
        x0 += strip;
    }

    rect.area()
}

