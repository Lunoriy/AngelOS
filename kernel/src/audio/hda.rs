//! ANGEL AUDIO HDA — Intel High Definition Audio controller driver.
//!
//! The controller and codec are driven synchronously from the boot path and
//! from the shell. There is no interrupt handler: the controller interrupt is
//! masked (`INTCTL = 0`), codec verbs travel through CORB/RIRB and the stream
//! is kept full by polling LPIB from the TSC timer in [`play_tone`].

use core::ptr;
use core::sync::atomic::{fence, AtomicBool, Ordering};

use super::codec::{self, OutputPath};
use super::protocol::*;
use super::wave::{frames_for_ms, Refill, ToneGenerator, FRAGMENT_BYTES, FRAGMENTS, RING_BYTES};
use super::wav::{self, PcmSource, WavInfo};
use crate::paging;
use crate::pci;
use crate::sync::SpinLock;

pub const MIN_HZ: u32 = 20;
pub const MAX_HZ: u32 = 20_000;
pub const MIN_MS: u32 = 1;
pub const MAX_MS: u32 = 10_000;
pub const BOOT_BEEP_HZ: u32 = 880;
pub const BOOT_BEEP_MS: u32 = 120;

/// Extra silent frames kept running after the requested tone. QEMU buffers
/// about 8 KiB (2048 stereo frames) inside the codec before the audio backend
/// consumes it, so stopping on the last tone frame would clip the end.
const DRAIN_FRAMES: u64 = 2048;
const COMMAND_TIMEOUT_US: u64 = 100_000;
const STREAM_TIMEOUT_US: u64 = 50_000;
const POLL_INTERVAL_US: u64 = 250;
const RIRBSTS_CLEAR: u8 = 0x05;
const CORBSTS_CLEAR: u8 = 0x01;

#[repr(align(4096))]
struct RingBuffer([u8; RING_BYTES]);

#[repr(align(4096))]
struct BdlBuffer([[u8; BDL_ENTRY_BYTES]; FRAGMENTS]);

#[repr(align(4096))]
struct CorbBuffer([u32; MAX_RING_ENTRIES]);

#[repr(align(4096))]
struct RirbBuffer([[u32; 2]; MAX_RING_ENTRIES]);

static mut RING_BUFFER: RingBuffer = RingBuffer([0; RING_BYTES]);
static mut BDL_BUFFER: BdlBuffer = BdlBuffer([[0; BDL_ENTRY_BYTES]; FRAGMENTS]);
static mut CORB_BUFFER: CorbBuffer = CorbBuffer([0; MAX_RING_ENTRIES]);
static mut RIRB_BUFFER: RirbBuffer = RirbBuffer([[0; 2]; MAX_RING_ENTRIES]);

fn ring_address() -> u64 {
    // The ring is a static BSS object with a stable address.
    ptr::addr_of_mut!(RING_BUFFER).cast::<u8>() as u64
}

fn bdl_address() -> u64 {
    // The BDL is page aligned, so its low bits are zero.
    ptr::addr_of_mut!(BDL_BUFFER).cast::<u8>() as u64
}

fn corb_address() -> u64 {
    // Fixed BSS storage, accessed only while the command ring is owned.
    ptr::addr_of_mut!(CORB_BUFFER).cast::<u8>() as u64
}

fn rirb_address() -> u64 {
    ptr::addr_of_mut!(RIRB_BUFFER).cast::<u8>() as u64
}

unsafe fn ring_mut() -> &'static mut [u8; RING_BYTES] {
    // SAFETY: `PLAYING` guarantees one stream writer; the compiler is told
    // about the static owner through the raw pointer.
    unsafe { &mut (*ptr::addr_of_mut!(RING_BUFFER)).0 }
}

unsafe fn bdl_mut() -> &'static mut [[u8; BDL_ENTRY_BYTES]; FRAGMENTS] {
    // SAFETY: as above; the BDL is only written while the stream is stopped.
    unsafe { &mut (*ptr::addr_of_mut!(BDL_BUFFER)).0 }
}

unsafe fn corb_write(index: usize, value: u32) {
    let base = ptr::addr_of_mut!(CORB_BUFFER).cast::<u32>();
    // SAFETY: `index` is masked to the selected ring size (at most 256) and
    // the slot is exclusively owned by the command sender.
    unsafe { ptr::write_volatile(base.add(index), value) };
}

