fn tsc() -> u64 {
    // SAFETY: RDTSC is available on every x86-64 this kernel supports.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn elapsed_us(start: u64) -> u64 {
    let hz = cpu::info().tsc_hz.max(1);
    (tsc().wrapping_sub(start) as u128 * 1_000_000 / hz as u128) as u64
}

// ------------------------------ contexts ----------------------------------

fn write_context(base: u64, index: u16, words: &[u32; 8]) {
    let address = base + index as u64 * 32;
    for (offset, word) in words.iter().enumerate() {
        // SAFETY: contexts live in a page this driver owns; the index is the
        // Device Context Index and stays below the page's 32 slots.
        unsafe { ptr::write_volatile((address + offset as u64 * 4) as *mut u32, *word) };
    }
}

fn zero_page(page: *mut Page) {
    // SAFETY: the page is a valid, page-aligned BSS object owned by this driver.
    unsafe { (*page).0.fill(0) }
}

/// Build one input context. Context index 0 is the input control context, 1 is
/// the slot, and endpoint DCI `n` lives at `0x20 + n * 0x20`, which is index
/// `n + 1` in 32-byte units.
fn input_context(
    drop_flags: u32,
    add_flags: u32,
    slot: [u32; 8],
    ep0: Option<[u32; 8]>,
    ep_in: Option<(u16, [u32; 8])>,
) -> u64 {
    zero_page(ptr::addr_of_mut!(INPUT_CTX));
    let base = page_address(ptr::addr_of_mut!(INPUT_CTX));
    write_context(base, 0, &[drop_flags, add_flags, 0, 0, 0, 0, 0, 0]);
    write_context(base, 1, &slot);
    if let Some(words) = ep0 {
        write_context(base, 1 + EP0_DCI as u16, &words);
    }
    if let Some((index, words)) = ep_in {
        write_context(base, index, &words);
    }
    base
}

fn slot_context(speed: u8, entries: u8, port: u8, address: u8) -> [u32; 8] {
    [
        ((speed as u32) << 20) | ((entries as u32) << 27),
        (port as u32) << 16,
        0,
        address as u32,
        0,
        0,
        0,
        0,
    ]
}

fn endpoint_context(
    ep_type: u32,
    max_packet: u16,
    interval: u8,
    dequeue: u64,
    average_trb: u16,
) -> [u32; 8] {
    [
        (interval as u32) << 16,
        ((max_packet as u32) << 16) | (ep_type << 3) | (3 << 1),
        (dequeue as u32) | 1, // DCS: the dequeue pointer is valid
        (dequeue >> 32) as u32,
        average_trb as u32,
        0,
        0,
        0,
    ]
}

// --------------------------- descriptor scan ------------------------------

fn descriptor_bytes(length: usize) -> &'static [u8] {
    let length = length.min(512);
    let source = ptr::addr_of!(DATA) as *const u8;
    let copy = ptr::addr_of_mut!(DESCRIPTORS) as *mut u8;
    // SAFETY: the control transfer wrote `length` bytes into the DATA page and
    // the copy buffer holds 512 bytes, the largest configuration descriptor
    // this driver accepts. Volatile loads cover DMA writes to `DATA`.
    unsafe {
        let mut index = 0usize;
        while index < length {
            ptr::write_volatile(copy.add(index), ptr::read_volatile(source.add(index)));
            index += 1;
        }
        core::slice::from_raw_parts(copy, length)
    }
}

// ------------------------------ enumeration -------------------------------

fn controller() -> &'static mut Controller {
    // SAFETY: the kernel has one xHCI controller in this slice and only the
    // shell thread polls it; boot-time calls are sequential.
    unsafe { &mut *ptr::addr_of_mut!(CONTROLLER) }
}

static mut CONTROLLER: Controller = Controller::empty();

fn find_controller() -> Option<pci::Device> {
    let mut index = 0;
    while let Some(device) = pci::device(index) {
        if device.class == 0x0C && device.subclass == 0x03 && device.prog_if == 0x30 {
            return Some(device);
        }
        index += 1;
    }
    None
}

