//! Polled virtio-gpu queues for the desktop scanout and pointer.

mod draw;
mod protocol;
mod virgl;

use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};
use core::{fmt, ptr};

use crate::{cpu, interrupts, paging, pci, sync::SpinLock};

use self::protocol::{Display, DISPLAY_WORDS, HEADER_WORDS, OK, OK_DISPLAY_INFO};
use super::{Framebuffer, GpuScene, OpaqueRegion, Rect};

const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const FENCE: u32 = 1;
const VIRGL: u32 = 1;
const UPDATE_CURSOR: u32 = 0x0300;
const MOVE_CURSOR: u32 = 0x0301;
const CURSOR_RESOURCE: u32 = 2;
const CURSOR_EDGE: usize = 64;

const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const DEVICE_NEEDS_RESET: u8 = 64;

const QUEUE_SIZE: u16 = 2;
const REQUEST_WORDS: usize = 32768;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;
const NO_INTERRUPT: u16 = 1;

// Two pages per window allow a capability to straddle a page boundary.
// Keep this range below PML4[1], even when PCI places a BAR above 512 GiB.
const PAGE: u64 = crate::memmap::PAGE_SIZE;
const COMMON_WINDOW: u64 = paging::IDENTITY_LIMIT - 6 * PAGE;
const CONTROL_NOTIFY_WINDOW: u64 = paging::IDENTITY_LIMIT - 4 * PAGE;
const CURSOR_NOTIFY_WINDOW: u64 = paging::IDENTITY_LIMIT - 2 * PAGE;

#[repr(C)]
struct Descriptor {
    address: u64,
    length: u32,
    flags: u16,
    next: u16,
}

#[repr(C)]
struct Available {
    flags: u16,
    index: u16,
    ring: [u16; QUEUE_SIZE as usize],
}

#[repr(C)]
struct Used {
    flags: u16,
    index: u16,
    ring: [[u32; 2]; QUEUE_SIZE as usize],
}

#[repr(C, align(16))]
struct QueueMemory {
    descriptors: [Descriptor; QUEUE_SIZE as usize],
    available: Available,
    used: Used,
    request: [u32; HEADER_WORDS + REQUEST_WORDS],
    response: [u32; DISPLAY_WORDS],
}

// The device uses identity-mapped physical addresses. Keep the ring pinned
// for the life of the kernel, including when a failed device still owns it.
static mut CONTROL_QUEUE: core::mem::MaybeUninit<QueueMemory> = core::mem::MaybeUninit::zeroed();
static mut CURSOR_QUEUE: core::mem::MaybeUninit<QueueMemory> = core::mem::MaybeUninit::zeroed();
static mut CURSOR_PIXELS: [u32; CURSOR_EDGE * CURSOR_EDGE] = [0; CURSOR_EDGE * CURSOR_EDGE];

struct Queue {
    index: u16,
    notify: u64,
    submitted: u32,
    broken: bool,
}

struct Transport {
    common: u64,
    control: Queue,
    cursor: Option<Queue>,
    virgl: bool,
}

