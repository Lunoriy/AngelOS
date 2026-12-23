// --------------------------------- init -----------------------------------

/// Bring up the first xHCI controller and every device on its root ports.
/// Every outcome, including "no controller", is printed here so `main.rs` only
/// makes the call.
pub fn init() -> Info {
    let device = match find_controller() {
        Some(device) => device,
        None => {
            set_state("no controller");
            fail("no xHCI function (class 0x0C/0x03/0x30) in the PCI device list");
            return info();
        }
    };

    // SAFETY: single-threaded boot path; the controller state is only used by
    // the shell thread afterwards.
    let ctl = controller();
    *ctl = Controller::empty();

    let bar = device.bars[0] & !0xF;
    unsafe {
        INFO.found = true;
        INFO.bus = device.bus;
        INFO.device = device.device;
        INFO.function = device.function;
        INFO.bar = bar;
    }
    if device.bar_io[0] || bar == 0 {
        return disable(ctl, "no register window", "xHCI BAR0 is not a memory BAR");
    }
    enable_bus_master(&device);
    // The capability block is the first page; the rest is mapped after the
    // controller has told us how large it is.
    if !paging::map_mmio(bar, CONFIG_BYTES as usize) {
        return disable(
            ctl,
            "not mapped",
            "xHCI register window could not be mapped uncached",
        );
    }

    let base = bar;
    let caplength = (ctl.read32(base, CAPLENGTH) & 0xFF) as u64;
    let hcsparams1 = ctl.read32(base, HCSPARAMS1);
    let max_slots = (hcsparams1 & 0xFF) as u8;
    let max_intrs = ((hcsparams1 >> 8) & 0xFF) as u8;
    // xHCI HCSPARAMS1: MaxSlots [7:0], MaxIntrs [15:8], MaxPorts [31:24].
    let ports = ((hcsparams1 >> 24) & 0xFF) as u8;
    let hcsparams2 = ctl.read32(base, HCSPARAMS2);
    let hccparams1 = ctl.read32(base, HCCPARAMS1);
    let scratchpad = (hcsparams2 >> 16) & 0x1F | (((hcsparams2 >> 21) & 0x1F) << 5);
    let dboff_raw = ctl.read32(base, DBOFF);
    let rtsoff_raw = ctl.read32(base, RTSOFF);
    let dboff = dboff_raw as u64;
    let rtsoff = rtsoff_raw as u64;
    let version = ctl.read32(base, HCIVERSION) as u16;
    let op = base + caplength;
    let rt = base + rtsoff;
    let db = base + dboff;

    // `rtsoff` and `dboff` are offsets from BAR0, not addresses. Keep the
    // calculation in BAR-relative bytes and reject an offset block outside
    // the bounded window.
    let needed = match register_window_bytes(caplength as u8, rtsoff_raw, dboff_raw, max_slots, ports) {
        Some(needed) => needed,
        None => {
            return disable(
                ctl,
                "bad register window",
                "xHCI capability block reports offsets outside the bounded MMIO window",
            )
        }
    };
    if needed > CONFIG_BYTES
        && !paging::map_mmio(base + CONFIG_BYTES, (needed - CONFIG_BYTES) as usize)
    {
        return disable(
            ctl,
            "not mapped",
            "xHCI register window above the first page could not be mapped",
        );
    }

    ctl.base = base;
    ctl.op = op;
    ctl.rt = rt;
    ctl.db = db;
    ctl.max_slots = max_slots.max(1);
    ctl.ports = ports;
    unsafe {
        INFO.version = version;
        INFO.max_slots = max_slots;
        INFO.max_intrs = max_intrs;
        INFO.ports = ports;
        INFO.scratchpad = scratchpad;
    }

    kprintln!(
        "[ xhci ] controller  {:02x}:{:02x}.{} | BAR0 {:#x} | version {:#06x} | {} slots | {} ports | {} interrupts | scratchpad {}",
        device.bus,
        device.device,
        device.function,
        base,
        version,
        max_slots,
        ports,
        max_intrs,
        scratchpad
    );

    if let Err(error) = take_ownership(ctl, hccparams1) {
        return disable(ctl, "handoff failed", error);
    }

    let status = match reset_controller(ctl) {
        Ok(status) => status,
        Err(error) => return disable(ctl, "reset failed", error),
    };
    let halted = status & USBSTS_HCH != 0;
    unsafe {
        INFO.reset = true;
    }
    kprintln!(
        "[ xhci ] reset       HCRST done | USBSTS {:#x} | halted={} | CNR={}",
        status,
        if halted { "yes" } else { "no" },
        if status & USBSTS_CNR != 0 {
            "yes"
        } else {
            "no"
        }
    );

    if let Err(error) = program_structures(ctl, scratchpad) {
        return disable(ctl, "structures failed", error);
    }
    kprintln!(
        "[ xhci ] memory      command ring {:#x} | event ring {:#x} | ERST {:#x} | DCBAA {:#x}",
        page_address(ptr::addr_of_mut!(CMD_RING)),
        page_address(ptr::addr_of_mut!(EVT_RING)),
        page_address(ptr::addr_of_mut!(ERST)),
        page_address(ptr::addr_of_mut!(DCBAA))
    );

    let elapsed = match start_controller(ctl) {
        Ok(elapsed) => elapsed,
        Err(error) => return disable(ctl, "not running", error),
    };
    ctl.ready = true;
    unsafe {
        INFO.running = true;
    }
    kprintln!(
        "[ xhci ] running     USBCMD.RS=1 after {} us | HCH=0 | USBSTS {:#x}",
        elapsed,
        ctl.status()
    );

    set_state("running, enumerate deferred");
    // Root-port enumeration is deliberately off the boot path: a controller
    // that answers reset but stalls on a port can only delay the first input
    // poll after boot, never the boot log, the login prompt or the scheduler.
    // Every wait inside the scan has a deadline; a timeout disables the
    // controller and returns, so the shell still starts.
    kprintln!("[ xhci ] deferred    root-port enumeration runs on the first input poll");
    info()
}

