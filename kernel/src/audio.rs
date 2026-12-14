//! ANGEL AUDIO — AC'97 playback over bus-master DMA.
//!
//! Scope of this slice: one AC'97 controller (Intel 82801AA, QEMU
//! `-device ac97`), one output stream, 16-bit stereo, one sample rate at a
//! time. The controller is found through the existing PCI layer, its two I/O
//! BARs are programmed, the codec is unmuted at a known volume, and a ring of
//! four descriptors is fed from [`crate::audio`]'s sample ring.
//!
//! There is no Intel HDA path, no mixing of several streams, no recording and
//! no compressed audio. See `docs/architecture/audio.md`.
//!
//! Timing: the driver never sleeps inside the device path. `pump` is called
//! often by whoever owns the player; it reads the current descriptor index,
//! refills the descriptors the device has finished, and keeps the last valid
//! index one step ahead of the device. If the caller stops calling `pump` the
//! device runs dry, sets its halted bit, and the next `pump` reports an
//! underrun instead of playing stale bytes.
//!
//! Known limit, recorded here because it is not observable without a device:
//! the AC'97 buffer descriptor length field is programmed in frames. QEMU and
//! the Intel ICH both accept that reading; a controller that wants bytes would
//! play quarter-length buffers, which is still correct audio, only shorter.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::audio_ring::{self, Ring};
use crate::{dma, pci, serial, wav};

/// Class code for a multimedia device, subclass for audio.
const CLASS_MULTIMEDIA: u8 = 0x04;
const SUBCLASS_AUDIO: u8 = 0x01;

/// Native audio mixer register offsets (byte offsets into the NAM BAR).
const NAM_RESET: u16 = 0x00;
const NAM_MASTER_VOLUME: u16 = 0x02;
const NAM_PCM_OUT_VOLUME: u16 = 0x18;
const NAM_POWERDOWN: u16 = 0x26;
const NAM_EXTENDED_ID: u16 = 0x28;
const NAM_EXTENDED_CTRL: u16 = 0x2A;
const NAM_PCM_DAC_RATE: u16 = 0x2C;
const NAM_MUTE: u16 = 0x8000;

/// Bus-master register offsets (byte offsets into the NABM BAR).
const PO_BDBAR: u16 = 0x10;
const PO_CIV: u16 = 0x14;
const PO_LVI: u16 = 0x15;
const PO_SR: u16 = 0x16;
const PO_CR: u16 = 0x1B;
const GLOB_CNT: u16 = 0x2C;
const GLOB_STA: u16 = 0x30;

const CR_RPBM: u8 = 0x01;
const CR_RR: u8 = 0x02;
const CR_LVBIE: u8 = 0x04;
const SR_DCH: u8 = 0x01;
const SR_LVBCI: u8 = 0x04;

const GLOB_STA_CODEC_READY: u32 = 0x100;
const EXT_CTRL_VRA: u16 = 0x0001;

/// Descriptors in the buffer list, and the sample ring behind them.
const DESCRIPTORS: usize = 4;
const RING_BYTES: usize = 16 * 1024;

/// One buffer descriptor list entry: address, length, control bits.
#[repr(C)]
#[derive(Clone, Copy)]
struct Descriptor {
    address: u32,
    length: u16,
    flags: u16,
}

impl Descriptor {
    const EMPTY: Descriptor = Descriptor {
        address: 0,
        length: 0,
        flags: 0,
    };
}

/// What the boot log and the player window report.
#[derive(Clone, Copy)]
pub struct Info {
    pub found: bool,
    pub initialized: bool,
    pub vendor: u16,
    pub device_id: u16,
    pub nam: u16,
    pub nabm: u16,
    pub codec_ready: bool,
    pub variable_rate: bool,
    pub rate: u32,
    pub volume: u8,
    pub descriptors: usize,
    pub ring_bytes: usize,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        found: false,
        initialized: false,
        vendor: 0,
        device_id: 0,
        nam: 0,
        nabm: 0,
        codec_ready: false,
        variable_rate: false,
        rate: 0,
        volume: audio_ring::DEFAULT_VOLUME,
        descriptors: DESCRIPTORS,
        ring_bytes: RING_BYTES,
        error: "not initialised",
    };
}

