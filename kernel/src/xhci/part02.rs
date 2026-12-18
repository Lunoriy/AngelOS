// ------------------------------ controller --------------------------------

/// One transfer event, reduced to what the callers act on.
#[derive(Clone, Copy)]
struct Transfer {
    /// Completion code from the event's status dword.
    code: u32,
    /// Bytes the device did not move. Success is zero.
    residual: u32,
}

/// Disable the controller after a bounded wait expired or the register window
/// could not be mapped. USB is then unavailable, but the machine keeps booting
/// to the login prompt and the shell.
fn disable(ctl: &mut Controller, state: &'static str, error: &'static str) -> Info {
    ctl.ready = false;
    ctl.enumerated = true;
    ctl.halt();
    unsafe {
        INFO.running = false;
    }
    set_state(state);
    fail(error);
    kprintln!("[ xhci ] disabled   controller off; USB is unavailable and the boot continues");
    info()
}

struct Controller {
    base: u64,
    op: u64,
    rt: u64,
    db: u64,
    max_slots: u8,
    ports: u8,
    cmd: Ring,
    /// One endpoint-0 ring per device.
    ep0: [Ring; MAX_DEVICES],
    /// One interrupt IN ring per attached HID device.
    epin: [Ring; MAX_DEVICES],
    /// One bulk IN and one bulk OUT ring per attached storage device.
    msc_in: [Ring; MAX_DEVICES],
    msc_out: [Ring; MAX_DEVICES],
    /// Per-device transport state for the bulk-only transport.
    msc_ready: [bool; MAX_DEVICES],
    msc_tag: [u32; MAX_DEVICES],
    msc_lun: [u8; MAX_DEVICES],
    events: Consumer,
    decoder: Decoder,
    mouse: MouseQueue,
    abs: AbsQueue,
    /// Slot id, endpoint indices, port and kind of every device, by device
    /// index. The index picks the device's context page, rings and pages.
    devices: Table,
    layouts: [ReportLayout; MAX_DEVICES],
    report_bytes: [u16; MAX_DEVICES],
    touch_device: u8,
    touch_frames: [TouchFrame; 4],
    touch_head: u8,
    touch_len: u8,
    armed: [bool; MAX_DEVICES],
    report_index: [u8; MAX_DEVICES],
    armed_report: [u8; MAX_DEVICES],
    /// Device index of the keyboard and of the mouse, `NO_DEVICE` when absent.
    keyboard: u8,
    mouse_device: u8,
    /// True once the boot port scan finished. Port events are handled only
    /// after that, so the scan cannot recurse into a second enumeration.
    scan_done: bool,
    /// True while one port event is being processed. A second change bit stays
    /// set in PORTSC and is picked up by `poll_port_changes` afterwards.
    in_port_handler: bool,
    ready: bool,
    /// True once the root-port scan has run (or the controller was disabled).
    enumerated: bool,
    live: bool,
    mouse_live: bool,
    command_code: u32,
    command_slot: u8,
    /// Last event TRB this driver consumed, for command timeout diagnostics.
    last_event: Trb,
    last_event_index: u16,
    last_event_valid: bool,
}

impl Controller {
    const fn empty() -> Self {
        Controller {
            base: 0,
            op: 0,
            rt: 0,
            db: 0,
            max_slots: 0,
            ports: 0,
            cmd: Ring::new(CMD_TRBS),
            ep0: [Ring::new(EP0_TRBS); MAX_DEVICES],
            epin: [Ring::new(EPIN_TRBS); MAX_DEVICES],
            msc_in: [Ring::new(MSC_TRBS); MAX_DEVICES],
            msc_out: [Ring::new(MSC_TRBS); MAX_DEVICES],
            msc_ready: [false; MAX_DEVICES],
            msc_tag: [0; MAX_DEVICES],
            msc_lun: [0; MAX_DEVICES],
            events: Consumer::new(EVT_TRBS),
            decoder: Decoder::new(),
            mouse: MouseQueue::new(),
            abs: AbsQueue::new(),
            devices: Table::new(),
            layouts: [ReportLayout::EMPTY; MAX_DEVICES],
            report_bytes: [REPORT_BYTES as u16; MAX_DEVICES],
            touch_device: NO_DEVICE,
            touch_frames: [TouchFrame::EMPTY; 4],
            touch_head: 0,
            touch_len: 0,
            armed: [false; MAX_DEVICES],
            report_index: [0; MAX_DEVICES],
            armed_report: [0; MAX_DEVICES],
            keyboard: NO_DEVICE,
            mouse_device: NO_DEVICE,
            scan_done: false,
            in_port_handler: false,
            ready: false,
            enumerated: false,
            live: false,
            mouse_live: false,
            command_code: 0,
            command_slot: 0,
            last_event: Trb::empty(),
            last_event_index: 0,
            last_event_valid: false,
        }
    }

