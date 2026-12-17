//! ANGEL GFX output core — EDID, bochs-display registers and output topology.
//!
//! This module is free of kernel dependencies so the host tests compile it
//! unchanged (`tests/output.rs`). The kernel side supplies an MMIO bus and the
//! PCI scan; everything a native output driver decides lives here: how to read
//! and validate EDID, how to program the bochs dispi registers, which mode to
//! pick and how independent outputs are placed side by side.

use alloc::vec::Vec;

use super::Rect;

pub const MAX_OUTPUTS: usize = 4;
pub const MIN_MODE_WIDTH: i32 = 64;
pub const MIN_MODE_HEIGHT: i32 = 64;
pub const MAX_MODE_WIDTH: i32 = 4096;
pub const MAX_MODE_HEIGHT: i32 = 4096;

/// QEMU PCI IDs of the bochs-display device (class 03/80, revision 2).
pub const PCI_VENDOR_QEMU: u16 = 0x1234;
pub const PCI_DEVICE_QEMU_VGA: u16 = 0x1111;
pub const PCI_CLASS_DISPLAY: u8 = 0x03;
pub const PCI_SUBCLASS_DISPLAY_OTHER: u8 = 0x80;

/// Registers of the bochs dispi interface inside BAR2.
pub const PCI_VGA_BOCHS_OFFSET: u64 = 0x500;
pub const PCI_VGA_QEXT_OFFSET: u64 = 0x600;
pub const QEXT_REG_SIZE: u64 = 0;
pub const QEXT_REG_BYTEORDER: u64 = 4;
pub const QEXT_SIZE: u32 = 8;
pub const QEXT_LITTLE_ENDIAN: u32 = 0x1e1e_1e1e;
pub const QEXT_BIG_ENDIAN: u32 = 0xbebe_bebe;
pub const VBE_DISPI_ID5: u16 = 0xB0C5;

pub const VBE_INDEX_ID: u16 = 0x0;
pub const VBE_INDEX_XRES: u16 = 0x1;
pub const VBE_INDEX_YRES: u16 = 0x2;
pub const VBE_INDEX_BPP: u16 = 0x3;
pub const VBE_INDEX_ENABLE: u16 = 0x4;
pub const VBE_INDEX_VIRT_WIDTH: u16 = 0x6;
pub const VBE_INDEX_VIRT_HEIGHT: u16 = 0x7;
pub const VBE_INDEX_X_OFFSET: u16 = 0x8;
pub const VBE_INDEX_Y_OFFSET: u16 = 0x9;
pub const VBE_INDEX_VIDEO_MEMORY_64K: u16 = 0xA;
pub const VBE_ENABLED: u16 = 0x01;
pub const VBE_LFB_ENABLED: u16 = 0x40;

pub const EDID_BYTES: usize = 128;

/// One display mode, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
}

impl Mode {
    pub const fn new(width: i32, height: i32) -> Mode {
        Mode { width, height }
    }

    pub fn valid(self) -> bool {
        self.width >= MIN_MODE_WIDTH
            && self.height >= MIN_MODE_HEIGHT
            && self.width <= MAX_MODE_WIDTH
            && self.height <= MAX_MODE_HEIGHT
    }

    /// Bytes needed for a 32-bit, unpadded scanout of this mode.
    pub fn bytes_32(self) -> Option<u64> {
        if !self.valid() {
            return None;
        }
        (self.width as u64)
            .checked_mul(self.height as u64)?
            .checked_mul(4)
    }
}

/// What drives one independent output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Gop,
    BochsDisplay,
    VirtioGpu,
}

impl OutputKind {
    pub fn name(self) -> &'static str {
        match self {
            OutputKind::Gop => "GOP",
            OutputKind::VirtioGpu => "virtio-gpu",
            OutputKind::BochsDisplay => "bochs-display",
        }
    }
}

/// The parts of an EDID base block the output driver uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edid {
    pub product: u16,
    pub width_mm: u16,
    pub height_mm: u16,
    pub preferred: Mode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdidError {
    TooShort,
    BadHeader,
    BadChecksum,
    NoTiming,
    InvalidTiming,
}

