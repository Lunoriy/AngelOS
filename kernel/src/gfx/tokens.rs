pub const BASE: u32 = 0xFF00_0000;
pub const WALLPAPER: u32 = 0xFF08_0808;
pub const GLASS_TINT: u32 = 0xE010_1010;
pub const TOPBAR: u32 = 0xE008_0808;
pub const PRIMARY: u32 = 0xFFF2_F2F2;
pub const SECONDARY: u32 = 0xFFB0_B0B0;
pub const DISABLED: u32 = 0xFF73_7373;
pub const RULE: u32 = 0xFF30_3030;
pub const SELECTION: u32 = 0xFF38_3838;
pub const FOCUS: u32 = 0xFFFF_FFFF;
pub const INACTIVE_BORDER: u32 = 0xFF40_4040;
pub const FLOAT_RADIUS: i32 = 12;
pub const POPUP_RADIUS: i32 = 8;
pub const LOGIN_RADIUS: i32 = 16;
pub const BLUR_RADIUS: i32 = 24;
pub const TOPBAR_HEIGHT: i32 = 32;
pub const FLOAT_TITLE_HEIGHT: i32 = 28;
pub const FOCUS_WIDTH: i32 = 1;
pub const TERMINAL_PADDING: i32 = 8;
pub const LOGICAL_DPI: i32 = 96;
pub const fn millimetres_to_px(mm: i32) -> i32 { (mm * LOGICAL_DPI * 10 + 127) / 254 }
pub const SHADOW_ALPHA: u8 = 96;
pub const SHADOW_OFFSET_Y: i32 = 8;
pub const SHADOW_RADIUS: i32 = 16;
/// Raised surface on glass, and the same surface under the keyboard focus.
pub const CARD: u32 = 0x18FF_FFFF;
pub const CARD_HIGH: u32 = 0x2CFF_FFFF;
/// Sunken input field.
pub const FIELD: u32 = 0x7000_0000;
/// Slider, meter and switch track, and the scroll thumb.
pub const TRACK: u32 = 0xFF3C_3C3C;
pub const TRACK_HIGH: u32 = 0xFF6A_6A6A;
/// One-pixel outline of glass, the light on its top edge and chart lines.
pub const HAIRLINE: u32 = 0xFF3A_3A3A;
pub const HIGHLIGHT: u32 = 0x30FF_FFFF;
pub const GRID: u32 = 0x14FF_FFFF;
pub const CARD_RADIUS: i32 = 10;
