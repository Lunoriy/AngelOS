use super::{now_cycles, tokens, Compositor, Rect, Surface};

pub type RenderScene = fn(GpuScene<'_>) -> bool;

/// Damage and the same ordered, straight-alpha layers the software renderer uses.
pub struct GpuScene<'a> {
    pub bounds: Rect,
    pub target_base: u64,
    pub damage: &'a [Rect],
    pub background: u32,
    pub halo: i32,
    surfaces: &'a [Surface],
    plane_cursor: Option<u32>,
    pub reference: Option<&'a [u32]>,
    pub reference_cycles: u64,
}

impl GpuScene<'_> {
    pub fn has_surface(&self, id: u32) -> bool {
        self.surfaces.iter().any(|surface| surface.id == id)
    }

    pub fn layers(&self) -> impl Iterator<Item = &Surface> {
        self.surfaces
            .iter()
            .filter(|layer| layer.visible && Some(layer.id) != self.plane_cursor)
    }
}

impl Surface {
    pub fn texture_update(&self) -> (u64, Rect) {
        (self.texture_revision, self.texture_damage)
    }
}

impl Compositor {
    pub fn set_scene_renderer(&mut self, render: Option<RenderScene>) {
        self.render_scene = render;
        self.invalidate_all();
    }

    pub(super) fn damage_halo(&self) -> i32 {
        self.surfaces
            .iter()
            .filter(|surface| surface.visible)
            .map(|surface| {
                surface.blur_radius
                    + if surface.shadow {
                        tokens::SHADOW_RADIUS + tokens::SHADOW_OFFSET_Y
                    } else {
                        0
                    }
            })
            .sum()
    }

    pub(super) fn frame_on_gpu(&mut self) -> Option<i64> {
        let draw = self.render_scene?;
        // A single native scanout owns the GPU scene. Spanning another output
        // goes through the regular CPU compositor.
        if self.outputs.len() != 1 || self.outputs[0].rect != self.bounds() {
            return None;
        }
        let checking = !self.gpu_frame;
        if checking {
            self.invalidate_all();
        }
        if !self.prepare_frame() {
            return Some(0);
        }
        let start = now_cycles();
        let reference = if checking {
            self.render_cpu();
            Some(self.back.as_slice())
        } else {
            None
        };
        let reference_cycles = if checking {
            now_cycles().wrapping_sub(start)
        } else {
            0
        };
        let damage = self.damage.rects();
        if !draw(GpuScene {
            bounds: self.bounds(),
            target_base: self.outputs[0].target.base,
            damage,
            background: self.background,
            halo: self.damage_halo(),
            surfaces: &self.surfaces,
            plane_cursor: self.cursor_surface.filter(|_| self.cursor_on_plane),
            reference,
            reference_cycles,
        }) {
            self.set_scene_renderer(None);
            // Some pixels may already have been drawn by the backend. Force
            // the next software present to overwrite the entire scanout.
            self.gpu_frame = true;
            return None;
        }
        self.gpu_frame = true;
        self.repaint.clear();
        self.stats.present_us_last =
            super::cycles_to_us(now_cycles().wrapping_sub(start) - reference_cycles);
        self.stats.present_us_total += self.stats.present_us_last;
        let pixels = self.damage.area();
        self.stats.presented_pixels += pixels as u64;
        self.stats.rects_presented += damage.len() as u64;
        if !checking {
            self.stats.frames += 1;
            self.stats.composed_pixels += pixels as u64;
            self.stats.compose_us_last = 0;
            self.stats.blur_us_last = 0;
        }
        Some(pixels)
    }
}
