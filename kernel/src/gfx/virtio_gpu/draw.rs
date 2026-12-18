//! The VirGL scene renderer. Each draw is a clipped quad over an RGBA texture.
//! Window painting supplies the same antialiased alpha masks as the CPU path.

use alloc::vec::Vec;

use crate::gfx::{tokens, GpuScene, Rect, Surface, MAX_BLUR_RADIUS, MAX_SURFACES};

use super::protocol::{self, Display, SCANOUT_RESOURCE};
use super::virgl::{Context, SUBMIT_3D, TRANSFER_FROM_HOST_3D};
use super::{now, Transport, REQUEST_WORDS, RESOURCE_ATTACH_BACKING};

const RESOURCE_UNREF: u32 = 0x0102;
const RESOURCE_CREATE_3D: u32 = 0x0204;
const TRANSFER_TO_HOST_3D: u32 = 0x0205;

const SCENE: u32 = 10;
const HORIZONTAL: u32 = 12;
const QUAD: u32 = 13;
const SURFACE_SCENE: u32 = 100;
const SURFACE_HORIZONTAL: u32 = 101;
const SURFACE_SCANOUT: u32 = 102;
const TEXTURES: u32 = 32;
const VERTEX_SHADER: u32 = 20;
const LAYER_SHADER: u32 = 21;
const BLUR_SHADER: u32 = 22;
const SHADOW_SHADER: u32 = 23;
const RASTERIZER: u32 = 24;
const BLEND: u32 = 25;
const ELEMENT: u32 = 26;
const SAMPLER: u32 = 27;
const COPY_SHADER: u32 = 28;

const CREATE: u32 = 1;
const BIND: u32 = 2;
const DESTROY: u32 = 3;
const VIEWPORT: u32 = 4;
const FRAMEBUFFER: u32 = 5;
const VERTEX_BUFFERS: u32 = 6;
const CLEAR: u32 = 7;
const DRAW: u32 = 8;
const INLINE_WRITE: u32 = 9;
const SAMPLER_VIEWS: u32 = 10;
const CONSTANTS: u32 = 12;
const SCISSOR: u32 = 15;
const SAMPLERS: u32 = 18;
const BIND_SHADER: u32 = 31;
const OBJ_BLEND: u32 = 1;
const OBJ_RASTERIZER: u32 = 2;
const OBJ_SHADER: u32 = 4;
const OBJ_ELEMENT: u32 = 5;
const OBJ_VIEW: u32 = 6;
const OBJ_SAMPLER: u32 = 7;
const OBJ_SURFACE: u32 = 8;

const FRAGMENT: u32 = 1;
const BGRA: u32 = 1;
const BGRX: u32 = protocol::B8G8R8X8_UNORM;
const TEXTURE_2D: u32 = 2;
const BIND_RENDER_TARGET: u32 = 1 << 1;
const BIND_SAMPLER_VIEW: u32 = 1 << 3;
const Y_0_TOP: u32 = 1;

#[derive(Clone, Copy)]
struct Texture {
    layer: u32,
    width: i32,
    height: i32,
    revision: Option<u64>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Stats {
    pub frames: u64,
    pub layers: u64,
    pub uploads: u64,
    pub uploaded_pixels: u64,
    pub blurred_pixels: u64,
    pub cpu_reference: u64,
    pub gpu_reference: u64,
    pub gpu_last: u64,
    pub submit_last: u64,
    pub max_delta: u32,
    /// Pixels whose RGB channels differ by more than one step from the CPU
    /// blender. Zero means the first GPU frame matches the reference.
    pub mismatches: u64,
    pub mismatch: Option<(usize, u32, u32, u64)>,
}

pub(super) struct Renderer {
    staging: Vec<u32>,
    stream: Stream,
    textures: [Option<Texture>; MAX_SURFACES],
    pub stats: Stats,
}

impl Renderer {
    pub fn start(transport: &mut Transport, display: Display) -> Result<Self, &'static str> {
        let mut staging = Vec::new();
        let pixels = display.bytes() as usize / 4;
        staging
            .try_reserve_exact(pixels)
            .map_err(|_| "scene staging allocation refused")?;
        staging.resize(pixels, 0);
        let mut stream = Stream::new(display.height as i32)?;
        for resource in [SCENE, HORIZONTAL] {
            create_texture(
                transport,
                resource,
                display.width,
                display.height,
                BGRX,
                BIND_RENDER_TARGET | BIND_SAMPLER_VIEW,
            )?;
            stream.view(resource, BGRX);
        }
        transport.control(
            RESOURCE_CREATE_3D,
            &[QUAD, 0, 64, 1 << 4, 64, 1, 1, 1, 0, 0, 0, 0],
        )?;
        Context::attach(transport, QUAD)?;
        stream.pipeline(display);
        stream.submit(transport)?;
        Ok(Self {
            staging,
            stream,
            textures: [None; MAX_SURFACES],
            stats: Stats::default(),
        })
    }

