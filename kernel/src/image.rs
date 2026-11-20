//! ANGEL IMAGE — locate the loaded PE32+ image and its section permissions.
//!
//! AngelOS! is a UEFI application, so firmware maps the PE image somewhere in
//! RAM and jumps to `efi_main`. W^X needs the real section table, so the image
//! base is recovered by scanning down from a kernel text address for the DOS/NT
//! headers. Every field is validated before it is trusted; no firmware service
//! is called (they are gone after `ExitBootServices`).
//!
//! The scan works because the image is identity-mapped while the own page
//! tables are being built. It is bounded to 64 MiB, far more than the current
//! image size, and rejects any candidate whose `SizeOfImage` does not cover the
//! anchor address.

use core::ptr;

pub const MAX_SECTIONS: usize = 32;

const DOS_MAGIC: u16 = 0x5A4D; // "MZ"
const PE_MAGIC: u32 = 0x0000_4550; // "PE\0\0"
const PE32_PLUS: u16 = 0x20B;
const MACHINE_X64: u16 = 0x8664;
const SCAN_LIMIT: u64 = 64 * 1024 * 1024;
const PAGE: u64 = 4096;

const SECTION_EXECUTE: u32 = 0x2000_0000;
const SECTION_WRITE: u32 = 0x8000_0000;

/// One section with the permissions the loader must apply.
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
    pub headers: u64,
    pub section_count: usize,
    pub sections: [Section; MAX_SECTIONS],
    /// Sections that requested write and execute at the same time. W^X keeps
    /// execute and drops write, and the count is reported at boot.
    pub conflicts: usize,
}

impl Image {
    /// Protection for the page starting at `address`: (writable, executable).
    /// Pages not covered by a section (headers, alignment gaps) are read-only
    /// and non-executable.
    pub fn protection(&self, address: u64) -> (bool, bool) {
        if address < self.base.saturating_add(self.headers) {
            return (false, false);
        }
        let mut protection = (false, false);
        for index in 0..self.section_count {
            let section = self.sections[index];
            if address >= section.start && address < section.start.saturating_add(section.size) {
                protection = (section.writable, section.executable);
            }
        }
        protection
    }
}

/// Read a `u16` from an identity-mapped address.
///
/// # Safety
///
/// `address` must point into mapped RAM and be readable; callers only probe
/// image candidates inside the identity-mapped low memory.
unsafe fn read_u16(address: u64) -> u16 {
    unsafe { ptr::read_unaligned(address as *const u16) }
}

/// # Safety
///
/// Same contract as [`read_u16`].
unsafe fn read_u32(address: u64) -> u32 {
    unsafe { ptr::read_unaligned(address as *const u32) }
}

/// Find the PE image that contains `anchor` (a kernel text address).
pub fn discover(anchor: u64) -> Option<Image> {
    if anchor < PAGE {
        return None;
    }
    let lowest = anchor.saturating_sub(SCAN_LIMIT).max(PAGE);
    let mut candidate = anchor & !(PAGE - 1);
    while candidate >= lowest {
        if let Some(image) = probe(candidate, anchor) {
            return Some(image);
        }
        candidate -= PAGE;
    }
    None
}

fn probe(base: u64, anchor: u64) -> Option<Image> {
    // SAFETY: `base` is a page-aligned address below the kernel text and above
    // the first page, inside the identity-mapped RAM the firmware described.
    unsafe {
        if read_u16(base) != DOS_MAGIC {
            return None;
        }
        let lfanew = read_u32(base + 0x3C) as u64;
        if !(4..=0x1000).contains(&lfanew) {
            return None;
        }
        let pe = base + lfanew;
        if read_u32(pe) != PE_MAGIC {
            return None;
        }
        if read_u16(pe + 4) != MACHINE_X64 {
            return None;
        }
        let section_count = read_u16(pe + 6) as usize;
        let optional_size = read_u16(pe + 20) as usize;
        if section_count == 0 || section_count > MAX_SECTIONS || optional_size < 112 {
            return None;
        }

        let optional = pe + 24;
        if read_u16(optional) != PE32_PLUS {
            return None;
        }
        let image_size = read_u32(optional + 56) as u64;
        let headers = read_u32(optional + 60) as u64;
        if image_size == 0 || headers == 0 || headers > image_size {
            return None;
        }
        let image_end = base.saturating_add(image_size);
        if anchor < base || anchor >= image_end {
            return None;
        }

        let table = optional + optional_size as u64;
        if table + section_count as u64 * 40 > image_end {
            return None;
        }

        let mut image = Image {
            base,
            size: image_size,
            headers,
            section_count: 0,
            sections: [Section {
                start: 0,
                size: 0,
                writable: false,
                executable: false,
            }; MAX_SECTIONS],
            conflicts: 0,
        };

        for index in 0..section_count {
            let entry = table + index as u64 * 40;
            let virtual_size = read_u32(entry + 8) as u64;
            let virtual_address = read_u32(entry + 12) as u64;
            let raw_size = read_u32(entry + 16) as u64;
            let characteristics = read_u32(entry + 36);

            let size = if virtual_size > 0 { virtual_size } else { raw_size };
            if size == 0 {
                continue;
            }
            let start = base.saturating_add(virtual_address);
            if start >= image_end {
                continue;
            }
            let size = size.min(image_end - start);
            let mut writable = characteristics & SECTION_WRITE != 0;
            let executable = characteristics & SECTION_EXECUTE != 0;
            if writable && executable {
                // Never map a page writable and executable at the same time.
                writable = false;
                image.conflicts += 1;
            }

            image.sections[image.section_count] = Section {
                start,
                size,
                writable,
                executable,
            };
            image.section_count += 1;
        }

        if image.section_count == 0 {
            return None;
        }
        Some(image)
    }
}