fn enable_bus_master(device: &pci::Device) {
    let command = pci::config_read_u16(device, 0x04).unwrap_or(0);
    // Memory space plus bus master: the controller DMAs its rings and contexts.
    let _ = pci::config_write_u16(device, 0x04, command | 0x0006);
}

fn reset_controller(ctl: &mut Controller) -> Result<u32, &'static str> {
    if ctl.status() & USBSTS_HCH == 0 {
        ctl.write32(ctl.op, USBCMD, ctl.usbcmd() & !USBCMD_RS);
        if ctl
            .wait_bits(ctl.op, USBSTS, USBSTS_HCH, true, RESET_TIMEOUT_US)
            .is_none()
        {
            return Err("USBCMD.RS did not stop the controller; USBSTS.HCH stayed 0");
        }
    }
    ctl.write32(ctl.op, USBCMD, USBCMD_HCRST);
    if ctl
        .wait_bits(ctl.op, USBSTS, USBSTS_CNR, false, RESET_TIMEOUT_US)
        .is_none()
    {
        return Err(
            "USBSTS.CNR (offset 0x04, bit 11) stayed 1 after HCRST; expected 0 within 100000 us",
        );
    }
    // Clear the reset latch and any stale status, then confirm the controller
    // is halted as the specification requires after a reset.
    ctl.write32(ctl.op, USBCMD, 0);
    ctl.write32(ctl.op, USBSTS, USBSTS_EINT | USBSTS_HCE);
    if ctl.status() & USBSTS_HCH == 0 {
        return Err("USBSTS.HCH (offset 0x04, bit 0) is 0 after reset; expected 1");
    }
    Ok(ctl.read32(ctl.op, USBSTS))
}

