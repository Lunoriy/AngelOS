//! ANGEL USB — EHCI host controller and USB mass storage block device.
//!
//! Finds an EHCI controller (class 0x0C, subclass 0x03, program interface
//! 0x20), resets it, enumerates one USB mass storage device on a root port and
//! talks SCSI READ(10), WRITE(10) and SYNCHRONIZE CACHE(10) through the
//! bulk-only transport. Every wait is bounded; a missing controller or stick is
//! a boot log line, never a hang.
//!
//! The driver uses only the asynchronous schedule (one circular QH, qTD chains
//! in static pages) and polls completion. It does not use interrupts, hubs,
//! multiple LUNs or isochronous transfers.

use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::dma;
use crate::paging;
use crate::pci;
use crate::sync::SpinLock;
use crate::usb_msc;

const MMIO_BYTES: usize = 0x1000;
const OP_USBCMD: u64 = 0x00;
const OP_USBSTS: u64 = 0x04;
const OP_USBINTR: u64 = 0x08;
const OP_FRINDEX: u64 = 0x0C;
const OP_CTRLDSSEGMENT: u64 = 0x10;
const OP_PERIODICLISTBASE: u64 = 0x14;
const OP_ASYNCLISTADDR: u64 = 0x18;
const OP_CONFIGFLAG: u64 = 0x40;
const OP_PORTSC: u64 = 0x44;

const CMD_RUN: u32 = 1 << 0;
const CMD_RESET: u32 = 1 << 1;
const CMD_ASYNC: u32 = 1 << 5;
const STS_HALTED: u32 = 1 << 12;
const STS_ASS: u32 = 1 << 15;
const CONFIG_FLAG: u32 = 1 << 0;

const PORT_CCS: u32 = 1 << 0;
const PORT_CSC: u32 = 1 << 1;
const PORT_PED: u32 = 1 << 2;
const PORT_PEC: u32 = 1 << 3;
const PORT_OCA: u32 = 1 << 4;
const PORT_OCC: u32 = 1 << 5;
const PORT_PR: u32 = 1 << 8;
const PORT_PP: u32 = 1 << 12;
const PORT_CLEAR: u32 = PORT_CSC | PORT_PEC | PORT_OCC;

const QH_LINK_TYPE_QH: u32 = 2;
const QH_HEAD: u32 = 1 << 15;
const QH_TOGGLE_FROM_QTD: u32 = 1 << 14;
const QH_CONTROL_EP: u32 = 1 << 27;
const QH_EPS_SHIFT: u32 = 12;
const QH_EP_SHIFT: u32 = 8;
const QH_MAXP_SHIFT: u32 = 16;
const QH_RL_SHIFT: u32 = 28;
const QH_MULT_SHIFT: u32 = 30;

const QTD_PID_OUT: u32 = 0;
const QTD_PID_IN: u32 = 1;
const QTD_PID_SETUP: u32 = 2;
const QTD_TOGGLE: u32 = 1 << 31;
const QTD_LENGTH_SHIFT: u32 = 16;
const QTD_CERR: u32 = 3 << 10;
const QTD_ACTIVE: u32 = 1 << 7;
const QTD_ERRORS: u32 = 0x7C;

const PAGE_BYTES: usize = 4096;
const QH_OFFSET: u64 = 0;
const QTD_OFFSET: u64 = 0x100;
const QTD_STRIDE: u64 = 0x40;

// Busy-wait bounds. Every loop also touches an MMIO register so QEMU can make
// progress between iterations; a missing device costs at most these bounds.
const RESET_SPINS: usize = 30_000_000;
const TRANSFER_SPINS: usize = 200_000_000;
const PORT_SPINS: usize = 30_000_000;

#[repr(align(4096))]
struct Page([u8; PAGE_BYTES]);
static mut CFG: Page = Page([0; PAGE_BYTES]);

fn cfg_address() -> u64 {
    ptr::addr_of!(CFG) as *const Page as u64
}

fn mmio_read32(base: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((base + offset) as *const u32) }
}

fn mmio_write32(base: u64, offset: u64, value: u32) {
    unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
}

fn mem_read32(address: u64) -> u32 {
    unsafe { ptr::read_volatile(address as *const u32) }
}