/// Parse a 128-byte EDID base block: header, checksum and the first detailed
/// timing descriptor (the preferred mode). Rejects a block that claims an
/// impossible mode instead of handing it to a mode set.
pub fn parse_edid(bytes: &[u8]) -> Result<Edid, EdidError> {
    if bytes.len() < EDID_BYTES {
        return Err(EdidError::TooShort);
    }
    let block = &bytes[..EDID_BYTES];
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    if block[..8] != HEADER {
        return Err(EdidError::BadHeader);
    }
    let mut sum = 0u8;
    for byte in block {
        sum = sum.wrapping_add(*byte);
    }
    if sum != 0 {
        return Err(EdidError::BadChecksum);
    }
    let product = u16::from_le_bytes([block[10], block[11]]);
    let width_mm = block[21] as u16 * 10;
    let height_mm = block[22] as u16 * 10;
    // First detailed timing descriptor at byte 54: 2-byte pixel clock followed
    // by horizontal and vertical active/blanking in the 12-bit split layout.
    let descriptor = &block[54..72];
    let pixel_clock = u16::from_le_bytes([descriptor[0], descriptor[1]]);
    if pixel_clock == 0 {
        return Err(EdidError::NoTiming);
    }
    let width = descriptor[2] as i32 | ((descriptor[4] as i32 & 0xF0) << 4);
    let height = descriptor[5] as i32 | ((descriptor[7] as i32 & 0xF0) << 4);
    let hblank = descriptor[3] as i32 | ((descriptor[4] as i32 & 0x0F) << 8);
    let vblank = descriptor[6] as i32 | ((descriptor[7] as i32 & 0x0F) << 8);
    let mode = Mode::new(width, height);
    if !mode.valid() || hblank == 0 || vblank == 0 {
        return Err(EdidError::InvalidTiming);
    }
    Ok(Edid { product, width_mm, height_mm, preferred: mode })
}

/// True when a PCI function is a QEMU bochs-display.
pub fn is_bochs_display(vendor: u16, device: u16, class: u8, subclass: u8) -> bool {
    vendor == PCI_VENDOR_QEMU
        && device == PCI_DEVICE_QEMU_VGA
        && class == PCI_CLASS_DISPLAY
        && subclass == PCI_SUBCLASS_DISPLAY_OTHER
}