    fn upload(&mut self, transport: &mut Transport, layer: &Surface) -> Result<u32, &'static str> {
        let slot = self
            .textures
            .iter()
            .position(|entry| entry.is_some_and(|texture| texture.layer == layer.id))
            .or_else(|| self.textures.iter().position(Option::is_none))
            .ok_or("scene texture table full")?;
        let resource = TEXTURES + slot as u32;
        let mut texture = self.textures[slot];
        if texture
            .is_some_and(|texture| texture.width != layer.width || texture.height != layer.height)
        {
            self.drop_texture(transport, slot)?;
            texture = None;
        }
        if texture.is_none() {
            if layer.pixels.len() > self.staging.len() {
                return Err("layer exceeds scene staging buffer");
            }
            create_texture(
                transport,
                resource,
                layer.width as u32,
                layer.height as u32,
                BGRA,
                BIND_SAMPLER_VIEW,
            )?;
            transport.control(
                RESOURCE_ATTACH_BACKING,
                &protocol::attach(
                    resource,
                    self.staging.as_ptr() as u64,
                    (self.staging.len() * 4) as u32,
                ),
            )?;
            self.stream.view(resource, BGRA);
            texture = Some(Texture {
                layer: layer.id,
                width: layer.width,
                height: layer.height,
                revision: None,
            });
        }
        let mut texture = texture.unwrap();
        let (revision, dirty) = layer.texture_update();
        if texture.revision != Some(revision) {
            let bounds = Rect::new(0, 0, layer.width, layer.height);
            let rect = if texture
                .revision
                .is_some_and(|old| old.wrapping_add(1) == revision)
            {
                dirty.intersect(&bounds)
            } else {
                bounds
            };
            let pitch = layer.width as usize;
            let width = rect.width as usize;
            if !rect.is_empty() {
                for (row, y) in (rect.y..rect.bottom()).enumerate() {
                    let src = y as usize * pitch + rect.x as usize;
                    self.staging[row * width..(row + 1) * width]
                        .copy_from_slice(&layer.pixels[src..src + width]);
                }
                Context::control(
                    transport,
                    TRANSFER_TO_HOST_3D,
                    &transfer(resource, rect, 0, width as u32 * 4),
                )?;
                self.stats.uploads += 1;
                self.stats.uploaded_pixels += rect.area() as u64;
            }
            texture.revision = Some(revision);
        }
        self.textures[slot] = Some(texture);
        Ok(resource)
    }

    fn drop_texture(&mut self, transport: &mut Transport, slot: usize) -> Result<(), &'static str> {
        // Submit first: a view defined earlier in the stream still owns its
        // resource until it is destroyed.
        let resource = TEXTURES + slot as u32;
        self.stream.cmd(DESTROY, OBJ_VIEW, &[resource]);
        self.stream.submit(transport)?;
        transport.control(RESOURCE_UNREF, &[resource, 0])?;
        self.textures[slot] = None;
        Ok(())
    }

    pub fn frame(
        &mut self,
        transport: &mut Transport,
        scene: GpuScene<'_>,
        scanout: &mut [u32],
    ) -> Result<Rect, &'static str> {
        let start = now();
        for slot in 0..MAX_SURFACES {
            if self.textures[slot].is_some_and(|texture| !scene.has_surface(texture.layer)) {
                self.drop_texture(transport, slot)?;
            }
        }
        for layer in scene.layers() {
            self.upload(transport, layer)?;
        }

        self.stats.layers = scene.layers().count() as u64;
        let mut flush = Rect::EMPTY;
        let mut blurred_pixels = 0;
        for rect in scene
            .damage
            .iter()
            .map(|rect| rect.intersect(&scene.bounds))
        {
            if rect.is_empty() {
                continue;
            }
            let tile = rect.expand(scene.halo).intersect(&scene.bounds);
            self.stream.clear(scene.background, tile);
            for layer in scene.layers() {
                let resource = TEXTURES
                    + self
                        .textures
                        .iter()
                        .position(|entry| entry.is_some_and(|texture| texture.layer == layer.id))
                        .ok_or("scene texture missing")? as u32;
                blurred_pixels += self.stream.layer(layer, resource, tile, scene.bounds);
            }
            self.stream.copy(SCENE, SCANOUT_RESOURCE, rect);
            flush = flush.union(&rect);
        }
        let submit_start = now();
        self.stream.submit(transport)?;
        let submit_cycles = now().wrapping_sub(submit_start);
        let gpu_cycles = now().wrapping_sub(start);

        if let Some(reference) = scene.reference {
            Context::control(
                transport,
                TRANSFER_FROM_HOST_3D,
                &transfer(
                    SCANOUT_RESOURCE,
                    scene.bounds,
                    0,
                    scene.bounds.width as u32 * 4,
                ),
            )?;
            self.stats.cpu_reference = scene.reference_cycles;
            self.stats.gpu_reference = gpu_cycles;
            let mut worst = 0u32;
            let mut over = 0u64;
            let mut first = None;
            for (index, (&gpu, &cpu)) in scanout.iter().zip(reference).enumerate() {
                let delta = channel_delta(gpu, cpu);
                if delta == 0 {
                    continue;
                }
                worst = worst.max(delta);
                if delta > 1 {
                    if first.is_none() {
                        first = Some((index, gpu, cpu));
                    }
                    over += 1;
                }
            }
            self.stats.max_delta = worst;
            self.stats.mismatches = over;
            if let Some((index, gpu, cpu)) = first {
                self.stats.mismatch = Some((index, gpu, cpu, over));
            }
        }
        self.stats.frames += 1;
        self.stats.blurred_pixels += blurred_pixels as u64;
        self.stats.gpu_last = gpu_cycles;
        self.stats.submit_last = submit_cycles;
        Ok(flush)
    }
}

