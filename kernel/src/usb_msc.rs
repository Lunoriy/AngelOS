//! ANGEL USB MSC — bulk-only transport and SCSI command bytes, no controller.
//!
//! The pieces here are the ones that can be proven on a host: the
//! command block wrapper and command status wrapper layouts, the SCSI command
//! bytes a USB stick answers, the parsers for the few replies the driver reads,
//! and the error classification of one bulk-only exchange.
//!
//! `kernel/src/xhci.rs` and `kernel/src/ehci.rs` move the bytes; this file owns
//! the wire format and the decision what a reply means. `tests/usb_storage.rs`
//! compiles this file into a host binary unchanged.

// ------------------------------- constants --------------------------------

/// Command block wrapper: 31 bytes, little-endian fields.
pub const CBW_BYTES: usize = 31;
/// Command status wrapper: 13 bytes, little-endian fields.
pub const CSW_BYTES: usize = 13;
/// The CSW lands after the CBW in the driver's packet page, so one cache line
/// holds both and neither overlaps the data page.
pub const CSW_OFFSET: usize = 64;
pub const CB_LEN_MAX: usize = 16;

/// "USBC" in little-endian byte order.
pub const CBW_SIGNATURE: u32 = 0x4342_5355;
/// "USBS" in little-endian byte order.
pub const CSW_SIGNATURE: u32 = 0x5342_5355;

/// `bCSWStatus` values.
pub const STATUS_PASSED: u8 = 0;
pub const STATUS_FAILED: u8 = 1;
pub const STATUS_PHASE: u8 = 2;

/// Class requests of interface class 8, subclass 6, protocol 0x50.
pub const REQUEST_BOT_RESET: u8 = 0xFF;
pub const REQUEST_GET_MAX_LUN: u8 = 0xFE;
/// Standard request the driver also needs: Clear Feature(ENDPOINT_HALT).
pub const REQUEST_CLEAR_HALT: u8 = 0x01;

/// xHCI transfer-event completion codes this file names.
pub const COMPLETE_SUCCESS: u32 = 1;
pub const COMPLETE_STALL: u32 = 6;
pub const COMPLETE_SHORT_PACKET: u32 = 13;

pub const INQUIRY_BYTES: usize = 36;
pub const CAPACITY_BYTES: usize = 8;
pub const SENSE_BYTES: usize = 18;
/// Largest data payload one bulk transfer carries. The driver reads a whole
/// number of 512-byte blocks into one 4096-byte page.
pub const MAX_TRANSFER_BYTES: u32 = 4096;
/// READ(10) can ask for 65535 blocks in one command; the driver asks for at
/// most one page per transfer and repeats.
pub const MAX_BLOCKS_PER_TRANSFER: u16 = 8;

// -------------------------------- errors ----------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No transfer event arrived before the deadline.
    Timeout,
    /// The device halted the bulk endpoint; a reset is required.
    Stall,
    /// The transfer failed for a reason this driver cannot name.
    Io,
    /// The device left its port before or during the command.
    Removed,
    /// The CSW does not start with "USBS".
    Signature,
    /// The CSW tag is not the tag this command used.
    Tag,
    /// `bCSWStatus` is 1: the device refused the command.
    Failed,
    /// `bCSWStatus` is 2: the device is out of phase and lost the transfer.
    Phase,
    /// `bCSWStatus` holds a value the specification does not define.
    Protocol,
    /// Fewer bytes than requested came back or the residue says so.
    ShortRead { expected: u32, moved: u32 },
    /// A command descriptor block is empty or longer than 16 bytes.
    CodeLen,
    /// A field is outside the range the command can carry.
    Range,
}

impl Error {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "no transfer event arrived in time",
            Self::Stall => "the device stalled the bulk endpoint",
            Self::Io => "the bulk transfer failed",
            Self::Removed => "the device was removed",
            Self::Signature => "command status wrapper signature is not USBS",
            Self::Tag => "command status wrapper tag does not match the command",
            Self::Failed => "the device reported a failed command",
            Self::Phase => "the device reported a phase error",
            Self::Protocol => "command status wrapper holds an unknown status",
            Self::ShortRead { .. } => "the device returned fewer bytes than asked",
            Self::CodeLen => "SCSI command length is outside 1..=16 bytes",
            Self::Range => "SCSI field is outside its range",
        }
    }
}