fn mem_write32(address: u64, value: u32) {
    unsafe { ptr::write_volatile(address as *mut u32, value) }
}

#[derive(Clone, Copy)]
pub struct Info {
    pub found: bool,
    pub ready: bool,
    pub bar: u64,
    pub ports: u8,
    pub port: u8,
    pub speed: u8,
    pub interface: u8,
    pub ep_in: u8,
    pub ep_out: u8,
    pub sectors: u64,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        found: false,
        ready: false,
        bar: 0,
        ports: 0,
        port: 0,
        speed: 0,
        interface: 0,
        ep_in: 0,
        ep_out: 0,
        sectors: 0,
        error: "not initialised",
    };
}

#[derive(Clone, Copy)]
struct QtdSpec {
    pid: u32,
    toggle: bool,
    length: usize,
    buffer: u64,
}

struct State {
    info: Info,
    op: u64,
    qh: u64,
    maxp_ep0: u16,
    in_maxp: u16,
    out_maxp: u16,
    address: u8,
    tag: u32,
}

impl State {
    const fn new() -> Self {
        Self {
            info: Info::EMPTY,
            op: 0,
            qh: 0,
            maxp_ep0: 8,
            in_maxp: 64,
            out_maxp: 64,
            address: 0,
            tag: 0,
        }
    }
}

static STATE: SpinLock<State> = SpinLock::new(State::new());
static NEXT_TAG: AtomicU32 = AtomicU32::new(1);

pub fn info() -> Info {
    let state = STATE.lock();
    state.info
}

pub fn available() -> bool {
    let state = STATE.lock();
    state.info.ready
}

pub fn sector_count() -> u64 {
    let state = STATE.lock();
    state.info.sectors
}

impl State {
    fn write_op(&self, offset: u64, value: u32) {
        mmio_write32(self.info.bar, self.op + offset, value);
    }

    fn read_op(&self, offset: u64) -> u32 {
        mmio_read32(self.info.bar, self.op + offset)
    }