fn now() -> u64 {
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn timeout_cycles() -> u64 {
    // The GPU probe also runs before the PIT has calibrated the TSC.
    cpu::info().tsc_hz.max(1_000_000_000) / 4
}

fn read<T: Copy>(base: u64, offset: u64) -> T {
    // SAFETY: callers use the register's natural width within mapped MMIO.
    unsafe { ptr::read_volatile((base + offset) as *const T) }
}

fn write<T>(base: u64, offset: u64, value: T) {
    // SAFETY: callers use the register's natural width within mapped MMIO.
    unsafe { ptr::write_volatile((base + offset) as *mut T, value) }
}

fn reset(common: u64) -> bool {
    write(common, 20, 0u8);
    let start = now();
    let timeout = timeout_cycles();
    while read::<u8>(common, 20) != 0 {
        if now().wrapping_sub(start) >= timeout {
            return false;
        }
        core::hint::spin_loop();
    }
    true
}

struct Region {
    base: u64,
    length: u64,
}

impl Region {
    fn map(&self, window: u64, offset: u64, bytes: u64, alignment: u64) -> Option<u64> {
        if offset.checked_add(bytes)? > self.length {
            return None;
        }
        let address = self.base.checked_add(offset)?;
        let end = address.checked_add(bytes)?;
        if address % alignment != 0 {
            return None;
        }
        let page = address & !(PAGE - 1);
        let span = end - page;
        if span > 2 * PAGE {
            return None;
        }
        paging::map_boot_mmio(window, page, span as usize).then_some(window + (address - page))
    }
}

fn capabilities(device: &pci::Device) -> Option<(Region, Region, u64)> {
    if pci::config_read_u16(device, 6)? & 0x10 == 0 {
        return None;
    }
    let mut offset = u16::from(pci::config_read_u8(device, 0x34)? & 0xfc);
    let (mut common, mut notify) = (None, None);
    // PCI capabilities are allowed to point backward.
    for _ in 0..48 {
        if offset < 0x40 {
            break;
        }
        let next = u16::from(pci::config_read_u8(device, offset + 1)? & 0xfc);
        if pci::config_read_u8(device, offset)? == 9 {
            let length = u16::from(pci::config_read_u8(device, offset + 2)?);
            let kind = pci::config_read_u8(device, offset + 3)?;
            let minimum = match kind {
                1 => 16,
                2 => 20,
                _ => 0,
            };
            if minimum != 0 && length >= minimum && offset + length <= 256 {
                let bar = usize::from(pci::config_read_u8(device, offset + 4)?);
                if bar < 6 && device.bars[bar] != 0 && !device.bar_io[bar] {
                    let bar_offset = u64::from(pci::config_read_u32(device, offset + 8)?);
                    let region = Region {
                        base: device.bars[bar].checked_add(bar_offset)?,
                        length: u64::from(pci::config_read_u32(device, offset + 12)?),
                    };
                    if kind == 1 {
                        common = Some(region);
                    } else {
                        let multiplier = u64::from(pci::config_read_u32(device, offset + 16)?);
                        notify = Some((region, multiplier));
                    }
                }
            }
        }
        if common.is_some() && notify.is_some() {
            break;
        }
        offset = next;
    }
    let (notify, multiplier) = notify?;
    Some((common?, notify, multiplier))
}

impl Queue {
    fn memory(index: u16) -> *mut QueueMemory {
        if index == 0 {
            ptr::addr_of_mut!(CONTROL_QUEUE).cast()
        } else {
            ptr::addr_of_mut!(CURSOR_QUEUE).cast()
        }
    }

    fn start(
        common: u64,
        region: &Region,
        multiplier: u64,
        index: u16,
        window: u64,
    ) -> Option<Self> {
        write(common, 22, index);
        if read::<u16>(common, 24) < QUEUE_SIZE || read::<u16>(common, 28) != 0 {
            return None;
        }
        let offset = u64::from(read::<u16>(common, 30)) * multiplier;
        let notify = region.map(window, offset, 2, 2)?;
        write(common, 24, QUEUE_SIZE);
        // SAFETY: queues have not been enabled since reset.
        unsafe {
            let dma = Self::memory(index);
            ptr::write_bytes(dma, 0, 1);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.flags), NO_INTERRUPT);
            for (register, address) in [
                (32, ptr::addr_of!((*dma).descriptors) as u64),
                (40, ptr::addr_of!((*dma).available) as u64),
                (48, ptr::addr_of!((*dma).used) as u64),
            ] {
                write(common, register, address as u32);
                write(common, register + 4, (address >> 32) as u32);
            }
        }
        fence(Ordering::SeqCst);
        write(common, 28, 1u16);
        Some(Self {
            index,
            notify,
            submitted: 0,
            broken: false,
        })
    }

    fn submit(
        &mut self,
        kind: u32,
        ctx: u32,
        payload: &[u32],
        reply_words: usize,
    ) -> Result<[u32; DISPLAY_WORDS], &'static str> {
        if payload.len() > REQUEST_WORDS || reply_words > DISPLAY_WORDS {
            return Err("virtio command exceeds queue buffer");
        }
        if self.broken {
            return Err("virtio queue stopped after timeout");
        }
        let dma = Self::memory(self.index);
        let slot = (self.submitted % u32::from(QUEUE_SIZE)) as usize;
        let next = self.submitted.wrapping_add(1);
        let response_bytes = (reply_words * 4) as u32;
        let mut response = [0; DISPLAY_WORDS];
        // SAFETY: submissions are serialized, with one chain in flight. The
        // caller disables a failed queue before its memory can be reused.
        unsafe {
            let request = ptr::addr_of_mut!((*dma).request).cast::<u32>();
            let reply = ptr::addr_of_mut!((*dma).response).cast::<u32>();
            let wants_reply = reply_words != 0;
            ptr::write_bytes(request, 0, HEADER_WORDS);
            ptr::write(request, kind);
            ptr::write(request.add(1), if wants_reply { FENCE } else { 0 });
            ptr::write(request.add(2), if wants_reply { next } else { 0 });
            ptr::write(request.add(4), ctx);
            ptr::copy_nonoverlapping(payload.as_ptr(), request.add(HEADER_WORDS), payload.len());
            ptr::addr_of_mut!((*dma).descriptors).write([
                Descriptor {
                    address: request as u64,
                    length: ((HEADER_WORDS + payload.len()) * 4) as u32,
                    flags: if wants_reply { DESC_NEXT } else { 0 },
                    next: 1,
                },
                Descriptor {
                    address: reply as u64,
                    length: response_bytes,
                    flags: DESC_WRITE,
                    next: 0,
                },
            ]);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.ring[slot]), 0);
            fence(Ordering::Release);
            ptr::write_volatile(ptr::addr_of_mut!((*dma).available.index), next as u16);
            fence(Ordering::SeqCst);
            write(self.notify, 0, self.index);

            let start = now();
            let timeout = timeout_cycles();
            while ptr::read_volatile(ptr::addr_of!((*dma).used.index)) != next as u16 {
                if now().wrapping_sub(start) >= timeout {
                    self.broken = true;
                    return Err("virtio queue timed out");
                }
                core::hint::spin_loop();
            }
            fence(Ordering::Acquire);
            let [head, bytes] = ptr::read_volatile(ptr::addr_of!((*dma).used.ring[slot]));
            self.submitted = next;
            if head != 0 || bytes != response_bytes {
                // Error replies have only the standard control header.
                if !(wants_reply
                    && head == 0
                    && bytes == (HEADER_WORDS * 4) as u32
                    && ptr::read_volatile(reply) >= 0x1200)
                {
                    return Err("unexpected virtio queue completion");
                }
                return Err("GPU rejected a control command");
            }
            for (index, word) in response[..reply_words].iter_mut().enumerate() {
                *word = ptr::read_volatile(reply.add(index));
            }
        }
        if reply_words != 0 && (response[1] & FENCE == 0 || response[2] != next || response[3] != 0)
        {
            return Err("GPU did not acknowledge the command fence");
        }
        Ok(response)
    }
}