unsafe fn rirb_read(index: usize) -> (u32, u32) {
    let base = ptr::addr_of_mut!(RIRB_BUFFER).cast::<u32>();
    let slot = index * 2;
    // SAFETY: `index` is masked to the selected ring size; the device wrote
    // this entry before updating RIRBWP, which the caller observed.
    unsafe { (ptr::read_volatile(base.add(slot)), ptr::read_volatile(base.add(slot + 1))) }
}

unsafe fn read8(bar: u64, register: u32) -> u8 {
    // SAFETY: BAR0 is mapped uncached and the offset is inside the 16 KiB
    // register window.
    unsafe { ptr::read_volatile((bar + register as u64) as *const u8) }
}

unsafe fn read16(bar: u64, register: u32) -> u16 {
    // SAFETY: as above; the caller uses an aligned register offset.
    unsafe { ptr::read_volatile((bar + register as u64) as *const u16) }
}

unsafe fn read32(bar: u64, register: u32) -> u32 {
    // SAFETY: as above.
    unsafe { ptr::read_volatile((bar + register as u64) as *const u32) }
}

unsafe fn write8(bar: u64, register: u32, value: u8) {
    // SAFETY: as above.
    unsafe { ptr::write_volatile((bar + register as u64) as *mut u8, value) }
}

unsafe fn write16(bar: u64, register: u32, value: u16) {
    // SAFETY: as above.
    unsafe { ptr::write_volatile((bar + register as u64) as *mut u16, value) }
}

unsafe fn write32(bar: u64, register: u32, value: u32) {
    // SAFETY: as above.
    unsafe { ptr::write_volatile((bar + register as u64) as *mut u32, value) }
}

fn now_us() -> u64 {
    crate::net::now_us()
}

fn now_ms() -> u64 {
    crate::net::now_ms()
}

#[derive(Clone, Copy)]
struct CmdRings {
    bar: u64,
    corb_mask: u16,
    rirb_mask: u16,
    corb_wp: u16,
    rirb_last: u16,
}

const EMPTY_RINGS: CmdRings = CmdRings {
    bar: 0,
    corb_mask: 0,
    rirb_mask: 0,
    corb_wp: 0,
    rirb_last: 0,
};

impl CmdRings {
    fn init(bar: u64) -> Result<Self, &'static str> {
        let corb_caps = unsafe { read8(bar, REG_CORBSIZE) };
        let rirb_caps = unsafe { read8(bar, REG_RIRBSIZE) };
        let corb_entries = ring_entries(corb_caps);
        let rirb_entries = ring_entries(rirb_caps);
        let corb_mask = ring_pointer_mask(corb_entries) as u16;
        let rirb_mask = ring_pointer_mask(rirb_entries) as u16;

        let corb_base = corb_address();
        let rirb_base = rirb_address();
        // SAFETY: registers inside the mapped BAR; ring bases are static BSS.
        unsafe {
            write32(bar, REG_CORBLBASE, corb_base as u32);
            write32(bar, REG_CORBUBASE, (corb_base >> 32) as u32);
            write32(bar, REG_RIRBLBASE, rirb_base as u32);
            write32(bar, REG_RIRBUBASE, (rirb_base >> 32) as u32);
            write16(bar, REG_CORBWP, 0);
            write16(bar, REG_CORBRP, CORBRP_RESET);
        }
        let deadline = now_us().saturating_add(COMMAND_TIMEOUT_US);
        loop {
            // SAFETY: register inside the mapped BAR.
            if unsafe { read16(bar, REG_CORBRP) } & CORBRP_RESET != 0 {
                break;
            }
            if now_us() >= deadline {
                return Err("CORB read pointer reset did not start");
            }
            core::hint::spin_loop();
        }
        // SAFETY: registers inside the mapped BAR.
        unsafe {
            write16(bar, REG_CORBRP, 0);
        }
        let deadline = now_us().saturating_add(COMMAND_TIMEOUT_US);
        loop {
            // SAFETY: register inside the mapped BAR.
            if unsafe { read16(bar, REG_CORBRP) } & CORBRP_RESET == 0 {
                break;
            }
            if now_us() >= deadline {
                return Err("CORB read pointer reset did not finish");
            }
            core::hint::spin_loop();
        }