// ----------------------------- link outcome -------------------------------

/// What one bulk transfer says on its own, before the CSW is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// The transfer event reported success and every byte moved.
    Complete,
    /// The transfer event reported a short packet with this many bytes.
    Short { moved: u32 },
    /// Completion code 6: the endpoint halted.
    Stall,
    /// No event before the deadline.
    Timeout,
    /// Any other completion code.
    Failed,
}

/// Classify a transfer event. `code` is the completion code from the event's
/// status dword, or `None` when the wait expired without one.
pub fn link_from_completion(code: Option<u32>, moved: u32) -> Link {
    match code {
        None => Link::Timeout,
        Some(COMPLETE_SUCCESS) => Link::Complete,
        Some(COMPLETE_SHORT_PACKET) => Link::Short { moved },
        Some(COMPLETE_STALL) => Link::Stall,
        Some(_) => Link::Failed,
    }
}

// ------------------------------- exchange ---------------------------------

/// One bulk-only exchange: one CBW, one optional data stage, one CSW.
///
/// The driver builds this, moves the bytes, and asks this type what the results
/// mean. Keeping the decision here is what makes a stall, a wrong signature, a
/// timeout and a short read testable without a stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub tag: u32,
    pub lun: u8,
    pub in_data: bool,
    pub expected: u32,
}

impl Exchange {
    pub const fn new(tag: u32, lun: u8, in_data: bool, expected: u32) -> Self {
        Self {
            tag,
            lun,
            in_data,
            expected,
        }
    }

    /// Build the 31-byte CBW for one SCSI command.
    pub fn cbw(&self, cb: &[u8]) -> Result<[u8; CBW_BYTES], Error> {
        if cb.is_empty() || cb.len() > CB_LEN_MAX {
            return Err(Error::CodeLen);
        }
        let mut out = [0u8; CBW_BYTES];
        put_u32(&mut out, 0, CBW_SIGNATURE);
        put_u32(&mut out, 4, self.tag);
        put_u32(&mut out, 8, self.expected);
        out[12] = if self.in_data { 0x80 } else { 0x00 };
        out[13] = self.lun & 0x0F;
        // Bits 4:0 hold the length; bits 7:5 stay zero, as the specification
        // requires for a CDB of 16 bytes or fewer.
        out[14] = cb.len() as u8;
        out[15..15 + cb.len()].copy_from_slice(cb);
        Ok(out)
    }

    /// Check the data stage. A command without data has nothing to check.
    pub fn data(&self, link: Link) -> Result<u32, Error> {
        match link {
            // A complete transfer moved every byte. Only the CSW residue can
            // contradict that, and `finish` reads it.
            Link::Complete => Ok(self.expected),
            Link::Short { moved } => {
                if moved < self.expected {
                    Err(Error::ShortRead {
                        expected: self.expected,
                        moved,
                    })
                } else {
                    Ok(moved)
                }
            }
            Link::Stall => Err(Error::Stall),
            Link::Timeout => Err(Error::Timeout),
            Link::Failed => Err(Error::Io),
        }
    }

    /// Check the CSW against this exchange and return how many data bytes the
    /// device moved.
    pub fn finish(&self, csw: &[u8; CSW_BYTES]) -> Result<u32, Error> {
        if get_u32(csw, 0) != CSW_SIGNATURE {
            return Err(Error::Signature);
        }
        if get_u32(csw, 4) != self.tag {
            return Err(Error::Tag);
        }
        let residue = get_u32(csw, 8);
        match csw[12] {
            STATUS_PASSED => {
                if residue > self.expected {
                    return Err(Error::Range);
                }
                if self.in_data && residue > 0 {
                    return Err(Error::ShortRead {
                        expected: self.expected,
                        moved: self.expected - residue,
                    });
                }
                Ok(self.expected - residue)
            }
            STATUS_FAILED => Err(Error::Failed),
            STATUS_PHASE => Err(Error::Phase),
            _ => Err(Error::Protocol),
        }
    }
}

