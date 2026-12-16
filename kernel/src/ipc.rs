//! Bounded ring-3 IPC. All parsing is over copied bytes, never user pointers.
//! Wire header: magic `AIPC`, version u16=1, opcode u16, total length u32,
//! handle u32. Integers are little endian. A reply uses the same header.

use crate::sync::SpinLock;

pub const HEADER: usize = 16;
pub const MAX_MESSAGE: usize = 256;
pub const MAX_HANDLES: usize = 32;
pub const PER_PROCESS_BYTES: usize = 64 * 1024;
pub const CREATE: u16 = 1;
pub const SEND: u16 = 2;
pub const RECV: u16 = 3;
pub const CLOSE: u16 = 4;
pub const SURFACE: u8 = 1;
pub const EVENT: u8 = 2;
pub const PTY: u8 = 3;
pub const NETWORK: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Length, Magic, Version, Opcode, Handle, Ownership, Quota, Empty, Full, Type }

#[derive(Clone, Copy)]
struct Slot {
    owner: u32,
    generation: u16,
    kind: u8,
    length: u16,
    data: [u8; MAX_MESSAGE - HEADER],
}

impl Slot {
    const fn empty() -> Self {
        Self { owner: 0, generation: 0, kind: 0, length: 0, data: [0; MAX_MESSAGE - HEADER] }
    }
}

pub struct Table { slots: [Slot; MAX_HANDLES], bytes: [usize; 16] }

impl Table {
    pub const fn new() -> Self { Self { slots: [Slot::empty(); MAX_HANDLES], bytes: [0; 16] } }

    fn slot(&self, owner: u32, handle: u32) -> Result<usize, Error> {
        let index = (handle & 0xffff) as usize;
        let slot = self.slots.get(index).ok_or(Error::Handle)?;
        if slot.owner == 0 || slot.generation != (handle >> 16) as u16 { return Err(Error::Handle); }
        if slot.owner != owner { return Err(Error::Ownership); }
        Ok(index)
    }

    pub fn release_owner(&mut self, owner: u32) {
        for slot in &mut self.slots {
            if slot.owner == owner { slot.owner = 0; slot.length = 0; }
        }
        let index = owner.saturating_sub(1) as usize;
        if index < self.bytes.len() { self.bytes[index] = 0; }
    }

    pub fn transact(&mut self, owner: u32, input: &[u8], output: &mut [u8]) -> Result<usize, Error> {
        if owner == 0 || owner as usize > self.bytes.len() { return Err(Error::Ownership); }
        if input.len() < HEADER || input.len() > MAX_MESSAGE || output.len() < HEADER { return Err(Error::Length); }
        if &input[..4] != b"AIPC" { return Err(Error::Magic); }
        if u16::from_le_bytes([input[4], input[5]]) != 1 { return Err(Error::Version); }
        let opcode = u16::from_le_bytes([input[6], input[7]]);
        let declared = u32::from_le_bytes(input[8..12].try_into().map_err(|_| Error::Length)?) as usize;
        if declared != input.len() { return Err(Error::Length); }
        let mut handle = u32::from_le_bytes(input[12..16].try_into().map_err(|_| Error::Length)?);
        let payload = &input[HEADER..];
        let mut response_len = HEADER;
        match opcode {
            CREATE => {
                if payload.len() != 1 || handle != 0 { return Err(Error::Length); }
                let kind = payload[0];
                if !matches!(kind, SURFACE | EVENT | PTY | NETWORK) { return Err(Error::Type); }
                let charge = if kind == SURFACE { 4096 } else { 256 };
                let used = &mut self.bytes[(owner - 1) as usize];
                if used.checked_add(charge).filter(|n| *n <= PER_PROCESS_BYTES).is_none() { return Err(Error::Quota); }
                let index = self.slots.iter().position(|slot| slot.owner == 0).ok_or(Error::Full)?;
                let slot = &mut self.slots[index];
                slot.generation = slot.generation.wrapping_add(1).max(1);
                slot.owner = owner;
                slot.kind = kind;
                slot.length = 0;
                *used += charge;
                handle = ((slot.generation as u32) << 16) | index as u32;
            }
            SEND => {
                if payload.is_empty() || payload.len() > MAX_MESSAGE - HEADER { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let slot = &mut self.slots[index];
                if slot.kind == EVENT { return Err(Error::Ownership); }
                if slot.length != 0 { return Err(Error::Full); }
                slot.data[..payload.len()].copy_from_slice(payload);
                slot.length = payload.len() as u16;
            }
            RECV => {
                if !payload.is_empty() { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let slot = &mut self.slots[index];
                if slot.length == 0 { return Err(Error::Empty); }
                response_len += slot.length as usize;
                if output.len() < response_len { return Err(Error::Length); }
                output[HEADER..response_len].copy_from_slice(&slot.data[..slot.length as usize]);
                slot.length = 0;
            }
            CLOSE => {
                if !payload.is_empty() { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let slot = &mut self.slots[index];
                self.bytes[(owner - 1) as usize] -= if slot.kind == SURFACE { 4096 } else { 256 };
                slot.owner = 0;
                slot.length = 0;
            }
            _ => return Err(Error::Opcode),
        }
        output[..4].copy_from_slice(b"AIPC");
        output[4..6].copy_from_slice(&1u16.to_le_bytes());
        output[6..8].copy_from_slice(&opcode.to_le_bytes());
        output[8..12].copy_from_slice(&(response_len as u32).to_le_bytes());
        output[12..16].copy_from_slice(&handle.to_le_bytes());
        Ok(response_len)
    }
}

pub static TABLE: SpinLock<Table> = SpinLock::new(Table::new());
pub fn release_owner(owner: u32) { TABLE.lock().release_owner(owner); }