/// Walk the root ports once, after boot, and arm at most one keyboard and one
/// mouse. A timeout disables the controller and returns; boot continues.
fn scan_ports(ctl: &mut Controller) -> Info {
    let mut port = 1u8;
    let mut connected = 0u8;
    while port <= ctl.ports {
        let status = ctl.read32(ctl.op, ctl.port_offset(port));
        if status & PORTSC_CCS != 0 {
            connected += 1;
            kprintln!(
                "[ xhci ] port {}      connected | speed {} | PLS {} | power {}",
                port,
                (status & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT,
                (status & PORTSC_PLS_MASK) >> 5,
                if status & PORTSC_PP != 0 { "on" } else { "off" }
            );
            match attach_port(ctl, port) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    kprintln!(
                        "[ xhci ] port {}      no HID boot keyboard, boot mouse or mass-storage interface on this port",
                        port
                    );
                }
                Err(error) => {
                    return disable(ctl, "disabled", error);
                }
            }
        }
        port += 1;
    }

    // The class change: the keyboard and the mouse are armed only now, after
    // every root port was probed. Each interrupt IN transfer stays pending, and
    // its event arriving in the middle of a storage wait would be taken by the
    // wrong caller. Storage devices are never armed: their bulk rings are only
    // used while one command is in flight.
    let arm = ctl.devices.to_arm();
    let mut armed = 0usize;
    while armed < arm.count {
        let device = arm.devices[armed] as usize;
        arm_endpoint(ctl, device);
        armed += 1;
    }
    ctl.keyboard = match ctl.devices.first_of(Kind::Keyboard) {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };
    ctl.mouse_device = match ctl.devices.first_of(Kind::Mouse) {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };
    ctl.scan_done = true;
    // A device plugged in or pulled while the boot scan was running kept its
    // change bit set. Handle those now, one port at a time.
    ctl.poll_port_changes();

    let report_present = ctl.devices.first_of(Kind::Report).is_some();
    if connected == 0 {
        set_state("running, no device");
        kprintln!("[ xhci ] ports       no device attached to any root port");
    } else if ctl.keyboard == NO_DEVICE && ctl.mouse_device == NO_DEVICE && !storage_present()
        && !report_present {
        set_state("running, no HID device");
        kprintln!("[ xhci ] hid         no HID keyboard, pointer, touch digitizer or mass storage on any root port");
    } else if ctl.keyboard == NO_DEVICE {
        set_state("running, no keyboard");
        kprintln!("[ xhci ] hid         no HID boot keyboard found; serial and PS/2 stay in charge");
    } else if ctl.mouse_device == NO_DEVICE && !storage_present() && !report_present {
        set_state("keyboard armed, no mouse");
        kprintln!("[ xhci ] hid         no HID boot mouse found; the keyboard keeps working");
    } else if report_present {
        set_state("keyboard, report HID armed");
    } else {
        set_state("keyboard and mouse armed");
    }
    // The boot summary line for a machine without a stick, and nothing when a
    // stick was found: its geometry is already in the `storage` line above.
    usb_storage::init();
    info()
}

