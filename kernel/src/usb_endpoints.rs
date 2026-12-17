//! ANGEL USB ENDPOINTS — the per-device endpoint table of the xHCI driver.
//!
//! The controller keeps one entry per attached device. The entry index is the
//! device index: it picks the device context page, the endpoint-0 ring, the
//! report page and the bulk rings, so two devices never share producer state.
//! Storage devices get their own bulk IN and bulk OUT device context indices in
//! the same table; a Transfer Event is matched to its device by slot id and
//! endpoint id, and both have to match.
//!
//! This file needs no controller, so `tests/usb_storage.rs` compiles it into a
//! host binary unchanged.

/// Devices the driver can track at once: one keyboard, one mouse and up to two
/// sticks, or any mix that fits.
pub const MAX_DEVICES: usize = 4;
/// "No device" in a field that holds a device index.
pub const NO_DEVICE: u8 = 0xFF;

/// What a device on a root port turned out to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Claimed, descriptors not read yet. Never armed.
    Pending,
    Keyboard,
    Mouse,
    Report,
    Storage,
}

impl Kind {
    /// True when the device has an interrupt IN endpoint that has to be armed
    /// after the port scan. A storage device has none: its bulk rings are only
    /// used while one command is in flight.
    pub const fn arms_interrupt(self) -> bool {
        matches!(self, Kind::Keyboard | Kind::Mouse | Kind::Report)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Kind::Pending => "pending",
            Kind::Keyboard => "keyboard",
            Kind::Mouse => "mouse",
            Kind::Report => "report",
            Kind::Storage => "storage",
        }
    }
}

/// One device's endpoint state.
#[derive(Clone, Copy)]
pub struct Endpoints {
    /// The entry holds a device that is, or was, attached.
    pub used: bool,
    /// False after the port reported the device gone.
    pub attached: bool,
    pub kind: Kind,
    pub port: u8,
    /// Slot id Enable Slot returned. Zero while the slot is gone.
    pub slot: u8,
    /// Device Context Index of the interrupt IN endpoint (HID) or of the bulk
    /// IN endpoint (storage). Zero while none is configured.
    pub dci: u8,
    /// Device Context Index of the bulk OUT endpoint. Storage only.
    pub dci_out: u8,
    /// Bulk endpoint addresses, e.g. 0x81 and 0x02. Storage only.
    pub in_address: u8,
    pub out_address: u8,
    /// Mass-storage interface number. Storage only.
    pub interface: u8,
}

impl Endpoints {
    const EMPTY: Endpoints = Endpoints {
        used: false,
        attached: false,
        kind: Kind::Pending,
        port: 0,
        slot: 0,
        dci: 0,
        dci_out: 0,
        in_address: 0,
        out_address: 0,
        interface: 0,
    };
}

/// A short list of device indexes in table order.
#[derive(Clone, Copy)]
pub struct Listed {
    pub devices: [u8; MAX_DEVICES],
    pub count: usize,
}

impl Listed {
    const EMPTY: Listed = Listed {
        devices: [NO_DEVICE; MAX_DEVICES],
        count: 0,
    };

    fn push(&mut self, device: usize) {
        if self.count < MAX_DEVICES {
            self.devices[self.count] = device as u8;
            self.count += 1;
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.devices[..self.count]
    }
}

/// The per-device table of one controller.
pub struct Table {
    entries: [Endpoints; MAX_DEVICES],
}

impl Table {
    pub const fn new() -> Self {
        Table {
            entries: [Endpoints::EMPTY; MAX_DEVICES],
        }
    }

    /// Claim the next free entry for a device on `port`. A detached entry is
    /// free again, so a connect after a disconnect reuses its device index and
    /// slot without touching the entries still attached. `None` when the table
    /// is full.
    pub fn claim(&mut self, port: u8) -> Option<usize> {
        let mut device = 0usize;
        while device < MAX_DEVICES {
            if !self.entries[device].used || !self.entries[device].attached {
                self.entries[device] = Endpoints {
                    used: true,
                    attached: true,
                    port,
                    ..Endpoints::EMPTY
                };
                return Some(device);
            }
            device += 1;
        }
        None
    }

    /// True when an attached device already owns `port`. A connect event on a
    /// busy port is refused; a detached entry does not keep the port busy.
    pub fn port_busy(&self, port: u8) -> bool {
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &self.entries[device];
            if entry.used && entry.attached && entry.port == port {
                return true;
            }
            device += 1;
        }
        false
    }