/// Byte, word and dword access to the bochs-display BAR2 register window.
pub trait BochsBus {
    fn read8(&mut self, offset: u64) -> u8;
    fn read16(&mut self, offset: u64) -> u16;
    fn read32(&mut self, offset: u64) -> u32;
    fn write16(&mut self, offset: u64, value: u16);
    fn write32(&mut self, offset: u64, value: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BochsError {
    Unmapped,
    BadQext,
    BadByteOrder,
    NoVbe,
    NoMode,
    ModeTooLarge,
    ModeOutsideVram,
    Readback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BochsInfo {
    pub vram_bytes: u64,
    pub edid: Option<Edid>,
}

fn vbe(offset_index: u16) -> u64 {
    PCI_VGA_BOCHS_OFFSET + offset_index as u64 * 2
}

/// Verify the bochs dispi registers, force little-endian scanout and read the
/// EDID block. A device whose QEXT window or VBE ID does not answer is not
/// treated as a bochs-display.
pub fn probe_bochs<B: BochsBus>(bus: &mut B) -> Result<BochsInfo, BochsError> {
    let qext_size = bus.read32(PCI_VGA_QEXT_OFFSET + QEXT_REG_SIZE);
    if qext_size != QEXT_SIZE {
        return Err(BochsError::BadQext);
    }
    bus.write32(PCI_VGA_QEXT_OFFSET + QEXT_REG_BYTEORDER, QEXT_LITTLE_ENDIAN);
    let byte_order = bus.read32(PCI_VGA_QEXT_OFFSET + QEXT_REG_BYTEORDER);
    if byte_order != QEXT_LITTLE_ENDIAN {
        return Err(BochsError::BadByteOrder);
    }
    if bus.read16(vbe(VBE_INDEX_ID)) != VBE_DISPI_ID5 {
        return Err(BochsError::NoVbe);
    }
    let vram_64k = bus.read16(vbe(VBE_INDEX_VIDEO_MEMORY_64K)) as u64;
    let vram_bytes = vram_64k.saturating_mul(64 * 1024);
    if vram_bytes < 4 * 1024 * 1024 {
        return Err(BochsError::ModeOutsideVram);
    }
    let mut edid = [0u8; EDID_BYTES];
    for (index, byte) in edid.iter_mut().enumerate() {
        *byte = bus.read8(index as u64);
    }
    let edid = parse_edid(&edid).ok();
    Ok(BochsInfo { vram_bytes, edid })
}

/// Pick the mode for a native output: an explicit request wins, then the EDID
/// preferred mode, then a standard desktop mode that fits the video memory.
pub fn select_mode(requested: Option<Mode>, info: &BochsInfo) -> Result<Mode, BochsError> {
    let fits = |mode: Mode| mode.bytes_32().is_some_and(|bytes| bytes <= info.vram_bytes);
    if let Some(mode) = requested {
        if !mode.valid() {
            return Err(BochsError::ModeTooLarge);
        }
        if !fits(mode) {
            return Err(BochsError::ModeOutsideVram);
        }
        return Ok(mode);
    }
    if let Some(edid) = info.edid {
        if fits(edid.preferred) {
            return Ok(edid.preferred);
        }
    }
    for mode in [Mode::new(1280, 800), Mode::new(1024, 768), Mode::new(800, 600)] {
        if fits(mode) {
            return Ok(mode);
        }
    }
    Err(BochsError::NoMode)
}

/// Program a mode into the bochs dispi registers and read it back.
///
/// Scanout is 32-bit x8r8g8b8 little-endian (memory bytes B, G, R, X), which
/// is the compositor's GOP format 1. The mode is disabled first so the device
/// never samples a half-written geometry.
pub fn set_bochs_mode<B: BochsBus>(
    bus: &mut B,
    mode: Mode,
    vram_bytes: u64,
) -> Result<(), BochsError> {
    if !mode.valid() {
        return Err(BochsError::ModeTooLarge);
    }
    let bytes = mode.bytes_32().ok_or(BochsError::ModeTooLarge)?;
    if bytes > vram_bytes {
        return Err(BochsError::ModeOutsideVram);
    }
    bus.write16(vbe(VBE_INDEX_ENABLE), 0);
    bus.write16(vbe(VBE_INDEX_XRES), mode.width as u16);
    bus.write16(vbe(VBE_INDEX_YRES), mode.height as u16);
    bus.write16(vbe(VBE_INDEX_BPP), 32);
    bus.write16(vbe(VBE_INDEX_VIRT_WIDTH), mode.width as u16);
    bus.write16(vbe(VBE_INDEX_VIRT_HEIGHT), mode.height as u16);
    bus.write16(vbe(VBE_INDEX_X_OFFSET), 0);
    bus.write16(vbe(VBE_INDEX_Y_OFFSET), 0);
    bus.write16(vbe(VBE_INDEX_ENABLE), VBE_ENABLED | VBE_LFB_ENABLED);
    let read_x = bus.read16(vbe(VBE_INDEX_XRES)) as i32;
    let read_y = bus.read16(vbe(VBE_INDEX_YRES)) as i32;
    let read_bpp = bus.read16(vbe(VBE_INDEX_BPP));
    let read_enable = bus.read16(vbe(VBE_INDEX_ENABLE));
    if read_x != mode.width
        || read_y != mode.height
        || read_bpp != 32
        || read_enable & VBE_ENABLED == 0
    {
        return Err(BochsError::Readback);
    }
    Ok(())
}

/// One output known to the system, online or disconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputEntry {
    pub id: u8,
    pub kind: OutputKind,
    pub mode: Mode,
    /// Placement in the compositor's virtual canvas. Empty (width 0) while
    /// the output is offline.
    pub rect: Rect,
    pub online: bool,
}

/// Independent outputs laid out left to right in one virtual canvas.
///
/// The lowest online id is the primary output and sits at the canvas origin;
/// when it disconnects the remaining outputs close the gap. A disconnected
/// entry keeps its id, kind and mode so a hotplug reconnect restores the same
/// output without changing the id the window manager knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputSet {
    entries: Vec<OutputEntry>,
    next_id: u8,
    primary: Option<u8>,
}

impl OutputSet {
    pub fn new() -> Self {
        Self { entries: Vec::new(), next_id: 0, primary: None }
    }