        // SAFETY: registers inside the mapped BAR.
        unsafe {
            write16(bar, REG_RIRBWP, RIRBWP_RESET);
        }
        let deadline = now_us().saturating_add(COMMAND_TIMEOUT_US);
        loop {
            // SAFETY: register inside the mapped BAR.
            if unsafe { read16(bar, REG_RIRBWP) } & RIRBWP_RESET == 0 {
                break;
            }
            if now_us() >= deadline {
                return Err("RIRB write pointer reset did not finish");
            }
            core::hint::spin_loop();
        }

        // RINTCNT = 1 keeps the response count deterministic. INTCTL stays 0,
        // so the RIRB IRQ status is only used as a doorbell and cleared after
        // every response.
        // SAFETY: registers inside the mapped BAR.
        unsafe {
            write16(bar, REG_RINTCNT, 1);
            write8(bar, REG_RIRBSTS, RIRBSTS_CLEAR);
            write8(bar, REG_CORBSTS, CORBSTS_CLEAR);
            write8(bar, REG_RIRBCTL, RIRBCTL_DMA_EN | RIRBCTL_IRQ_EN);
            write8(bar, REG_CORBCTL, CORBCTL_RUN);
        }
        Ok(Self {
            bar,
            corb_mask,
            rirb_mask,
            corb_wp: 0,
            rirb_last: 0,
        })
    }

    fn command(
        &mut self,
        cad: u8,
        nid: u8,
        verb: u16,
        payload: u16,
    ) -> Result<u32, &'static str> {
        let word = hda_command(cad, nid, verb, payload);
        let deadline = now_us().saturating_add(COMMAND_TIMEOUT_US);
        loop {
            // SAFETY: register inside the mapped BAR.
            let read = unsafe { read16(self.bar, REG_CORBRP) } & self.corb_mask;
            if read == self.corb_wp {
                break;
            }
            if now_us() >= deadline {
                return Err("CORB did not drain");
            }
            core::hint::spin_loop();
        }
        let next = (self.corb_wp + 1) & self.corb_mask;
        // SAFETY: the slot index is masked to the ring entries and the CPU
        // owns this slot until the CORB write pointer below publishes it.
        unsafe { corb_write(next as usize, word) };
        fence(Ordering::SeqCst);
        // SAFETY: register inside the mapped BAR.
        unsafe { write16(self.bar, REG_CORBWP, next) };
        self.corb_wp = next;

        let deadline = now_us().saturating_add(COMMAND_TIMEOUT_US);
        let put = loop {
            // SAFETY: register inside the mapped BAR.
            let wp = unsafe { read16(self.bar, REG_RIRBWP) } & self.rirb_mask;
            if wp != self.rirb_last {
                break wp;
            }
            if now_us() >= deadline {
                return Err("codec response timed out");
            }
            core::hint::spin_loop();
        };
        fence(Ordering::SeqCst);
        // SAFETY: RIRBWP moved to `put`, so the entry at that slot was written.
        let (response, extra) = unsafe { rirb_read(put as usize) };
        self.rirb_last = put;
        // SAFETY: clear the response and overrun bits, which also resets
        // QEMU's internal RIRB count so the next verb can run.
        unsafe {
            write8(self.bar, REG_RIRBSTS, RIRBSTS_CLEAR);
            write8(self.bar, REG_CORBSTS, CORBSTS_CLEAR);
        }
        if response_codec(extra) != cad || response_unsolicited(extra) {
            return Err("unexpected codec response");
        }
        Ok(response)
    }
}

impl codec::Transport for CmdRings {
    fn command(&mut self, cad: u8, nid: u8, verb: u16, payload: u16) -> Result<u32, &'static str> {
        CmdRings::command(self, cad, nid, verb, payload)
    }
}

struct State {
    ready: bool,
    bar: u64,
    gcap: u16,
    stream_offset: u32,
    output: Option<OutputPath>,
    rings: CmdRings,
    plays: u64,
    frames: u64,
    volume_pct: u8,
    muted: bool,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    ready: false,
    bar: 0,
    gcap: 0,
    stream_offset: 0,
    output: None,
    rings: EMPTY_RINGS,
    plays: 0,
    frames: 0,
    volume_pct: 100,
    muted: false,
});

static PLAYING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub struct Report {
    pub found: bool,
    pub ready: bool,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub device_id: u16,
    pub bar: u64,
    pub gcap: u16,
    pub codec_address: u8,
    pub function_nid: u8,
    pub dac_nid: u8,
    pub pin_nid: u8,
    pub pin_name: &'static str,
    pub gain: u8,
    pub path: [u8; codec::MAX_PATH],
    pub path_len: usize,
    pub stream_tag: u8,
    pub error: &'static str,
}