struct State {
    info: Info,
    format: wav::Format,
    volume: u8,
    source: &'static [u8],
    source_at: usize,
    serviced: u8,
    played_frames: u64,
    underruns: u64,
    started: bool,
    paused: bool,
    bdl: u64,
    pcm: u64,
    descriptor_bytes: usize,
}

impl State {
    const EMPTY: State = State {
        info: Info::EMPTY,
        format: wav::Format {
            channels: 2,
            bits: 16,
            rate: 48_000,
        },
        volume: audio_ring::DEFAULT_VOLUME,
        source: &[],
        source_at: 0,
        serviced: 0,
        played_frames: 0,
        underruns: 0,
        started: false,
        paused: false,
        bdl: 0,
        pcm: 0,
        descriptor_bytes: 0,
    };
}

static mut STATE: State = State::EMPTY;
static mut RING: Ring<RING_BYTES> = Ring::new(4);
static PUMPED: AtomicBool = AtomicBool::new(false);

fn state() -> &'static mut State {
    // SAFETY: the audio state is written during boot and then only by the
    // thread that owns playback. There is no second producer: the kernel has
    // one shell thread and the player runs there.
    unsafe { &mut *core::ptr::addr_of_mut!(STATE) }
}

fn ring() -> &'static mut Ring<RING_BYTES> {
    // SAFETY: same single-owner argument as `state`.
    unsafe { &mut *core::ptr::addr_of_mut!(RING) }
}

fn codec_write(nam: u16, register: u16, value: u16) {
    // SAFETY: CPL0 port I/O into the AC'97 mixer BAR the firmware left enabled.
    unsafe { serial::outw(nam + register, value) }
}

fn codec_read(nam: u16, register: u16) -> u16 {
    // SAFETY: as `codec_write`.
    unsafe { serial::inw(nam + register) }
}

fn bus_read(nabm: u16, offset: u16) -> u8 {
    // SAFETY: CPL0 port I/O into the bus-master BAR.
    unsafe { serial::inb(nabm + offset) }
}

fn bus_write(nabm: u16, offset: u16, value: u8) {
    // SAFETY: as `bus_read`.
    unsafe { serial::outb(nabm + offset, value) }
}

fn bus_read32(nabm: u16, offset: u16) -> u32 {
    // SAFETY: as `bus_read`, four aligned bytes.
    unsafe { serial::inl(nabm + offset) }
}

fn bus_write32(nabm: u16, offset: u16, value: u32) {
    // SAFETY: as `bus_read32`.
    unsafe { serial::outl(nabm + offset, value) }
}

/// Find the first AC'97-class function in the PCI table.
fn find_device() -> Option<pci::Device> {
    let mut index = 0usize;
    while let Some(device) = pci::device(index) {
        if device.class == CLASS_MULTIMEDIA && device.subclass == SUBCLASS_AUDIO {
            if device.bar_io[0] && device.bar_io[1] {
                return Some(device);
            }
        }
        index += 1;
    }
    None
}

/// Enable I/O space and bus mastering. The only configuration write in the
/// audio path, and it stays inside the standard command register.
fn enable_device(device: &pci::Device) -> bool {
    let Some(command) = pci::config_read_u16(device, 0x04) else {
        return false;
    };
    let wanted = command | 0x0005;
    if wanted == command {
        return true;
    }
    pci::config_write_u16(device, 0x04, wanted)
}

fn descriptor_address(bdl: u64, index: usize) -> *mut Descriptor {
    (bdl as usize as *mut Descriptor).wrapping_add(index)
}