impl Transport {
    fn start(common: u64, notify: Region, multiplier: u64) -> Result<Self, &'static str> {
        let status = ACKNOWLEDGE | DRIVER;
        write(common, 20, ACKNOWLEDGE);
        write(common, 20, status);
        write(common, 0, 0u32);
        let virgl = read::<u32>(common, 4) & VIRGL != 0;
        write(common, 0, 1u32);
        if read::<u32>(common, 4) & 1 == 0 {
            return Err("VIRTIO_F_VERSION_1 unavailable");
        }
        write(common, 8, 0u32);
        write(common, 12, if virgl { VIRGL } else { 0 });
        write(common, 8, 1u32);
        write(common, 12, 1u32);
        let status = status | FEATURES_OK;
        write(common, 20, status);
        if read::<u8>(common, 20) & FEATURES_OK == 0 {
            return Err("virtio feature negotiation rejected");
        }

        let control = Queue::start(common, &notify, multiplier, 0, CONTROL_NOTIFY_WINDOW)
            .ok_or("control queue unavailable")?;
        let cursor = Queue::start(common, &notify, multiplier, 1, CURSOR_NOTIFY_WINDOW);
        write(common, 20, status | DRIVER_OK);
        Ok(Self {
            common,
            control,
            cursor,
            virgl,
        })
    }

    fn command(
        &mut self,
        kind: u32,
        ctx: u32,
        payload: &[u32],
        response_words: usize,
        expected: u32,
    ) -> Result<[u32; DISPLAY_WORDS], &'static str> {
        if read::<u8>(self.common, 20) & DEVICE_NEEDS_RESET != 0 {
            return Err("virtio device needs reset");
        }
        let response = self.control.submit(kind, ctx, payload, response_words)?;
        if response[0] != expected {
            return Err("GPU rejected a control command");
        }
        Ok(response)
    }

    fn control(&mut self, kind: u32, payload: &[u32]) -> Result<(), &'static str> {
        self.command(kind, 0, payload, HEADER_WORDS, OK).map(|_| ())
    }
}