    fn read32(&self, base: u64, offset: u64) -> u32 {
        // SAFETY: `offset` stays inside the register window `init` mapped.
        unsafe { ptr::read_volatile((base + offset) as *const u32) }
    }

    fn write32(&self, base: u64, offset: u64, value: u32) {
        // SAFETY: as `read32`.
        unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
    }

    fn read64(&self, base: u64, offset: u64) -> u64 {
        let low = self.read32(base, offset) as u64;
        let high = self.read32(base, offset + 4) as u64;
        low | (high << 32)
    }

    fn write64(&self, base: u64, offset: u64, value: u64) {
        self.write32(base, offset, value as u32);
        self.write32(base, offset + 4, (value >> 32) as u32);
    }

    fn status(&self) -> u32 {
        self.read32(self.op, USBSTS)
    }

    fn usbcmd(&self) -> u32 {
        self.read32(self.op, USBCMD)
    }

    fn port_offset(&self, port: u8) -> u64 {
        PORT_BASE + (port as u64 - 1) * PORT_STRIDE
    }

    fn doorbell(&self, slot: u8, target: u8) {
        // Doorbell 0 is the host controller; every other index is a device
        // slot. The target is the endpoint's Device Context Index.
        self.write32(self.db, slot as u64 * 4, target as u32);
    }

