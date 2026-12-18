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
pub const GRANT: u16 = 5;
pub const CONNECT: u16 = 6;
pub const CLAIM: u16 = 7;
pub const SURFACE: u8 = 1;
pub const EVENT: u8 = 2;
pub const PTY: u8 = 3;
pub const NETWORK: u8 = 4;
pub const CHANNEL: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Length, Magic, Version, Opcode, Handle, Ownership, Quota, Empty, Full, Type }

/// Only this interface touches devices. The table validates handles, message
/// bounds and ownership before invoking a service.
pub trait Services {
    fn grant_allowed(&self, owner: u32, target: u32) -> bool;
    fn parent_of(&self, owner: u32) -> Option<u32>;
    fn pty_create(&self) -> Result<usize, Error>;
    fn pty_attach(&self, id: usize) -> Result<(), Error>;
    fn pty_send(&self, id: usize, end: u8, data: &[u8]) -> Result<(), Error>;
    fn pty_recv(&self, id: usize, end: u8, data: &mut [u8]) -> Result<usize, Error>;
    fn pty_close(&self, id: usize, end: u8);
    fn net_create(&self, owner: u32) -> Result<usize, Error>;
    fn net_connect(&self, id: usize, address: [u8; 4], port: u16) -> Result<(), Error>;
    fn net_send(&self, id: usize, data: &[u8]) -> Result<(), Error>;
    fn net_recv(&self, id: usize, data: &mut [u8]) -> Result<usize, Error>;
    fn net_close(&self, id: usize);
}

#[derive(Clone, Copy)]
struct Slot {
    owner: u32,
    generation: u16,
    kind: u8,
    resource: usize,
    end: u8,
    peer: Option<usize>,
    length: u16,
    data: [u8; MAX_MESSAGE - HEADER],
}