/// Run the deferred root-port scan on the first input poll after boot. The
/// boot path only resets and starts the controller; nothing here can hold the
/// login prompt or the scheduler, and a controller that fails during the scan
/// is disabled by `disable`.
fn ensure_enumerated(ctl: &mut Controller) {
    if !ctl.ready || ctl.enumerated {
        return;
    }
    ctl.enumerated = true;
    scan_ports(ctl);
}

/// What one attached root port turned out to be, plus the device index the
/// caller uses for the rest of the port scan.
struct Attachment {
    device: usize,
    kind: Kind,
}

/// Reset one root port, address the device, read its descriptors and set up the
/// one interface this driver serves: a HID boot keyboard, a HID boot mouse or a
/// mass-storage interface with the bulk-only transport. A port carries one
/// device, so the configuration descriptor decides which path runs.
fn attach_port(ctl: &mut Controller, port: u8) -> Result<Option<Attachment>, &'static str> {
    let (_status, speed) = port_reset(ctl, port)?;
    unsafe {
        INFO.speed = speed;
    }
    kprintln!(
        "[ xhci ] port {}      reset complete | speed {} | PED=1",
        port,
        speed
    );

    // The entry index is the device index: it picks the device context page,
    // the endpoint-0 ring, the report page and the bulk rings for this device.
    let Some(device) = ctl.devices.claim(port) else {
        return Err("more USB devices than this driver tracks (MAX_DEVICES)");
    };
    let index = device.min(MAX_DEVICES - 1);
    ctl.armed[index] = false;
    ctl.msc_ready[index] = false;
    ctl.msc_tag[index] = 0;
    ctl.msc_lun[index] = 0;
    ctl.report_index[index] = 0;
    ctl.armed_report[index] = 0;
    ctl.layouts[index] = ReportLayout::EMPTY;
    ctl.report_bytes[index] = REPORT_BYTES as u16;
    // A detached entry can be reused; drop the removed-stick record so it does
    // not describe the new device.
    // SAFETY: single-threaded boot or polling path.
    unsafe {
        if STORAGE[index].present && !STORAGE[index].ready {
            STORAGE[index] = StorageInfo::EMPTY;
        }
    }
    match attach_device(ctl, device, port, speed) {
        Ok(Some(attachment)) => Ok(Some(attachment)),
        Ok(None) => {
            release_device(ctl, device);
            Ok(None)
        }
        Err(error) => {
            // A device whose class is still unknown is not tracked; a storage
            // device that failed keeps its entry so `usb` can name it.
            let unknown = match ctl.devices.get(device) {
                Some(entry) => entry.kind == Kind::Pending,
                None => false,
            };
            if unknown {
                release_device(ctl, device);
            }
            Err(error)
        }
    }
}

fn release_device(ctl: &mut Controller, device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    ctl.armed[index] = false;
    ctl.msc_ready[index] = false;
    ctl.msc_tag[index] = 0;
    ctl.msc_lun[index] = 0;
    ctl.layouts[index] = ReportLayout::EMPTY;
    ctl.report_bytes[index] = REPORT_BYTES as u16;
    if ctl.touch_device == device as u8 {
        ctl.touch_device = NO_DEVICE;
        ctl.touch_head = 0;
        ctl.touch_len = 0;
    }
    ctl.devices.release(index);
}