    fn halt(&self) {
        self.write_op(OP_USBCMD, 0);
        for _ in 0..RESET_SPINS {
            if self.read_op(OP_USBSTS) & STS_HALTED != 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn reset_controller(&mut self) -> Result<(), &'static str> {
        self.write_op(OP_USBCMD, 0);
        for _ in 0..RESET_SPINS {
            if self.read_op(OP_USBSTS) & STS_HALTED != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.write_op(OP_USBINTR, 0);
        self.write_op(OP_USBCMD, CMD_RESET);
        let mut cleared = false;
        for _ in 0..RESET_SPINS {
            if self.read_op(OP_USBCMD) & CMD_RESET == 0 {
                cleared = true;
                break;
            }
            core::hint::spin_loop();
        }
        if !cleared {
            return Err("EHCI reset did not clear");
        }
        for _ in 0..RESET_SPINS {
            if self.read_op(OP_USBSTS) & STS_HALTED != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.write_op(OP_USBINTR, 0);
        self.write_op(OP_FRINDEX, 0);
        self.write_op(OP_CTRLDSSEGMENT, 0);
        self.write_op(OP_PERIODICLISTBASE, 0);
        self.write_op(OP_ASYNCLISTADDR, self.qh as u32);
        self.write_op(OP_CONFIGFLAG, CONFIG_FLAG);
        Ok(())
    }

    fn reset_port(&mut self, port: u8) -> Result<(u8, u32), &'static str> {
        let offset = OP_PORTSC + (port as u64 - 1) * 4;
        let before = self.read_op(offset);
        if before & PORT_CCS == 0 {
            return Err("port has no device");
        }
        // EHCI keeps PR set until software clears it. Assert reset, give the
        // device a settling window, then clear PR; QEMU and real controllers
        // perform the bus reset and set PED when PR is cleared.
        self.write_op(offset, (before & !PORT_CLEAR) | PORT_PR | PORT_CLEAR);
        for _ in 0..300_000 {
            core::hint::spin_loop();
        }
        let held = self.read_op(offset);
        self.write_op(offset, (held & !PORT_CLEAR & !PORT_PR) | PORT_CLEAR);
        let mut after = self.read_op(offset);
        if after & PORT_PR != 0 {
            return Err("port reset bit stuck");
        }
        // Some controllers set PED a little after PR drops.
        let mut spins = 0usize;
        while after & PORT_PED == 0 && spins < PORT_SPINS {
            after = self.read_op(offset);
            spins += 1;
            core::hint::spin_loop();
        }
        if after & PORT_PED == 0 {
            // A full-speed device might stay unenabled on EHCI until a hub
            // transaction; report it as unsupported rather than hanging.
            return Err("port was not enabled after reset");
        }
        // EHCI only enables high-speed devices on its own port; full and low
        // speed devices stay with the companion controller (POWNER=1).
        let speed = 2u8;
        self.write_op(offset, (after & !PORT_PR) | PORT_CLEAR);
        Ok((speed, after))
    }

    /// Run one qTD chain through the async schedule and wait for completion.
    fn submit(
        &mut self,
        endpoint: u8,
        maxp: u16,
        control: bool,
        specs: &[QtdSpec],
        tokens: &mut [u32; 4],
    ) -> Result<(), &'static str> {
        if specs.is_empty() || specs.len() > 4 {
            return Err("bad qTD chain length");
        }
        self.halt();
        let base = cfg_address();
        unsafe {
            ptr::write_bytes(base as *mut u8, 0, 0x400);
        }
        let qh = base + QH_OFFSET;
        let mut first = 0u32;
        let mut index = 0usize;
        while index < specs.len() {
            let spec = specs[index];
            if spec.length > PAGE_BYTES {
                return Err("qTD transfer exceeds one page");
            }
            let qtd = base + QTD_OFFSET + index as u64 * QTD_STRIDE;
            if index == 0 {
                first = qtd as u32;
            }
            let next = if index + 1 < specs.len() {
                (base + QTD_OFFSET + (index + 1) as u64 * QTD_STRIDE) as u32
            } else {
                1
            };
            let mut token = (spec.pid << 8) | QTD_CERR | QTD_ACTIVE;
            if spec.toggle {
                token |= QTD_TOGGLE;
            }
            token |= (spec.length as u32) << QTD_LENGTH_SHIFT;
            mem_write32(qtd, next);
            mem_write32(qtd + 4, 1);
            mem_write32(qtd + 8, token);
            mem_write32(qtd + 12, if spec.length > 0 { spec.buffer as u32 } else { 0 });
            mem_write32(qtd + 16, 0);
            mem_write32(qtd + 20, 0);
            mem_write32(qtd + 24, 0);
            mem_write32(qtd + 28, 0);
            index += 1;
        }
        let speed = self.info.speed;
        let eps = if speed == 2 { 2 } else if speed == 1 { 1 } else { 0 };
        let mut info1 = ((endpoint as u32) << QH_EP_SHIFT)
            | QH_HEAD
            | QH_TOGGLE_FROM_QTD
            | (4 << QH_RL_SHIFT)
            | ((maxp as u32) << QH_MAXP_SHIFT)
            | (eps << QH_EPS_SHIFT);
        info1 |= self.address as u32;
        if control && speed != 2 {
            info1 |= QH_CONTROL_EP;
        }
        let info2 = if speed == 2 { 1 << QH_MULT_SHIFT } else { 0 };
        mem_write32(qh, (qh as u32) | QH_LINK_TYPE_QH);
        mem_write32(qh + 4, info1 | QH_HEAD);
        mem_write32(qh + 8, info2);
        mem_write32(qh + 12, 0);
        mem_write32(qh + 16, first);
        mem_write32(qh + 20, 1);
        mem_write32(qh + 24, 0);
        core::sync::atomic::fence(Ordering::SeqCst);
        self.write_op(OP_ASYNCLISTADDR, self.qh as u32);
        self.write_op(OP_USBCMD, CMD_RUN | CMD_ASYNC);
        let mut done = false;
        let mut spins = 0usize;
        while spins < TRANSFER_SPINS {
            let _ = self.read_op(OP_USBSTS);
            let mut active = false;
            let mut failed = false;
            let mut pos = 0usize;
            while pos < specs.len() {
                let qtd = base + QTD_OFFSET + pos as u64 * QTD_STRIDE;
                let token = mem_read32(qtd + 8);
                tokens[pos] = token;
                if token & QTD_ACTIVE != 0 {
                    active = true;
                }
                if token & QTD_ERRORS != 0 {
                    failed = true;
                }
                pos += 1;
            }
            if failed {
                self.halt();
                return Err("USB transfer halted with an error");
            }
            if !active {
                done = true;
                break;
            }
            spins += 1;
        }
        self.halt();
        if !done {
            return Err("USB transfer timed out");
        }
        Ok(())
    }

    fn control(
        &mut self,
        setup: [u8; 8],
        length: usize,
        data: &mut [u8],
    ) -> Result<usize, &'static str> {
        if length > PAGE_BYTES || (length > 0 && length > data.len()) {
            return Err("control transfer too long");
        }
        let dir_in = setup[0] & 0x80 != 0;
        let Some(mut setup_buffer) = dma::Buffer::acquire() else {
            return Err("no DMA page for setup");
        };
        setup_buffer.zero();
        setup_buffer.as_mut_slice()[0..8].copy_from_slice(&setup);
        let setup_addr = setup_buffer.address();
        let mut data_buffer = if length > 0 {
            match dma::Buffer::acquire() {
                Some(buffer) => Some(buffer),
                None => return Err("no DMA page for control data"),
            }
        } else {
            None
        };
        if let Some(buffer) = data_buffer.as_mut() {
            buffer.zero();
            if !dir_in {
                let copy = length.min(data.len());
                buffer.as_mut_slice()[0..copy].copy_from_slice(&data[..copy]);
            }
        }
        let mut specs = [QtdSpec {
            pid: QTD_PID_OUT,
            toggle: false,
            length: 0,
            buffer: 0,
        }; 3];
        let mut count = 0usize;
        specs[count] = QtdSpec {
            pid: QTD_PID_SETUP,
            toggle: false,
            length: 8,
            buffer: setup_addr,
        };
        count += 1;
        let mut data_index = 0usize;
        if length > 0 {
            data_index = count;
            specs[count] = QtdSpec {
                pid: if dir_in { QTD_PID_IN } else { QTD_PID_OUT },
                toggle: true,
                length,
                buffer: data_buffer.as_ref().map(|b| b.address()).unwrap_or(0),
            };
            count += 1;
        }
        let status_pid = if length > 0 && dir_in {
            QTD_PID_OUT
        } else {
            QTD_PID_IN
        };
        specs[count] = QtdSpec {
            pid: status_pid,
            toggle: true,
            length: 0,
            buffer: 0,
        };
        count += 1;
        let mut tokens = [0u32; 4];
        let maxp = self.maxp_ep0;
        self.submit(0, maxp, true, &specs[..count], &mut tokens)?;
        let mut actual = 0usize;
        if length > 0 {
            let token = tokens[data_index];
            let remaining = ((token >> QTD_LENGTH_SHIFT) & 0x7FFF) as usize;
            actual = length.saturating_sub(remaining);
            if actual > length {
                return Err("control transfer overran");
            }
            if dir_in {
                if let Some(buffer) = data_buffer.as_ref() {
                    let copy = actual.min(data.len());
                    data[..copy].copy_from_slice(&buffer.as_slice()[..copy]);
                }
            }
        }
        Ok(actual)
    }