fn program_structures(ctl: &mut Controller, scratchpad: u32) -> Result<(), &'static str> {
    // Device Context Base Address Array: one 64-bit pointer per slot, index 0
    // reserved for the scratchpad array pointer.
    zero_page(ptr::addr_of_mut!(DCBAA));
    let mut device = 0usize;
    while device < MAX_DEVICES {
        zero_page(device_slot(ptr::addr_of_mut!(DEV_CTX), device));
        zero_page(device_slot(ptr::addr_of_mut!(EP0_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(EPIN_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_IN_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_OUT_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_PACKET), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_DATA), device));
        zero_page(device_slot(ptr::addr_of_mut!(REPORTS), device));
        device += 1;
    }
    write_trb(page_address(ptr::addr_of_mut!(CMD_RING)), 0, Trb::empty());
    for index in 0..CMD_TRBS {
        write_trb(
            page_address(ptr::addr_of_mut!(CMD_RING)),
            index,
            Trb::empty(),
        );
    }
    for index in 0..EVT_TRBS {
        write_trb(
            page_address(ptr::addr_of_mut!(EVT_RING)),
            index,
            Trb::empty(),
        );
    }
    ctl.cmd = Ring::new(CMD_TRBS);
    ctl.ep0 = [Ring::new(EP0_TRBS); MAX_DEVICES];
    ctl.epin = [Ring::new(EPIN_TRBS); MAX_DEVICES];
    ctl.msc_in = [Ring::new(MSC_TRBS); MAX_DEVICES];
    ctl.msc_out = [Ring::new(MSC_TRBS); MAX_DEVICES];
    // Command ring: the initial producer cycle state is one.
    write_trb(
        page_address(ptr::addr_of_mut!(CMD_RING)),
        CMD_TRBS - 1,
        Trb {
            param: page_address(ptr::addr_of_mut!(CMD_RING)),
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );

    if scratchpad > 0 {
        if scratchpad as usize > MAX_SCRATCHPAD {
            return Err("controller asks for more scratchpad pages than this driver owns");
        }
        let array = page_address(ptr::addr_of_mut!(SCRATCH_ARRAY));
        let mut index = 0usize;
        while index < scratchpad as usize {
            // SAFETY: `index` is below MAX_SCRATCHPAD, so the pointer stays
            // inside the scratchpad page array, and the array page holds one
            // 64-bit pointer per entry.
            let page =
                unsafe { page_address((ptr::addr_of_mut!(SCRATCH) as *mut Page).add(index)) };
            unsafe { ptr::write_volatile((array + index as u64 * 8) as *mut u64, page) };
            index += 1;
        }
        // SAFETY: DCBAA index 0 is the scratchpad array pointer by definition.
        unsafe { ptr::write_volatile(page_address(ptr::addr_of_mut!(DCBAA)) as *mut u64, array) };
    }

    ctl.write64(ctl.op, DCBAAP, page_address(ptr::addr_of_mut!(DCBAA)));
    ctl.write32(ctl.op, CONFIG, ctl.max_slots as u32);
    ctl.write32(ctl.op, DNCTRL, 0);

    // Command Ring Control Register: the command ring base address in bits
    // 63:4 (bits 3:0 are reserved) and RCS=1, the initial producer cycle state.
    // HCRST resets CRCR to zero; without this write every command stays unseen.
    ctl.write64(
        ctl.op,
        CRCR,
        command_ring_crcr(page_address(ptr::addr_of_mut!(CMD_RING))),
    );

    // Event Ring Segment Table: one segment of EVT_TRBS TRBs.
    let erst = page_address(ptr::addr_of_mut!(ERST));
    // SAFETY: the ERST page is driver-owned and one entry is used.
    unsafe {
        ptr::write_volatile(erst as *mut u64, page_address(ptr::addr_of_mut!(EVT_RING)));
        ptr::write_volatile((erst + 8) as *mut u32, EVT_TRBS as u32);
        ptr::write_volatile((erst + 12) as *mut u32, 0);
    }
    ctl.write32(ctl.rt, ERSTSZ, 1);
    ctl.write64(ctl.rt, ERSTBA, erst);
    // Interrupts stay masked; the shell thread polls the event ring.
    ctl.write32(ctl.rt, IMAN, 0);
    ctl.erase_events();
    Ok(())
}

fn start_controller(ctl: &mut Controller) -> Result<u64, &'static str> {
    let command = ctl.usbcmd();
    ctl.write32(ctl.op, USBCMD, command | USBCMD_RS);
    match ctl.wait_bits(ctl.op, USBSTS, USBSTS_HCH, false, RUN_TIMEOUT_US) {
        Some(elapsed) => {
            if ctl.status() & USBSTS_HCE != 0 {
                return Err("USBSTS.HCE (offset 0x04, bit 12) is set after USBCMD.RS");
            }
            Ok(elapsed)
        }
        None => Err("USBCMD.RS was set but USBSTS.HCH stayed 1; controller never reached RUNNING"),
    }
}