    /// Wait until `mask` reads as `set` in the register at `offset`. `Some(elapsed
    /// microseconds)` on success; `None` when the deadline passed first.
    fn wait_bits(&self, base: u64, offset: u64, mask: u32, set: bool, micros: u64) -> Option<u64> {
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, micros);
        let ready = wait_until(
            deadline,
            || (self.read32(base, offset) & mask != 0) == set,
            tsc,
        );
        if ready {
            Some(elapsed_us(start))
        } else {
            None
        }
    }

    fn erase_events(&mut self) {
        // Start every event ring scan at the first TRB and clear EHB.
        self.events = Consumer::new(EVT_TRBS);
        self.update_erdp(0);
    }

    fn update_erdp(&self, index: u16) {
        let address = page_address(ptr::addr_of_mut!(EVT_RING)) + index as u64 * 16;
        // EHB clears the Event Handler Busy bit and acknowledges everything the
        // controller wrote below the new dequeue pointer.
        self.write64(self.rt, ERDP, address | ERDP_EHB as u64);
    }

    fn poll_event(&mut self) -> Option<Trb> {
        let (index, cycle) = self.events.slot();
        let trb = read_trb(page_address(ptr::addr_of_mut!(EVT_RING)), index);
        if !event_trb_ready(trb.control, cycle) {
            return None;
        }
        self.events.advance();
        let (next, _) = self.events.slot();
        self.last_event = trb;
        self.last_event_index = index;
        self.last_event_valid = true;
        self.update_erdp(next);
        Some(trb)
    }

    /// Push one TRB on the endpoint-0 ring of `device`. The ring and the slot
    /// both belong to that device, so a stick and the keyboard can never move
    /// each other's producer state.
    fn queue_ep0(&mut self, device: usize, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        push_trb(
            device_page(ptr::addr_of_mut!(EP0_RING), index),
            &mut self.ep0[index],
            trb,
        );
    }

    /// Push one TRB on the interrupt IN ring of `device`. The ring and report
    /// pages belong to that device, so two devices never share a dequeue state.
    fn queue_report(&mut self, device: usize, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        push_trb(
            device_page(ptr::addr_of_mut!(EPIN_RING), index),
            &mut self.epin[index],
            trb,
        );
    }

    /// Push one TRB on the bulk IN or bulk OUT ring of `device`. The two
    /// directions have separate rings and separate producers, so a command
    /// cannot overtake its own status stage.
    fn queue_bulk(&mut self, device: usize, dir_in: bool, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        if dir_in {
            push_trb(
                device_page(ptr::addr_of_mut!(MSC_IN_RING), index),
                &mut self.msc_in[index],
                trb,
            );
        } else {
            push_trb(
                device_page(ptr::addr_of_mut!(MSC_OUT_RING), index),
                &mut self.msc_out[index],
                trb,
            );
        }
    }

    fn command(&mut self, trb: Trb) -> Result<(u32, u8), &'static str> {
        let command_ring = page_address(ptr::addr_of_mut!(CMD_RING));
        let (trb_index, _) = self.cmd.slot();
        let trb_address = command_ring + trb_index as u64 * 16;
        let kind = trb_type(&trb);
        push_trb(command_ring, &mut self.cmd, trb);
        // Doorbell 0 targets the host controller command ring.
        self.doorbell(0, 0);
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, CMD_TIMEOUT_US);
        loop {
            while let Some(event) = self.poll_event() {
                if let Some((code, slot)) = command_completion(event.status, event.control) {
                    return Ok((code, slot));
                }
                match trb_type(&event) {
                    EVT_COMMAND => {
                        let code = event.status >> 24;
                        let slot = (event.control >> 24) as u8;
                        return Ok((code, slot));
                    }
                    EVT_TRANSFER => {
                        // Reset and address device can retire an old transfer.
                        continue;
                    }
                    EVT_PORT_STATUS => {
                        self.port_event(&event);
                        continue;
                    }
                    _ => continue,
                }
            }
            if deadline.reached(tsc()) {
                kprintln!(
                    "[ xhci ] cmd timeout {} (type {}) | ring {:#x} | TRB {:#x} | doorbell0 0x0 | db {:#x} | CRCR {:#x}",
                    command_name(kind),
                    kind,
                    command_ring,
                    trb_address,
                    self.db,
                    self.read64(self.op, CRCR)
                );
                if self.last_event_valid {
                    kprintln!(
                        "[ xhci ] last event  index {} | param {:#x} | status {:#x} | control {:#x} | type {} | code {}",
                        self.last_event_index,
                        self.last_event.param,
                        self.last_event.status,
                        self.last_event.control,
                        trb_type(&self.last_event),
                        self.last_event.status >> 24
                    );
                } else {
                    kprintln!("[ xhci ] last event  none consumed since reset");
                }
                return Err("no Command Completion event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// Stop the controller and wait a bounded time for USBSTS.HCH. A timeout
    /// leaves the boot alive; `disable` still marks the driver unavailable.
    fn halt(&mut self) {
        if self.op == 0 || self.status() & USBSTS_HCH != 0 {
            return;
        }
        let command = self.usbcmd();
        self.write32(self.op, USBCMD, command & !USBCMD_RS);
        match self.wait_bits(self.op, USBSTS, USBSTS_HCH, true, RESET_TIMEOUT_US) {
            Some(elapsed) => kprintln!(
                "[ xhci ] halt        USBCMD.RS=0 | HCH=1 after {} us | USBSTS {:#x}",
                elapsed,
                self.status()
            ),
            None => kprintln!(
                "[ xhci ] halt        USBCMD.RS=0 but USBSTS.HCH stayed 0 | USBSTS {:#x}",
                self.status()
            ),
        }
    }

    /// Wait for the transfer event of endpoint `dci` in `slot`. Port events
    /// that arrive in the meantime are handled at once, so a port that reports
    /// its device gone ends the wait with an error instead of letting it run
    /// into the deadline. The completion code is reported unchanged: a stall, a
    /// short packet and a bare failure all look different to the caller.
    fn wait_transfer(&mut self, slot: u8, dci: u8, micros: u64) -> Result<Transfer, &'static str> {
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, micros);
        loop {
            while let Some(event) = self.poll_event() {
                match trb_type(&event) {
                    EVT_TRANSFER => {
                        // A Transfer Event names its slot id in bits 31:24 and
                        // its endpoint id in bits 20:16 of the control dword.
                        if trb_event_endpoint(&event) != dci || trb_event_slot(&event) != slot {
                            continue;
                        }
                        return Ok(Transfer {
                            code: event.status >> 24,
                            residual: event.status & 0x00FF_FFFF,
                        });
                    }
                    EVT_COMMAND => {
                        self.command_code = event.status >> 24;
                        self.command_slot = (event.control >> 24) as u8;
                        continue;
                    }
                    EVT_PORT_STATUS => {
                        self.port_event(&event);
                        continue;
                    }
                    _ => continue,
                }
            }
            if slot == 0 || slot_target(&self.devices, slot).is_none() {
                return Err("the device was removed");
            }
            if deadline.reached(tsc()) {
                return Err("no Transfer Event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// A port status change event. The port number is in the event parameter;
    /// the change bits are handled only after the boot scan finished.
    fn port_event(&mut self, event: &Trb) {
        let port = event_port(event.param);
        self.handle_port(port);
    }

    /// Read `PORTSC` for one port and act on its connect change bit.
    fn handle_port(&mut self, port: u8) {
        if !self.scan_done || self.in_port_handler || port == 0 || port > self.ports {
            return;
        }
        let offset = self.port_offset(port);
        let status = self.read32(self.op, offset);
        if status & PORTSC_CSC == 0 {
            return;
        }
        self.in_port_handler = true;
        self.process_port_status(port, status);
        self.in_port_handler = false;
        self.poll_port_changes();
    }

    /// Scan every root port for a change bit still set. A connect event that
    /// arrived while another port was being configured was left unacknowledged
    /// and is handled here.
    fn poll_port_changes(&mut self) {
        if !self.scan_done || self.in_port_handler || !self.ready {
            return;
        }
        self.in_port_handler = true;
        let mut port = 1u8;
        while port <= self.ports {
            let status = self.read32(self.op, self.port_offset(port));
            if status & PORTSC_CSC != 0 {
                self.process_port_status(port, status);
            }
            port += 1;
        }
        self.in_port_handler = false;
    }

    /// Acknowledge the port change bits and run at most one connect or
    /// disconnect. Other change bits are acknowledged without a device action.
    fn process_port_status(&mut self, port: u8, status: u32) {
        let offset = self.port_offset(port);
        self.write32(
            self.op,
            offset,
            (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
        );
        match port_action(port, status) {
            PortAction::Ignore => {}
            PortAction::Connect(port) => self.connect_port(port),
            PortAction::Disconnect(port) => self.disconnect_port(port),
        }
    }

    /// A connect event: reset, Enable Slot, Address Device, descriptors and
    /// configuration run for this one port only. A busy port is refused before
    /// anything is reset. After the boot scan a HID device gets its interrupt
    /// endpoint armed; a storage device never does.
    fn connect_port(&mut self, port: u8) {
        let device = match plan_connect(&mut self.devices, port) {
            ConnectPlan::Attach(device) => device,
            ConnectPlan::RefusedBusy => {
                kprintln!(
                    "[ xhci ] hotplug   port {} connect refused | port already busy",
                    port
                );
                return;
            }
            ConnectPlan::RefusedFull => {
                fail("more USB devices than this driver tracks (MAX_DEVICES)");
                return;
            }
        };
        let index = device.min(MAX_DEVICES - 1);
        self.armed[index] = false;
        self.msc_ready[index] = false;
        self.msc_tag[index] = 0;
        self.msc_lun[index] = 0;
        self.report_index[index] = 0;
        self.armed_report[index] = 0;
        self.layouts[index] = ReportLayout::EMPTY;
        self.report_bytes[index] = REPORT_BYTES as u16;
        // SAFETY: single-threaded polling path. A stale removed-stick record
        // from the previous owner of this index must not survive the new device.
        unsafe {
            if STORAGE[index].present && !STORAGE[index].ready {
                STORAGE[index] = StorageInfo::EMPTY;
            }
        }
        match attach_port(self, port) {
            Ok(Some(attachment)) => {
                let entry = self.devices.get(attachment.device).copied();
                let slot = entry.map(|entry| entry.slot).unwrap_or(0);
                kprintln!(
                    "[ xhci ] hotplug   port {} connected | slot {} | {}",
                    port,
                    slot,
                    attachment.kind.name()
                );
                if arm_after_connect(attachment.kind, self.scan_done) {
                    arm_endpoint(self, attachment.device);
                }
                self.refresh_kinds();
            }
            Ok(None) => {
                kprintln!(
                    "[ xhci ] hotplug   port {} connected | unsupported class",
                    port
                );
            }
            Err(error) => {
                kprintln!("[ xhci ] hotplug   port {} connect failed | {}", port, error);
                fail(error);
            }
        }
    }

    /// Recompute the keyboard and mouse selectors and the INFO summary flags
    /// after a connect or disconnect.
    fn refresh_kinds(&mut self) {
        self.keyboard = match self.devices.first_of(Kind::Keyboard) {
            Some(index) => index as u8,
            None => NO_DEVICE,
        };
        self.mouse_device = match self.devices.first_of(Kind::Mouse) {
            Some(index) => index as u8,
            None => NO_DEVICE,
        };
        // SAFETY: single-threaded polling path.
        unsafe {
            INFO.keyboard = self.keyboard != NO_DEVICE;
            INFO.mouse = self.mouse_device != NO_DEVICE;
        }
    }

    /// A disconnect event: mark only the device on this port gone, release its
    /// slot on the controller and drop its endpoint state. Other devices keep
    /// their entries, slots and endpoints.
    fn disconnect_port(&mut self, port: u8) {
        let mut slots = [0u8; MAX_DEVICES];
        let mut device = 0usize;
        while device < MAX_DEVICES {
            if let Some(entry) = self.devices.get(device) {
                if entry.attached && entry.port == port {
                    slots[device] = entry.slot;
                }
            }
            device += 1;
        }
        let removed = plan_disconnect(&mut self.devices, port);
        if removed.count == 0 {
            return;
        }
        let mut index = 0usize;
        while index < removed.count {
            let device = removed.devices[index] as usize;
            let slot = slots[device.min(MAX_DEVICES - 1)];
            if slot != 0 {
                if let Err(error) = self.disable_slot(slot) {
                    kprintln!("[ xhci ] hotplug   slot {} disable failed | {}", slot, error);
                }
            }
            self.armed[device] = false;
            self.msc_ready[device] = false;
            self.msc_tag[device] = 0;
            self.msc_lun[device] = 0;
            self.report_index[device] = 0;
            self.armed_report[device] = 0;
            self.layouts[device.min(MAX_DEVICES - 1)] = ReportLayout::EMPTY;
            self.report_bytes[device.min(MAX_DEVICES - 1)] = REPORT_BYTES as u16;
            if self.touch_device == device as u8 {
                self.touch_device = NO_DEVICE;
                self.touch_head = 0;
                self.touch_len = 0;
            }
            let kind = self
                .devices
                .get(device)
                .map(|entry| entry.kind)
                .unwrap_or(Kind::Pending);
            if self.keyboard == device as u8 {
                self.keyboard = NO_DEVICE;
                self.live = false;
                self.decoder = Decoder::new();
                unsafe {
                    INFO.live = false;
                }
            }
            if self.mouse_device == device as u8 {
                self.mouse_device = NO_DEVICE;
                self.mouse_live = false;
                self.mouse = MouseQueue::new();
                unsafe {
                    INFO.mouse_live = false;
                }
            }
            // The storage record keeps what was learned about the stick, so
            // `usb` and `usbdev` can still show which stick was removed.
            // SAFETY: single-threaded polling path.
            unsafe {
                let record = &mut STORAGE[device.min(MAX_DEVICES - 1)];
                if record.present {
                    record.ready = false;
                    record.slot = 0;
                    record.state = "gone";
                    record.error = "the device was removed";
                }
            }
            kprintln!(
                "[ xhci ] hotplug   port {} disconnected | slot {} | {} gone",
                port,
                slot,
                kind.name()
            );
            index += 1;
        }
        self.refresh_kinds();
    }

    /// Tell the controller to release one slot. The Disable Slot command is
    /// bounded like every other command; its completion loop drops any old
    /// transfer events of the slot that is going away.
    fn disable_slot(&mut self, slot: u8) -> Result<(), &'static str> {
        let (code, _) = self.command(Trb {
            param: 0,
            status: 0,
            control: (TRB_DISABLE_SLOT << TRB_TYPE_SHIFT) | ((slot as u32) << 24),
        })?;
        if code != CC_SUCCESS {
            return Err("Disable Slot failed");
        }
        Ok(())
    }

    /// One control transfer on the endpoint-0 ring of `device`. `data` is a
    /// physical address in the driver's own BSS page; `length` is the number of
    /// bytes to move.
    fn control(
        &mut self,
        device: usize,
        setup: [u8; 8],
        data: u64,
        length: usize,
        dir_in: bool,
    ) -> Result<u32, &'static str> {
        let slot = self.devices.slot(device);
        if slot == 0 {
            return Err("no addressed device");
        }
        let word = u64::from_le_bytes([
            setup[0], setup[1], setup[2], setup[3], setup[4], setup[5], setup[6], setup[7],
        ]);
        let transfer_type = if length == 0 {
            0
        } else if dir_in {
            2
        } else {
            3
        };
        let setup_trb = Trb {
            param: word,
            status: 8,
            control: TRB_IDT
                | ((transfer_type as u32) << 17)
                | ((dir_in as u32) << 16)
                | (TRB_SETUP << TRB_TYPE_SHIFT),
        };
        self.queue_ep0(device, setup_trb);

        if length > 0 {
            let data_trb = Trb {
                param: data,
                status: length as u32,
                control: TRB_IOC | ((dir_in as u32) << 16) | (TRB_DATA << TRB_TYPE_SHIFT),
            };
            self.queue_ep0(device, data_trb);
        }

        // The status stage runs in the opposite direction of the data stage.
        let status_in = length == 0 || !dir_in;
        let status_trb = Trb {
            param: 0,
            status: 0,
            control: TRB_IOC | ((status_in as u32) << 16) | (TRB_STATUS << TRB_TYPE_SHIFT),
        };
        self.queue_ep0(device, status_trb);
        self.doorbell(slot, EP0_DCI);

        let transfer = self.wait_transfer(slot, EP0_DCI, TRANSFER_TIMEOUT_US)?;
        if transfer.code != CC_SUCCESS && transfer.code != CC_SHORT_PACKET {
            return Err("control transfer completed with an error");
        }
        Ok(length.saturating_sub(transfer.residual as usize) as u32)
    }

    fn get_descriptor(
        &mut self,
        device: usize,
        kind: u8,
        length: usize,
    ) -> Result<usize, &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x80; // device to host, standard, device
        setup[1] = 0x06; // GET_DESCRIPTOR
        setup[2] = 0x00; // descriptor index 0
        setup[3] = kind;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        let moved = self.control(
            device,
            setup,
            page_address(ptr::addr_of_mut!(DATA)),
            length,
            true,
        )?;
        Ok(moved as usize)
    }

    /// Read the HID report descriptor of an interface (GET_DESCRIPTOR,
    /// type 0x22) into the shared descriptor page. Returns the bytes moved.
    fn get_report_descriptor(
        &mut self,
        device: usize,
        interface: u8,
        length: usize,
    ) -> Result<usize, &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x81; // device to host, standard, interface
        setup[1] = 0x06; // GET_DESCRIPTOR
        setup[2] = 0x00;
        setup[3] = 0x22; // HID report
        setup[4] = interface;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        let moved = self.control(
            device,
            setup,
            page_address(ptr::addr_of_mut!(DATA)),
            length,
            true,
        )?;
        Ok(moved as usize)
    }

    fn push_touch(&mut self, frame: TouchFrame) {
        if self.touch_len as usize >= self.touch_frames.len() {
            return;
        }
        let tail = (self.touch_head as usize + self.touch_len as usize) % self.touch_frames.len();
        self.touch_frames[tail] = frame;
        self.touch_len += 1;
    }

    fn pop_touch(&mut self) -> Option<TouchFrame> {
        if self.touch_len == 0 {
            return None;
        }
        let frame = self.touch_frames[self.touch_head as usize];
        self.touch_head = (self.touch_head + 1) % self.touch_frames.len() as u8;
        self.touch_len -= 1;
        Some(frame)
    }

    fn request(
        &mut self,
        device: usize,
        request: u8,
        value: u16,
        index: u16,
        length: usize,
    ) -> Result<(), &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x00; // host to device, standard, device
        setup[1] = request;
        setup[2] = (value & 0xFF) as u8;
        setup[3] = (value >> 8) as u8;
        setup[4] = (index & 0xFF) as u8;
        setup[5] = (index >> 8) as u8;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        self.control(device, setup, 0, length, false)?;
        Ok(())
    }

    fn class_request(
        &mut self,
        device: usize,
        request: u8,
        value: u16,
        index: u16,
    ) -> Result<(), &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x21; // host to device, class, interface
        setup[1] = request;
        setup[2] = (value & 0xFF) as u8;
        setup[3] = (value >> 8) as u8;
        setup[4] = (index & 0xFF) as u8;
        setup[5] = (index >> 8) as u8;
        self.control(device, setup, 0, 0, false)?;
        Ok(())
    }

    /// One control transfer on the stick's endpoint 0. The data stage uses that
    /// device's mass-storage data page, which is large enough for every reply
    /// this driver asks for.
    fn msc_control(
        &mut self,
        device: usize,
        setup: [u8; 8],
        length: usize,
        dir_in: bool,
    ) -> Result<u32, &'static str> {
        let data = device_page(ptr::addr_of_mut!(MSC_DATA), device);
        self.control(device, setup, data, length, dir_in)
    }

    /// One bulk transfer on the IN or OUT ring of `device`. A stall and a
    /// timeout come back as an outcome, not as a panic or a wait without end.
    fn msc_bulk(
        &mut self,
        device: usize,
        dir_in: bool,
        address: u64,
        length: usize,
        micros: u64,
    ) -> Link {
        let slot = self.devices.slot(device);
        let dci = match self.devices.get(device) {
            Some(entry) => {
                if dir_in {
                    entry.dci
                } else {
                    entry.dci_out
                }
            }
            None => 0,
        };
        if slot == 0 || dci == 0 || length == 0 {
            return Link::Failed;
        }
        self.queue_bulk(
            device,
            dir_in,
            Trb {
                param: address,
                status: length as u32,
                control: TRB_IOC
                    | ((dir_in as u32) << 16)
                    | (TRB_NORMAL << TRB_TYPE_SHIFT),
            },
        );
        self.doorbell(slot, dci);
        let Ok(transfer) = self.wait_transfer(slot, dci, micros) else {
            return if self.devices.attached(device) {
                Link::Timeout
            } else {
                Link::Failed
            };
        };
        let moved = length.saturating_sub(transfer.residual as usize) as u32;
        usb_msc::link_from_completion(Some(transfer.code), moved)
    }

    /// Recover from a halted bulk endpoint: clear both halts, then reset the
    /// bulk-only transport. Every request is bounded; a device that does not
    /// answer costs a log line and the failed command. A removed device is not
    /// reset: there is nothing left to talk to.
    fn msc_recover(&mut self, device: usize) {
        let Some(entry) = self.devices.get(device).copied() else {
            return;
        };
        if !entry.attached {
            return;
        }
        if entry.in_address != 0 {
            if let Err(error) =
                self.msc_control(device, usb_msc::clear_halt_setup(entry.in_address), 0, false)
            {
                kprintln!("[ xhci ] storage     clear halt failed: {}", error);
            }
        }
        if entry.out_address != 0 {
            if let Err(error) =
                self.msc_control(device, usb_msc::clear_halt_setup(entry.out_address), 0, false)
            {
                kprintln!("[ xhci ] storage     clear halt failed: {}", error);
            }
        }
        if let Err(error) = self.msc_control(
            device,
            usb_msc::bot_reset_setup(entry.interface as u16),
            0,
            false,
        ) {
            kprintln!("[ xhci ] storage     bulk-only reset failed: {}", error);
        }
    }

    /// Run one SCSI command through the bulk-only transport of `device` and
    /// return how many data bytes the device moved. The CBW goes out first,
    /// then the data stage when the command has one, then the CSW;
    /// `usb_msc::Exchange` builds the CBW, checks the data stage and checks the
    /// CSW, so every error path is decided in one place. A data stage that
    /// succeeded is copied into `out`.
    fn msc_command(
        &mut self,
        device: usize,
        command: usb_msc::Command,
        out: &mut [u8],
    ) -> Result<usize, usb_msc::Error> {
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }
        if !self.msc_ready[device.min(MAX_DEVICES - 1)] {
            return Err(usb_msc::Error::Io);
        }
        if command.data_bytes > usb_msc::MAX_TRANSFER_BYTES {
            return Err(usb_msc::Error::Range);
        }
        if command.data_bytes > 0 && out.len() < command.data_bytes as usize {
            return Err(usb_msc::Error::Range);
        }
        let lun = self.msc_lun[device.min(MAX_DEVICES - 1)];
        let tag = self.msc_tag[device.min(MAX_DEVICES - 1)].wrapping_add(1).max(1);
        self.msc_tag[device.min(MAX_DEVICES - 1)] = tag;
        let exchange = Exchange::new(tag, lun, command.in_data, command.data_bytes);
        let cbw = exchange.cbw(command.bytes())?;
        let packet = device_page(ptr::addr_of_mut!(MSC_PACKET), device);
        // SAFETY: the packet page is driver-owned BSS, and 31 bytes fit before
        // the CSW slot at CSW_OFFSET.
        unsafe {
            ptr::copy_nonoverlapping(cbw.as_ptr(), packet as *mut u8, cbw.len());
        }
        match self.msc_bulk(device, false, packet, cbw.len(), MSC_TIMEOUT_US) {
            Link::Complete => {}
            Link::Timeout => return Err(usb_msc::Error::Timeout),
            Link::Stall => {
                self.msc_recover(device);
                return Err(usb_msc::Error::Stall);
            }
            _ => {
                return Err(if self.devices.attached(device) {
                    usb_msc::Error::Io
                } else {
                    usb_msc::Error::Removed
                })
            }
        }
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }

        if command.data_bytes > 0 {
            let data = device_page(ptr::addr_of_mut!(MSC_DATA), device);
            if !command.in_data {
                // The OUT payload must be in the device's DMA page before the
                // transfer TRB and doorbell make it visible to the controller.
                unsafe {
                    for (index, byte) in out[..command.data_bytes as usize].iter().enumerate() {
                        ptr::write_volatile((data + index as u64) as *mut u8, *byte);
                    }
                }
            }
            let link = self.msc_bulk(
                device,
                command.in_data,
                data,
                command.data_bytes as usize,
                MSC_TIMEOUT_US,
            );
            if let Err(error) = exchange.data(link) {
                // A stick that left its port between two stages is reported as
                // removed, not as a transfer failure.
                if !self.devices.attached(device) {
                    return Err(usb_msc::Error::Removed);
                }
                if error == usb_msc::Error::Stall {
                    self.msc_recover(device);
                }
                return Err(error);
            }
            if !self.devices.attached(device) {
                return Err(usb_msc::Error::Removed);
            }
            if command.in_data {
                let moved = (command.data_bytes as usize).min(out.len());
                // SAFETY: the controller wrote `moved` bytes into this device's
                // data page, and the loop stays inside that page.
                unsafe {
                    let mut index = 0usize;
                    while index < moved {
                        out[index] = ptr::read_volatile((data + index as u64) as *const u8);
                        index += 1;
                    }
                }
            }
        }

        let csw_address = packet + usb_msc::CSW_OFFSET as u64;
        match self.msc_bulk(device, true, csw_address, usb_msc::CSW_BYTES, MSC_TIMEOUT_US) {
            Link::Complete => {}
            Link::Timeout => return Err(usb_msc::Error::Timeout),
            Link::Stall => {
                self.msc_recover(device);
                return Err(usb_msc::Error::Stall);
            }
            Link::Short { moved } => {
                return Err(usb_msc::Error::ShortRead {
                    expected: usb_msc::CSW_BYTES as u32,
                    moved,
                })
            }
            Link::Failed => {
                return Err(if self.devices.attached(device) {
                    usb_msc::Error::Io
                } else {
                    usb_msc::Error::Removed
                })
            }
        }
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }
        let mut csw = [0u8; usb_msc::CSW_BYTES];
        // SAFETY: the controller wrote the CSW into the packet page and the
        // loop stays inside the array.
        unsafe {
            let mut index = 0usize;
            while index < csw.len() {
                csw[index] = ptr::read_volatile((csw_address + index as u64) as *const u8);
                index += 1;
            }
        }
        let moved = exchange.finish(&csw)?;
        Ok(moved as usize)
    }
}

