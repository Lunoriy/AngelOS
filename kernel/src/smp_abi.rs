//! Frozen ABI of the real-mode AP trampoline page (`ap_tramp.S` -> `ap_tramp.bin`).
//!
//! The BSP copies the blob to `TRAMPOLINE_PAGE` and patches the slots below
//! while the page is writable, then makes it RX and sends SIPI vector 0x08.
//! `smp.rs` validates the blob before every bring-up; `tests/smp.rs` checks the
//! committed binary layout against these same constants.

pub const TRAMPOLINE_PAGE: u64 = 0x8000;
pub const SIPI_VECTOR: u8 = 0x08;
pub const PAGE_BYTES: usize = 4096;

/// Patch slots, relative to the start of the page.
pub const PML4_OFFSET: usize = 0x10;
pub const ENTRY_OFFSET: usize = 0x18;
pub const STACK_OFFSET: usize = 0x20;
pub const BSP_GDT_OFFSET: usize = 0x60;

pub const GDT_OFFSET: usize = 0x30;
pub const GDT_COUNT: usize = 5;
pub const GDT_DESC_OFFSET: usize = 0x58;
pub const REAL_MODE_OFFSET: usize = 0x80;

/// `ljmp $0x0000, $0x8080`: SIPI enters at CS base 0x8000/IP 0 and the far
/// jump switches to the linked 0x80xx addresses.
pub const ENTRY_FAR_JUMP: [u8; 5] = [0xEA, 0x80, 0x80, 0x00, 0x00];

/// Local GDT used only for the 32-bit protected-mode transition.
pub const GDT_DESCRIPTORS: [u64; GDT_COUNT] = [
    0x0000_0000_0000_0000,
    0x00CF_9A00_0000_FFFF, // 0x08: 32-bit code, 4 GiB limit
    0x00CF_9200_0000_FFFF, // 0x10: 32-bit data
    0x00AF_9A00_0000_FFFF, // 0x18: 64-bit code (unused; kernel GDT follows)
    0x00CF_9200_0000_FFFF, // 0x20: 64-bit data (unused)
];

/// Local descriptor pointer: limit 0x27, base 0x8030.
pub const LOCAL_GDT_POINTER: [u8; 6] = [0x27, 0x00, 0x30, 0x80, 0x00, 0x00];

/// First instruction of real mode code at `REAL_MODE_OFFSET`: `cli`.
pub const REAL_MODE_FIRST: u8 = 0xFA;
/// End of the blob: `hlt; jmp -3`.
pub const HALT_LOOP: [u8; 3] = [0xF4, 0xEB, 0xFD];

/// Check the committed trampoline blob against every offset the kernel and the
/// assembly agree on. A stale or truncated `ap_tramp.bin` fails bring-up
/// instead of jumping into garbage on an AP.
pub fn validate(blob: &[u8]) -> Result<(), &'static str> {
    if blob.len() > PAGE_BYTES {
        return Err("AP trampoline exceeds one page");
    }
    if blob.len() < REAL_MODE_OFFSET + HALT_LOOP.len() {
        return Err("AP trampoline blob is truncated");
    }
    if blob[..ENTRY_FAR_JUMP.len()] != ENTRY_FAR_JUMP {
        return Err("AP trampoline entry far jump is wrong");
    }
    if blob[PML4_OFFSET..ENTRY_OFFSET].iter().any(|&byte| byte != 0)
        || blob[ENTRY_OFFSET..GDT_OFFSET].iter().any(|&byte| byte != 0)
        || blob[BSP_GDT_OFFSET..BSP_GDT_OFFSET + LOCAL_GDT_POINTER.len()]
            .iter()
            .any(|&byte| byte != 0)
    {
        return Err("AP trampoline patch slot is not empty in the template");
    }
    for (index, descriptor) in GDT_DESCRIPTORS.iter().enumerate() {
        let start = GDT_OFFSET + index * 8;
        if blob[start..start + 8] != descriptor.to_le_bytes() {
            return Err("AP trampoline local GDT descriptor mismatch");
        }
    }
    if blob[GDT_DESC_OFFSET..GDT_DESC_OFFSET + LOCAL_GDT_POINTER.len()] != LOCAL_GDT_POINTER {
        return Err("AP trampoline local GDT pointer mismatch");
    }
    if blob[REAL_MODE_OFFSET] != REAL_MODE_FIRST {
        return Err("AP trampoline real-mode entry is not cli");
    }
    if !blob.ends_with(&HALT_LOOP) {
        return Err("AP trampoline halt loop is missing");
    }
    Ok(())
}
