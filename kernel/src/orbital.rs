//! Native, allocation-free ORBITAL boot artwork. The mask is the approved
//! AngelOS! lockup rasterized on the host from docs/images/banner-light.jpg.

use core::sync::atomic::{AtomicU8, Ordering};

const ART: &[u8] = include_bytes!("../../assets/boot/orbital.rle");
const MAX_MASK_PIXELS: usize = 480 * 120;
static STATE: AtomicU8 = AtomicU8::new(0);
static mut MASK: [u8; MAX_MASK_PIXELS] = [0; MAX_MASK_PIXELS];

/// Expand the checked mask once into fixed BSS storage. No heap or I/O is used.
pub fn prepare() -> bool {
    match STATE.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {
            let valid = decode_mask();
            STATE.store(if valid { 2 } else { 3 }, Ordering::Release);
            valid
        }
        Err(mut state) => {
            while state == 1 {
                core::hint::spin_loop();
                state = STATE.load(Ordering::Acquire);
            }
            state == 2
        }
    }
}

fn decode_mask() -> bool {
    if ART.len() < 4 { return false; }
    let width = u16::from_le_bytes([ART[0], ART[1]]) as usize;
    let height = u16::from_le_bytes([ART[2], ART[3]]) as usize;
    if width == 0 || height == 0 || width > 480 || height > 120 { return false; }
    let Some(expected) = width.checked_mul(height) else { return false; };
    let mut src = 4usize;
    let mut dst = 0usize;
    while src < ART.len() {
        let tag = ART[src] as usize;
        src += 1;
        if tag == 0 {
            if src + 2 > ART.len() { return false; }
            let count = ART[src] as usize;
            let value = ART[src + 1];
            src += 2;
            if count == 0 || dst + count > expected { return false; }
            for offset in 0..count {
                unsafe { MASK[dst + offset] = value; }
            }
            dst += count;
        } else {
            if src + tag > ART.len() || dst + tag > expected { return false; }
            unsafe { MASK[dst..dst + tag].copy_from_slice(&ART[src..src + tag]); }
            src += tag;
            dst += tag;
        }
    }
    dst == expected
}

pub const LOOP_MS: u64 = 9_000;
pub const STILL_HANDOFF_MS: u64 = 3_800;

pub fn handoff_start(now_cycles: u64, cycles_per_second: u64) -> u64 {
    let offset = ((cycles_per_second as u128 * STILL_HANDOFF_MS as u128) / 1_000)
        .min(u64::MAX as u128) as u64;
    now_cycles.saturating_sub(offset)
}

pub fn valid_mask() -> bool { prepare() }

pub const fn log_boundary(width: u32) -> u32 { width / 3 }

fn ease(elapsed: u64, start: u64, end: u64) -> u32 {
    if elapsed <= start { return 0; }
    if elapsed >= end { return 65_536; }
    let t = ((elapsed - start) * 65_536 / (end - start)) as u32;
    let t2 = ((t as u64 * t as u64) >> 16) as u32;
    ((t2 as u64 * (196_608 - 2 * t as u64)) >> 16) as u32
}

fn fade(t: u64) -> u32 {
    if t < 6_800 { 65_536 } else { 65_536 - ease(t, 6_800, 8_700) }
}

fn scaled(value: u32, q16: u32) -> u32 { ((value as u64 * q16 as u64 + 32_768) >> 16) as u32 }

/// One neutral pixel in the right-side animation region. The caller clips to
/// the validated GOP geometry and owns presentation. Coordinates are absolute.
pub fn pixel(width: u32, height: u32, x: u32, y: u32, elapsed_ms: u64, reduced_motion: bool) -> u8 {
    if !valid_mask() || x < log_boundary(width) || x >= width || y >= height { return 0; }
    let t = elapsed_ms % LOOP_MS;
    if !reduced_motion && (t < 300 || t >= 8_700) { return 0; }
    let scale = if width < 1152 { 52_429 } else { 65_536 }; // 0.8 at 1024x768
    let mw = u16::from_le_bytes([ART[0], ART[1]]) as u32;
    let mh = u16::from_le_bytes([ART[2], ART[3]]) as u32;
    let aw = scaled(mw, scale);
    let ah = scaled(mh, scale);
    let centre = log_boundary(width) + (width - log_boundary(width)) / 2;
    let left = centre.saturating_sub(aw / 2);
    let top = height.saturating_sub(ah) / 2;
    let mut value = 0u32;
    if x >= left && x < left + aw && y >= top && y < top + ah {
        let sx = (x - left) * mw / aw.max(1);
        let sy = (y - top) * mh / ah.max(1);
        let mask = unsafe { MASK[(sy * mw + sx) as usize] } as u32;
        let reveal = if reduced_motion { 65_536 } else { ease(t, 1_800, 3_800) };
        let front = scaled(aw + 2, reveal);
        let px = x - left;
        if px <= front {
            let soft = if !reduced_motion && px + 2 > front { (front + 2 - px).min(2) } else { 0 };
            value = mask * (2 - soft) / 2;
        }
        if !reduced_motion && (3_800..6_800).contains(&t) {
            let highlight = scaled(aw + 12, ease(t, 3_800, 6_800));
            let dist = px.abs_diff(highlight);
            if dist <= 2 {
                let strength = ease(t, 3_800, 4_000);
                value = value.saturating_add(scaled(mask * (3 - dist) / 12, strength)).min(255);
            }
        }
    }
    if !reduced_motion && (300..3_800).contains(&t) {
        let trace = ease(t, 300, 1_800);
        let span = scaled(560, scale);
        let start = centre.saturating_sub(span / 2);
        let tx = start + scaled(span, trace);
        if y == height / 2 && x >= start && x <= tx { value = value.max(100); }
        let reg = ((ease(t, 300, 1_200) as u64 * (65_536 - ease(t, 1_800, 3_800)) as u64) / 65_536) as u32;
        if reg > 0 && (y == height / 2 - 8 || y == height / 2 + 8)
            && x >= start + 24 && x < start + 72 {
            value = value.max(scaled(56, reg));
        }
    }
    if !reduced_motion && (3_800..8_700).contains(&t) {
        for i in 0..12u32 {
            let dx = ((i * 127 + 29) % 520) * scale / 65_536;
            let dy = (i * 73 + 11) % 150;
            let drift = ((t - 3_800) * (i as u64 % 4 + 2) / 1_000) as u32;
            if x == centre.saturating_sub(scaled(260, scale)) + dx + drift
                && y == height / 2 - 75 + dy {
                value = value.max(scaled(32, ease(t, 3_800, 4_100)));
            }
        }
    }
    scaled(value, if reduced_motion { 65_536 } else { fade(t) }).min(255) as u8
}
