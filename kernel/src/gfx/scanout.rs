use super::{cycles_to_us, encode_scanout, now_cycles, Compositor, Framebuffer, Rect, OPAQUE};

pub type FrameFlush = fn(Rect, Option<OpaqueRegion<'_>>);

#[derive(Clone, Copy)]
pub(super) struct ScanoutFlush {
    base: u64,
    flush: FrameFlush,
    host_copies: bool,
}

/// A rectangle whose final pixels come from the opaque wallpaper alone.
pub struct OpaqueRegion<'a> {
    pub rect: Rect,
    pub pixels: &'a [u32],
    pub revision: u64,
}

pub(super) struct CursorPlane {
    base: u64,
    update: fn(Option<(u32, u32)>) -> bool,
}

impl Compositor {
    /// Complete the frame on a scanout that needs an explicit update after
    /// the CPU writes its backing memory.
    pub fn set_scanout_flush(&mut self, target: Framebuffer, flush: FrameFlush, host_copies: bool) {
        self.scanout_flush = Some(ScanoutFlush {
            base: target.base,
            flush,
            host_copies,
        });
    }

    /// Copy the damaged rectangles to the framebuffer and measure the copy.
    ///
    /// Returns the number of pixels written. Nothing is written when the frame
    /// is unchanged, so an idle frame costs no bus traffic at all.
    pub fn present(&mut self) -> i64 {
        if self.outputs.is_empty() {
            return 0;
        }
        let start = now_cycles();
        let mut written = 0i64;
        let mut rects = 0u64;
        let stride = self.stride;
        let bounds = self.bounds();
        for output in self.outputs.iter().copied() {
            let target = output.target;
            let flush = self.scanout_flush.filter(|sink| sink.base == target.base);
            let visible = output.rect.intersect(&bounds);
            if visible.is_empty() {
                continue;
            }
            let mut updated = Rect::EMPTY;
            for rect in self.repaint.iter().copied() {
                let clipped = rect.intersect(&visible);
                if clipped.is_empty() {
                    continue;
                }
                rects += 1;
                if flush.is_some() {
                    updated = updated.union(&clipped);
                }
                for y in clipped.y..clipped.bottom() {
                    let source_row = y as usize * stride as usize;
                    let local_y = (y - output.rect.y) as u64;
                    let destination_row = target.base + local_y * target.stride as u64 * 4;
                    for x in clipped.x..clipped.right() {
                        let pixel = self.back[source_row + x as usize];
                        let encoded = encode_scanout(target, pixel);
                        let local_x = (x - output.rect.x) as u64;
                        let address = destination_row + local_x * 4;
                        // SAFETY: the base and stride come from the validated
                        // output framebuffer; the rectangle is clipped to the
                        // output geometry above.
                        unsafe {
                            core::ptr::write_volatile(address as *mut u32, encoded);
                        }
                    }
                    written += clipped.width as i64;
                }
            }
            if let Some(sink) = flush {
                if !updated.is_empty() {
                    let opaque = sink
                        .host_copies
                        .then(|| self.opaque_region(output.rect, updated))
                        .flatten();
                    (sink.flush)(updated.translate(-output.rect.x, -output.rect.y), opaque);
                }
            }
        }
        let elapsed = now_cycles().saturating_sub(start);
        self.stats.present_us_last = cycles_to_us(elapsed);
        self.stats.present_us_total += self.stats.present_us_last;
        self.stats.presented_pixels += written as u64;
        self.stats.rects_presented += rects;
        written
    }

    pub fn cursor_image(&self) -> Option<(&[u32], usize, usize)> {
        let surface = self.surface(self.cursor_surface?)?;
        Some((
            &surface.pixels,
            surface.width as usize,
            surface.height as usize,
        ))
    }

    pub fn show_cursor(&mut self, visible: bool) {
        if let Some(surface) = self.cursor_surface.and_then(|id| self.surface_mut(id)) {
            surface.visible = visible;
        }
    }

    pub fn set_cursor_plane(
        &mut self,
        target: Framebuffer,
        update: fn(Option<(u32, u32)>) -> bool,
    ) {
        self.cursor_plane = Some(CursorPlane {
            base: target.base,
            update,
        });
    }

    pub(super) fn sync_cursor_plane(&mut self) {
        let Some(plane) = &self.cursor_plane else {
            return;
        };
        let position = self
            .cursor_surface
            .and_then(|id| self.surface(id))
            .and_then(|surface| {
                let rect = surface.bounds();
                let output = self
                    .outputs
                    .iter()
                    .find(|output| output.target.base == plane.base)?;
                (surface.visible
                    && surface.visible_rect() == rect
                    && output.rect.intersect(&rect) == rect)
                    .then(|| {
                        (
                            (rect.x - output.rect.x) as u32,
                            (rect.y - output.rect.y) as u32,
                        )
                    })
            });
        let success = (plane.update)(position);
        let on_plane = success && position.is_some();
        if self.cursor_on_plane && !on_plane {
            if let Some(surface) = self.cursor_surface.and_then(|id| self.surface_mut(id)) {
                surface.invalidate_all();
            }
        }
        self.cursor_on_plane = on_plane;
        if !success {
            self.cursor_plane = None;
        }
    }

    pub fn set_opaque_backdrop(&mut self, id: u32) {
        let revision = self
            .opaque_backdrop
            .map_or(0, |(_, revision)| revision.wrapping_add(1));
        self.opaque_backdrop = Some((id, revision));
    }

    pub(super) fn opaque_region(&self, output: Rect, damage: Rect) -> Option<OpaqueRegion<'_>> {
        let (id, revision) = self.opaque_backdrop?;
        let backdrop = self.surface(id)?;
        if !backdrop.visible
            || backdrop.opacity != OPAQUE
            || backdrop.bounds() != output
            || backdrop.visible_rect() != output
        {
            return None;
        }
        if damage.area() < 4096 {
            return None;
        }
        // Scan the composed pixels, so a transparent area of a full-screen
        // surface does not mask eligible rows. Matching rows also guarantee
        // exact colors after CPU effects, even at rounded edges and shadows.
        let mut region = Rect::EMPTY;
        let mut top = damage.y;
        for y in damage.y..damage.bottom() {
            let screen_row = y as usize * self.stride as usize;
            let source_row = (y - output.y) as usize * output.width as usize;
            let screen = screen_row + damage.x as usize;
            let source = source_row + (damage.x - output.x) as usize;
            let width = damage.width as usize;
            if self.back[screen..screen + width] == backdrop.pixels[source..source + width] {
                let height = y - top + 1;
                if height > region.height {
                    region = Rect::new(damage.x, top, damage.width, height);
                }
            } else {
                top = y + 1;
            }
        }
        // Avoid replacing a large upload with several transfers and a blit
        // unless the copy would account for most of the damage.
        (region.area() >= 4096 && region.area() * 2 >= damage.area()).then(|| OpaqueRegion {
            rect: region.translate(-output.x, -output.y),
            pixels: &backdrop.pixels,
            revision,
        })
    }
}

/// Up to four disjoint strips of `outer` outside a rectangle contained in it.
pub fn outside(outer: Rect, inside: Rect) -> [Rect; 4] {
    [
        Rect::new(outer.x, outer.y, outer.width, inside.y - outer.y),
        Rect::new(
            outer.x,
            inside.bottom(),
            outer.width,
            outer.bottom() - inside.bottom(),
        ),
        Rect::new(outer.x, inside.y, inside.x - outer.x, inside.height),
        Rect::new(
            inside.right(),
            inside.y,
            outer.right() - inside.right(),
            inside.height,
        ),
    ]
}