const EMPTY_REPORT: Report = Report {
    found: false,
    ready: false,
    bus: 0,
    device: 0,
    function: 0,
    vendor: 0,
    device_id: 0,
    bar: 0,
    gcap: 0,
    codec_address: 0,
    function_nid: 0,
    dac_nid: 0,
    pin_nid: 0,
    pin_name: "",
    gain: 0,
    path: [0; codec::MAX_PATH],
    path_len: 0,
    stream_tag: STREAM_TAG,
    error: "",
};

#[derive(Clone, Copy)]
pub struct WavReport {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub source_frames: u64,
    pub frames: u64,
    pub refills: u64,
    pub elapsed_ms: u64,
    pub codec_address: u8,
    pub dac_nid: u8,
    pub pin_nid: u8,
    pub pin_name: &'static str,
    pub gain: u8,
}

#[derive(Clone, Copy)]
pub struct ToneReport {
    pub hz: u32,
    pub ms: u32,
    pub frames: u64,
    pub refills: u64,
    pub elapsed_ms: u64,
    pub codec_address: u8,
    pub dac_nid: u8,
    pub pin_nid: u8,
    pub pin_name: &'static str,
    pub gain: u8,
}

pub fn report() -> Report {
    let state = STATE.lock();
    let mut report = EMPTY_REPORT;
    report.ready = state.ready;
    report.bar = state.bar;
    report.gcap = state.gcap;
    if let Some(path) = state.output {
        report.found = true;
        report.codec_address = path.codec_address;
        report.function_nid = path.function_nid;
        report.dac_nid = path.dac_nid;
        report.pin_nid = path.pin_nid;
        report.pin_name = path.pin_name;
        report.gain = path.gain;
        report.path = path.path;
        report.path_len = path.path_len;
        report.error = "";
    } else if !state.ready {
        report.error = "no audio output";
    }
    report
}

pub fn ready() -> bool {
    STATE.lock().ready
}

pub fn volume() -> Option<u8> {
    let state = STATE.lock();
    if state.ready && state.output.is_some_and(|path| path.gain_nid != 0) {
        Some(state.volume_pct)
    } else { None }
}

pub fn muted() -> bool {
    STATE.lock().muted
}

pub fn set_volume(percent: u8) -> Result<u8, &'static str> {
    let percent = percent.min(100);
    let mut state = STATE.lock();
    let path = state.output.ok_or("no audio output")?;
    if !state.ready || path.gain_nid == 0 { return Err("output has no volume amplifier"); }
    let payload = volume_amp_payload(path.gain, percent, state.muted);
    state.rings.command(path.codec_address, path.gain_nid, VERB_SET_AMP_GAIN_MUTE, payload)?;
    state.volume_pct = percent;
    Ok(percent)
}

pub fn set_muted(mute: bool) -> Result<bool, &'static str> {
    let mut state = STATE.lock();
    let path = state.output.ok_or("no audio output")?;
    if !state.ready || path.gain_nid == 0 { return Err("output has no volume amplifier"); }
    let payload = volume_amp_payload(path.gain, state.volume_pct, mute);
    state.rings.command(path.codec_address, path.gain_nid, VERB_SET_AMP_GAIN_MUTE, payload)?;
    state.muted = mute;
    Ok(mute)
}

pub fn toggle_muted() -> Result<bool, &'static str> {
    let muted = muted();
    set_muted(!muted)
}

pub fn stats() -> (u64, u64) {
    let state = STATE.lock();
    (state.plays, state.frames)
}

fn find_controller() -> Option<pci::Device> {
    let mut index = 0usize;
    while index < pci::MAX_DEVICES {
        let device = pci::device(index)?;
        if device.class == PCI_CLASS_MULTIMEDIA && device.subclass == PCI_SUBCLASS_HDA {
            return Some(device);
        }
        index += 1;
    }
    None
}

