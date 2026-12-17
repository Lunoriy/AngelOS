//! Host tests for the output driver core: EDID parsing, bochs-display
//! register programming through a fake register window, mode selection and
//! independent output placement/hotplug bookkeeping.
//!
//!   rustc --edition 2021 --test tests/output.rs -o build/output_test
//!   ./build/output_test

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

use gfx::output::{
    is_bochs_display, parse_edid, probe_bochs, select_mode, set_bochs_mode, BochsBus, BochsError,
    EdidError, Mode, OutputKind, OutputSet, PCI_VGA_BOCHS_OFFSET, PCI_VGA_QEXT_OFFSET, QEXT_SIZE,
    VBE_DISPI_ID5,
};
use gfx::Rect;

/// Build a valid 128-byte EDID with one detailed timing descriptor.
fn edid(width: u16, height: u16, product: u16) -> [u8; 128] {
    let mut block = [0u8; 128];
    block[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    block[10..12].copy_from_slice(&product.to_le_bytes());
    block[21] = 52;
    block[22] = 32;
    let d = &mut block[54..72];
    d[0..2].copy_from_slice(&8350u16.to_le_bytes()); // 83.5 MHz pixel clock
    d[2] = (width & 0xFF) as u8;
    d[3] = 160; // horizontal blanking low byte
    d[4] = ((((width >> 8) & 0x0F) as u8) << 4) | ((160u16 >> 8) as u8 & 0x0F);
    d[5] = (height & 0xFF) as u8;
    d[6] = 24; // vertical blanking low byte
    d[7] = ((((height >> 8) & 0x0F) as u8) << 4) | ((24u16 >> 8) as u8 & 0x0F);
    fix_checksum(&mut block);
    block
}

fn fix_checksum(block: &mut [u8; 128]) {
    let sum: u8 = block[..127].iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte));
    block[127] = sum.wrapping_neg();
}

/// Fake bochs-display BAR2 window. VBE words live at 0x500, QEXT dwords at
/// 0x600 and the EDID bytes at offset 0.
struct FakeBus {
    vbe: [u16; 16],
    qext: [u32; 4],
    edid: [u8; 128],
    qext_size: u32,
}

impl FakeBus {
    fn new(mode: Option<Mode>, vram_64k: u16) -> Self {
        let mut vbe = [0u16; 16];
        vbe[0] = VBE_DISPI_ID5;
        vbe[0xA] = vram_64k;
        if let Some(mode) = mode {
            vbe[1] = mode.width as u16;
            vbe[2] = mode.height as u16;
            vbe[3] = 32;
            vbe[4] = 0x41;
            vbe[6] = mode.width as u16;
            vbe[7] = mode.height as u16;
        }
        let mut qext = [0u32; 4];
        qext[0] = QEXT_SIZE;
        qext[1] = 0x1e1e_1e1e;
        let edid = match mode {
            Some(mode) => edid(mode.width as u16, mode.height as u16, 0x1234),
            None => [0u8; 128],
        };
        FakeBus { vbe, qext, edid, qext_size: QEXT_SIZE }
    }
}

impl BochsBus for FakeBus {
    fn read8(&mut self, offset: u64) -> u8 {
        let index = offset as usize;
        if index < 128 { self.edid[index] } else { 0xFF }
    }
    fn read16(&mut self, offset: u64) -> u16 {
        let index = ((offset - PCI_VGA_BOCHS_OFFSET) / 2) as usize;
        self.vbe.get(index).copied().unwrap_or(0xFFFF)
    }
    fn read32(&mut self, offset: u64) -> u32 {
        let relative = offset - PCI_VGA_QEXT_OFFSET;
        let index = (relative / 4) as usize;
        if relative == 0 {
            return self.qext_size;
        }
        self.qext.get(index).copied().unwrap_or(0)
    }
    fn write16(&mut self, offset: u64, value: u16) {
        let index = ((offset - PCI_VGA_BOCHS_OFFSET) / 2) as usize;
        if let Some(slot) = self.vbe.get_mut(index) {
            *slot = value;
        }
    }
    fn write32(&mut self, offset: u64, value: u32) {
        let index = ((offset - PCI_VGA_QEXT_OFFSET) / 4) as usize;
        if let Some(slot) = self.qext.get_mut(index) {
            *slot = value;
        }
    }
}