    fn bulk(&mut self, in_data: bool, toggle: bool, data: &mut [u8]) -> Result<usize, &'static str> {
        let length = data.len();
        if length == 0 || length > PAGE_BYTES {
            return Err("bad bulk length");
        }
        let Some(mut buffer) = dma::Buffer::acquire() else {
            return Err("no DMA page for bulk transfer");
        };
        buffer.zero();
        if !in_data {
            buffer.as_mut_slice()[0..length].copy_from_slice(data);
        }
        let spec = [QtdSpec {
            pid: if in_data { QTD_PID_IN } else { QTD_PID_OUT },
            toggle,
            length,
            buffer: buffer.address(),
        }];
        let (endpoint, maxp) = if in_data {
            (self.info.ep_in, self.in_maxp)
        } else {
            (self.info.ep_out, self.out_maxp)
        };
        let mut tokens = [0u32; 4];
        self.submit(endpoint, maxp, false, &spec, &mut tokens)?;
        let remaining = ((tokens[0] >> QTD_LENGTH_SHIFT) & 0x7FFF) as usize;
        let actual = length.saturating_sub(remaining).min(length);
        if in_data {
            data[..actual].copy_from_slice(&buffer.as_slice()[..actual]);
        }
        Ok(actual)
    }

    fn bot(
        &mut self,
        cb: &[u8],
        in_data: bool,
        data: &mut [u8],
        data_bytes: usize,
    ) -> Result<u32, &'static str> {
        let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
        let exchange = usb_msc::Exchange::new(tag, 0, in_data, data_bytes as u32);
        let cbw = exchange.cbw(cb).map_err(|error| error.as_str())?;
        let mut packet = [0u8; usb_msc::CBW_BYTES];
        packet.copy_from_slice(&cbw);
        let moved = self.bulk(false, false, &mut packet)?;
        if moved != usb_msc::CBW_BYTES {
            return Err("short CBW write");
        }
        if data_bytes > 0 {
            if data_bytes > data.len() {
                return Err("BOT data buffer too small");
            }
            if in_data {
                let moved = self.bulk(true, true, &mut data[..data_bytes])?;
                if moved < data_bytes {
                    return Err("short BOT data read");
                }
            } else {
                let moved = self.bulk(false, true, &mut data[..data_bytes])?;
                if moved != data_bytes {
                    return Err("short BOT data write");
                }
            }
        }
        let mut csw = [0u8; usb_msc::CSW_BYTES];
        let moved = self.bulk(true, true, &mut csw)?;
        if moved != usb_msc::CSW_BYTES {
            return Err("short CSW read");
        }
        let csw_array: [u8; usb_msc::CSW_BYTES] = csw;
        exchange.finish(&csw_array).map_err(|error| error.as_str())
    }

    fn command(&mut self, command: &usb_msc::Command, data: &mut [u8]) -> Result<u32, &'static str> {
        self.bot(
            command.bytes(),
            command.in_data,
            data,
            command.data_bytes as usize,
        )
    }

    fn enumerate(&mut self) -> Result<(), &'static str> {
        // GET_DESCRIPTOR(device), first 8 bytes, at address 0.
        let mut desc = [0u8; 18];
        let setup = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x08, 0x00];
        let got = self.control(setup, 8, &mut desc)?;
        if got < 8 || desc[1] != 1 {
            return Err("device descriptor missing");
        }
        // The early descriptor is sent with the reset default max packet of 64
        // for high speed and 8 for full speed; update from bMaxPacketSize0.
        if self.info.speed == 2 {
            self.maxp_ep0 = 64;
        } else if desc[7] != 0 {
            self.maxp_ep0 = desc[7] as u16;
        }
        // SET_ADDRESS 1. The address changes only after the status stage.
        let setup = [0x00, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
        self.control(setup, 0, &mut [])?;
        self.address = 1;
        // GET_DESCRIPTOR(device), full 18 bytes.
        let setup = [0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x12, 0x00];
        let got = self.control(setup, 18, &mut desc)?;
        if got < 18 || desc[1] != 1 {
            return Err("full device descriptor missing");
        }
        // GET_DESCRIPTOR(configuration), first 9 bytes for wTotalLength.
        let mut header = [0u8; 9];
        let setup = [0x80, 0x06, 0x00, 0x02, 0x00, 0x00, 0x09, 0x00];
        let got = self.control(setup, 9, &mut header)?;
        if got < 9 || header[1] != 2 {
            return Err("configuration descriptor missing");
        }
        let total = u16::from_le_bytes([header[2], header[3]]) as usize;
        if total < 9 || total > 512 {
            return Err("configuration descriptor length out of range");
        }
        let mut config = [0u8; 512];
        let setup = [
            0x80,
            0x06,
            0x00,
            0x02,
            0x00,
            0x00,
            total as u8,
            (total >> 8) as u8,
        ];
        let got = self.control(setup, total, &mut config)?;
        if got < total {
            return Err("short configuration descriptor");
        }
        let config_value = config[5];
        let mut offset = 0usize;
        let mut in_msc = false;
        let mut interface = 0u8;
        let mut ep_in = 0u8;
        let mut ep_out = 0u8;
        let mut in_maxp = 0u16;
        let mut out_maxp = 0u16;
        while offset + 2 <= total {
            let len = config[offset] as usize;
            let kind = config[offset + 1];
            if len < 2 || offset + len > total {
                break;
            }
            if kind == 4 && len >= 9 {
                in_msc = config[offset + 5] == 8
                    && config[offset + 6] == 6
                    && config[offset + 7] == 0x50;
                if in_msc {
                    interface = config[offset + 2];
                }
            } else if kind == 5 && len >= 7 && in_msc {
                let address = config[offset + 2];
                let attributes = config[offset + 3] & 0x3;
                let maxp = u16::from_le_bytes([config[offset + 4], config[offset + 5]]) & 0x7FF;
                if attributes == 0x2 {
                    if address & 0x80 != 0 {
                        ep_in = address & 0x0F;
                        in_maxp = maxp;
                    } else {
                        ep_out = address & 0x0F;
                        out_maxp = maxp;
                    }
                }
            }
            offset += len;
        }
        if ep_in == 0 || ep_out == 0 || in_maxp == 0 || out_maxp == 0 {
            return Err("no bulk mass storage endpoints");
        }
        self.info.interface = interface;
        self.info.ep_in = ep_in;
        self.info.ep_out = ep_out;
        self.in_maxp = in_maxp;
        self.out_maxp = out_maxp;
        let setup = [
            0x00,
            0x09,
            config_value,
            0x00,
            0x00,
            0x00,
            0x00,
            0x00,
        ];
        self.control(setup, 0, &mut [])?;
        // Bulk-Only Mass Storage Reset; a device that stalls is still usable.
        let reset = usb_msc::bot_reset_setup(interface as u16);
        let _ = self.control(reset, 0, &mut []);
        let max_lun = usb_msc::get_max_lun_setup(interface as u16);
        let mut lun = [0u8; 1];
        let _ = self.control(max_lun, 1, &mut lun);
        Ok(())
    }

    fn probe_storage(&mut self) -> Result<u64, &'static str> {
        let mut scratch = [0u8; 64];
        // TEST UNIT READY; ignore a failure while the medium settles.
        let ready = usb_msc::test_unit_ready();
        let _ = self.command(&ready, &mut scratch);
        let inquiry = usb_msc::inquiry(usb_msc::INQUIRY_BYTES as u16);
        let mut inquiry_data = [0u8; usb_msc::INQUIRY_BYTES];
        self.command(&inquiry, &mut inquiry_data)?;
        let capacity_command = usb_msc::read_capacity_10();
        let mut capacity_data = [0u8; usb_msc::CAPACITY_BYTES];
        self.command(&capacity_command, &mut capacity_data)?;
        let capacity = usb_msc::parse_capacity(&capacity_data).ok_or("bad capacity reply")?;
        if capacity.block_bytes != 512 {
            return Err("USB storage block size is not 512");
        }
        let sectors = usb_msc::sector_count(capacity.last_lba, capacity.block_bytes)
            .ok_or("bad sector count")?;
        if let Some(inquiry) = usb_msc::parse_inquiry(&inquiry_data) {
            let vendor = core::str::from_utf8(usb_msc::trimmed(&inquiry.vendor)).unwrap_or("?");
            let product = core::str::from_utf8(usb_msc::trimmed(&inquiry.product)).unwrap_or("?");
            crate::kprintln!(
                "[ usb ] storage     {} {} | port {} | interface {} | bulk IN {} OUT {} | {} sectors x 512 B",
                vendor,
                product,
                self.info.port,
                self.info.interface,
                self.info.ep_in,
                self.info.ep_out,
                sectors
            );
        }
        Ok(sectors)
    }
}