fn port_reset(ctl: &mut Controller, port: u8) -> Result<(u32, u8), &'static str> {
    let offset = ctl.port_offset(port);
    let mut status = ctl.read32(ctl.op, offset);
    if status & PORTSC_CCS == 0 {
        ctl.write32(
            ctl.op,
            offset,
            (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
        );
        return Err("no device connected");
    }
    if status & PORTSC_PP == 0 {
        ctl.write32(ctl.op, offset, (status & PORTSC_PRESERVE) | PORTSC_PP);
        status |= PORTSC_PP;
    }
    // Clear stale change bits first, or a leftover PRC would satisfy the wait
    // below before this reset had done anything.
    ctl.write32(
        ctl.op,
        offset,
        (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
    );
    ctl.write32(ctl.op, offset, (status & PORTSC_PRESERVE) | PORTSC_PR);
    if ctl
        .wait_bits(ctl.op, offset, PORTSC_PRC, true, PORT_TIMEOUT_US)
        .is_none()
    {
        return Err("PORTSC.PRC (offset 0x402+16*(port-1), bit 21) never set after a port reset");
    }
    status = ctl.read32(ctl.op, offset);
    ctl.write32(
        ctl.op,
        offset,
        (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
    );
    if status & PORTSC_CCS == 0 {
        return Err("device disconnected during the port reset");
    }
    if status & PORTSC_PED == 0 {
        return Err("port enabled bit is 0 after the port reset");
    }
    if status & PORTSC_OCA != 0 {
        return Err("port reports an over-current condition");
    }
    let speed = ((status & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT) as u8;
    Ok((status, speed))
}

fn enable_slot(ctl: &mut Controller) -> Result<u8, &'static str> {
    let (code, slot) = ctl.command(Trb {
        param: 0,
        status: 0,
        control: command_trb_control(TRB_ENABLE_SLOT, 0),
    })?;
    if code != CC_SUCCESS || slot == 0 {
        return Err("Enable Slot did not return a slot id");
    }
    Ok(slot)
}

fn address_device(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
) -> Result<u8, &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let ep0_ring = device_page(ptr::addr_of_mut!(EP0_RING), index);
    let device_ctx = device_page(ptr::addr_of_mut!(DEV_CTX), index);
    // The output device context for this slot must be blank, and the array must
    // point at it; otherwise the controller has nowhere to put the slot state.
    zero_page(device_slot(ptr::addr_of_mut!(DEV_CTX), index));
    zero_page(device_slot(ptr::addr_of_mut!(EP0_RING), index));
    // SAFETY: `slot` is the id Enable Slot returned, so it is below MaxSlots and
    // inside the DCBAA page.
    unsafe {
        ptr::write_volatile(
            (page_address(ptr::addr_of_mut!(DCBAA)) + slot as u64 * 8) as *mut u64,
            device_ctx,
        )
    };
    ctl.ep0[index] = Ring::new(EP0_TRBS);
    write_trb(
        ep0_ring,
        EP0_TRBS - 1,
        Trb {
            param: ep0_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    let max_packet: u16 = match speed {
        2 | 1 => 8, // low and full speed
        3 => 64,    // high speed
        _ => 512,   // super speed
    };
    let slot_ctx = slot_context(speed, 1, port, 0);
    let ep0_ctx = endpoint_context(EP_TYPE_CONTROL, max_packet, 0, ep0_ring, 8);
    let context = input_context(0, 0b11, slot_ctx, Some(ep0_ctx), None);
    let (code, completed_slot) = ctl.command(Trb {
        param: context,
        status: 0,
        control: command_trb_control(TRB_ADDRESS_DEVICE, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Address Device failed");
    }
    if completed_slot != 0 && completed_slot != slot {
        return Err("Address Device completed for the wrong slot");
    }
    // The controller writes the assigned address into the output slot context.
    // SAFETY: the controller wrote the slot context at offset 0 of the page
    // registered in the DCBAA; DW3 bits 7:0 hold the device address.
    let address = unsafe { ptr::read_volatile((device_ctx + 12) as *const u32) } as u8;
    if address == 0 {
        return Err("Address Device completed but the slot context holds no address");
    }
    Ok(address)
}

fn reset_device(ctl: &mut Controller, slot: u8) -> Result<(), &'static str> {
    let (code, _) = ctl.command(Trb {
        param: 0,
        status: 0,
        control: command_trb_control(TRB_RESET_DEVICE, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Reset Device failed on a USB 2 port");
    }
    Ok(())
}

// ----------------------------- mass storage --------------------------------

/// What the boot log, the `usb` command and the block layer can say about one
/// stick. There is one record per device index, so a second stick never
/// overwrites the first one's geometry, and a removed stick keeps its record
/// with `state` "gone".
#[derive(Clone, Copy)]
pub struct StorageInfo {
    /// A stick was found on this device, whether or not it still works.
    pub present: bool,
    /// True while the stick is still in its port and answers commands.
    pub ready: bool,
    /// Device index in the controller's per-device table.
    pub device: u8,
    pub port: u8,
    pub slot: u8,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
    pub removable: bool,
    pub max_lun: u8,
    pub lun: u8,
    /// Logical block length the device reported. The block layer needs 512.
    pub block_bytes: u32,
    /// Last addressable logical block, from READ CAPACITY(10).
    pub last_lba: u32,
    /// Whole 512-byte sectors on the medium.
    pub sectors: u64,
    pub state: &'static str,
    pub error: &'static str,
}

impl StorageInfo {
    const EMPTY: StorageInfo = StorageInfo {
        present: false,
        ready: false,
        device: NO_DEVICE,
        port: 0,
        slot: 0,
        vendor: [0; 8],
        product: [0; 16],
        revision: [0; 4],
        removable: false,
        max_lun: 0,
        lun: 0,
        block_bytes: 0,
        last_lba: 0,
        sectors: 0,
        state: "not initialised",
        error: "no USB mass storage device",
    };
}

static mut STORAGE: [StorageInfo; MAX_DEVICES] = [StorageInfo::EMPTY; MAX_DEVICES];

/// Every stick record the controller holds, in device order.
pub fn storages() -> [StorageInfo; MAX_DEVICES] {
    // SAFETY: written during boot and on removal, then copied out for
    // diagnostics.
    unsafe { STORAGE }
}

/// The record of one device index.
pub fn storage_of(device: usize) -> StorageInfo {
    let all = storages();
    all[device.min(MAX_DEVICES - 1)]
}

/// The stick the block layer talks to: the first one that is still ready,
/// otherwise the first one that was found, so the shell can say why it is not
/// readable. `None` when no stick was found at all.
pub fn storage() -> Option<StorageInfo> {
    let all = storages();
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if all[index].present && all[index].ready {
            return Some(all[index]);
        }
        index += 1;
    }
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if all[index].present {
            return Some(all[index]);
        }
        index += 1;
    }
    None
}

pub fn storage_present() -> bool {
    matches!(storage(), Some(info) if info.present)
}

/// Record that the stick at `device` failed a probe or a transfer. The record
/// keeps its slot, port and geometry so the shell can still name the stick.
fn storage_fail(device: usize, error: &'static str) {
    let index = device.min(MAX_DEVICES - 1);
    let entry = controller().devices.get(index).copied();
    // SAFETY: single-threaded boot path, and the transport is not usable after
    // a failed command.
    unsafe {
        let record = &mut STORAGE[index];
        record.present = true;
        record.ready = false;
        record.device = index as u8;
        if let Some(entry) = entry {
            record.port = entry.port;
            record.slot = entry.slot;
        }
        record.state = "failed";
        record.error = error;
    }
    kprintln!("[ xhci ] storage     {}", error);
}

/// Record that the stick at `device` left its port. Every later read fails with
/// the reason instead of waiting for a device that is not there.
fn mark_storage_gone(device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    // SAFETY: single-threaded polling path.
    unsafe {
        let record = &mut STORAGE[index];
        if record.present {
            record.ready = false;
            record.slot = 0;
            record.state = "gone";
            record.error = "the device was removed";
        }
    }
}

/// One byte of a device's mass-storage data page.
fn msc_data_byte(device: usize, offset: usize) -> u8 {
    let address = device_page(ptr::addr_of_mut!(MSC_DATA), device) + offset as u64;
    // SAFETY: the caller keeps `offset` inside the 4096-byte page.
    unsafe { ptr::read_volatile(address as *const u8) }
}

/// One stick as the block layer sees it: its device index in the controller's
/// per-device arrays. The rings, the data page and the slot all come from that
/// index, so two sticks never share transport state.
struct Stick {
    device: usize,
}

impl usb_block::Transport for Stick {
    fn execute(
        &mut self,
        command: usb_msc::Command,
        out: &mut [u8],
    ) -> Result<usize, usb_msc::Error> {
        controller().msc_command(self.device, command, out)
    }

    fn reset(&mut self) -> Result<(), usb_msc::Error> {
        controller().msc_recover(self.device);
        Ok(())
    }

    fn attached(&self) -> bool {
        controller().devices.attached(self.device)
    }
}

fn controller_geometry(info: &StorageInfo) -> Geometry {
    Geometry {
        last_lba: info.last_lba,
        block_bytes: info.block_bytes,
        sectors: info.sectors,
        removable: info.removable,
        vendor: info.vendor,
        product: info.product,
        revision: info.revision,
    }
}

fn configure_endpoint(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    endpoint: &HidInterface,
) -> Result<u8, &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let ep_ring = device_page(ptr::addr_of_mut!(EPIN_RING), index);
    ctl.epin[index] = Ring::new(EPIN_TRBS);
    write_trb(
        ep_ring,
        EPIN_TRBS - 1,
        Trb {
            param: ep_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    let ep_number = endpoint.endpoint & 0x0F;
    let dci = ep_number * 2 + 1; // interrupt IN endpoints take odd indices
    let slot_ctx = slot_context(speed, dci, port, address);
    let ep_ctx = endpoint_context(
        EP_TYPE_INTERRUPT_IN,
        endpoint.max_packet,
        endpoint.interval,
        ep_ring,
        endpoint.max_packet,
    );
    let add = 1u32 | (1u32 << dci);
    let context = input_context(0, add, slot_ctx, None, Some((1 + dci as u16, ep_ctx)));
    let (code, _) = ctl.command(Trb {
        param: context,
        status: 0,
        control: command_trb_control(TRB_CONFIGURE_ENDPOINT, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Configure Endpoint failed");
    }
    Ok(dci)
}

/// Arm the interrupt IN endpoint of `device` on its next report buffer. Only a
/// HID device gets here: a storage device has no interrupt endpoint, and
/// arming one would make its transfer event arrive while the transport is
/// waiting for a bulk stage.
fn arm_endpoint(ctl: &mut Controller, device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    let Some(entry) = ctl.devices.get(index).copied() else {
        return;
    };
    if !ctl.ready || !entry.attached || entry.slot == 0 || !entry.kind.arms_interrupt() {
        return;
    }
    let report = ctl.report_index[index] % REPORT_BUFFERS as u8;
    ctl.armed_report[index] = report;
    let slot_len = ctl.report_bytes[index].clamp(1, REPORT_STRIDE as u16) as u32;
    let buffer =
        device_page(ptr::addr_of_mut!(REPORTS), index) + report as u64 * REPORT_STRIDE as u64;
    ctl.queue_report(
        index,
        Trb {
            param: buffer,
            status: slot_len,
            control: TRB_IOC | TRB_ISP | (TRB_NORMAL << TRB_TYPE_SHIFT),
        },
    );
    ctl.armed[index] = true;
    ctl.doorbell(entry.slot, entry.dci);
}

/// Configure the two bulk endpoints of a mass-storage interface in one input
/// context. The slot context records the highest device context index in use.
/// Each device has its own bulk rings, so two sticks never share a producer.
fn configure_bulk(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    iface: &MscInterface,
) -> Result<(u8, u8), &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let (in_max_packet, out_max_packet) = iface.packet(speed);
    let in_ring = device_page(ptr::addr_of_mut!(MSC_IN_RING), index);
    let out_ring = device_page(ptr::addr_of_mut!(MSC_OUT_RING), index);
    ctl.msc_in[index] = Ring::new(MSC_TRBS);
    ctl.msc_out[index] = Ring::new(MSC_TRBS);
    write_trb(
        in_ring,
        MSC_TRBS - 1,
        Trb {
            param: in_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    write_trb(
        out_ring,
        MSC_TRBS - 1,
        Trb {
            param: out_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    // Bulk IN endpoints take odd device context indices, bulk OUT even ones.
    let dci_in = (iface.in_address & 0x0F) * 2 + 1;
    let dci_out = (iface.out_address & 0x0F) * 2;
    let entries = dci_in.max(dci_out);
    let slot_ctx = slot_context(speed, entries, port, address);
    let in_ctx = endpoint_context(
        EP_TYPE_BULK_IN,
        in_max_packet,
        0,
        in_ring,
        in_max_packet,
    );
    let out_ctx = endpoint_context(
        EP_TYPE_BULK_OUT,
        out_max_packet,
        0,
        out_ring,
        out_max_packet,
    );
    zero_page(ptr::addr_of_mut!(INPUT_CTX));
    let base = page_address(ptr::addr_of_mut!(INPUT_CTX));
    let add = 1u32 | (1u32 << dci_in) | (1u32 << dci_out);
    write_context(base, 0, &[0, add, 0, 0, 0, 0, 0, 0]);
    write_context(base, 1, &slot_ctx);
    write_context(base, 1 + dci_in as u16, &in_ctx);
    write_context(base, 1 + dci_out as u16, &out_ctx);
    let (code, _) = ctl.command(Trb {
        param: base,
        status: 0,
        control: command_trb_control(TRB_CONFIGURE_ENDPOINT, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Configure Endpoint failed for the bulk endpoints");
    }
    Ok((dci_in, dci_out))
}

/// Set up the bulk-only transport on an addressed mass-storage interface:
/// reset, Get Max LUN, TEST UNIT READY, INQUIRY and READ CAPACITY. The first
/// three can fail on a device that has no medium; those results are logged and
/// the ones the block layer needs decide whether the stick is usable.
fn enumerate_storage(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    iface: &MscInterface,
) -> Result<(), &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    ctl.control(
        device,
        usb_msc::set_configuration_setup(iface.config_value),
        0,
        0,
        false,
    )?;
    kprintln!(
        "[ xhci ] config      set to {} | interface {} | class 8/6/0x50 | bulk IN 0x{:02x} | bulk OUT 0x{:02x}",
        iface.config_value,
        iface.interface,
        iface.in_address,
        iface.out_address
    );

    let (dci_in, dci_out) = configure_bulk(ctl, device, slot, speed, port, address, iface)?;
    ctl.devices.set_bulk(
        device,
        dci_in,
        dci_out,
        iface.in_address,
        iface.out_address,
        iface.interface,
    );
    ctl.msc_ready[index] = true;

    // The transport starts with a reset, and the halt is cleared on both bulk
    // endpoints because the previous owner of the port may have left them
    // halted.
    if let Err(error) = ctl.msc_control(
        device,
        usb_msc::bot_reset_setup(iface.interface as u16),
        0,
        false,
    ) {
        ctl.msc_ready[index] = false;
        storage_fail(device, error);
        return Err(error);
    }
    let mut maximum_lun = 0u8;
    match ctl.msc_control(
        device,
        usb_msc::get_max_lun_setup(iface.interface as u16),
        1,
        true,
    ) {
        Ok(1) => maximum_lun = msc_data_byte(device, 0) & 0x0F,
        // A device that refuses the request has LUN 0 only, which is all this
        // driver uses.
        Ok(_) | Err(_) => {}
    }
    ctl.msc_lun[index] = 0;

    if let Err(error) = ctl.msc_command(device, usb_msc::test_unit_ready(), &mut []) {
        kprintln!("[ xhci ] storage     TEST UNIT READY failed: {}", error.as_str());
        let mut sense = [0u8; usb_msc::SENSE_BYTES];
        if ctl
            .msc_command(
                device,
                usb_msc::request_sense(usb_msc::SENSE_BYTES as u8),
                &mut sense,
            )
            .is_ok()
        {
            if let Some((key, code, qualifier)) = usb_msc::sense_key(&sense) {
                kprintln!(
                    "[ xhci ] storage     sense key {:#04x} | asc {:#04x} | ascq {:#04x}",
                    key,
                    code,
                    qualifier
                );
            }
        }
    }

    // INQUIRY and READ CAPACITY are the two answers the block layer needs: the
    // names for the log and the geometry for the reads.
    let mut stick = Stick { device };
    let geometry = match usb_block::probe(&mut stick) {
        Ok(geometry) => geometry,
        Err(error) => {
            ctl.msc_ready[index] = false;
            let gone = error == usb_msc::Error::Removed;
            let message = if gone {
                "the device was removed"
            } else {
                error.as_str()
            };
            storage_fail(device, message);
            return Err(message);
        }
    };
    if !geometry.sector_ok() {
        kprintln!(
            "[ xhci ] storage     block length {} is not 512 bytes; the block layer will refuse it",
            geometry.block_bytes
        );
    }

    // SAFETY: single-threaded boot path; the record is read by the shell and
    // the block layer after.
    unsafe {
        STORAGE[index] = StorageInfo {
            present: true,
            ready: true,
            device: index as u8,
            port,
            slot,
            vendor: geometry.vendor,
            product: geometry.product,
            revision: geometry.revision,
            removable: geometry.removable,
            max_lun: maximum_lun,
            lun: 0,
            block_bytes: geometry.block_bytes,
            last_lba: geometry.last_lba,
            sectors: geometry.sectors,
            state: "ready",
            error: "ok",
        };
    }
    Ok(())
}

/// Read `blocks` whole blocks at `lba` into `out` from the stick the block
/// layer uses. The transport moves at most one page per command, so a longer
/// request becomes several commands, each bounded by its own deadline. A stick
/// that left its port is marked gone here and every later read fails with the
/// reason.
pub fn storage_read(lba: u64, blocks: u32, out: &mut [u8]) -> Result<(), &'static str> {
    let Some(info) = storage() else {
        return Err("no USB mass storage device");
    };
    if !info.ready {
        return Err(match info.state {
            "gone" => "the stick was removed",
            _ => "the USB stick is not ready",
        });
    }
    let device = info.device as usize;
    let geometry = controller_geometry(&info);
    let mut stick = Stick { device };
    match usb_block::read(&mut stick, &geometry, lba, blocks, out) {
        Ok(()) => Ok(()),
        Err(usb_msc::Error::Removed) => {
            controller().msc_ready[device.min(MAX_DEVICES - 1)] = false;
            mark_storage_gone(device);
            Err("the stick was removed")
        }
        Err(error) => Err(error.as_str()),
    }
}

/// Write through the same device-specific bulk rings used for reads.
pub fn storage_write(lba: u64, blocks: u32, data: &mut [u8]) -> Result<(), &'static str> {
    let Some(info) = storage() else {
        return Err("no USB mass storage device");
    };
    if !info.ready {
        return Err("the USB stick is not ready");
    }
    let device = info.device as usize;
    let geometry = controller_geometry(&info);
    let mut stick = Stick { device };
    match usb_block::write(&mut stick, &geometry, lba, blocks, data) {
        Ok(()) => Ok(()),
        Err(usb_msc::Error::Removed) => {
            controller().msc_ready[device.min(MAX_DEVICES - 1)] = false;
            mark_storage_gone(device);
            Err("the stick was removed")
        }
        Err(error) => Err(error.as_str()),
    }
}

/// Commit prior WRITE(10) commands on the selected stick.
pub fn storage_flush() -> Result<(), &'static str> {
    let Some(info) = storage() else {
        return Err("no USB mass storage device");
    };
    if !info.ready {
        return Err("the USB stick is not ready");
    }
    let device = info.device as usize;
    let mut stick = Stick { device };
    match usb_block::flush(&mut stick) {
        Ok(()) => Ok(()),
        Err(usb_msc::Error::Removed) => {
            controller().msc_ready[device.min(MAX_DEVICES - 1)] = false;
            mark_storage_gone(device);
            Err("the stick was removed")
        }
        Err(error) => Err(error.as_str()),
    }
}

