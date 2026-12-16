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
        set_state("no register window");
        fail("xHCI BAR0 is not a memory BAR");
        return info();
    }
    enable_bus_master(&device);
    // The capability block is the first page; the rest is mapped after the
    // controller has told us how large it is.
    if !paging::map_mmio(bar, CONFIG_BYTES as usize) {
        set_state("not mapped");
        fail("xHCI register window could not be mapped uncached");
        return info();
    }

    let base = bar;
    let caplength = (ctl.read32(base, CAPLENGTH) & 0xFF) as u64;
    let hcsparams1 = ctl.read32(base, HCSPARAMS1);
    let max_slots = (hcsparams1 & 0xFF) as u8;
    let max_intrs = ((hcsparams1 >> 8) & 0xFF) as u8;
    let ports = ((hcsparams1 >> 24) & 0xFF) as u8;
    let hcsparams2 = ctl.read32(base, HCSPARAMS2);
    let scratchpad = (hcsparams2 >> 16) & 0x1F | (((hcsparams2 >> 21) & 0x1F) << 5);
    let dboff = ctl.read32(base, DBOFF) as u64;
    let rtsoff = ctl.read32(base, RTSOFF) as u64;
    let version = ctl.read32(base, HCIVERSION) as u16;
    let op = base + caplength;
    // Interrupter 0 registers start 0x20 bytes into the runtime block.
    let rt = base + rtsoff + 0x20;
    let db = base + dboff;

    let needed = core::cmp::max(
        core::cmp::max(rtsoff + 0x20 + 0x40, dboff + (max_slots as u64 + 1) * 4),
        PORT_BASE + ports as u64 * PORT_STRIDE + 0x10,
    );
    let needed = (needed + 0xFFF) & !0xFFF;
    if needed > CONFIG_BYTES
        && !paging::map_mmio(base + CONFIG_BYTES, (needed - CONFIG_BYTES) as usize)
    {
        set_state("not mapped");
        fail("xHCI register window above the first page could not be mapped");
        return info();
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

    let status = match reset_controller(ctl) {
        Ok(status) => status,
        Err(error) => {
            set_state("reset failed");
            fail(error);
            return info();
        }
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
        set_state("structures failed");
        fail(error);
        return info();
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
        Err(error) => {
            set_state("not running");
            fail(error);
            return info();
        }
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

    set_state("running");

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
                    fail(error);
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

    if connected == 0 {
        set_state("running, no device");
        kprintln!("[ xhci ] ports       no device attached to any root port");
    } else if ctl.keyboard == NO_DEVICE && ctl.mouse_device == NO_DEVICE && !storage_present() {
        set_state("running, no HID device");
        kprintln!("[ xhci ] hid         no HID boot keyboard, no boot mouse and no mass storage on any root port");
    } else if ctl.keyboard == NO_DEVICE {
        set_state("running, no keyboard");
        kprintln!("[ xhci ] hid         no HID boot keyboard found; serial and PS/2 stay in charge");
    } else if ctl.mouse_device == NO_DEVICE && !storage_present() {
        set_state("keyboard armed, no mouse");
        kprintln!("[ xhci ] hid         no HID boot mouse found; the keyboard keeps working");
    } else {
        set_state("keyboard and mouse armed");
    }
    // The boot summary line for a machine without a stick, and nothing when a
    // stick was found: its geometry is already in the `storage` line above.
    usb_storage::init();
    info()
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
    ctl.decoders[index] = Decoder::new();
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

    // Boot protocol, then an indefinite idle period: the device reports only
    // when its state changes, which is what the polled path expects. The mouse
    // sends one three-byte report per change, the keyboard eight.
    ctl.class_request(device, 0x0B, 0, interface.interface as u16)?;
    ctl.class_request(device, 0x0A, 0, interface.interface as u16)?;

    let dci = configure_endpoint(ctl, device, slot, speed, port, address, interface)?;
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

fn attach_device(
    ctl: &mut Controller,
    device: usize,
    port: u8,
    speed: u8,
) -> Result<Option<Attachment>, &'static str> {
    let slot = enable_slot(ctl)?;
    ctl.devices.set_slot(device, slot);
    let address = address_device(ctl, device, slot, speed, port)?;
    kprintln!(
        "[ xhci ] slot {}      enabled | device address {}",
        slot,
        address
    );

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
                // The residual count says how many of the REPORT_BYTES bytes the
                // device did not use: a boot mouse sends three, a keyboard eight.
                let residual = (event.status & 0x00FF_FFFF) as usize;
                let length = REPORT_BYTES.saturating_sub(residual).min(REPORT_BYTES);
                let buffer = device_page(ptr::addr_of_mut!(REPORTS), device)
                    + ctl.armed_report[device] as u64 * REPORT_BYTES as u64;
                let mut report = [0u8; REPORT_BYTES];
                let mut index = 0usize;
                while index < REPORT_BYTES {
                    // SAFETY: the buffer is inside this device's own report page
                    // and the controller wrote the report there.
                    let byte = (buffer + index as u64) as *const u8;
                    report[index] = unsafe { ptr::read_volatile(byte) };
                    index += 1;
                }
                if kind == Kind::Keyboard {
                    if length == REPORT_BYTES {
                        let mut other = crate::input::ps2_modifiers();
                        let mut peer = 0usize;
                        while peer < MAX_DEVICES {
                            if peer != device {
                                if let Some(entry) = ctl.devices.get(peer) {
                                    if entry.attached
                                        && entry.kind == Kind::Keyboard
                                        && entry.slot != 0
                                    {
                                        other |= ctl.decoders[peer].modifiers();
                                    }
                                }
                            }
                            peer += 1;
                        }
                        ctl.decoders[device].feed_with_modifiers(&report, other);
                        while let Some(shortcut) = ctl.decoders[device].pop_shortcut() {
                            let port = ctl
                                .devices
                                .get(device)
                                .map(|entry| entry.port)
                                .unwrap_or(0);
                            match shortcut {
                                Shortcut::AltTab(backwards) => {
                                    kprintln!(
                                        "[ xhci ] shortcut    USB port {} alt+tab{}",
                                        port,
                                        if backwards { " reverse" } else { "" }
                                    );
                                    crate::gfx::platform::window_alt_tab(backwards);
                                }
                                Shortcut::AltF4 => {
                                    crate::gfx::platform::window_close_active();
                                }
                                Shortcut::OpenWindow(number) => {
                                    crate::gfx::platform::open_demo_window(number);
                                }
                            }
                        }
                    }
                } else if kind == Kind::Mouse {
                    if let Some(mouse) = decode_mouse_report(&report[..length]) {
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
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    drain(ctl);
    let mut index = 0usize;
    while index < MAX_DEVICES {
        let keyboard = match ctl.devices.get(index) {
            Some(entry) => entry.attached && entry.kind == Kind::Keyboard && entry.slot != 0,
            None => false,
        };
        if keyboard {
            if let Some(byte) = ctl.decoders[index].pop() {
                ctl.live = true;
                unsafe {
                    INFO.live = true;
                }
                return Some(byte);
            }
        }
        index += 1;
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

/// True once a USB keyboard has produced at least one key byte.
pub fn keyboard_live() -> bool {
    unsafe { CONTROLLER.live }
}

/// True when a HID boot keyboard is addressed and its endpoint is armed.
pub fn keyboard_armed() -> bool {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    ctl.ready && ctl.devices.first_of(Kind::Keyboard).is_some()
}

/// Held modifiers on every attached USB keyboard, for PS/2 key translation.
pub fn modifiers() -> u8 {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    let mut state = 0u8;
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if let Some(entry) = ctl.devices.get(index) {
            if entry.attached && entry.kind == Kind::Keyboard && entry.slot != 0 {
                state |= ctl.decoders[index].modifiers();
            }
        }
        index += 1;
    }
    state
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
