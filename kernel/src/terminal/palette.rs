//! Shell ink stored in the existing cell attribute byte. Bit zero is inverse.
pub const NORMAL: u8 = 0;
pub const ACCENT: u8 = 2;
pub const DIM: u8 = 4;
pub const ERROR: u8 = 6;
pub const OK: u8 = 8;

pub const TEXT: u32 = 0x00E6_E6E6;
pub const GOLD: u32 = 0x00FF_C14D;

pub fn rgb(attr: u8, text: u32, accent: u32) -> u32 {
    match attr & 0x0e {
        ACCENT => accent,
        DIM => 0x00A4_AEBB,
        ERROR => 0x00FF_7676,
        OK => 0x0078_DB98,
        _ => text,
    }
}
