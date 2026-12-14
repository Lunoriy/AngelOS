//! ANGEL NET PACKET — one bounded frame buffer.
//!
//! Every builder appends through the checked methods on [`Packet`], so a layer
//! that computes a length from a header field can never write past the buffer.
//! A refused append returns `false` and leaves the packet unchanged.
//!
//! The struct is `repr(C)` and carries a canary after the storage: the bounds
//! self-test writes until an append is refused and then proves the canary and
//! the length are untouched.

pub const MAX_FRAME: usize = 1536;
/// Ethernet minimum payload without the FCS.
pub const MIN_FRAME: usize = 60;

const CANARY: u64 = 0x414E_4745_4C4F_5331; // "ANGELOS1"

#[repr(C)]
pub struct Packet {
    data: [u8; MAX_FRAME],
    len: usize,
    canary: u64,
}

impl Packet {
    pub const fn new() -> Self {
        Packet {
            data: [0; MAX_FRAME],
            len: 0,
            canary: CANARY,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn capacity(&self) -> usize {
        MAX_FRAME
    }

    /// Bytes written so far. Parsers only ever see this prefix.
    pub fn as_slice(&self) -> &[u8] {
        &self.data[..self.len]
    }

    /// Room for one more frame of `bytes`. A length is never trusted; it is
    /// checked against the fixed capacity before any copy happens.
    pub fn can_fit(&self, bytes: usize) -> bool {
        bytes <= MAX_FRAME - self.len
    }

    pub fn push(&mut self, bytes: &[u8]) -> bool {
        if !self.can_fit(bytes.len()) {
            return false;
        }
        let start = self.len;
        self.data[start..start + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        true
    }

    pub fn push_u8(&mut self, value: u8) -> bool {
        self.push(&[value])
    }

    pub fn push_u16_be(&mut self, value: u16) -> bool {
        self.push(&value.to_be_bytes())
    }

    pub fn push_u32_be(&mut self, value: u32) -> bool {
        self.push(&value.to_be_bytes())
    }

    /// Replace the contents. Refused when `bytes` is larger than the buffer.
    pub fn copy_from(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() > MAX_FRAME {
            return false;
        }
        self.data[..bytes.len()].copy_from_slice(bytes);
        self.len = bytes.len();
        true
    }

    /// Overwrite three bytes inside the written prefix.
    pub fn set(&mut self, offset: usize, bytes: &[u8]) -> bool {
        match offset.checked_add(bytes.len()) {
            Some(end) if end <= self.len => {
                self.data[offset..end].copy_from_slice(bytes);
                true
            }
            _ => false,
        }
    }

    pub fn set_u16_be(&mut self, offset: usize, value: u16) -> bool {
        self.set(offset, &value.to_be_bytes())
    }

    /// Pad an Ethernet frame up to the 60-byte minimum. Never truncates.
    pub fn pad_to_min(&mut self) -> bool {
        while self.len < MIN_FRAME {
            if !self.push_u8(0) {
                return false;
            }
        }
        true
    }

    /// Drop the last `bytes` bytes, used when a builder has to roll back.
    pub fn truncate(&mut self, bytes: usize) {
        self.len = self.len.saturating_sub(bytes);
    }

    /// Diagnostic for the bounds self-test: `true` while no append has written
    /// past the storage.
    pub fn canary_intact(&self) -> bool {
        self.canary == CANARY
    }
}
