//! Virtio GPU 2D wire commands and display info.

pub const VENDOR: u16 = 0x1af4;
pub const DEVICE: u16 = 0x1050;
pub const HEADER_WORDS: usize = 6;
pub const DISPLAY_WORDS: usize = HEADER_WORDS + 16 * 6;
pub const OK: u32 = 0x1100;
pub const OK_DISPLAY_INFO: u32 = 0x1101;
const RESOURCE: u32 = 1;
// The contiguous heap allocation must fit in a 16 MiB buddy block with its header.
const MAX_BACKING_BYTES: u32 = 16 * 1024 * 1024 - 4096;
const B8G8R8X8_UNORM: u32 = 2;

pub fn display_vendor(class: u8, vendor: u16, device: u16) -> Option<&'static str> {
    if class != 0x03 {
        return None;
    }
    Some(match vendor {
        0x8086 => "Intel",
        0x1002 | 0x1022 => "AMD",
        0x10de | 0x12d2 => "NVIDIA",
        VENDOR if device == DEVICE => "virtio-gpu",
        VENDOR => "virtio",
        0x1234 => "QEMU",
        _ => "unknown vendor",
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub scanout: u32,
    pub width: u32,
    pub height: u32,
}

impl Display {
    pub fn from_response(words: &[u32]) -> Option<Self> {
        if words.len() != DISPLAY_WORDS || words[0] != OK_DISPLAY_INFO {
            return None;
        }
        words[HEADER_WORDS..]
            .chunks_exact(6)
            .enumerate()
            .find_map(|(scanout, mode)| {
                let (width, height) = (mode[2], mode[3]);
                if mode[4] == 0
                    || !(64..=4096).contains(&width)
                    || !(64..=4096).contains(&height)
                    || width * height * 4 > MAX_BACKING_BYTES
                {
                    return None;
                }
                Some(Self {
                    scanout: scanout as u32,
                    width,
                    height,
                })
            })
    }

    pub fn bytes(self) -> u32 {
        self.width * self.height * 4
    }

    pub fn attach(self, address: u64) -> [u32; 6] {
        [
            RESOURCE,
            1,
            address as u32,
            (address >> 32) as u32,
            self.bytes(),
            0,
        ]
    }

    pub fn create(self) -> [u32; 4] {
        [RESOURCE, B8G8R8X8_UNORM, self.width, self.height]
    }

    pub fn set_scanout(self) -> [u32; 6] {
        [0, 0, self.width, self.height, self.scanout, RESOURCE]
    }

    pub fn transfer(self, rect: [u32; 4]) -> [u32; 8] {
        let [x, y, width, height] = rect;
        let offset = (u64::from(y) * u64::from(self.width) + u64::from(x)) * 4;
        [
            x,
            y,
            width,
            height,
            offset as u32,
            (offset >> 32) as u32,
            RESOURCE,
            0,
        ]
    }
}

pub fn flush([x, y, width, height]: [u32; 4]) -> [u32; 6] {
    [x, y, width, height, RESOURCE, 0]
}