fn attach_hid(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    vendor: u16,
    product: u16,
    interface: &HidInterface,
    role: Role,
) -> Result<Option<Attachment>, &'static str> {
    if interface.config_value == 0 {
        return Err("configuration descriptor has no usable configuration value");
    }
    let kind = match role {
        Role::Keyboard => Kind::Keyboard,
        Role::Mouse => Kind::Mouse,
        Role::Report => Kind::Report,
    };
    ctl.devices.set_kind(device, kind);
    ctl.request(device, 0x09, interface.config_value as u16, 0, 0)?;
    kprintln!(
        "[ xhci ] config      set to {} | interface {} | protocol {} ({})",
        interface.config_value,
        interface.interface,
        interface.protocol,
        if role == Role::Keyboard {
            "boot keyboard"
        } else {
            "boot mouse"
        }
    );

    // A mouse that declares a report descriptor with a wheel field runs in
    // report protocol, so the wheel byte and every button arrive. A boot-only
    // mouse keeps the three-byte boot report.
    let mut report_layout: Option<(ReportLayout, u16)> = None;
    if role == Role::Mouse {
        let request = if interface.report_length == 0 {
            512
        } else {
            (interface.report_length as usize).min(512)
        };
        if let Ok(length) = ctl.get_report_descriptor(device, interface.interface, request) {
            if length > 0 && length <= request {
                let mut descriptor = [0u8; 512];
                let base = page_address(ptr::addr_of_mut!(DATA));
                let mut index = 0usize;
                while index < length {
                    // SAFETY: the control transfer wrote into the shared DATA
                    // page and `index` stays inside the moved bytes.
                    descriptor[index] = unsafe { ptr::read_volatile((base + index as u64) as *const u8) };
                    index += 1;
                }
                if let Some(layout) = hid_report::parse(&descriptor[..length]) {
                    if matches!(layout.kind, ReportKind::Mouse { .. }) && layout.valid {
                        let bits = layout.max_input_bits as usize + if layout.uses_ids { 8 } else { 0 };
                        let report_len = ((bits + 7) / 8).clamp(1, REPORT_STRIDE) as u16;
                        report_layout = Some((layout, report_len));
                    }
                }
            }
        }
    }

    let mut endpoint = *interface;
    if let Some((layout, report_len)) = report_layout {
        let index = device.min(MAX_DEVICES - 1);
        ctl.layouts[index] = layout;
        ctl.report_bytes[index] = report_len;
        if endpoint.max_packet < report_len {
            endpoint.max_packet = report_len;
        }
        // Report protocol (1), then an indefinite idle period.
        ctl.class_request(device, 0x0B, 1, interface.interface as u16)?;
        ctl.class_request(device, 0x0A, 0, interface.interface as u16)?;
        kprintln!(
            "[ xhci ] mouse       report protocol | report {} bytes | {} field(s)",
            report_len,
            layout.field_count
        );
    } else {
        // Boot protocol, then an indefinite idle period: the device reports only
        // when its state changes, which is what the polled path expects. The
        // mouse sends one three-byte report per change, the keyboard eight.
        ctl.class_request(device, 0x0B, 0, interface.interface as u16)?;
        ctl.class_request(device, 0x0A, 0, interface.interface as u16)?;
    }

    let dci = configure_endpoint(ctl, device, slot, speed, port, address, &endpoint)?;
    ctl.devices.set_interrupt(device, dci);
    kprintln!(
        "[ xhci ] endpoint    0x{:02x} IN | DCI {} | max packet {} | interval {} | ring {:#x}",
        interface.endpoint,
        dci,
        interface.max_packet,
        interface.interval,
        device_page(ptr::addr_of_mut!(EPIN_RING), device)
    );
    if role == Role::Keyboard {
        unsafe {
            INFO.keyboard = true;
            INFO.keyboard_port = port;
            INFO.vendor = vendor;
            INFO.product = product;
            INFO.address = address;
            INFO.endpoint = interface.endpoint;
            INFO.endpoint_mps = interface.max_packet;
            INFO.interval = interface.interval;
        }
        kprintln!(
            "[ xhci ] keyboard    slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
            slot,
            address,
            vendor,
            product,
            interface.endpoint,
            interface.max_packet,
            interface.interval
        );
    } else {
        unsafe {
            INFO.mouse = true;
            INFO.mouse_port = port;
            INFO.mouse_address = address;
            INFO.mouse_endpoint = interface.endpoint;
            INFO.mouse_endpoint_mps = interface.max_packet;
            INFO.mouse_interval = interface.interval;
            INFO.mouse_vendor = vendor;
            INFO.mouse_product = product;
        }
        kprintln!(
            "[ xhci ] mouse       slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
            slot,
            address,
            vendor,
            product,
            interface.endpoint,
            interface.max_packet,
            interface.interval
        );
    }
    Ok(Some(Attachment { device, kind }))
}