struct Gpu {
    transport: Transport,
    display: Display,
    pixels: Vec<u32>,
    scanout_set: bool,
    transfers: u64,
    cursor_ready: bool,
    cursor_position: Option<(u32, u32)>,
    cursor_moves: u64,
    uploaded_pixels: u64,
    virgl: Option<virgl::Context>,
    virgl_error: Option<&'static str>,
    renderer: Option<draw::Renderer>,
    scene_error: Option<&'static str>,
    scene_on_scanout: bool,
    error: Option<&'static str>,
}

static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);
static mut PROBE_ERROR: Option<&'static str> = None;

fn with_gpu<T>(action: impl FnOnce(&mut Option<Gpu>) -> T) -> T {
    // A process may write to the terminal from a syscall. Keep submissions
    // serialized even if that process runs on a different CPU.
    let flags = interrupts::irq_save();
    let result = action(&mut GPU.lock());
    interrupts::irq_restore(flags);
    result
}

impl Gpu {
    fn prepare(transport: &mut Transport, pixels: &mut Vec<u32>) -> Result<Display, &'static str> {
        let response =
            transport.command(GET_DISPLAY_INFO, 0, &[], DISPLAY_WORDS, OK_DISPLAY_INFO)?;
        let display =
            Display::from_response(&response).ok_or("no enabled scanout with a supported mode")?;
        let count = display.bytes() as usize / 4;
        pixels
            .try_reserve_exact(count)
            .map_err(|_| "scanout allocation refused")?;
        pixels.resize(count, 0);
        transport.control(RESOURCE_CREATE_2D, &display.create())?;
        transport.control(
            RESOURCE_ATTACH_BACKING,
            &display.attach(pixels.as_ptr() as u64),
        )?;
        Ok(display)
    }

    fn transfer(&mut self, rect: Rect) -> Result<(), &'static str> {
        self.transport
            .control(TRANSFER_TO_HOST_2D, &self.display.transfer(wire_rect(rect)))?;
        self.transfers += 1;
        self.uploaded_pixels += rect.area() as u64;
        Ok(())
    }

    fn try_copy(&mut self, region: &OpaqueRegion<'_>) -> Result<bool, &'static str> {
        let Some(context) = &mut self.virgl else {
            return Ok(false);
        };
        if context.error.is_some() || !context.cache(&mut self.transport, self.display, region)? {
            return Ok(false);
        }

        // Measure one equally sized transfer of the CPU-composed pixels and
        // one host texture copy. Both measurements include host completion.
        if context.comparison.is_none() {
            let rect = region.rect;
            let stride = self.display.width as usize;
            let start = now();
            for y in rect.y..rect.bottom() {
                let row = y as usize * stride;
                let span = row + rect.x as usize..row + rect.right() as usize;
                self.pixels[span.clone()].copy_from_slice(&region.pixels[span]);
            }
            let cpu_blit_cycles = now().wrapping_sub(start);
            let start = now();
            self.transport
                .control(TRANSFER_TO_HOST_2D, &self.display.transfer(wire_rect(rect)))?;
            self.transfers += 1;
            self.uploaded_pixels += region.rect.area() as u64;
            context.comparison = Some(virgl::Comparison {
                pixels: region.rect.area(),
                cpu_blit_cycles,
                upload_cycles: now().wrapping_sub(start),
                copy_cycles: 0,
            });
        }
        context.copy(&mut self.transport, region.rect)?;
        Ok(true)
    }

    fn present(
        &mut self,
        rect: Rect,
        opaque: Option<OpaqueRegion<'_>>,
    ) -> Result<(), &'static str> {
        let copied = if let Some(region) = opaque {
            match self.try_copy(&region) {
                Ok(true) => Some(region.rect),
                Ok(false) => None,
                Err(error) => {
                    if let Some(context) = &mut self.virgl {
                        context.error = Some(error);
                    }
                    None
                }
            }
        } else {
            None
        };
        if let Some(region) = copied {
            for strip in super::scanout::outside(rect, region) {
                if !strip.is_empty() {
                    self.transfer(strip)?;
                }
            }
        } else {
            self.transfer(rect)?;
        }
        self.scene_on_scanout = false;
        self.flush_scanout(rect)
    }

    fn render_scene(&mut self, scene: GpuScene<'_>) -> Result<(), &'static str> {
        if self.virgl.is_none()
            || self.scene_error.is_some()
            || self.error.is_some()
            || scene.target_base != self.pixels.as_ptr() as u64
            || scene.bounds
                != Rect::new(0, 0, self.display.width as i32, self.display.height as i32)
        {
            return Err("VirGL scanout unavailable for this scene");
        }
        if self.renderer.is_none() {
            self.renderer = Some(draw::Renderer::start(&mut self.transport, self.display)?);
        }
        let renderer = self
            .renderer
            .as_mut()
            .ok_or("VirGL scene not initialized")?;
        let damage = renderer.frame(&mut self.transport, scene, &mut self.pixels)?;
        self.flush_scanout(damage)?;
        self.scene_on_scanout = true;
        Ok(())
    }

    fn flush_scanout(&mut self, rect: Rect) -> Result<(), &'static str> {
        if !self.scanout_set {
            self.transport
                .control(SET_SCANOUT, &self.display.set_scanout())?;
            self.scanout_set = true;
        }
        self.transport
            .control(RESOURCE_FLUSH, &protocol::flush(wire_rect(rect)))
    }

    fn prepare_cursor(
        &mut self,
        pixels: &[u32],
        width: usize,
        height: usize,
    ) -> Result<(), &'static str> {
        if self.transport.cursor.is_none()
            || width > CURSOR_EDGE
            || height > CURSOR_EDGE
            || pixels.len() != width * height
        {
            return Err("cursor queue or image unavailable");
        }
        let backing = ptr::addr_of_mut!(CURSOR_PIXELS).cast::<u32>();
        // SAFETY: one cursor bitmap is initialized before being attached to
        // the device. Unused pixels are transparent in the zeroed backing.
        unsafe {
            for row in 0..height {
                ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(row * width),
                    backing.add(row * CURSOR_EDGE),
                    width,
                );
            }
        }
        let edge = CURSOR_EDGE as u32;
        self.transport
            .control(RESOURCE_CREATE_2D, &[CURSOR_RESOURCE, 1, edge, edge])?;
        self.transport.control(
            RESOURCE_ATTACH_BACKING,
            &protocol::attach(CURSOR_RESOURCE, backing as u64, edge * edge * 4),
        )?;
        self.transport.control(
            TRANSFER_TO_HOST_2D,
            &[0, 0, edge, edge, 0, 0, CURSOR_RESOURCE, 0],
        )?;
        self.cursor_ready = true;
        Ok(())
    }

    fn set_cursor(&mut self, position: Option<(u32, u32)>) -> bool {
        if !self.cursor_ready || self.error.is_some() {
            return false;
        }
        if position == self.cursor_position {
            return true;
        }
        let Some(queue) = &mut self.transport.cursor else {
            return false;
        };
        let (x, y) = position.or(self.cursor_position).unwrap_or_default();
        let kind = if self.cursor_position.is_none() {
            UPDATE_CURSOR
        } else {
            MOVE_CURSOR
        };
        let id = if position.is_some() {
            CURSOR_RESOURCE
        } else {
            0
        };
        if queue
            .submit(
                kind,
                0,
                &protocol::cursor(self.display.scanout, x, y, id),
                0,
            )
            .is_err()
        {
            self.cursor_ready = false;
            return false;
        }
        self.cursor_position = position;
        self.cursor_moves += 1;
        true
    }
}

