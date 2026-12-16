//! Shell ink stored in the existing cell attribute byte. Bit zero is inverse.
pub const NORMAL: u8 = 0;
pub const ACCENT: u8 = 2;
pub const DIM: u8 = 4;
pub const ERROR: u8 = 6;
pub const OK: u8 = 8;

pub const TEXT: u32 = 0x00F2_F2F2;
pub const BRIGHT: u32 = 0x00FF_FFFF;

pub fn rgb(attr: u8, text: u32, accent: u32) -> u32 {
    match attr & 0x0e {
        ACCENT => accent,
        DIM => 0x00B0_B0B0,
        ERROR => BRIGHT,
        OK => TEXT,
        _ => text,
    }
}