fn attach_report_hid(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    vendor: u16,
    product: u16,
    interface: &HidInterface,
) -> Result<Option<Attachment>, &'static str> {
    if interface.config_value == 0 {
        return Err("configuration descriptor has no usable configuration value");
    }
    ctl.devices.set_kind(device, Kind::Report);
    ctl.request(device, 0x09, interface.config_value as u16, 0, 0)?;
    let request = if interface.report_length == 0 {
        512
    } else {
        (interface.report_length as usize).min(512)
    };
    let length = ctl.get_report_descriptor(device, interface.interface, request)?;
    if length == 0 || length > request {
        return Err("HID report descriptor came back empty");
    }
    let mut descriptor = [0u8; 512];
    let base = page_address(ptr::addr_of_mut!(DATA));
    let mut index = 0usize;
    while index < length {
        // SAFETY: the control transfer wrote into the shared DATA page, and
        // `index` stays inside the 512 bytes just moved.
        descriptor[index] = unsafe { ptr::read_volatile((base + index as u64) as *const u8) };
        index += 1;
    }
    let layout = hid_report::parse(&descriptor[..length])
        .ok_or("HID report descriptor has no pointer or touch fields")?;
    if layout.uses_ids {
        if layout.max_input_bits == 0 || layout.max_input_bits > (REPORT_STRIDE as u16 - 1) * 8 {
            return Err("HID report does not fit the interrupt buffer");
        }
    } else if layout.max_input_bits == 0 || layout.max_input_bits > (REPORT_STRIDE as u16) * 8 {
        return Err("HID report does not fit the interrupt buffer");
    }
    let report_len = ((layout.max_input_bits as usize + 7) / 8 + if layout.uses_ids { 1 } else { 0 })
        .max(1) as u16;
    let mut iface = *interface;
    if iface.max_packet < report_len {
        iface.max_packet = report_len;
    }
    let _ = ctl.class_request(device, 0x0A, 0, interface.interface as u16);
    let dci = configure_endpoint(ctl, device, slot, speed, port, address, &iface)?;
    ctl.devices.set_interrupt(device, dci);
    let device_index = device.min(MAX_DEVICES - 1);
    ctl.layouts[device_index] = layout;
    ctl.report_bytes[device_index] = report_len;
    let description = match layout.kind {
        ReportKind::Mouse { absolute: true } => "absolute pointer",
        ReportKind::Mouse { absolute: false } => "relative mouse",
        ReportKind::Touch if layout.multi_touch => "multi-touch digitizer",
        ReportKind::Touch => "single-touch digitizer",
    };
    if layout.kind == ReportKind::Touch && layout.multi_touch {
        ctl.touch_device = device as u8;
        ctl.touch_head = 0;
        ctl.touch_len = 0;
    }
    kprintln!(
        "[ xhci ] report      slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | DCI {} | descriptor {} bytes | report {} bytes | {} | {} contact(s)",
        slot,
        address,
        vendor,
        product,
        interface.endpoint,
        dci,
        length,
        report_len,
        description,
        layout.max_contacts
    );
    Ok(Some(Attachment { device, kind: Kind::Report }))
}