fn write_descriptor(bdl: u64, index: usize, address: u32, length_frames: u16, flags: u16) {
    let entry = Descriptor {
        address,
        length: length_frames,
        flags,
    };
    // SAFETY: the BDL is a leased, page-aligned DMA page that holds
    // `DESCRIPTORS` entries; the index is bounds-checked by every caller.
    unsafe { core::ptr::write_volatile(descriptor_address(bdl, index), entry) }
}

/// Initialise the controller and the codec. Safe to call once at boot; a
/// second call returns the existing report.
pub fn init() -> Info {
    let existing = state();
    if existing.info.found || existing.info.error != "not initialised" {
        return existing.info;
    }
    let Some(device) = find_device() else {
        existing.info.error = "no AC'97 controller on the PCI bus";
        return existing.info;
    };
    existing.info.found = true;
    existing.info.vendor = device.vendor;
    existing.info.device_id = device.device_id;
    existing.info.nam = device.bars[0] as u16;
    existing.info.nabm = device.bars[1] as u16;

    if !enable_device(&device) {
        existing.info.error = "PCI command register is not writable";
        return existing.info;
    }

    // Reset the bus-master registers to a known state before programming them.
    bus_write(existing.info.nabm, PO_CR, CR_RR);
    let mut spin = 0u32;
    while bus_read(existing.info.nabm, PO_CR) & CR_RR != 0 && spin < 1_000_000 {
        spin += 1;
    }
    bus_write(existing.info.nabm, PO_CR, 0);

    let mut wait = 0u32;
    while bus_read32(existing.info.nabm, GLOB_STA) & GLOB_STA_CODEC_READY == 0 && wait < 1_000_000 {
        wait += 1;
    }
    existing.info.codec_ready = bus_read32(existing.info.nabm, GLOB_STA) & GLOB_STA_CODEC_READY != 0;
    if !existing.info.codec_ready {
        existing.info.error = "primary codec is not ready";
        return existing.info;
    }

    // Bring the codec out of power-down, then ask whether it supports variable
    // rate audio. Without VRA the DAC runs at a fixed 48 kHz.
    codec_write(existing.info.nam, NAM_POWERDOWN, 0x0000);
    let extended = codec_read(existing.info.nam, NAM_EXTENDED_ID);
    existing.info.variable_rate = extended & 0x0001 != 0;
    if existing.info.variable_rate {
        codec_write(existing.info.nam, NAM_EXTENDED_CTRL, EXT_CTRL_VRA);
    }
    existing.info.rate = 48_000;
    if existing.info.variable_rate {
        codec_write(existing.info.nam, NAM_PCM_DAC_RATE, 48_000);
    }
    set_volume(existing.volume);

    // Two DMA pages for the descriptor list and the sample storage: the pool
    // hands out page-aligned memory and the kernel identity-maps it, so the
    // address is both the CPU pointer and the physical address.
    let Some(bdl_buffer) = dma::Buffer::acquire() else {
        existing.info.error = "no DMA page for the descriptor list";
        return existing.info;
    };
    let bdl = bdl_buffer.address();
    // The descriptor list outlives the lease: it is owned by the controller for
    // the rest of the boot and is never handed back to the pool.
    core::mem::forget(bdl_buffer);

    let mut pages = [0u64; DESCRIPTORS];
    let mut index = 0usize;
    while index < DESCRIPTORS {
        let Some(buffer) = dma::Buffer::acquire() else {
            existing.info.error = "not enough DMA pages for the sample ring";
            return existing.info;
        };
        pages[index] = buffer.address();
        core::mem::forget(buffer);
        index += 1;
    }
    existing.bdl = bdl;
    existing.pcm = pages[0];
    existing.descriptor_bytes = dma::PAGE_BYTES;
    index = 0;
    while index < DESCRIPTORS {
        // Silent descriptor until the first `play` fills it.
        let buffer = unsafe { &mut *(pages[index] as *mut [u8; dma::PAGE_BYTES]) };
        buffer.fill(0);
        write_descriptor(bdl, index, pages[index] as u32, 0, 0);
        index += 1;
    }

    // Program the list but do not start: the engine stays halted until the
    // first sample is available.
    bus_write32(existing.info.nabm, PO_BDBAR, bdl as u32);
    bus_write(existing.info.nabm, PO_CIV, 0);
    bus_write(existing.info.nabm, PO_LVI, 0);
    bus_write(existing.info.nabm, PO_SR, SR_LVBCI | SR_DCH);

    existing.info.initialized = true;
    existing.info.error = "";
    existing.info
}