fn find_controller() -> Option<pci::Device> {
    for index in 0..pci::MAX_DEVICES {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class == 0x0C
            && device.subclass == 0x03
            && device.prog_if == 0x20
            && !device.bar_io[0]
            && device.bars[0] != 0
        {
            return Some(device);
        }
    }
    None
}

pub fn init() -> Info {
    let mut state = STATE.lock();
    let mut report = Info {
        error: "",
        ..Info::EMPTY
    };
    let Some(device) = find_controller() else {
        report.error = "no EHCI controller in PCI scan";
        state.info = report;
        return report;
    };
    report.found = true;
    report.bar = device.bars[0];
    if !paging::map_mmio(report.bar, MMIO_BYTES) {
        report.error = "EHCI BAR0 mapping failed";
        state.info = report;
        return report;
    }
    let cap = mmio_read32(report.bar, 0);
    let cap_length = (cap & 0xFF) as u64;
    let ports = ((mmio_read32(report.bar, 4) & 0xF) as u8).min(15);
    report.ports = ports;
    state.info = report;
    state.op = cap_length;
    state.qh = cfg_address() + QH_OFFSET;
    crate::kprintln!(
        "[ ehci ] controller  BAR0={:#x} | version {:#x} | ports {}",
        report.bar,
        cap >> 16,
        ports
    );
    if let Err(error) = state.reset_controller() {
        state.info.error = error;
        crate::kprintln!("[ ehci ] error       {}", error);
        return state.info;
    }
    let mut chosen: Option<(u8, u8)> = None;
    let mut port = 1u8;
    while port <= ports {
        let offset = OP_PORTSC + (port as u64 - 1) * 4;
        let value = state.read_op(offset);
        if value & PORT_CCS != 0 {
            match state.reset_port(port) {
                Ok((speed, _status)) => {
                    crate::kprintln!(
                        "[ ehci ] port {}      reset ok | speed {} | owner {}",
                        port,
                        if speed == 2 {
                            "high"
                        } else if speed == 1 {
                            "low"
                        } else {
                            "full"
                        },
                        if value >> 13 & 1 != 0 { "companion" } else { "ehci" }
                    );
                    if chosen.is_none() && speed != 1 {
                        chosen = Some((port, speed));
                    }
                }
                Err(error) => {
                    crate::kprintln!("[ ehci ] port {}      {}", port, error);
                }
            }
        }
        port += 1;
    }
    let Some((port, speed)) = chosen else {
        let error = "no EHCI mass storage port";
        state.info.error = error;
        crate::kprintln!("[ ehci ] error       {}", error);
        return state.info;
    };
    state.info.port = port;
    state.info.speed = speed;
    state.maxp_ep0 = if speed == 2 { 64 } else { 8 };
    if let Err(error) = state.enumerate() {
        state.info.error = error;
        crate::kprintln!("[ ehci ] error       {}", error);
        return state.info;
    }
    match state.probe_storage() {
        Ok(sectors) => {
            state.info.sectors = sectors;
            state.info.ready = true;
            state.info.error = "ok";
        }
        Err(error) => {
            state.info.error = error;
            crate::kprintln!("[ ehci ] error       {}", error);
        }
    }
    state.info
}