// --------------------------- SCSI commands --------------------------------

/// One command descriptor block plus the transfer it implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    pub cb: [u8; CB_LEN_MAX],
    pub len: u8,
    pub in_data: bool,
    pub data_bytes: u32,
}

impl Command {
    const fn new(cb: [u8; CB_LEN_MAX], len: u8, in_data: bool, data_bytes: u32) -> Self {
        Self {
            cb,
            len,
            in_data,
            data_bytes,
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.cb[..self.len as usize]
    }
}

/// TEST UNIT READY (0x00). No data; success means the medium is present.
pub fn test_unit_ready() -> Command {
    Command::new([0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 6, false, 0)
}

/// REQUEST SENSE (0x03). The sense data explains a failed command.
pub fn request_sense(allocation: u8) -> Command {
    let length = allocation.max(SENSE_BYTES as u8);
    Command::new(
        [0x03, 0, 0, 0, length, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        6,
        true,
        length as u32,
    )
}

/// INQUIRY (0x12). Standard inquiry data: vendor, product, revision.
pub fn inquiry(allocation: u16) -> Command {
    if allocation < INQUIRY_BYTES as u16 {
        return Command::new([0; CB_LEN_MAX], 6, true, 0);
    }
    if allocation > u8::MAX as u16 {
        return Command::new([0; CB_LEN_MAX], 6, true, 0);
    }
    Command::new(
        [
            0x12,
            0,
            0,
            0,
            allocation as u8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        6,
        true,
        allocation as u32,
    )
}

/// READ CAPACITY(10) (0x25). Returns the last LBA and the block length.
pub fn read_capacity_10() -> Command {
    Command::new(
        [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        10,
        true,
        CAPACITY_BYTES as u32,
    )
}

/// READ(10) (0x28) of whole blocks. The block length comes from READ CAPACITY,
/// not from a guess, so the CBW length always matches the device.
pub fn read_10(lba: u32, blocks: u16, block_bytes: u32) -> Result<Command, Error> {
    if blocks == 0 || block_bytes == 0 {
        return Err(Error::Range);
    }
    let bytes = blocks as u64 * block_bytes as u64;
    if bytes > u32::MAX as u64 {
        return Err(Error::Range);
    }
    Ok(Command::new(
        [
            0x28,
            0,
            (lba >> 24) as u8,
            (lba >> 16) as u8,
            (lba >> 8) as u8,
            lba as u8,
            0,
            (blocks >> 8) as u8,
            blocks as u8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        10,
        true,
        bytes as u32,
    ))
}

/// WRITE(10) (0x2A) of whole blocks. The payload goes device-ward in one data
/// stage and carries the same block length READ CAPACITY reported.
pub fn write_10(lba: u32, blocks: u16, block_bytes: u32) -> Result<Command, Error> {
    if blocks == 0 || block_bytes == 0 {
        return Err(Error::Range);
    }
    let bytes = blocks as u64 * block_bytes as u64;
    if bytes > u32::MAX as u64 {
        return Err(Error::Range);
    }
    Ok(Command::new(
        [
            0x2A,
            0,
            (lba >> 24) as u8,
            (lba >> 16) as u8,
            (lba >> 8) as u8,
            lba as u8,
            0,
            (blocks >> 8) as u8,
            blocks as u8,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        10,
        false,
        bytes as u32,
    ))
}

/// SYNCHRONIZE CACHE(10) (0x35). No data; makes prior writes durable.
pub fn synchronize_cache_10() -> Command {
    Command::new(
        [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        10,
        false,
        0,
    )
}

// --------------------------- setup packets --------------------------------

/// GET MAX LUN: class request, device to host, one byte.
pub fn get_max_lun_setup(interface: u16) -> [u8; 8] {
    class_in(REQUEST_GET_MAX_LUN, 0, interface, 1)
}

/// Bulk-Only Mass Storage Reset: class request, host to device, no data.
pub fn bot_reset_setup(interface: u16) -> [u8; 8] {
    class_out(REQUEST_BOT_RESET, 0, interface, 0)
}

/// Clear Feature(ENDPOINT_HALT): standard request on an endpoint address.
pub fn clear_halt_setup(endpoint: u8) -> [u8; 8] {
    setup(0x02, REQUEST_CLEAR_HALT, 0, endpoint as u16, 0)
}

/// SET_CONFIGURATION: standard request, host to device.
pub fn set_configuration_setup(value: u8) -> [u8; 8] {
    setup(0x00, 0x09, value as u16, 0, 0)
}

fn setup(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    [
        request_type,
        request,
        value as u8,
        (value >> 8) as u8,
        index as u8,
        (index >> 8) as u8,
        length as u8,
        (length >> 8) as u8,
    ]
}

fn class_in(request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    setup(0xA1, request, value, index, length)
}

fn class_out(request: u8, value: u16, index: u16, length: u16) -> [u8; 8] {
    setup(0x21, request, value, index, length)
}

// ------------------------------ replies -----------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inquiry {
    /// Peripheral device type, bits 4:0 of byte 0. 0x00 is a direct-access disk.
    pub peripheral: u8,
    /// Bit 7 of byte 1: the medium can be removed.
    pub removable: bool,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
}

/// Parse standard INQUIRY data. Anything shorter than 36 bytes is refused
/// rather than padded: a short reply means the transfer was cut.
pub fn parse_inquiry(data: &[u8]) -> Option<Inquiry> {
    if data.len() < INQUIRY_BYTES {
        return None;
    }
    let mut vendor = [0u8; 8];
    vendor.copy_from_slice(&data[8..16]);
    let mut product = [0u8; 16];
    product.copy_from_slice(&data[16..32]);
    let mut revision = [0u8; 4];
    revision.copy_from_slice(&data[32..36]);
    Some(Inquiry {
        peripheral: data[0] & 0x1F,
        removable: data[1] & 0x80 != 0,
        vendor,
        product,
        revision,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capacity {
    /// Last addressable logical block.
    pub last_lba: u32,
    pub block_bytes: u32,
}

/// Parse READ CAPACITY(10) data. Both fields are big-endian, unlike the CBW.
pub fn parse_capacity(data: &[u8]) -> Option<Capacity> {
    if data.len() < CAPACITY_BYTES {
        return None;
    }
    let block_bytes = get_u32_be(data, 4);
    if block_bytes == 0 {
        return None;
    }
    Some(Capacity {
        last_lba: get_u32_be(data, 0),
        block_bytes,
    })
}

/// Blocks the medium holds, counting the last block. `None` when the block
/// length is not a whole number of 512-byte sectors, which the block layer
/// cannot address.
pub fn sector_count(last_lba: u32, block_bytes: u32) -> Option<u64> {
    if block_bytes == 0 || block_bytes % 512 != 0 {
        return None;
    }
    Some((last_lba as u64 + 1) * (block_bytes / 512) as u64)
}

/// Sense key, additional sense code and qualifier from fixed-format sense data.
pub fn sense_key(data: &[u8]) -> Option<(u8, u8, u8)> {
    if data.len() < 14 {
        return None;
    }
    if data[0] & 0x7F != 0x70 {
        return None;
    }
    Some((data[2] & 0x0F, data[12], data[13]))
}

/// The bytes of a fixed-length text field without its trailing spaces.
pub fn trimmed(field: &[u8]) -> &[u8] {
    let mut end = field.len();
    while end > 0 && (field[end - 1] == b' ' || field[end - 1] == 0) {
        end -= 1;
    }
    &field[..end]
}

// ------------------------------- helpers ----------------------------------

fn put_u32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn get_u32_be(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}