fn attach_device(
    ctl: &mut Controller,
    device: usize,
    port: u8,
    speed: u8,
) -> Result<Option<Attachment>, &'static str> {
    let slot = enable_slot(ctl)?;
    ctl.devices.set_slot(device, slot);
    let mut address = address_device(ctl, device, slot, speed, port)?;
    kprintln!(
        "[ xhci ] slot {}      enabled | device address {}",
        slot,
        address
    );

    // A USB 2 device needs the device-level reset after it has been addressed;
    // the port itself was reset before Address Device. Reset Device returns the
    // slot to Default, so the slot must be addressed again before Configure
    // Endpoint accepts it.
    if (1..=3).contains(&speed) {
        reset_device(ctl, slot)?;
        address = address_device(ctl, device, slot, speed, port)?;
        kprintln!(
            "[ xhci ] reset       slot {} reset | addressed again as {}",
            slot,
            address
        );
    }

    let length = ctl.get_descriptor(device, 1, 18)?;
    if length < 18 {
        return Err("device descriptor came back short");
    }
    let descriptor = descriptor_bytes(length);
    let vendor = u16::from_le_bytes([descriptor[8], descriptor[9]]);
    let product = u16::from_le_bytes([descriptor[10], descriptor[11]]);
    kprintln!(
        "[ xhci ] device      {:04x}:{:04x} | USB {}.{} | EP0 max packet {} | {} configuration(s)",
        vendor,
        product,
        descriptor[3] >> 4,
        descriptor[3] & 0x0F,
        descriptor[7],
        descriptor[17]
    );

    let header = ctl.get_descriptor(device, 2, 9)?;
    if header < 9 {
        return Err("configuration descriptor header came back short");
    }
    let total =
        u16::from_le_bytes([descriptor_bytes(header)[2], descriptor_bytes(header)[3]]) as usize;
    if total < 9 || total > 512 {
        return Err("configuration descriptor reports an impossible length");
    }
    let read = ctl.get_descriptor(device, 2, total)?;
    let bytes = descriptor_bytes(read);

    // A HID boot interface wins over a mass-storage interface on the same
    // composite device; everything else (a hub, a report-protocol HID device)
    // is one log line in the caller and never armed.
    match classify(bytes) {
        DeviceClass::Keyboard(interface) => attach_hid(
            ctl,
            device,
            slot,
            speed,
            port,
            address,
            vendor,
            product,
            &interface,
            Role::Keyboard,
        ),
        DeviceClass::Mouse(interface) => attach_hid(
            ctl,
            device,
            slot,
            speed,
            port,
            address,
            vendor,
            product,
            &interface,
            Role::Mouse,
        ),
        DeviceClass::Report(interface) => attach_report_hid(
            ctl,
            device,
            slot,
            speed,
            port,
            address,
            vendor,
            product,
            &interface,
        ),
        DeviceClass::Storage(msc) => {
            ctl.devices.set_kind(device, Kind::Storage);
            enumerate_storage(ctl, device, slot, speed, port, address, &msc)?;
            let info = storage_of(device);
            if info.ready {
                let vendor_text =
                    core::str::from_utf8(usb_msc::trimmed(&info.vendor)).unwrap_or("?");
                let product_text =
                    core::str::from_utf8(usb_msc::trimmed(&info.product)).unwrap_or("?");
                kprintln!(
                    "[ xhci ] storage     {} {} | port {} | slot {} | LUN {} of {} | {} blocks x {} bytes | {} MiB",
                    vendor_text,
                    product_text,
                    port,
                    info.slot,
                    info.lun,
                    info.max_lun,
                    info.sectors,
                    info.block_bytes,
                    info.sectors * info.block_bytes as u64 / (1024 * 1024)
                );
            }
            Ok(Some(Attachment {
                device,
                kind: Kind::Storage,
            }))
        }
        DeviceClass::Unsupported => Ok(None),
    }
}

// ------------------------------- polling ----------------------------------