/// Read one 512-byte sector from the USB stick.
pub fn read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    if lba > u32::MAX as u64 {
        return false;
    }
    let mut state = STATE.lock();
    if !state.info.ready {
        return false;
    }
    let Ok(command) = usb_msc::read_10(lba as u32, 1, 512) else {
        return false;
    };
    let mut data = [0u8; 512];
    match state.command(&command, &mut data) {
        Ok(moved) if moved as usize == data.len() => {
            out.copy_from_slice(&data);
            true
        }
        _ => false,
    }
}

/// Write one 512-byte sector to the USB stick.
pub fn write_sector(lba: u64, input: &[u8; 512]) -> bool {
    if lba > u32::MAX as u64 {
        return false;
    }
    let mut state = STATE.lock();
    if !state.info.ready {
        return false;
    }
    let Ok(command) = usb_msc::write_10(lba as u32, 1, 512) else {
        return false;
    };
    let mut data = *input;
    matches!(state.command(&command, &mut data), Ok(moved) if moved as usize == 512)
}

/// Flush the stick's write cache.
pub fn flush_cache() -> bool {
    let mut state = STATE.lock();
    if !state.info.ready {
        return false;
    }
    let command = usb_msc::synchronize_cache_10();
    let mut scratch = [0u8; 64];
    state.command(&command, &mut scratch).is_ok()
}