fn wire_rect(rect: Rect) -> [u32; 4] {
    [
        rect.x as u32,
        rect.y as u32,
        rect.width as u32,
        rect.height as u32,
    ]
}

fn open(device: &pci::Device) -> Result<Gpu, &'static str> {
    let (common_region, notify, multiplier) =
        capabilities(device).ok_or("modern PCI capabilities unavailable")?;
    let common = common_region
        .map(COMMON_WINDOW, 0, 56, 4)
        .ok_or("invalid common configuration BAR")?;
    let command =
        pci::enable_polled_mmio(device).ok_or("PCI memory and bus mastering unavailable")?;
    if !reset(common) {
        pci::restore_command(device, command);
        return Err("initial virtio reset timed out");
    }
    let mut pixels = Vec::new();
    let result = Transport::start(common, notify, multiplier).and_then(|mut transport| {
        let display = Gpu::prepare(&mut transport, &mut pixels)?;
        let (mut virgl, mut virgl_error) = (None, None);
        if transport.virgl {
            match virgl::Context::probe(&mut transport, pixels.as_mut_ptr()) {
                Ok(context) => virgl = Some(context),
                Err(error) if transport.control.broken => return Err(error),
                Err(error) => virgl_error = Some(error),
            }
        }
        Ok((transport, display, virgl, virgl_error))
    });
    match result {
        Ok((transport, display, virgl, virgl_error)) => Ok(Gpu {
            transport,
            display,
            pixels,
            scanout_set: false,
            transfers: 0,
            cursor_ready: false,
            cursor_position: None,
            cursor_moves: 0,
            uploaded_pixels: 0,
            virgl,
            virgl_error,
            renderer: None,
            scene_error: None,
            scene_on_scanout: false,
            error: None,
        }),
        Err(error) => {
            // A device which won't reset may still have a DMA reference.
            if !reset(common) {
                core::mem::forget(pixels);
            }
            pci::restore_command(device, command);
            Err(error)
        }
    }
}