fn reset_controller(bar: u64) -> Result<(), &'static str> {
    // SAFETY: registers inside the mapped BAR.
    unsafe { write32(bar, REG_GCTL, 0) };
    let deadline = now_us().saturating_add(100_000);
    loop {
        // SAFETY: register inside the mapped BAR.
        if unsafe { read32(bar, REG_GCTL) } & GCTL_RESET == 0 {
            break;
        }
        if now_us() >= deadline {
            return Err("controller did not enter reset");
        }
        core::hint::spin_loop();
    }
    let settle = now_us().saturating_add(1_000);
    while now_us() < settle {
        core::hint::spin_loop();
    }
    // SAFETY: register inside the mapped BAR.
    unsafe { write32(bar, REG_GCTL, GCTL_RESET) };
    let deadline = now_us().saturating_add(100_000);
    loop {
        // SAFETY: register inside the mapped BAR.
        if unsafe { read32(bar, REG_GCTL) } & GCTL_RESET != 0 {
            return Ok(());
        }
        if now_us() >= deadline {
            return Err("controller reset did not complete");
        }
        core::hint::spin_loop();
    }
}

fn controller_irq_mask(bar: u64) {
    // SAFETY: registers inside the mapped BAR; interrupts stay masked because
    // verbs and stream refills are polled synchronously.
    unsafe {
        write32(bar, REG_INTCTL, 0);
        write16(bar, 0x0C, 0); // WAKEEN
    }
}

/// Find the HDA controller, map BAR0, reset it, probe codecs and configure the
/// first usable analog output path. Errors are returned in the report and
/// never panic or block the boot.
pub fn init() -> Report {
    let mut report = EMPTY_REPORT;
    let device = match find_controller() {
        Some(device) => device,
        None => {
            report.error = "no Intel HDA controller (PCI class 04/03)";
            return report;
        }
    };
    report.found = true;
    report.bus = device.bus;
    report.device = device.device;
    report.function = device.function;
    report.vendor = device.vendor;
    report.device_id = device.device_id;
    report.bar = device.bars[0];
    if device.bars[0] == 0 || device.bar_io[0] {
        report.error = "BAR0 is not a memory BAR";
        return report;
    }
    if !paging::map_mmio(device.bars[0], MMIO_BYTES) {
        report.error = "BAR0 could not be mapped uncached";
        return report;
    }
    let bar = device.bars[0];
    let command = match pci::config_read_u16(&device, 0x04) {
        Some(value) => value,
        None => {
            report.error = "PCI command register is not readable";
            return report;
        }
    };
    if !pci::config_write_u16(&device, 0x04, command | 0x0002 | 0x0004) {
        report.error = "PCI command register is not writable";
        return report;
    }
    if let Err(error) = reset_controller(bar) {
        report.error = error;
        return report;
    }
    controller_irq_mask(bar);
    let gcap = unsafe { read16(bar, REG_GCAP) };
    report.gcap = gcap;
    let stream_offset = match output_stream_offset(gcap, 0) {
        Some(offset) => offset,
        None => {
            report.error = "controller has no output stream";
            return report;
        }
    };
    let mut rings = match CmdRings::init(bar) {
        Ok(rings) => rings,
        Err(error) => {
            report.error = error;
            return report;
        }
    };

    let deadline = now_us().saturating_add(200_000);
    let states = loop {
        let states = unsafe { read16(bar, REG_STATESTS) } & STATESTS_MASK;
        if states != 0 || now_us() >= deadline {
            break states;
        }
        core::hint::spin_loop();
    };
    if states == 0 {
        report.error = "no HDA codec present";
        return report;
    }
    let mut chosen: Option<OutputPath> = None;
    let mut last_error = "no usable analog output codec";
    let mut cad = 0u8;
    while cad < 15 && chosen.is_none() {
        if states & (1u16 << cad) != 0 {
            match codec::configure(&mut rings, cad) {
                Ok(path) => chosen = Some(path),
                Err(error) => last_error = error,
            }
        }
        cad += 1;
    }
    let output = match chosen {
        Some(output) => output,
        None => {
            report.error = last_error;
            return report;
        }
    };

    {
        let mut state = STATE.lock();
        state.ready = true;
        state.bar = bar;
        state.gcap = gcap;
        state.stream_offset = stream_offset;
        state.output = Some(output);
        state.rings = rings;
        state.plays = 0;
        state.frames = 0;
        state.volume_pct = 100;
        state.muted = false;
    }
    report.ready = true;
    report.codec_address = output.codec_address;
    report.function_nid = output.function_nid;
    report.dac_nid = output.dac_nid;
    report.pin_nid = output.pin_nid;
    report.pin_name = output.pin_name;
    report.gain = output.gain;
    report.path = output.path;
    report.path_len = output.path_len;
    report.error = "";
    report
}