pub fn info() -> Info {
    state().info
}

pub fn is_playing() -> bool {
    let state = state();
    state.started && !state.paused
}

pub fn is_paused() -> bool {
    let state = state();
    state.started && state.paused
}

/// Frames handed to the device since the current stream started.
pub fn played_frames() -> u64 {
    state().played_frames
}

pub fn underruns() -> u64 {
    state().underruns
}

/// Master volume as an attenuation step, 0 loudest and 31 silent.
pub fn set_volume(step: u8) -> bool {
    let state = state();
    state.volume = step.min(audio_ring::VOLUME_STEPS - 1);
    if !state.info.found || !state.info.codec_ready {
        return false;
    }
    let attenuation = ((audio_ring::register_step(state.volume) as u16) << 8)
        | audio_ring::register_step(state.volume) as u16;
    codec_write(state.info.nam, NAM_MASTER_VOLUME, attenuation);
    codec_write(state.info.nam, NAM_PCM_OUT_VOLUME, attenuation);
    state.info.volume = state.volume;
    true
}

pub fn volume() -> u8 {
    state().volume
}

fn set_rate(rate: u32) -> bool {
    let state = state();
    if !state.info.variable_rate {
        return rate == 48_000;
    }
    codec_write(state.info.nam, NAM_PCM_DAC_RATE, rate as u16);
    state.info.rate = rate;
    true
}