pub fn init() {
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if protocol::display_vendor(device.class, device.vendor, device.device_id)
            == Some("virtio-gpu")
        {
            match open(&device) {
                Ok(gpu) => with_gpu(|slot| *slot = Some(gpu)),
                Err(error) => unsafe { PROBE_ERROR = Some(error) },
            }
            // The primary desktop uses one virtio device and one scanout.
            break;
        }
    }
    let _ = info(&mut super::shell::Console);
}

pub fn target() -> Option<(Framebuffer, i32, i32)> {
    with_gpu(|slot| {
        let gpu = slot.as_mut()?;
        let width = gpu.display.width as i32;
        let height = gpu.display.height as i32;
        Some((
            Framebuffer {
                base: gpu.pixels.as_mut_ptr() as u64,
                stride: width,
                format: 1,
                mask: [0; 3],
            },
            width,
            height,
        ))
    })
}

pub fn has_virgl() -> bool {
    with_gpu(|slot| slot.as_ref().is_some_and(|gpu| gpu.virgl.is_some()))
}

pub fn prepare_cursor(pixels: &[u32], width: usize, height: usize) -> bool {
    with_gpu(|slot| {
        slot.as_mut()
            .is_some_and(|gpu| gpu.prepare_cursor(pixels, width, height).is_ok())
    })
}

