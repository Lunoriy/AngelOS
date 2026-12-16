//! Fixed-size bidirectional PTY byte queues. Endpoint 0 is the terminal
//! master; endpoint 1 is the application slave. There is no line discipline.

use crate::sync::SpinLock;

pub const MAX_PTYS: usize = 8;
pub const QUEUE_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Invalid, Closed, Empty, Full }

#[derive(Clone, Copy)]
struct Queue { bytes: [u8; QUEUE_BYTES], head: usize, len: usize }

impl Queue {
    const fn new() -> Self { Self { bytes: [0; QUEUE_BYTES], head: 0, len: 0 } }
    fn push(&mut self, input: &[u8]) -> Result<(), Error> {
        if input.len() > QUEUE_BYTES - self.len { return Err(Error::Full); }
        for &byte in input {
            self.bytes[(self.head + self.len) % QUEUE_BYTES] = byte;
            self.len += 1;
        }
        Ok(())
    }
    fn pop(&mut self, output: &mut [u8]) -> Result<usize, Error> {
        if self.len == 0 { return Err(Error::Empty); }
        let count = self.len.min(output.len());
        for byte in &mut output[..count] {
            *byte = self.bytes[self.head];
            self.head = (self.head + 1) % QUEUE_BYTES;
            self.len -= 1;
        }
        Ok(count)
    }
}

#[derive(Clone, Copy)]
struct Pair { active: u8, to_master: Queue, to_slave: Queue }
impl Pair { const fn new() -> Self { Self { active: 0, to_master: Queue::new(), to_slave: Queue::new() } } }

pub struct Service { pairs: [Pair; MAX_PTYS] }
impl Service {
    pub const fn new() -> Self { Self { pairs: [Pair::new(); MAX_PTYS] } }
    pub fn create(&mut self) -> Result<usize, Error> {
        let id = self.pairs.iter().position(|pair| pair.active == 0).ok_or(Error::Full)?;
        self.pairs[id] = Pair::new();
        self.pairs[id].active = 1;
        Ok(id)
    }
    pub fn attach_slave(&mut self, id: usize) -> Result<(), Error> {
        let pair = self.pairs.get_mut(id).ok_or(Error::Invalid)?;
        if pair.active != 1 { return Err(Error::Invalid); }
        pair.active |= 2;
        Ok(())
    }
    pub fn write(&mut self, id: usize, end: u8, input: &[u8]) -> Result<(), Error> {
        let pair = self.pairs.get_mut(id).ok_or(Error::Invalid)?;
        if end > 1 || pair.active & (1 << end) == 0 { return Err(Error::Closed); }
        if end == 0 { pair.to_slave.push(input) } else { pair.to_master.push(input) }
    }
    pub fn read(&mut self, id: usize, end: u8, output: &mut [u8]) -> Result<usize, Error> {
        let pair = self.pairs.get_mut(id).ok_or(Error::Invalid)?;
        if end > 1 || pair.active & (1 << end) == 0 { return Err(Error::Closed); }
        if end == 0 { pair.to_master.pop(output) } else { pair.to_slave.pop(output) }
    }
    pub fn close(&mut self, id: usize, end: u8) {
        if let Some(pair) = self.pairs.get_mut(id) {
            if end <= 1 { pair.active &= !(1 << end); }
            if pair.active == 0 { *pair = Pair::new(); }
        }
    }
}

pub static SERVICE: SpinLock<Service> = SpinLock::new(Service::new());