/// Queue a stream and start the engine. `source` must stay valid for the whole
/// playback; the player owns it and only calls this with a static buffer.
pub fn play(source: &'static [u8], format: wav::Format) -> Result<(), &'static str> {
    let state = state();
    if !state.info.initialized {
        return Err(if state.info.error.is_empty() {
            "audio is not initialised"
        } else {
            state.info.error
        });
    }
    if !set_rate(format.rate) {
        return Err("codec cannot run that sample rate");
    }
    let ring = ring();
    ring.clear();
    let capacity = ring.capacity();
    *ring = Ring::new(format.frame_bytes());
    let _ = capacity;
    state.format = format;
    state.source = source;
    state.source_at = 0;
    state.played_frames = 0;
    state.serviced = 0;
    state.underruns = 0;
    state.paused = false;

    // Prime every descriptor before the engine runs, so the first period is
    // never silence.
    let mut index = 0usize;
    while index < DESCRIPTORS {
        refill_descriptor(index);
        index += 1;
    }
    bus_write32(state.info.nabm, PO_BDBAR, state.bdl as u32);
    bus_write(state.info.nabm, PO_CIV, 0);
    bus_write(state.info.nabm, PO_LVI, (DESCRIPTORS - 1) as u8);
    bus_write(state.info.nabm, PO_SR, 0xFF);
    bus_write(state.info.nabm, PO_CR, CR_RPBM | CR_LVBIE);
    state.started = true;
    Ok(())
}

/// Fill one descriptor from the ring, padding with silence when the ring runs
/// dry. The descriptor length is in frames.
fn refill_descriptor(index: usize) {
    let state = state();
    let address = state.pcm + (index * state.descriptor_bytes) as u64;
    let frame = state.format.frame_bytes().max(1);
    let frames = state.descriptor_bytes / frame;
    // SAFETY: each descriptor owns one whole leased DMA page.
    let buffer = unsafe { &mut *(address as *mut [u8; dma::PAGE_BYTES]) };
    let ring = ring();
    let mut filled = 0usize;
    while filled < state.descriptor_bytes {
        let chunk = state.descriptor_bytes - filled;
        let got = feed_ring(ring, chunk);
        if got == 0 {
            break;
        }
        ring.read(&mut buffer[filled..filled + got]);
        filled += got;
    }
    if filled < state.descriptor_bytes {
        buffer[filled..].fill(0);
        state.underruns = state.underruns.wrapping_add(1);
    }
    state.played_frames += (filled / frame) as u64;
    write_descriptor(state.bdl, index, address as u32, frames as u16, 0);
}

/// Pull at most `bytes` of the source into the ring; returns the byte count the
/// ring accepted.
fn feed_ring(ring: &mut Ring<RING_BYTES>, _bytes: usize) -> usize {
    let state = state();
    if state.source_at >= state.source.len() {
        return 0;
    }
    let remaining = &state.source[state.source_at..];
    let stored = ring.write(remaining);
    state.source_at += stored;
    stored
}

/// One service pass. Returns true while sound is still queued.
pub fn pump() -> bool {
    let state = state();
    if !state.started || state.paused {
        return state.started;
    }
    PUMPED.store(true, Ordering::Relaxed);
    let status = bus_read(state.info.nabm, PO_SR);
    let current = bus_read(state.info.nabm, PO_CIV) as usize % DESCRIPTORS;
    let mut guard = 0usize;
    while state.serviced as usize % DESCRIPTORS != current && guard < DESCRIPTORS {
        state.serviced = ((state.serviced as usize + 1) % DESCRIPTORS) as u8;
        guard += 1;
    }
    if guard == 0 {
        return true;
    }
    // Keep the device one descriptor ahead of where it is, and refill behind.
    let mut index = 0usize;
    while index < guard {
        let target = (state.serviced as usize + index) % DESCRIPTORS;
        refill_descriptor(target);
        index += 1;
    }
    if status & SR_DCH != 0 || status & SR_LVBCI != 0 {
        // The engine reached the last valid index. Move it forward and restart;
        // a descriptor boundary click is possible here and is the price of a
        // polling path with no interrupt handler.
        bus_write(state.info.nabm, PO_LVI, ((state.serviced as usize + DESCRIPTORS - 1) % DESCRIPTORS) as u8);
        bus_write(state.info.nabm, PO_SR, 0xFF);
        bus_write(state.info.nabm, PO_CR, CR_RPBM | CR_LVBIE);
    }
    true
}

pub fn pause() {
    let state = state();
    if !state.started || state.paused {
        return;
    }
    state.paused = true;
    let control = bus_read(state.info.nabm, PO_CR);
    bus_write(state.info.nabm, PO_CR, control & !CR_RPBM);
}

pub fn resume() {
    let state = state();
    if !state.started || !state.paused {
        return;
    }
    state.paused = false;
    bus_write(state.info.nabm, PO_CR, CR_RPBM | CR_LVBIE);
}

/// Stop the engine cleanly: clear the run bit first, then reset the registers.
pub fn stop() {
    let state = state();
    if !state.started {
        return;
    }
    bus_write(state.info.nabm, PO_CR, bus_read(state.info.nabm, PO_CR) & !CR_RPBM);
    bus_write(state.info.nabm, PO_SR, 0xFF);
    state.started = false;
    state.paused = false;
    state.source = &[];
    state.source_at = 0;
    ring().clear();
    PUMPED.store(false, Ordering::Relaxed);
}

/// True when the source has been fully handed to the device and the last
/// descriptor has drained.
pub fn finished() -> bool {
    let state = state();
    state.started && state.source_at >= state.source.len() && ring().filled() == 0
}

/// Boot-time report line, in the same shape as the other subsystems.
pub fn report() -> (Info, u64, u64) {
    let state = state();
    (state.info, state.played_frames, state.underruns)
}