pub fn set_cursor(position: Option<(u32, u32)>) -> bool {
    with_gpu(|slot| slot.as_mut().is_some_and(|gpu| gpu.set_cursor(position)))
}

pub fn render_scene(scene: GpuScene<'_>) -> bool {
    with_gpu(|slot| {
        let Some(gpu) = slot.as_mut() else {
            return false;
        };
        if let Err(error) = gpu.render_scene(scene) {
            if gpu.scene_error.is_none() {
                gpu.scene_error = Some(error);
            }
            return false;
        }
        true
    })
}

/// Diagnostic readback. Normal frame presents leave their pixels on the host.
pub fn scene_pixel(target: Framebuffer, x: i32, y: i32) -> Option<u32> {
    with_gpu(|slot| {
        let gpu = slot.as_mut()?;
        if !gpu.scene_on_scanout || target.base != gpu.pixels.as_ptr() as u64 {
            return None;
        }
        let index = y as usize * gpu.display.width as usize + x as usize;
        virgl::Context::control(
            &mut gpu.transport,
            virgl::TRANSFER_FROM_HOST_3D,
            &draw::transfer(
                protocol::SCANOUT_RESOURCE,
                Rect::new(x, y, 1, 1),
                index as u64 * 4,
                gpu.display.width * 4,
            ),
        )
        .ok()?;
        Some(unsafe { ptr::read_volatile(gpu.pixels.as_ptr().add(index)) } & 0x00ff_ffff)
    })
}

pub fn flush(rect: Rect, opaque: Option<OpaqueRegion<'_>>) {
    with_gpu(|slot| {
        let Some(gpu) = slot.as_mut() else {
            return;
        };
        if gpu.error.is_none() {
            if let Err(error) = gpu.present(rect, opaque) {
                reset(gpu.transport.common);
                gpu.error = Some(error);
            }
        }
    });
}