impl Slot {
    const fn empty() -> Self {
        Self { owner: 0, generation: 0, kind: 0, resource: 0, end: 0, peer: None, length: 0, data: [0; MAX_MESSAGE - HEADER] }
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

    fn close_slot(&mut self, index: usize, services: &impl Services) {
        let slot = self.slots[index];
        if slot.owner == 0 { return; }
        match slot.kind {
            PTY => services.pty_close(slot.resource, slot.end),
            NETWORK => services.net_close(slot.resource),
            _ => {}
        }
        if let Some(peer) = slot.peer {
            self.slots[peer].peer = None;
        }
        let charge = if slot.kind == SURFACE { 4096 } else { 256 };
        self.bytes[(slot.owner - 1) as usize] = self.bytes[(slot.owner - 1) as usize].saturating_sub(charge);
        self.slots[index].owner = 0;
        self.slots[index].length = 0;
        self.slots[index].peer = None;
    }

    pub fn release_owner(&mut self, owner: u32, services: &impl Services) {
        for index in 0..MAX_HANDLES {
            if self.slots[index].owner == owner { self.close_slot(index, services); }
        }
    }

    pub fn transact(&mut self, owner: u32, input: &[u8], output: &mut [u8], services: &impl Services) -> Result<usize, Error> {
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
                if !matches!(kind, SURFACE | EVENT | PTY | NETWORK | CHANNEL) { return Err(Error::Type); }
                let charge = if kind == SURFACE { 4096 } else { 256 };
                let used = &mut self.bytes[(owner - 1) as usize];
                if used.checked_add(charge).filter(|n| *n <= PER_PROCESS_BYTES).is_none() { return Err(Error::Quota); }
                let index = self.slots.iter().position(|slot| slot.owner == 0).ok_or(Error::Full)?;
                let resource = match kind {
                    PTY => services.pty_create()?,
                    NETWORK => services.net_create(owner)?,
                    _ => 0,
                };
                let slot = &mut self.slots[index];
                slot.generation = slot.generation.wrapping_add(1).max(1);
                slot.owner = owner;
                slot.kind = kind;
                slot.resource = resource;
                slot.end = 0;
                slot.peer = None;
                slot.length = 0;
                *used += charge;
                handle = ((slot.generation as u32) << 16) | index as u32;
            }
            SEND => {
                if payload.is_empty() || payload.len() > MAX_MESSAGE - HEADER { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let slot = &mut self.slots[index];
                if slot.kind == EVENT { return Err(Error::Ownership); }
                match slot.kind {
                    PTY => services.pty_send(slot.resource, slot.end, payload)?,
                    NETWORK => services.net_send(slot.resource, payload)?,
                    CHANNEL => {
                        let peer = slot.peer.ok_or(Error::Handle)?;
                        let target = &mut self.slots[peer];
                        if target.owner == 0 { return Err(Error::Handle); }
                        if target.length != 0 { return Err(Error::Full); }
                        target.data[..payload.len()].copy_from_slice(payload);
                        target.length = payload.len() as u16;
                    }
                    _ => {
                        if slot.length != 0 { return Err(Error::Full); }
                        slot.data[..payload.len()].copy_from_slice(payload);
                        slot.length = payload.len() as u16;
                    }
                }
            }
            RECV => {
                if !payload.is_empty() { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let slot = &mut self.slots[index];
                let count = match slot.kind {
                    PTY => services.pty_recv(slot.resource, slot.end, &mut output[HEADER..])?,
                    NETWORK => services.net_recv(slot.resource, &mut output[HEADER..])?,
                    _ => {
                        if slot.length == 0 { return Err(Error::Empty); }
                        if output.len() - HEADER < slot.length as usize { return Err(Error::Length); }
                        let count = slot.length as usize;
                        output[HEADER..HEADER + count].copy_from_slice(&slot.data[..count]);
                        slot.length = 0;
                        count
                    }
                };
                response_len += count;
            }
            CLOSE => {
                if !payload.is_empty() { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                self.close_slot(index, services);
            }
            GRANT => {
                if payload.len() != 4 { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                let source = self.slots[index];
                if !matches!(source.kind, PTY | CHANNEL) || source.peer.is_some() { return Err(Error::Type); }
                let target = u32::from_le_bytes(payload.try_into().map_err(|_| Error::Length)?);
                if target == owner || target == 0 || target as usize > self.bytes.len()
                    || !services.grant_allowed(owner, target) { return Err(Error::Ownership); }
                if self.bytes[(target - 1) as usize] > PER_PROCESS_BYTES - 256 { return Err(Error::Quota); }
                let peer = self.slots.iter().position(|slot| slot.owner == 0).ok_or(Error::Full)?;
                if source.kind == PTY { services.pty_attach(source.resource)?; }
                self.slots[peer].generation = self.slots[peer].generation.wrapping_add(1).max(1);
                self.slots[peer].owner = target;
                self.slots[peer].kind = source.kind;
                self.slots[peer].resource = source.resource;
                self.slots[peer].end = 1;
                self.slots[peer].peer = Some(index);
                self.slots[peer].length = 0;
                self.slots[index].peer = Some(peer);
                self.bytes[(target - 1) as usize] += 256;
                handle = ((self.slots[peer].generation as u32) << 16) | peer as u32;
            }
            CONNECT => {
                if payload.len() != 6 { return Err(Error::Length); }
                let index = self.slot(owner, handle)?;
                if self.slots[index].kind != NETWORK { return Err(Error::Type); }
                let address = [payload[0], payload[1], payload[2], payload[3]];
                let port = u16::from_be_bytes([payload[4], payload[5]]);
                services.net_connect(self.slots[index].resource, address, port)?;
            }
            CLAIM => {
                if payload.len() != 4 || handle != 0 { return Err(Error::Length); }
                let parent = services.parent_of(owner).ok_or(Error::Ownership)?;
                let source_handle = u32::from_le_bytes(payload.try_into().map_err(|_| Error::Length)?);
                let source = self.slot(parent, source_handle)?;
                let peer = self.slots[source].peer.ok_or(Error::Handle)?;
                if self.slots[peer].owner != owner { return Err(Error::Ownership); }
                handle = ((self.slots[peer].generation as u32) << 16) | peer as u32;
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
#[cfg(not(test))]
pub fn release_owner(owner: u32) { TABLE.lock().release_owner(owner, &KernelServices); }

#[cfg(not(test))]
pub struct KernelServices;

#[cfg(not(test))]
impl Services for KernelServices {
    fn grant_allowed(&self, owner: u32, target: u32) -> bool {
        let (Some(parent), Some(child)) = (crate::process::index_for_pid(owner), crate::process::index_for_pid(target)) else { return false; };
        crate::process::state(child) == crate::process::RUNNING
            && crate::process::parent(child) == owner
            && crate::process::credentials(parent) == crate::process::credentials(child)
    }
    fn parent_of(&self, owner: u32) -> Option<u32> {
        crate::process::index_for_pid(owner).map(crate::process::parent)
    }
    fn pty_create(&self) -> Result<usize, Error> {
        crate::pty::SERVICE.lock().create().map_err(|_| Error::Full)
    }
    fn pty_attach(&self, id: usize) -> Result<(), Error> {
        crate::pty::SERVICE.lock().attach_slave(id).map_err(|_| Error::Handle)
    }
    fn pty_send(&self, id: usize, end: u8, data: &[u8]) -> Result<(), Error> {
        crate::pty::SERVICE.lock().write(id, end, data).map_err(|error| match error {
            crate::pty::Error::Full => Error::Full,
            _ => Error::Handle,
        })
    }
    fn pty_recv(&self, id: usize, end: u8, data: &mut [u8]) -> Result<usize, Error> {
        crate::pty::SERVICE.lock().read(id, end, data).map_err(|error| match error {
            crate::pty::Error::Empty => Error::Empty,
            _ => Error::Handle,
        })
    }
    fn pty_close(&self, id: usize, end: u8) { crate::pty::SERVICE.lock().close(id, end); }
    fn net_create(&self, owner: u32) -> Result<usize, Error> {
        crate::net::socket::create(owner as usize - 1, false, false).map_err(|_| Error::Full)
    }
    fn net_connect(&self, id: usize, address: [u8; 4], port: u16) -> Result<(), Error> {
        crate::net::socket::connect(id, address, port).map_err(|error| {
            if error == crate::linux_syscall::EAGAIN { Error::Empty } else { Error::Type }
        })
    }
    fn net_send(&self, id: usize, data: &[u8]) -> Result<(), Error> {
        match crate::net::socket::send(id, data, None) {
            Ok(count) if count == data.len() => Ok(()),
            Ok(_) => Err(Error::Full),
            Err(error) if error == crate::linux_syscall::EAGAIN => Err(Error::Empty),
            Err(_) => Err(Error::Type),
        }
    }
    fn net_recv(&self, id: usize, data: &mut [u8]) -> Result<usize, Error> {
        crate::net::poll();
        crate::net::socket::recv(id, data)
            .map(|(count, _)| count)
            .map_err(|error| {
                if error == crate::linux_syscall::EAGAIN { Error::Empty } else { Error::Type }
            })
    }
    fn net_close(&self, id: usize) { crate::net::socket::release(id); }
}