    /// Give an entry back. Used for a device this driver does not serve, so its
    /// entry does not count against the table for the rest of the port scan.
    pub fn release(&mut self, device: usize) {
        if device < MAX_DEVICES {
            self.entries[device] = Endpoints::EMPTY;
        }
    }

    pub fn set_kind(&mut self, device: usize, kind: Kind) {
        if device < MAX_DEVICES {
            self.entries[device].kind = kind;
        }
    }

    pub fn set_slot(&mut self, device: usize, slot: u8) {
        if device < MAX_DEVICES {
            self.entries[device].slot = slot;
        }
    }

    /// Record the interrupt IN endpoint of a HID device.
    pub fn set_interrupt(&mut self, device: usize, dci: u8) {
        if device < MAX_DEVICES {
            self.entries[device].dci = dci;
            self.entries[device].dci_out = 0;
        }
    }

    /// Record the bulk pair of a mass-storage device.
    pub fn set_bulk(
        &mut self,
        device: usize,
        dci_in: u8,
        dci_out: u8,
        in_address: u8,
        out_address: u8,
        interface: u8,
    ) {
        if device < MAX_DEVICES {
            let entry = &mut self.entries[device];
            entry.dci = dci_in;
            entry.dci_out = dci_out;
            entry.in_address = in_address;
            entry.out_address = out_address;
            entry.interface = interface;
        }
    }

    pub fn get(&self, device: usize) -> Option<&Endpoints> {
        self.entries.get(device).filter(|entry| entry.used)
    }

    /// Slot id of `device`, or zero when it is not addressed.
    pub fn slot(&self, device: usize) -> u8 {
        match self.get(device) {
            Some(entry) if entry.attached => entry.slot,
            _ => 0,
        }
    }

    pub fn attached(&self, device: usize) -> bool {
        match self.get(device) {
            Some(entry) => entry.attached && entry.slot != 0,
            None => false,
        }
    }

    /// The device index that owns endpoint `dci` in `slot`. Slot id and
    /// endpoint id both have to match: a keyboard and a stick normally use the
    /// same endpoint number in different slots.
    pub fn find(&self, slot: u8, dci: u8) -> Option<usize> {
        if slot == 0 {
            return None;
        }
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &self.entries[device];
            if entry.used
                && entry.attached
                && entry.slot == slot
                && ((entry.dci != 0 && entry.dci == dci)
                    || (entry.dci_out != 0 && entry.dci_out == dci))
            {
                return Some(device);
            }
            device += 1;
        }
        None
    }

    /// The device index for `slot`, whichever endpoint the event named.
    pub fn find_slot(&self, slot: u8) -> Option<usize> {
        if slot == 0 {
            return None;
        }
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &self.entries[device];
            if entry.used && entry.attached && entry.slot == slot {
                return Some(device);
            }
            device += 1;
        }
        None
    }

    /// Mark every device on `port` as gone: its slot and its endpoints are no
    /// longer valid. The entry keeps the port and the kind so the shell can
    /// still say what was removed.
    pub fn detach_port(&mut self, port: u8) -> Listed {
        let mut list = Listed::EMPTY;
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &mut self.entries[device];
            if entry.used && entry.attached && entry.port == port {
                entry.attached = false;
                entry.slot = 0;
                entry.dci = 0;
                entry.dci_out = 0;
                entry.in_address = 0;
                entry.out_address = 0;
                entry.interface = 0;
                list.push(device);
            }
            device += 1;
        }
        list
    }

    /// The devices whose interrupt endpoint has to be armed after the port scan,
    /// in scan order. A storage device is not in this list: it has no interrupt
    /// endpoint, and arming a HID endpoint early would let its events arrive
    /// while the transport is waiting for a bulk transfer.
    pub fn to_arm(&self) -> Listed {
        let mut list = Listed::EMPTY;
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &self.entries[device];
            if entry.used
                && entry.attached
                && entry.kind.arms_interrupt()
                && entry.slot != 0
                && entry.dci != 0
            {
                list.push(device);
            }
            device += 1;
        }
        list
    }

    /// The first still-attached device of `kind`.
    pub fn first_of(&self, kind: Kind) -> Option<usize> {
        let mut device = 0usize;
        while device < MAX_DEVICES {
            let entry = &self.entries[device];
            if entry.used && entry.attached && entry.kind == kind {
                return Some(device);
            }
            device += 1;
        }
        None
    }
}