    pub fn entries(&self) -> &[OutputEntry] {
        &self.entries
    }

    pub fn get(&self, id: u8) -> Option<&OutputEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn online(&self) -> impl Iterator<Item = &OutputEntry> {
        self.entries.iter().filter(|entry| entry.online)
    }

    pub fn online_count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.online).count()
    }

    /// Add a new online output; returns the assigned id.
    pub fn add(&mut self, kind: OutputKind, mode: Mode) -> Option<u8> {
        if self.entries.len() >= MAX_OUTPUTS || !mode.valid() {
            return None;
        }
        let id = self.next_id;
        if self.entries.iter().any(|entry| entry.id == id) {
            return None;
        }
        self.next_id = self.next_id.wrapping_add(1);
        self.entries.push(OutputEntry {
            id,
            kind,
            mode,
            rect: Rect::EMPTY,
            online: true,
        });
        if self.primary.is_none() {
            self.primary = Some(id);
        }
        self.reflow();
        Some(id)
    }

    /// Take an output offline. Its workspaces are migrated by the window
    /// manager; the entry stays so [`OutputSet::reconnect`] restores it.
    pub fn disconnect(&mut self, id: u8) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        if !entry.online {
            return false;
        }
        entry.online = false;
        entry.rect = Rect::EMPTY;
        if self.primary == Some(id) {
            self.primary = self.online().map(|entry| entry.id).min();
        }
        self.reflow();
        true
    }

    /// Bring a disconnected output back online with a (possibly new) mode.
    /// The primary output stays the lowest online id.
    pub fn reconnect(&mut self, id: u8, mode: Mode) -> bool {
        if !mode.valid() {
            return false;
        }
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.online = true;
        entry.mode = mode;
        if self.primary.is_none() {
            self.primary = Some(id);
        }
        self.reflow();
        true
    }

    /// Change the mode of an online output.
    pub fn set_mode(&mut self, id: u8, mode: Mode) -> bool {
        if !mode.valid() {
            return false;
        }
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id && entry.online)
        else {
            return false;
        };
        entry.mode = mode;
        self.reflow();
        true
    }

    pub fn primary(&self) -> Option<u8> {
        self.primary.filter(|id| self.get(*id).is_some_and(|entry| entry.online))
    }

    /// Bounding rectangle of all online outputs, or `Rect::EMPTY` with none.
    pub fn canvas(&self) -> Rect {
        let mut rect = Rect::EMPTY;
        for entry in self.online() {
            rect = if rect.is_empty() { entry.rect } else { rect.union(&entry.rect) };
        }
        rect
    }

    fn reflow(&mut self) {
        let mut x = 0i32;
        let primary = self.primary;
        let mut order: Vec<u8> = self.entries.iter().filter(|entry| entry.online)
            .map(|entry| entry.id).collect();
        order.sort_by_key(|id| (Some(*id) != primary, *id));
        for id in order {
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                entry.rect = Rect::new(x, 0, entry.mode.width, entry.mode.height);
                x = x.saturating_add(entry.mode.width);
            }
        }
        for entry in self.entries.iter_mut() {
            if !entry.online {
                entry.rect = Rect::EMPTY;
            }
        }
    }
}

impl Default for OutputSet {
    fn default() -> Self {
        Self::new()
    }
}