fn reset_stream(bar: u64, stream: u32) -> Result<(), &'static str> {
    // SAFETY: stream descriptor registers inside the mapped BAR.
    unsafe {
        write32(bar, stream + SD_CTL, SD_CTL_SRST);
    }
    let deadline = now_us().saturating_add(STREAM_TIMEOUT_US);
    loop {
        if unsafe { read32(bar, stream + SD_CTL) } & SD_CTL_SRST != 0 {
            break;
        }
        if now_us() >= deadline {
            return Err("stream reset did not start");
        }
        core::hint::spin_loop();
    }
    // SAFETY: registers inside the mapped BAR; SRST clears the stream state.
    unsafe {
        write32(bar, stream + SD_CTL, stream_control(STREAM_TAG));
    }
    let deadline = now_us().saturating_add(STREAM_TIMEOUT_US);
    loop {
        if unsafe { read32(bar, stream + SD_CTL) } & SD_CTL_SRST == 0 {
            return Ok(());
        }
        if now_us() >= deadline {
            return Err("stream reset did not finish");
        }
        core::hint::spin_loop();
    }
}

fn stop_stream(bar: u64, stream: u32) -> Result<(), &'static str> {
    // SAFETY: register inside the mapped BAR.
    unsafe {
        write32(bar, stream + SD_CTL, stream_control(STREAM_TAG));
    }
    let deadline = now_us().saturating_add(STREAM_TIMEOUT_US);
    loop {
        if unsafe { read32(bar, stream + SD_CTL) } & SD_CTL_RUN == 0 {
            break;
        }
        if now_us() >= deadline {
            return Err("stream did not stop");
        }
        core::hint::spin_loop();
    }
    // SAFETY: clear completion and error bits after the DMA engine is stopped.
    unsafe {
        write8(bar, stream + SD_STS, SD_INT_MASK);
    }
    Ok(())
}

fn play_stream(
    total_frames: u64,
    timeout_ms: u64,
    mut fill: impl FnMut(&mut [u8], usize),
) -> Result<(u64, u64, u64, OutputPath), &'static str> {
    let (bar, stream_offset, output) = {
        let state = STATE.lock();
        if !state.ready {
            return Err("no audio output");
        }
        let output = match state.output {
            Some(output) => output,
            None => return Err("no audio output"),
        };
        (state.bar, state.stream_offset, output)
    };
    let stream = stream_offset;
    let target_frames = total_frames + DRAIN_FRAMES;
    let ring = unsafe { ring_mut() };
    let bdl = unsafe { bdl_mut() };
    let ring_base = ring_address();
    let mut index = 0usize;
    while index < FRAGMENTS {
        fill(ring, index);
        let address = ring_base + (index * FRAGMENT_BYTES) as u64;
        build_bdl_entry(
            &mut bdl[index],
            address,
            FRAGMENT_BYTES as u32,
            0,
        );
        index += 1;
    }
    fence(Ordering::SeqCst);

    reset_stream(bar, stream)?;
    let bdl_base = bdl_address();
    // SAFETY: stream is held in reset/stopped and the descriptor, BDL and ring
    // are prepared above with a fence before RUN is set.
    unsafe {
        write32(bar, stream + SD_CBL, RING_BYTES as u32);
        write16(bar, stream + SD_LVI, (FRAGMENTS - 1) as u16);
        write16(bar, stream + SD_FORMAT, FORMAT_48K_16_STEREO);
        write32(bar, stream + SD_BDLPL, bdl_base as u32);
        write32(bar, stream + SD_BDLPU, (bdl_base >> 32) as u32);
        write8(bar, stream + SD_STS, SD_INT_MASK);
    }
    fence(Ordering::SeqCst);
    // SAFETY: register inside the mapped BAR; sets the run bit with tag 1.
    unsafe {
        write32(
            bar,
            stream + SD_CTL,
            stream_control(STREAM_TAG) | SD_CTL_RUN,
        );
    }
    let deadline = now_us().saturating_add(STREAM_TIMEOUT_US);
    loop {
        if unsafe { read32(bar, stream + SD_CTL) } & SD_CTL_RUN != 0 {
            break;
        }
        if now_us() >= deadline {
            let _ = stop_stream(bar, stream);
            return Err("stream did not start");
        }
        core::hint::spin_loop();
    }

    let start_ms = now_ms();
    let deadline_ms = start_ms.saturating_add(timeout_ms + 2000);
    let mut refill = Refill::new();
    let mut refills = 0u64;
    let poll_result: Result<(), &'static str> = loop {
        let lpib = unsafe { read32(bar, stream + SD_LPIB) };
        let progress = refill.observe(lpib);
        if progress.count > 0 {
            let mut advanced = 0usize;
            while advanced < progress.count {
                fill(ring, progress.fragments[advanced] as usize);
                refills += 1;
                advanced += 1;
            }
            fence(Ordering::SeqCst);
        }
        let status = unsafe { read8(bar, stream + SD_STS) };
        if status & (SD_STS_DESC_ERR | SD_STS_FIFO_ERR) != 0 {
            break Err("stream error");
        }
        if refill.played_frames(lpib) >= target_frames {
            break Ok(());
        }
        if now_ms() >= deadline_ms {
            break Err("playback timed out");
        }
        let next_poll = now_us().saturating_add(POLL_INTERVAL_US);
        while now_us() < next_poll {
            core::hint::spin_loop();
        }
    };
    let elapsed_ms = now_ms().saturating_sub(start_ms);
    let stopped = stop_stream(bar, stream);
    if let Err(error) = poll_result {
        let _ = stopped;
        return Err(error);
    }
    stopped?;

    {
        let mut state = STATE.lock();
        state.plays = state.plays.saturating_add(1);
        state.frames = state.frames.saturating_add(total_frames);
    }
    Ok((total_frames, refills, elapsed_ms, output))
}

