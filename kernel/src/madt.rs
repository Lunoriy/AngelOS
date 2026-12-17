//! Pure ACPI MADT entry-stream parser for the enabled CPU list.
//!
//! `acpi.rs` reads the table bytes through the kernel's volatile accessor and
//! passes a byte closure; host tests under `tests/smp.rs` feed a hand-written
//! MADT byte stream. No kernel dependencies are used here on purpose.

/// Upper bound for the CPU list. Firmware with more enabled CPUs sets
/// `overflow`; the caller refuses to start APs in that case.
pub const MAX_CPUS: usize = 64;

/// SDT header (36 bytes) + Local APIC address (4) + flags (4).
pub const ENTRY_OFFSET: usize = 44;

pub struct CpuList {
    pub ids: [u32; MAX_CPUS],
    pub len: usize,
    /// Every enabled LAPIC/x2APIC entry, including IDs beyond `MAX_CPUS`.
    pub enabled_total: usize,
    pub overflow: bool,
    pub end_offset: usize,
    pub first: (u8, u8, u32),
}

impl CpuList {
    const fn new() -> Self {
        Self {
            ids: [0; MAX_CPUS],
            len: 0,
            enabled_total: 0,
            overflow: false,
            end_offset: ENTRY_OFFSET,
            first: (0, 0, 0),
        }
    }
}

fn push_cpu(list: &mut CpuList, id: u32) {
    list.enabled_total += 1;
    if list.len < MAX_CPUS {
        list.ids[list.len] = id;
        list.len += 1;
    } else {
        list.overflow = true;
    }
}

/// Parse enabled LAPIC (type 0) and x2APIC (type 9) entries from a MADT.
/// `length` is the full ACPI table length and `read(offset)` returns the byte
/// at that table offset. Malformed entries stop the walk at their start, the
/// same way the prior inline parser behaved.
pub fn parse_cpu_list(length: usize, read: impl Fn(usize) -> u8) -> CpuList {
    let mut list = CpuList::new();
    let read_u32 = |offset: usize| {
        u32::from_le_bytes([
            read(offset),
            read(offset + 1),
            read(offset + 2),
            read(offset + 3),
        ])
    };

    let mut offset = ENTRY_OFFSET;
    if offset + 2 <= length {
        let kind = read(offset);
        let entry_len = read(offset + 1);
        let flags = if entry_len >= 8 && offset + 8 <= length {
            read_u32(offset + 4)
        } else {
            0
        };
        list.first = (kind, entry_len, flags);
    }
    while offset + 2 <= length {
        let kind = read(offset);
        let entry_len = read(offset + 1) as usize;
        if entry_len < 2 || offset + entry_len > length {
            break;
        }
        match kind {
            // Processor Local APIC: ID at +3, flags bit 0 = enabled.
            0 if entry_len >= 8 => {
                if read_u32(offset + 4) & 1 != 0 {
                    push_cpu(&mut list, read(offset + 3) as u32);
                }
            }
            // Processor Local x2APIC: 32-bit ID at +4, flags bit 0 = enabled.
            9 if entry_len >= 16 => {
                if read_u32(offset + 8) & 1 != 0 {
                    push_cpu(&mut list, read_u32(offset + 4));
                }
            }
            _ => {}
        }
        offset += entry_len;
    }
    list.end_offset = offset;
    list
}
