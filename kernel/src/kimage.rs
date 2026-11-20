//! Kernel image layout for the bare-metal target.
//!
//! Unlike the legacy UEFI PE image, the split kernel is a fixed-address ELF
//! with linker-provided section boundaries. The loader copies those segments
//! to `0x0100_0000`; the page-table builder uses the same symbols to make text
//! RX, rodata RO/NX and data/BSS RW/NX without parsing a PE header.

#[derive(Clone, Copy)]
pub struct Section {
    pub start: u64,
    pub size: u64,
    pub writable: bool,
    pub executable: bool,
}

pub struct Image {
    pub base: u64,
    pub size: u64,
    pub section_count: usize,
    pub sections: [Section; 4],
    pub conflicts: usize,
}

impl Image {
    /// Protection for the page at `address`: (writable, executable). Gaps in
    /// the image are read-only and non-executable.
    pub fn protection(&self, address: u64) -> (bool, bool) {
        for section in &self.sections[..self.section_count] {
            if address >= section.start && address < section.start.saturating_add(section.size) {
                return (section.writable, section.executable);
            }
        }
        (false, false)
    }
}

extern "C" {
    static __kernel_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __data_end: u8;
    static __kernel_end: u8;
}

fn address(symbol: &u8) -> u64 {
    symbol as *const u8 as u64
}

pub fn discover() -> Option<Image> {
    // SAFETY: these linker symbols are defined by kernel/kernel.ld and have
    // static storage; taking their address does not dereference them.
    let start = unsafe { address(&__kernel_start) };
    let text_end = unsafe { address(&__text_end) };
    let rodata_end = unsafe { address(&__rodata_end) };
    let data_end = unsafe { address(&__data_end) };
    let end = unsafe { address(&__kernel_end) };
    if start == 0 || end <= start || text_end < start || rodata_end < text_end || data_end < rodata_end || end < data_end {
        return None;
    }

    let sections = [
        Section { start, size: text_end - start, writable: false, executable: true },
        Section { start: text_end, size: rodata_end - text_end, writable: false, executable: false },
        Section { start: rodata_end, size: data_end - rodata_end, writable: true, executable: false },
        Section { start: data_end, size: end - data_end, writable: true, executable: false },
    ];
    Some(Image {
        base: start,
        size: end - start,
        section_count: sections.len(),
        sections,
        conflicts: 0,
    })
}