#[test]
fn edid_parses_preferred_mode_and_rejects_damage() {
    let mut block = edid(1280, 800, 0x0A1B);
    let parsed = parse_edid(&block).expect("valid EDID");
    assert_eq!(parsed.preferred, Mode::new(1280, 800));
    assert_eq!(parsed.product, 0x0A1B);
    assert_eq!(parsed.width_mm, 520);
    assert_eq!(parsed.height_mm, 320);

    block[127] = block[127].wrapping_add(1);
    assert_eq!(parse_edid(&block), Err(EdidError::BadChecksum));
    let mut header = edid(1024, 768, 1);
    header[1] = 0;
    fix_checksum(&mut header);
    assert_eq!(parse_edid(&header), Err(EdidError::BadHeader));
    assert_eq!(parse_edid(&[0u8; 64]), Err(EdidError::TooShort));
    let mut no_timing = edid(1024, 768, 1);
    no_timing[54] = 0;
    no_timing[55] = 0;
    fix_checksum(&mut no_timing);
    assert_eq!(parse_edid(&no_timing), Err(EdidError::NoTiming));
    let mut zero_blank = edid(1024, 768, 1);
    zero_blank[54 + 3] = 0;
    zero_blank[54 + 4] = 0x40;
    fix_checksum(&mut zero_blank);
    assert_eq!(parse_edid(&zero_blank), Err(EdidError::InvalidTiming));
}

#[test]
fn bochs_probe_reads_edid_and_rejects_wrong_devices() {
    let mut bus = FakeBus::new(Some(Mode::new(1280, 800)), 256);
    let info = probe_bochs(&mut bus).expect("bochs display");
    assert_eq!(info.vram_bytes, 16 * 1024 * 1024);
    assert_eq!(info.edid.unwrap().preferred, Mode::new(1280, 800));

    let mut wrong = FakeBus::new(None, 256);
    wrong.qext_size = 0;
    assert_eq!(probe_bochs(&mut wrong), Err(BochsError::BadQext));
    let mut no_vbe = FakeBus::new(None, 256);
    no_vbe.vbe[0] = 0xB0C4;
    assert_eq!(probe_bochs(&mut no_vbe), Err(BochsError::NoVbe));
    let mut small = FakeBus::new(None, 16);
    assert_eq!(probe_bochs(&mut small), Err(BochsError::ModeOutsideVram));
    assert!(is_bochs_display(0x1234, 0x1111, 0x03, 0x80));
    assert!(!is_bochs_display(0x1234, 0x1111, 0x03, 0x00));
    assert!(!is_bochs_display(0x8086, 0x1111, 0x03, 0x80));
}

#[test]
fn bochs_mode_set_programs_registers_and_reads_back() {
    let mut bus = FakeBus::new(Some(Mode::new(1024, 768)), 256);
    let info = probe_bochs(&mut bus).unwrap();
    assert_eq!(select_mode(None, &info).unwrap(), Mode::new(1024, 768));
    assert_eq!(select_mode(Some(Mode::new(1280, 800)), &info).unwrap(), Mode::new(1280, 800));
    set_bochs_mode(&mut bus, Mode::new(1280, 800), info.vram_bytes).unwrap();
    assert_eq!(bus.vbe[1], 1280);
    assert_eq!(bus.vbe[2], 800);
    assert_eq!(bus.vbe[3], 32);
    assert_eq!(bus.vbe[4], 0x41);
    assert_eq!(bus.vbe[6], 1280);
    assert_eq!(bus.vbe[7], 800);
    assert_eq!(select_mode(Some(Mode::new(32, 32)), &info), Err(BochsError::ModeTooLarge));
    assert_eq!(
        select_mode(Some(Mode::new(4096, 4096)), &info),
        Err(BochsError::ModeOutsideVram)
    );
    set_bochs_mode(&mut bus, Mode::new(3840, 2160), info.vram_bytes)
        .expect_err("3840x2160 needs more than 16 MiB");
}