fn play_tone_inner(hz: u32, ms: u32) -> Result<ToneReport, &'static str> {
    let total_frames = frames_for_ms(ms);
    let mut generator = ToneGenerator::new(hz, total_frames);
    let (frames, refills, elapsed_ms, output) =
        play_stream(total_frames, ms as u64, |ring, fragment| {
            generator.fill_fragment(ring, fragment);
        })?;
    Ok(ToneReport {
        hz,
        ms,
        frames,
        refills,
        elapsed_ms,
        codec_address: output.codec_address,
        dac_nid: output.dac_nid,
        pin_nid: output.pin_nid,
        pin_name: output.pin_name,
        gain: output.gain,
    })
}

/// Play a sine tone through the configured output stream. The ring is refilled
/// from the TSC-timer poll loop until the requested frames and a short silent
/// drain have been consumed, or until a bounded timeout stops the stream.
pub fn play_tone(hz: u32, ms: u32) -> Result<ToneReport, &'static str> {
    if hz < MIN_HZ || hz > MAX_HZ {
        return Err("frequency out of range (20..20000 Hz)");
    }
    if ms < MIN_MS || ms > MAX_MS {
        return Err("duration out of range (1..10000 ms)");
    }
    if PLAYING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("audio busy");
    }
    let result = play_tone_inner(hz, ms);
    PLAYING.store(false, Ordering::Release);
    result
}

fn play_wav_inner(data: &[u8]) -> Result<WavReport, &'static str> {
    let info: WavInfo = wav::parse(data)?;
    let total_frames = wav::output_frames(info.frames);
    let duration_ms = total_frames * 1000 / super::wave::SAMPLE_RATE as u64;
    if duration_ms > 60_000 {
        return Err("WAV is too long (max 60 s)");
    }
    let mut source = PcmSource::new(data, &info)?;
    let (frames, refills, elapsed_ms, output) =
        play_stream(total_frames, duration_ms, |ring, fragment| {
            source.fill_fragment(ring, fragment);
        })?;
    Ok(WavReport {
        sample_rate: info.sample_rate,
        channels: info.channels,
        bits: info.bits,
        source_frames: info.frames,
        frames,
        refills,
        elapsed_ms,
        codec_address: output.codec_address,
        dac_nid: output.dac_nid,
        pin_nid: output.pin_nid,
        pin_name: output.pin_name,
        gain: output.gain,
    })
}

/// Play a 44.1 kHz, 16-bit mono or stereo PCM WAV file through the output
/// stream, resampled to the controller's 48 kHz stereo format. The stream is
/// stopped after the last converted frame and a short silent drain.
pub fn play_wav(data: &[u8]) -> Result<WavReport, &'static str> {
    if !ready() {
        return Err("no audio output");
    }
    if PLAYING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("audio busy");
    }
    let result = play_wav_inner(data);
    PLAYING.store(false, Ordering::Release);
    result
}