fn drain(ctl: &mut Controller) {
    while let Some(event) = ctl.poll_event() {
        match trb_type(&event) {
            EVT_TRANSFER => {
                // A transfer event for a removed or unknown slot is dropped:
                // the endpoint table is the only authority on which slot owns
                // which endpoint, and a freed slot has no entry left to write.
                let Some(device) = transfer_target(
                    &ctl.devices,
                    trb_event_slot(&event),
                    trb_event_endpoint(&event),
                ) else {
                    continue;
                };
                if !ctl.armed[device] {
                    continue;
                }
                let kind = match ctl.devices.get(device) {
                    Some(entry) => entry.kind,
                    None => continue,
                };
                ctl.armed[device] = false;
                let code = event.status >> 24;
                if code != CC_SUCCESS && code != CC_SHORT_PACKET {
                    fail("interrupt IN transfer failed; the endpoint stays armed");
                    arm_endpoint(ctl, device);
                    continue;
                }
                // The residual count says how many of the armed bytes the
                // device did not use. Boot reports use 8 bytes; a report HID
                // pointer or touch report uses the length from its descriptor.
                let slot_len = ctl.report_bytes[device.min(MAX_DEVICES - 1)]
                    .clamp(1, REPORT_STRIDE as u16) as usize;
                let residual = (event.status & 0x00FF_FFFF) as usize;
                let length = slot_len.saturating_sub(residual).min(slot_len);
                let buffer = device_page(ptr::addr_of_mut!(REPORTS), device)
                    + ctl.armed_report[device] as u64 * REPORT_STRIDE as u64;
                let mut report = [0u8; REPORT_STRIDE];
                let mut index = 0usize;
                while index < slot_len {
                    // SAFETY: the buffer is inside this device's own report page
                    // and the controller wrote the report there.
                    let byte = (buffer + index as u64) as *const u8;
                    report[index] = unsafe { ptr::read_volatile(byte) };
                    index += 1;
                }
                if kind == Kind::Keyboard {
                    let mut boot = [0u8; REPORT_BYTES];
                    boot.copy_from_slice(&report[..REPORT_BYTES]);
                    ctl.decoder.feed(&boot);
                } else if kind == Kind::Mouse {
                    let index = device.min(MAX_DEVICES - 1);
                    let layout = ctl.layouts[index];
                    let decoded = if layout.valid {
                        match hid_report::decode(&layout, &report[..length]) {
                            Some(Decoded::Mouse { buttons, x, y, wheel, absolute: false }) => {
                                Some(MouseEvent { buttons, dx: x, dy: y, wheel })
                            }
                            _ => None,
                        }
                    } else {
                        decode_mouse_report(&report[..length])
                    };
                    if let Some(mouse) = decoded {
                        if !ctl.mouse_live {
                            kprintln!(
                                "[ xhci ] mouse       report received | dx {} dy {} wheel {} buttons {:#x}",
                                mouse.dx, mouse.dy, mouse.wheel, mouse.buttons
                            );
                        }
                        ctl.mouse.push(mouse);
                        ctl.mouse_live = true;
                        unsafe {
                            INFO.mouse_live = true;
                        }
                    } else {
                        // Shorter than three bytes, or a report this driver
                        // cannot trust. Dropping it keeps the pointer where it is.
                        unsafe {
                            INFO.mouse_bad += 1;
                        }
                    }
                } else if kind == Kind::Report {
                    let index = device.min(MAX_DEVICES - 1);
                    let layout = ctl.layouts[index];
                    match hid_report::decode(&layout, &report[..length]) {
                        Some(Decoded::Mouse { buttons, x, y, wheel, absolute }) => {
                            if absolute {
                                ctl.abs.push(AbsPointer {
                                    buttons,
                                    x,
                                    y,
                                    x_min: layout.x_min,
                                    x_max: layout.x_max,
                                    y_min: layout.y_min,
                                    y_max: layout.y_max,
                                });
                            } else {
                                ctl.mouse.push(MouseEvent { buttons, dx: x, dy: y, wheel });
                            }
                            ctl.mouse_live = true;
                            unsafe {
                                INFO.mouse_live = true;
                            }
                        }
                        Some(Decoded::Touch(frame)) => {
                            ctl.push_touch(frame);
                        }
                        None => {
                            unsafe {
                                INFO.mouse_bad += 1;
                            }
                        }
                    }
                } else {
                    // Storage is never armed as HID; a report event for one is
                    // dropped instead of reaching the pointer path.
                    continue;
                }
                ctl.report_index[device] = (ctl.report_index[device] + 1) % REPORT_BUFFERS as u8;
                arm_endpoint(ctl, device);
            }
            EVT_PORT_STATUS => {
                // A port status event ends or adds only the device on that
                // port. The other entries, slots and endpoints stay untouched.
                ctl.port_event(&event);
            }
            _ => {}
        }
    }
}

/// One key byte from the USB keyboard, if it has delivered any.
pub fn try_read() -> Option<u8> {
    try_event().map(|e| e.0)
}

/// One desktop shortcut from the USB keyboard. Reports are read by
/// [`try_event`]; this only takes what they left behind.
pub fn try_chord() -> Option<crate::xhci_core::Chord> {
    controller().decoder.pop_chord()
}