/// Largest difference between one RGB channel of two pixels.
fn channel_delta(a: u32, b: u32) -> u32 {
    let mut delta = 0;
    for shift in [0, 8, 16] {
        let x = (a >> shift) & 0xff;
        let y = (b >> shift) & 0xff;
        delta = delta.max(x.abs_diff(y));
    }
    delta
}

pub(super) fn transfer(resource: u32, rect: Rect, offset: u64, stride: u32) -> [u32; 12] {
    [
        rect.x as u32,
        rect.y as u32,
        0,
        rect.width as u32,
        rect.height as u32,
        1,
        offset as u32,
        (offset >> 32) as u32,
        resource,
        0,
        stride,
        0,
    ]
}

fn create_texture(
    transport: &mut Transport,
    id: u32,
    width: u32,
    height: u32,
    format: u32,
    bind: u32,
) -> Result<(), &'static str> {
    transport.control(
        RESOURCE_CREATE_3D,
        &[
            id, TEXTURE_2D, format, bind, width, height, 1, 1, 0, 0, Y_0_TOP, 0,
        ],
    )?;
    Context::attach(transport, id)
}

struct Stream {
    words: Vec<u32>,
    overflow: bool,
    height: i32,
}

impl Stream {
    fn new(height: i32) -> Result<Self, &'static str> {
        let mut words = Vec::new();
        words
            .try_reserve_exact(REQUEST_WORDS)
            .map_err(|_| "scene command allocation refused")?;
        words.extend_from_slice(&[0, 0]);
        Ok(Self {
            words,
            overflow: false,
            height,
        })
    }

    fn cmd(&mut self, command: u32, object: u32, args: &[u32]) {
        if self.words.len() + args.len() + 1 > REQUEST_WORDS {
            self.overflow = true;
            return;
        }
        self.words
            .push(command | (object << 8) | ((args.len() as u32) << 16));
        self.words.extend_from_slice(args);
    }

    fn submit(&mut self, transport: &mut Transport) -> Result<(), &'static str> {
        if self.overflow {
            return Err("VirGL frame exceeds command buffer");
        }
        if self.words.len() == 2 {
            return Ok(());
        }
        self.words[0] = ((self.words.len() - 2) * 4) as u32;
        let result = Context::control(transport, SUBMIT_3D, &self.words);
        self.words.truncate(2);
        result
    }

    fn shader(&mut self, id: u32, stage: u32, text: &str) {
        let length = text.len() + 1; // NUL terminator
        let count = length.div_ceil(4);
        let args = [id, stage, length as u32, 512, 0];
        if self.words.len() + 1 + args.len() + count > REQUEST_WORDS {
            self.overflow = true;
            return;
        }
        self.words
            .push(CREATE | (OBJ_SHADER << 8) | (((args.len() + count) as u32) << 16));
        self.words.extend_from_slice(&args);
        for chunk in text.as_bytes().chunks(4) {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            self.words.push(u32::from_le_bytes(word));
        }
        if text.len() % 4 == 0 {
            self.words.push(0);
        }
    }

    fn viewport(&mut self, display: Display) {
        let hw = (display.width as f32 * 0.5).to_bits();
        let hh = (display.height as f32 * 0.5).to_bits();
        let half = 0.5f32.to_bits();
        self.cmd(VIEWPORT, 0, &[0, hw, hh, half, hw, hh, half]);
    }

    fn pipeline(&mut self, display: Display) {
        let n = (-1.0f32).to_bits();
        let p = 1.0f32.to_bits();
        self.cmd(
            INLINE_WRITE,
            0,
            &[
                QUAD, 0, 0, 64, 0, 0, 0, 0, 64, 1, 1, n, n, 0, p, p, n, 0, p, n, p, 0, p, p, p, 0,
                p,
            ],
        );
        self.cmd(CREATE, OBJ_ELEMENT, &[ELEMENT, 0, 0, 0, 31]);
        self.cmd(BIND, OBJ_ELEMENT, &[ELEMENT]);
        self.cmd(VERTEX_BUFFERS, 0, &[16, 0, QUAD]);
        let mut blend = [0; 11];
        blend[0] = BLEND;
        // SRC_ALPHA / INV_SRC_ALPHA blend over the scene, alpha channels opaque.
        blend[3] = 0x7802_2631;
        self.cmd(CREATE, OBJ_BLEND, &blend);
        self.cmd(BIND, OBJ_BLEND, &[BLEND]);
        self.cmd(
            CREATE,
            OBJ_RASTERIZER,
            &[
                RASTERIZER,
                (1 << 14) | (1 << 29) | (1 << 30) | 2,
                p,
                0,
                0,
                p,
                0,
                0,
                0,
            ],
        );
        self.cmd(BIND, OBJ_RASTERIZER, &[RASTERIZER]);
        self.cmd(CREATE, OBJ_SAMPLER, &[SAMPLER, 0, 0, 0, 0, 0, 0, 0, 0]);
        self.cmd(SAMPLERS, 0, &[FRAGMENT, 0, SAMPLER, SAMPLER]);
        self.cmd(CREATE, OBJ_SURFACE, &[SURFACE_SCENE, SCENE, BGRX, 0, 0]);
        self.cmd(CREATE, OBJ_SURFACE, &[SURFACE_HORIZONTAL, HORIZONTAL, BGRX, 0, 0]);
        self.cmd(CREATE, OBJ_SURFACE, &[SURFACE_SCANOUT, SCANOUT_RESOURCE, BGRX, 0, 0]);
        self.shader(VERTEX_SHADER, 0, include_str!("shaders/quad.tgsi"));
        self.shader(LAYER_SHADER, FRAGMENT, include_str!("shaders/layer.tgsi"));
        self.shader(BLUR_SHADER, FRAGMENT, include_str!("shaders/blur.tgsi"));
        self.shader(SHADOW_SHADER, FRAGMENT, include_str!("shaders/shadow.tgsi"));
        self.shader(COPY_SHADER, FRAGMENT, include_str!("shaders/copy.tgsi"));
        self.cmd(BIND_SHADER, 0, &[VERTEX_SHADER, 0]);
        self.viewport(display);
    }

    fn view(&mut self, resource: u32, format: u32) {
        let rgba = 1 << 3 | 2 << 6 | 3 << 9;
        self.cmd(CREATE, OBJ_VIEW, &[resource, resource, format, 0, 0, rgba]);
    }

    fn framebuffer(&mut self, surface: u32) {
        self.cmd(FRAMEBUFFER, 0, &[1, 0, surface]);
    }

    fn clip(&mut self, rect: Rect) {
        // The rasterizer scissor counts rows from the bottom edge.
        let xy = |x: i32, y: i32| x as u32 | (y as u32) << 16;
        let top = self.height - rect.bottom();
        let bottom = self.height - rect.y;
        self.cmd(
            SCISSOR,
            0,
            &[0, xy(rect.x, top), xy(rect.right(), bottom)],
        );
    }

    fn clear(&mut self, background: u32, tile: Rect) {
        self.framebuffer(SURFACE_SCENE);
        self.clip(tile);
        let rgb = |shift: u32| (((background >> shift) & 255) as f32 / 255.0).to_bits();
        self.cmd(
            CLEAR,
            0,
            &[4, rgb(16), rgb(8), rgb(0), 1.0f32.to_bits(), 0, 0, 0],
        );
    }

    fn draw(&mut self, shader: u32, rect: Rect, views: &[u32], constants: &[u32]) {
        self.clip(rect);
        self.cmd(BIND_SHADER, 0, &[shader, FRAGMENT]);
        if !views.is_empty() {
            let mut args = [0u32; 4];
            args[0] = FRAGMENT;
            args[2..2 + views.len()].copy_from_slice(views);
            self.cmd(SAMPLER_VIEWS, 0, &args[..2 + views.len()]);
        }
        // Three vec4 registers cover all shaders.
        let mut args = [0u32; 14];
        args[0] = FRAGMENT;
        args[2..2 + constants.len()].copy_from_slice(constants);
        self.cmd(CONSTANTS, 0, &args[..2 + constants.len()]);
        self.cmd(DRAW, 0, &[0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0]);
    }

    fn copy(&mut self, src: u32, _dst: u32, rect: Rect) {
        // Copy through a shader into the scanout surface: the host copy
        // command does not flip sub-rectangles of Y-top resources.
        self.framebuffer(SURFACE_SCANOUT);
        self.clip(rect);
        self.cmd(BIND_SHADER, 0, &[COPY_SHADER, FRAGMENT]);
        self.cmd(SAMPLER_VIEWS, 0, &[FRAGMENT, 0, src]);
        self.cmd(DRAW, 0, &[0, 4, 5, 0, 1, 0, 0, 0, 0, 0, 3, 0]);
    }

    fn layer(&mut self, layer: &Surface, texture: u32, tile: Rect, bounds: Rect) -> i64 {
        let visible = layer.visible_rect();
        let quad = visible.intersect(&tile);
        let f = |value: i32| (value as f32).to_bits();
        if layer.shadow {
            let shift = tokens::SHADOW_OFFSET_Y;
            let radius = tokens::SHADOW_RADIUS;
            let shadow = visible.translate(0, shift).expand(radius).intersect(&tile);
            if !shadow.is_empty() {
                let h = self.height;
                self.draw(
                    SHADOW_SHADER,
                    shadow,
                    &[],
                    &[
                        f(visible.x),
                        f(h - visible.bottom()),
                        f(visible.right()),
                        f(h - visible.y),
                        f(h - visible.bottom() - shift),
                        f(h - visible.y - shift),
                        f(radius),
                        (f32::from(tokens::SHADOW_ALPHA) / radius as f32).to_bits(),
                    ],
                );
            }
        }
        let mut blurred = 0;
        if layer.blur_radius > 0 {
            let radius = layer.blur_radius.min(MAX_BLUR_RADIUS);
            let region = visible.intersect(&bounds).expand(radius).intersect(&tile);
            let vertical = region.intersect(&visible);
            if !vertical.is_empty() {
                let h = self.height;
                let mut args = [
                    f(region.x),
                    f(h - region.bottom()),
                    f(region.right() - 1),
                    f(h - region.y - 1),
                    f(1),
                    f(0),
                    f(radius),
                    (255.0 / (radius * 2 + 1) as f32).to_bits(),
                    f(layer.x),
                    f(h - layer.y - layer.height),
                    f(0),
                    0,
                ];
                self.framebuffer(SURFACE_HORIZONTAL);
                self.draw(BLUR_SHADER, region, &[SCENE, texture], &args);
                args[4] = f(0);
                args[5] = f(1);
                args[10] = f(i32::from(layer.shadow));
                self.framebuffer(SURFACE_SCENE);
                self.draw(BLUR_SHADER, vertical, &[HORIZONTAL, texture], &args);
                blurred = region.area();
            }
        }
        if !quad.is_empty() && layer.opacity > 0 {
            self.draw(
                LAYER_SHADER,
                quad,
                &[texture],
                &[
                    f(layer.x),
                    f(self.height - layer.y - layer.height),
                    f(0),
                    (f32::from(layer.opacity) / 255.0).to_bits(),
                ],
            );
        }
        blurred
    }
}