#[test]
fn mode_selection_falls_back_when_edid_is_missing() {
    let mut bus = FakeBus::new(None, 256);
    let info = probe_bochs(&mut bus).unwrap();
    assert!(info.edid.is_none());
    assert_eq!(select_mode(None, &info).unwrap(), Mode::new(1280, 800));
    let tiny = gfx::output::BochsInfo { vram_bytes: 3_600_000, edid: None };
    assert_eq!(select_mode(None, &tiny).unwrap(), Mode::new(1024, 768));
    let nothing = gfx::output::BochsInfo { vram_bytes: 100, edid: None };
    assert_eq!(select_mode(None, &nothing), Err(BochsError::NoMode));
}

#[test]
fn output_set_places_independent_outputs_and_handles_hotplug() {
    let mut set = OutputSet::new();
    assert_eq!(set.primary(), None);
    assert!(set.canvas().is_empty());
    let gop = set.add(OutputKind::Gop, Mode::new(1280, 800)).unwrap();
    let native = set.add(OutputKind::BochsDisplay, Mode::new(1024, 768)).unwrap();
    assert_eq!((gop, native), (0, 1));
    assert_eq!(set.primary(), Some(0));
    assert_eq!(set.get(0).unwrap().rect, Rect::new(0, 0, 1280, 800));
    assert_eq!(set.get(1).unwrap().rect, Rect::new(1280, 0, 1024, 768));
    assert_eq!(set.canvas(), Rect::new(0, 0, 2304, 800));
    assert_eq!(set.online_count(), 2);

    // Hotplug: the secondary goes away and comes back with a new mode. Its
    // id survives, the primary does not move and the active focus is not part
    // of this layer.
    assert!(set.disconnect(native));
    assert!(!set.disconnect(native));
    assert_eq!(set.get(native).unwrap().rect, Rect::EMPTY);
    assert_eq!(set.canvas(), Rect::new(0, 0, 1280, 800));
    assert!(set.reconnect(native, Mode::new(1280, 800)));
    assert_eq!(set.get(native).unwrap().rect, Rect::new(1280, 0, 1280, 800));
    assert_eq!(set.canvas(), Rect::new(0, 0, 2560, 800));
    assert!(set.set_mode(native, Mode::new(1024, 768)));
    assert_eq!(set.get(native).unwrap().rect, Rect::new(1280, 0, 1024, 768));

    // Primary disconnect: the remaining output closes the gap and becomes
    // primary; the old primary reconnects as a secondary on the right.
    assert!(set.disconnect(gop));
    assert_eq!(set.primary(), Some(native));
    assert_eq!(set.get(native).unwrap().rect, Rect::new(0, 0, 1024, 768));
    assert!(set.reconnect(gop, Mode::new(1280, 800)));
    assert_eq!(set.primary(), Some(native));
    assert_eq!(set.get(native).unwrap().rect, Rect::new(0, 0, 1024, 768));
    assert_eq!(set.get(gop).unwrap().rect, Rect::new(1024, 0, 1280, 800));
    assert_eq!(set.canvas(), Rect::new(0, 0, 2304, 800));

    let mut many = OutputSet::new();
    for _ in 0..4 {
        assert!(many.add(OutputKind::BochsDisplay, Mode::new(800, 600)).is_some());
    }
    assert_eq!(many.add(OutputKind::BochsDisplay, Mode::new(800, 600)), None);
    let mut plugged: Vec<&str> = Vec::new();
    for entry in many.online() {
        plugged.push(entry.kind.name());
    }
    assert_eq!(plugged.len(), 4);
}