pub fn try_event() -> Option<(u8, bool, bool, bool)> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
    if !ctl.ready {
        return None;
    }
    let mut byte = ctl.decoder.pop_event();
    if byte.is_none() {
        drain(ctl);
        byte = ctl.decoder.pop_event();
    }
    if let Some(byte) = byte {
        if !ctl.live {
            kprintln!("[ xhci ] keyboard    key press received | USB HID boot keyboard is live");
        }
        ctl.live = true;
        unsafe {
            INFO.live = true;
        }
        return Some(byte);
    }
    None
}

/// One decoded mouse report from the USB mouse, if it has delivered any.
///
/// Movement and button changes come out in the order the mouse sent them; a
/// short ring inside the controller holds the reports that arrived between two
/// calls. Reports shorter than three bytes are counted and dropped.
pub fn try_mouse() -> Option<MouseEvent> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
    if !ctl.ready || ctl.mouse_device == NO_DEVICE {
        return None;
    }
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe {
            INFO.mouse_live = true;
        }
        return Some(event);
    }
    drain(ctl);
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe {
            INFO.mouse_live = true;
        }
        return Some(event);
    }
    None
}

/// One decoded pointer report from either a boot mouse or a report-protocol
/// pointer. A tablet sends absolute coordinates; a mouse sends deltas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PointerReport {
    Relative(MouseEvent),
    Absolute(AbsPointer),
}

/// Take the next pointer report, from a HID boot mouse, a report-protocol
/// relative mouse or an absolute tablet. Only polls the controller when both
/// queues are empty, so a burst of reports survives between frames.
pub fn try_pointer_report() -> Option<PointerReport> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe { INFO.mouse_live = true; }
        return Some(PointerReport::Relative(event));
    }
    if let Some(abs) = ctl.abs.pop() {
        ctl.mouse_live = true;
        unsafe { INFO.mouse_live = true; }
        return Some(PointerReport::Absolute(abs));
    }
    drain(ctl);
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe { INFO.mouse_live = true; }
        return Some(PointerReport::Relative(event));
    }
    ctl.abs.pop().map(PointerReport::Absolute)
}

/// The geometry of the attached multi-touch-capable digitizer, if any. The
/// gesture tracker arms only when `multi_touch` is true; a single-touch panel
/// or a pointer never promises the three-finger swipe.
pub fn touch_geometry() -> Option<TouchGeometry> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
    if ctl.touch_device == NO_DEVICE {
        return None;
    }
    let device = ctl.touch_device as usize;
    let entry = ctl.devices.get(device)?;
    if !entry.attached {
        return None;
    }
    let layout = ctl.layouts[device.min(MAX_DEVICES - 1)];
    if !layout.valid || layout.kind != ReportKind::Touch {
        return None;
    }
    Some(layout.geometry())
}

/// Take the next decoded touch report, draining the controller when the queue
/// is empty. Unplugging the digitizer clears the queue, so a frame from a
/// removed device is never delivered.
pub fn try_touch_frame() -> Option<TouchFrame> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
    if ctl.touch_device == NO_DEVICE {
        return None;
    }
    if let Some(frame) = ctl.pop_touch() {
        return Some(frame);
    }
    drain(ctl);
    if ctl.touch_device == NO_DEVICE {
        return None;
    }
    ctl.pop_touch()
}

/// True once this keyboard has produced at least one key byte. `input.rs` uses
/// it to decide whether USB outranks PS/2.
pub fn keyboard_live() -> bool {
    unsafe { CONTROLLER.live }
}

/// True when a HID boot keyboard is addressed and its endpoint is armed.
pub fn keyboard_armed() -> bool {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    ctl.ready && ctl.devices.first_of(Kind::Keyboard).is_some()
}

/// True once the USB mouse has produced at least one report.
pub fn mouse_live() -> bool {
    unsafe { CONTROLLER.mouse_live }
}

/// True when a HID boot mouse is addressed and its endpoint is armed.
pub fn mouse_armed() -> bool {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    ctl.ready && ctl.devices.first_of(Kind::Mouse).is_some()
}

const CONFIG_BYTES: u64 = 4096;