pub fn info(sink: &mut dyn fmt::Write) -> fmt::Result {
    let mut found = false;
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if let Some(vendor) =
            protocol::display_vendor(device.class, device.vendor, device.device_id)
        {
            found = true;
            writeln!(
                sink,
                "[ gpu ] PCI {:02x}:{:02x}.{} {:04x}:{:04x} {} (class 03:{:02x})",
                device.bus,
                device.device,
                device.function,
                device.vendor,
                device.device_id,
                vendor,
                device.subclass
            )?;
        }
    }
    if !found {
        writeln!(sink, "[ gpu ] no PCI display controller found")?;
    }
    let scene = with_gpu(|slot| {
        slot.as_ref().map(|gpu| {
            (
                gpu.renderer.as_ref().map(|renderer| renderer.stats),
                gpu.scene_error,
                gpu.scene_on_scanout,
            )
        })
    });
    let cpu_frame = super::platform::compositor().map(|compositor| compositor.stats());
    let report = with_gpu(|slot| {
        slot.as_ref().map(|gpu| {
            let virgl = gpu
                .virgl
                .as_ref()
                .map(|ctx| (ctx.copies, ctx.copied_pixels, ctx.comparison, ctx.error));
            (
                gpu.display,
                gpu.scanout_set,
                gpu.transfers,
                gpu.uploaded_pixels,
                gpu.error,
                gpu.cursor_ready,
                gpu.cursor_position.is_some(),
                gpu.cursor_moves,
                virgl,
                gpu.virgl_error,
            )
        })
    });
    if let Some((
        display,
        active,
        count,
        uploaded,
        error,
        cursor,
        visible,
        moves,
        virgl,
        virgl_error,
    )) = report
    {
        writeln!(sink, "[ gpu ] virtio-gpu modern PCI | scanout {} {}x{} | {} | {} transfers | CPU composition",
            display.scanout, display.width, display.height,
            error.unwrap_or(if active { "active" } else { "resource ready" }), count)?;
        let cursor = if cursor && error.is_none() {
            if visible {
                "active"
            } else {
                "ready/hidden"
            }
        } else {
            "software"
        };
        writeln!(
            sink,
            "[ gpu ] cursor plane {} | {} updates | {} uploaded px",
            cursor, moves, uploaded
        )?;
        if let Some((copies, pixels, comparison, error)) = virgl {
            writeln!(sink, "[ gpu ] VirGL context active | clear readback OK | {} host copies | {} copied px{}",
                copies, pixels, error.map_or("", |_| " | blits disabled"))?;
            if let Some(error) = error {
                writeln!(sink, "[ gpu ] VirGL blit error {}", error)?;
            }
            if let Some(sample) = comparison.filter(|sample| sample.copy_cycles != 0) {
                let hz = cpu::info().tsc_hz.max(1);
                let us = |cycles| (u128::from(cycles) * 1_000_000 / u128::from(hz)) as u64;
                let software = sample.cpu_blit_cycles + sample.upload_cycles;
                let faster = match sample.copy_cycles.cmp(&software) {
                    core::cmp::Ordering::Less => "host copy faster",
                    core::cmp::Ordering::Greater => "CPU path faster",
                    core::cmp::Ordering::Equal => "equal",
                };
                writeln!(
                    sink,
                    "[ gpu ] same {} px | CPU opaque blit {} + upload {} us | host copy {} us | {}",
                    sample.pixels,
                    us(sample.cpu_blit_cycles),
                    us(sample.upload_cycles),
                    us(sample.copy_cycles),
                    faster
                )?;
                if let Some(frame) = cpu_frame {
                    writeln!(
                        sink,
                        "[ gpu ] last CPU frame | compose {} us | blur {} us",
                        frame.compose_us_last, frame.blur_us_last
                    )?;
                }
            }
        } else if let Some(reason) = virgl_error {
            writeln!(sink, "[ gpu ] VirGL clear probe failed | {}", reason)?;
        }
        if let Some((stats, error, active)) = scene {
            if let Some(error) = error {
                writeln!(sink, "[ gpu ] VirGL scene fallback | {}", error)?;
            }
            if let Some(stats) = stats {
                if stats.frames != 0 {
                    let hz = cpu::info().tsc_hz.max(1);
                    let us = |cycles: u64| (u128::from(cycles) * 1_000_000 / u128::from(hz)) as u64;
                    let state = if active { "active" } else { "ready" };
                    writeln!(sink, "[ gpu ] VirGL compositing {} | {} frames | {} layers | {} texture uploads | {} uploaded px | {} blurred px",
                        state, stats.frames, stats.layers, stats.uploads, stats.uploaded_pixels, stats.blurred_pixels)?;
                    if stats.mismatches == 0 {
                        writeln!(
                            sink,
                            "[ gpu ] RGB reference match | max channel delta {}/255 | same frame CPU {} us | VirGL {} us",
                            stats.max_delta,
                            us(stats.cpu_reference),
                            us(stats.gpu_reference)
                        )?;
                    } else if let Some((index, gpu, cpu, count)) = stats.mismatch {
                        writeln!(
                            sink,
                            "[ gpu ] scene mismatch at {},{} | GPU {:08x} CPU {:08x} | {} px over 1/255 | max delta {}/255",
                            index % display.width as usize,
                            index / display.width as usize,
                            gpu,
                            cpu,
                            count,
                            stats.max_delta
                        )?;
                    }
                    writeln!(
                        sink,
                        "[ gpu ] last VirGL frame {} us | command submit and wait {} us",
                        us(stats.gpu_last),
                        us(stats.submit_last)
                    )?;
                }
            }
        }
        Ok(())
    } else {
        if let Some(error) = unsafe { PROBE_ERROR } {
            writeln!(sink, "[ gpu ] virtio-gpu initialization failed: {}", error)?;
        }
        let screen = crate::splash::info();
        let scanout = if screen.valid && screen.base != 0 {
            "firmware framebuffer"
        } else {
            "no framebuffer available"
        };
        writeln!(sink, "[ gpu ] scanout: {}", scanout)
    }
}
