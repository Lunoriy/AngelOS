//! VirGL commands used by the desktop. The baseline 2D protocol has no blit
//! command. These copies use a texture cached in a VirGL context.

use alloc::vec::Vec;

use super::protocol::{self, Display, BACKDROP_RESOURCE, SCANOUT_RESOURCE};
use super::{now, Transport, RESOURCE_ATTACH_BACKING, RESOURCE_CREATE_2D, TRANSFER_TO_HOST_2D};
use crate::gfx::{OpaqueRegion, Rect};

const CONTEXT: u32 = 1;
const CTX_CREATE: u32 = 0x0200;
const CTX_ATTACH_RESOURCE: u32 = 0x0202;
pub(super) const TRANSFER_FROM_HOST_3D: u32 = 0x0206;
pub(super) const SUBMIT_3D: u32 = 0x0207;

pub(super) struct Context {
    backing: Vec<u32>,
    cached_revision: Option<u64>,
    pending_revision: Option<u64>,
    pub copies: u64,
    pub copied_pixels: u64,
    pub comparison: Option<Comparison>,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) struct Comparison {
    pub pixels: i64,
    pub cpu_blit_cycles: u64,
    pub upload_cycles: u64,
    pub copy_cycles: u64,
}

impl Context {
    pub fn probe(transport: &mut Transport, pixel: *mut u32) -> Result<Self, &'static str> {
        let mut name = [0u32; 18];
        name[0] = 8;
        name[2] = u32::from_le_bytes(*b"Ange");
        name[3] = u32::from_le_bytes(*b"lOS!");
        Self::control(transport, CTX_CREATE, &name)?;
        Self::attach(transport, SCANOUT_RESOURCE)?;
        Self::submit(transport, &protocol::virgl_clear())?;
        // The readback verifies that the host executed the clear. The scanout
        // is still detached, so the probe color never flashes on screen.
        let readback = [0, 0, 0, 1, 1, 1, 0, 0, SCANOUT_RESOURCE, 0, 0, 0];
        Self::control(transport, TRANSFER_FROM_HOST_3D, &readback)?;
        let color = unsafe { core::ptr::read_volatile(pixel) };
        unsafe { core::ptr::write_volatile(pixel, 0) };
        if color & 0x00ff_ffff != 0x00ff_00ff {
            return Err("VirGL clear readback did not match");
        }
        Ok(Self {
            backing: Vec::new(),
            cached_revision: None,
            pending_revision: None,
            copies: 0,
            copied_pixels: 0,
            comparison: None,
            error: None,
        })
    }

    pub(super) fn control(
        transport: &mut Transport,
        kind: u32,
        payload: &[u32],
    ) -> Result<(), &'static str> {
        transport
            .command(kind, CONTEXT, payload, protocol::HEADER_WORDS, protocol::OK)
            .map(|_| ())
    }

    pub(super) fn attach(transport: &mut Transport, id: u32) -> Result<(), &'static str> {
        Self::control(transport, CTX_ATTACH_RESOURCE, &[id, 0])
    }

    fn submit(transport: &mut Transport, stream: &[u32]) -> Result<(), &'static str> {
        let mut payload = [0; 24];
        payload[0] = (stream.len() * 4) as u32;
        payload[2..2 + stream.len()].copy_from_slice(stream);
        Self::control(transport, SUBMIT_3D, &payload[..2 + stream.len()])
    }

    pub fn cache(
        &mut self,
        transport: &mut Transport,
        display: Display,
        region: &OpaqueRegion<'_>,
    ) -> Result<bool, &'static str> {
        if self.cached_revision == Some(region.revision) {
            return Ok(true);
        }
        // Let continuously changing backgrounds use the normal damage upload.
        if self.cached_revision.is_some() && self.pending_revision != Some(region.revision) {
            self.pending_revision = Some(region.revision);
            return Ok(false);
        }
        let count = display.bytes() as usize / 4;
        if region.pixels.len() != count {
            return Err("wallpaper geometry changed");
        }
        if self.backing.is_empty() {
            self.backing
                .try_reserve_exact(count)
                .map_err(|_| "wallpaper backing allocation refused")?;
            self.backing.resize(count, 0);
            let mut create = display.create();
            create[0] = BACKDROP_RESOURCE;
            transport.control(RESOURCE_CREATE_2D, &create)?;
            transport.control(
                RESOURCE_ATTACH_BACKING,
                &protocol::attach(
                    BACKDROP_RESOURCE,
                    self.backing.as_ptr() as u64,
                    display.bytes(),
                ),
            )?;
            Self::attach(transport, BACKDROP_RESOURCE)?;
        }
        self.backing.copy_from_slice(region.pixels);
        let mut transfer = display.transfer([0, 0, display.width, display.height]);
        transfer[6] = BACKDROP_RESOURCE;
        transport.control(TRANSFER_TO_HOST_2D, &transfer)?;
        self.cached_revision = Some(region.revision);
        Ok(true)
    }

    pub fn copy(&mut self, transport: &mut Transport, rect: Rect) -> Result<(), &'static str> {
        let start = now();
        Self::submit(transport, &protocol::virgl_copy(super::wire_rect(rect)))?;
        let cycles = now().wrapping_sub(start);
        self.copies += 1;
        self.copied_pixels += rect.area() as u64;
        if let Some(comparison) = &mut self.comparison {
            if comparison.copy_cycles == 0 {
                comparison.copy_cycles = cycles;
            }
        }
        Ok(())
    }
}
