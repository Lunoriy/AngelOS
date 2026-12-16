//! Host-side unit tests for the firmware decoding in `kernel/src/power.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same source into a host binary:
//!
//!   rustc --edition 2021 --test tests/power.rs -o build/power_test
//!   ./build/power_test
//!
//! Every table here is hand written, byte by byte, so the test states what the
//! specification says and not what some firmware happened to return.

#![allow(dead_code)]

#[path = "../kernel/src/power.rs"]
mod power;

use power::{
    control_word, decode_fadt, decode_rsdp, decode_s5_aml, select_s5, wait_for_off, DecodeError,
    S5Error, WaitOutcome, FADT_BASE_BYTES, FADT_RESET_BYTES, FADT_X_DSDT_BYTES, SLP_ENABLE,
    SLP_TYP_SHIFT,
};

const FADT_BYTES: usize = 244;
const DSDT_ADDR: u32 = 0x7FFD_0000;
const PM1A_EVENT: u32 = 0x0600;
const PM1A_CONTROL: u32 = 0x0604;
const PM1B_CONTROL: u32 = 0x0605;
const PM_TIMER: u32 = 0x0608;
const RESET_PORT: u64 = 0x0CF9;

/// Recompute the checksum byte at offset 9 over the declared table length.
fn seal_fadt(table: &mut [u8; FADT_BYTES]) {
    let declared = u32::from_le_bytes([table[4], table[5], table[6], table[7]]) as usize;
    // A corrupt length field is part of what the decoder has to refuse, so the
    // helper clamps to the buffer instead of panicking on it.
    let length = declared.min(table.len());
    table[9] = 0;
    let mut sum = 0u8;
    for byte in &table[..length] {
        sum = sum.wrapping_add(*byte);
    }
    table[9] = 0u8.wrapping_sub(sum);
}

/// A conforming ACPI 2.0 FADT with one PM1a block and an I/O reset register.
fn fadt() -> [u8; FADT_BYTES] {
    let mut table = [0u8; FADT_BYTES];
    table[0..4].copy_from_slice(b"FACP");
    table[4..8].copy_from_slice(&(FADT_BYTES as u32).to_le_bytes());
    table[8] = 4;
    table[40..44].copy_from_slice(&DSDT_ADDR.to_le_bytes());
    table[46..48].copy_from_slice(&9u16.to_le_bytes());
    table[56..60].copy_from_slice(&PM1A_EVENT.to_le_bytes());
    table[64..68].copy_from_slice(&PM1A_CONTROL.to_le_bytes());
    table[76..80].copy_from_slice(&PM_TIMER.to_le_bytes());
    table[89] = 2;
    table[91] = 4;
    table[116] = 1;
    table[117] = 8;
    table[118] = 0;
    table[120..128].copy_from_slice(&RESET_PORT.to_le_bytes());
    table[128] = 0x06;
    seal_fadt(&mut table);
    table
}

/// A revision 2 RSDP: the 20-byte sum and the 36-byte sum both have to hold.
fn rsdp() -> [u8; 36] {
    let mut table = [0u8; 36];
    table[0..8].copy_from_slice(b"RSD PTR ");
    table[8] = 0;
    table[9..15].copy_from_slice(b"ANGEL ");
    table[15] = 2;
    table[16..20].copy_from_slice(&0x7FFE_E000u32.to_le_bytes());
    table[20..24].copy_from_slice(&36u32.to_le_bytes());
    table[24..32].copy_from_slice(&0x7FFE_F000u64.to_le_bytes());
    seal_rsdp(&mut table);
    table
}

fn seal_rsdp(table: &mut [u8; 36]) {
    table[8] = 0;
    table[32] = 0;
    let mut sum = 0u8;
    for byte in &table[..20] {
        sum = sum.wrapping_add(*byte);
    }
    table[8] = 0u8.wrapping_sub(sum);
    if table[15] >= 2 {
        let mut sum = 0u8;
        for byte in &table[..36] {
            sum = sum.wrapping_add(*byte);
        }
        // Offset 32 is outside the first 20 bytes, so this cannot break the
        // short checksum above it.
        table[32] = 0u8.wrapping_sub(sum);
    }
}

/// A minimal DSDT byte stream defining `Name (_S5, Package (4) { a, b, 0, 0 })`.
fn s5_aml(a: u8, b: u8) -> Vec<u8> {
    vec![
        0x08, b'_', b'S', b'5', b'_', 0x12, 0x08, 0x04, 0x0A, a, 0x0A, b, 0x00, 0x00,
    ]
}

#[test]
fn fadt_decodes_pm1_control_blocks_timer_and_dsdt() {
    let table = fadt();
    let sleep = decode_fadt(&table).expect("a hand written FADT must decode");
    assert_eq!(sleep.pm1a_event, PM1A_EVENT);
    assert_eq!(sleep.pm1a_control, PM1A_CONTROL);
    assert_eq!(sleep.pm1b_control, 0);
    assert_eq!(sleep.pm1_control_len, 2);
    assert_eq!(sleep.pm_timer_port, PM_TIMER);
    assert_eq!(sleep.pm_timer_len, 4);
    assert!(!sleep.pm_timer_64bit);
    assert_eq!(sleep.sci_irq, 9);
    assert!(!sleep.hardware_reduced);
    assert_eq!(sleep.dsdt, Some(DSDT_ADDR as u64));
}

#[test]
fn fadt_decodes_a_second_control_block_when_present() {
    let mut table = fadt();
    table[68..72].copy_from_slice(&PM1B_CONTROL.to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("FADT with PM1b must decode");
    assert_eq!(sleep.pm1b_control, PM1B_CONTROL);
    assert_ne!(sleep.pm1b_control, sleep.pm1a_control);
}

#[test]
fn fadt_timer_extension_flag_and_x_dsdt_are_read_when_present() {
    let mut table = fadt();
    table[112..116].copy_from_slice(&(1u32 << 8).to_le_bytes());
    table[140..148].copy_from_slice(&0x1_0000_0000u64.to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("extended FADT must decode");
    assert!(sleep.pm_timer_64bit);
    assert_eq!(sleep.dsdt, Some(0x1_0000_0000));
}

#[test]
fn fadt_without_pm1_block_has_no_s5_selection() {
    let mut table = fadt();
    table[64..68].copy_from_slice(&0u32.to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("FADT without PM1a must decode");
    assert_eq!(sleep.pm1a_control, 0);
    let s5 = decode_s5_aml(&s5_aml(5, 5)).expect("_S5 must decode");
    assert_eq!(select_s5(&sleep, s5), None);
}

#[test]
fn fadt_with_a_one_byte_control_block_has_no_s5_selection() {
    let mut table = fadt();
    table[89] = 1;
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("FADT with a short block must decode");
    assert_eq!(sleep.pm1_control_len, 1);
    let s5 = decode_s5_aml(&s5_aml(5, 5)).expect("_S5 must decode");
    assert_eq!(select_s5(&sleep, s5), None);
}

#[test]
fn hardware_reduced_fadt_has_no_s5_selection() {
    let mut table = fadt();
    // FLAGS bit 20: HW_REDUCED_ACPI.
    table[112..116].copy_from_slice(&(1u32 << 20).to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("reduced-hardware FADT must decode");
    assert!(sleep.hardware_reduced);
    assert_eq!(
        sleep.reset.map(|register| register.address),
        Some(RESET_PORT)
    );
    let s5 = decode_s5_aml(&s5_aml(5, 5)).expect("_S5 must decode");
    assert_eq!(select_s5(&sleep, s5), None);
}

#[test]
fn fadt_reset_register_decodes_the_gas() {
    let table = fadt();
    let sleep = decode_fadt(&table).expect("FADT must decode");
    let register = sleep.reset.expect("reset register must be present");
    assert_eq!(register.address_space, 1);
    assert_eq!(register.address, RESET_PORT);
    assert_eq!(register.bit_width, 8);
    assert_eq!(register.bit_offset, 0);
    assert_eq!(register.value, 0x06);
}

#[test]
fn fadt_with_a_zero_reset_address_reports_none() {
    let mut table = fadt();
    table[120..128].copy_from_slice(&0u64.to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("FADT must decode");
    assert_eq!(sleep.reset, None);
}

#[test]
fn fadt_before_acpi_2_0_has_no_reset_register() {
    let mut table = fadt();
    table[4..8].copy_from_slice(&(FADT_BASE_BYTES as u32).to_le_bytes());
    table[8] = 1;
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table[..FADT_BASE_BYTES]).expect("ACPI 1.0 FADT must decode");
    assert_eq!(sleep.reset, None);
    assert_eq!(sleep.pm1a_control, PM1A_CONTROL);
}

#[test]
fn fadt_shorter_than_its_own_header_is_refused() {
    let mut table = fadt();
    table[4..8].copy_from_slice(&20u32.to_le_bytes());
    seal_fadt(&mut table);
    assert_eq!(decode_fadt(&table), Err(DecodeError::BadLength));
}

#[test]
fn fadt_length_past_the_buffer_is_refused() {
    let mut table = fadt();
    table[4..8].copy_from_slice(&(FADT_BYTES as u32 + 512).to_le_bytes());
    seal_fadt(&mut table);
    assert_eq!(decode_fadt(&table), Err(DecodeError::BadLength));
}

#[test]
fn buffer_shorter_than_a_header_is_refused() {
    let table = fadt();
    assert_eq!(decode_fadt(&table[..20]), Err(DecodeError::TooShort));
}

#[test]
fn fadt_with_the_wrong_signature_is_refused() {
    let mut table = fadt();
    table[0..4].copy_from_slice(b"APIC");
    seal_fadt(&mut table);
    assert_eq!(decode_fadt(&table), Err(DecodeError::BadSignature));
}

#[test]
fn fadt_with_a_bad_checksum_is_refused() {
    let mut table = fadt();
    table[40] ^= 0x01;
    assert_eq!(decode_fadt(&table), Err(DecodeError::BadChecksum));
}

#[test]
fn rsdp_revision_1_validates_on_the_first_twenty_bytes() {
    let mut table = rsdp();
    table[15] = 1;
    seal_rsdp(&mut table);
    let rsdp = decode_rsdp(&table[..20]).expect("revision 1 RSDP must decode");
    assert_eq!(rsdp.revision, 1);
    assert_eq!(rsdp.length, 20);
    assert_eq!(rsdp.xsdt, 0);
    assert_eq!(rsdp.rsdt, 0x7FFE_E000);
}

#[test]
fn rsdp_revision_2_validates_both_checksums() {
    let table = rsdp();
    let rsdp = decode_rsdp(&table).expect("revision 2 RSDP must decode");
    assert_eq!(rsdp.revision, 2);
    assert_eq!(rsdp.length, 36);
    assert_eq!(rsdp.xsdt, 0x7FFE_F000);
    assert_eq!(rsdp.rsdt, 0x7FFE_E000);
}

#[test]
fn rsdp_bad_signature_is_rejected() {
    let mut table = rsdp();
    table[0] = b'X';
    seal_rsdp(&mut table);
    assert_eq!(decode_rsdp(&table), Err(DecodeError::BadSignature));
}

#[test]
fn rsdp_first_checksum_failure_is_rejected() {
    let mut table = rsdp();
    // One byte inside the first 20 breaks the short sum.
    table[10] ^= 0x20;
    assert_eq!(decode_rsdp(&table), Err(DecodeError::BadChecksum));
}

#[test]
fn rsdp_extended_checksum_failure_is_rejected() {
    let mut table = rsdp();
    // One byte past the first 20 leaves the short sum intact and breaks only
    // the checksum over the whole table.
    table[26] ^= 0x10;
    assert_ne!(table[26], 0);
    assert_eq!(decode_rsdp(&table), Err(DecodeError::BadChecksum));
}

#[test]
fn rsdp_with_a_length_shorter_than_its_header_is_refused() {
    let mut table = rsdp();
    table[20..24].copy_from_slice(&20u32.to_le_bytes());
    seal_rsdp(&mut table);
    assert_eq!(decode_rsdp(&table), Err(DecodeError::BadLength));
}

#[test]
fn rsdp_revision_2_without_the_extension_is_refused() {
    let table = rsdp();
    assert_eq!(decode_rsdp(&table[..20]), Err(DecodeError::TooShort));
}

#[test]
fn s5_object_selects_pm1a_only_when_pm1b_is_absent() {
    let sleep = decode_fadt(&fadt()).expect("FADT must decode");
    let s5 = decode_s5_aml(&s5_aml(5, 5)).expect("_S5 must decode");
    let selection = select_s5(&sleep, s5).expect("S5 must select PM1a");
    assert_eq!(selection.pm1a_sleep_type, 5);
    assert_eq!(selection.pm1b_sleep_type, None);
}

#[test]
fn s5_object_uses_decoded_values_for_both_control_blocks() {
    let mut table = fadt();
    table[68..72].copy_from_slice(&PM1B_CONTROL.to_le_bytes());
    seal_fadt(&mut table);
    let sleep = decode_fadt(&table).expect("FADT must decode");
    let s5 = decode_s5_aml(&s5_aml(3, 4)).expect("_S5 must decode");
    let selection = select_s5(&sleep, s5).expect("S5 must select both blocks");
    assert_eq!(selection.pm1a_sleep_type, 3);
    assert_eq!(selection.pm1b_sleep_type, Some(4));
}

#[test]
fn s5_object_accepts_zero_and_one_constants() {
    let aml = [
        0x08, b'_', b'S', b'5', b'_', 0x12, 0x06, 0x04, 0x00, 0x01, 0x00, 0x00,
    ];
    let s5 = decode_s5_aml(&aml).expect("Zero and One constants must decode");
    assert_eq!(s5.pm1a_sleep_type, 0);
    assert_eq!(s5.pm1b_sleep_type, 1);
}

#[test]
fn s5_object_accepts_the_root_prefix() {
    let mut aml = Vec::new();
    aml.extend_from_slice(&[0x08, b'\\', b'_', b'S', b'5', b'_']);
    aml.extend_from_slice(&s5_aml(6, 7)[5..]);
    let s5 = decode_s5_aml(&aml).expect("root-prefixed _S5 must decode");
    assert_eq!(s5.pm1a_sleep_type, 6);
    assert_eq!(s5.pm1b_sleep_type, 7);
}

#[test]
fn s5_missing_is_reported() {
    let aml = [0x08, b'_', b'S', b'4', b'_', 0x12, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(decode_s5_aml(&aml), Err(S5Error::Missing));
    assert_eq!(decode_s5_aml(&[]), Err(S5Error::Missing));
}

#[test]
fn s5_truncated_package_is_refused() {
    let mut aml = s5_aml(5, 5);
    aml[6] = 0x20;
    assert_eq!(decode_s5_aml(&aml), Err(S5Error::BadPackage));
}

#[test]
fn s5_values_must_fit_three_bits_and_the_pm1_blocks() {
    let sleep = decode_fadt(&fadt()).expect("FADT must decode");
    let wide = decode_s5_aml(&s5_aml(8, 5)).expect("byte constants decode");
    assert_eq!(select_s5(&sleep, wide), None);
    let mut table = fadt();
    table[68..72].copy_from_slice(&PM1B_CONTROL.to_le_bytes());
    seal_fadt(&mut table);
    let sleep_with_pm1b = decode_fadt(&table).expect("FADT must decode");
    let wide_pm1b = decode_s5_aml(&s5_aml(5, 8)).expect("byte constants decode");
    assert_eq!(select_s5(&sleep_with_pm1b, wide_pm1b), None);
    let bad_block = power::Sleep {
        pm1b_control: 0x1_0000,
        ..sleep_with_pm1b
    };
    let normal = decode_s5_aml(&s5_aml(5, 5)).expect("_S5 must decode");
    assert_eq!(select_s5(&bad_block, normal), None);
}

#[test]
fn control_word_places_slp_typ_and_enable() {
    let word = control_word(0x0000, 5);
    assert_eq!(word & SLP_ENABLE, SLP_ENABLE);
    assert_eq!((word >> SLP_TYP_SHIFT) & 0b111, 5);
    assert_eq!(word, 0x3400);
}

#[test]
fn control_word_preserves_firmware_bits() {
    // SCI_EN is bit 0 and stays as firmware left it.
    let word = control_word(0x0001, 0);
    assert_eq!(word & 0x0001, 0x0001);
    assert_eq!(word, 0x2001);
    let word = control_word(0xFFFF, 0);
    assert_eq!((word >> SLP_TYP_SHIFT) & 0b111, 0);
    assert_eq!(word & SLP_ENABLE, SLP_ENABLE);
    assert_eq!(word & 0x0001, 0x0001);
}

#[test]
fn control_word_masks_a_wider_sleep_type() {
    let word = control_word(0, 0b1010);
    assert_eq!((word >> SLP_TYP_SHIFT) & 0b111, 0b010);
    assert_eq!(word, 0x2800);
}

#[test]
fn bounded_wait_spends_its_budget() {
    let mut polls = 0;
    let outcome = wait_for_off(7, || {
        polls += 1;
        false
    });
    assert_eq!(outcome, WaitOutcome::BudgetSpent);
    assert_eq!(polls, 7);
}

#[test]
fn bounded_wait_returns_as_soon_as_the_machine_is_gone() {
    let mut polls = 0;
    let outcome = wait_for_off(100, || {
        polls += 1;
        polls == 3
    });
    assert_eq!(outcome, WaitOutcome::Off);
    assert_eq!(polls, 3);
}

#[test]
fn bounded_wait_with_no_budget_never_polls() {
    let mut polls = 0;
    let outcome = wait_for_off(0, || {
        polls += 1;
        true
    });
    assert_eq!(outcome, WaitOutcome::BudgetSpent);
    assert_eq!(polls, 0);
}

/// The constants the decoder and the writer share must not drift apart.
#[test]
fn field_boundaries_match_the_acpi_layout() {
    assert_eq!(FADT_BASE_BYTES, 116);
    assert_eq!(FADT_RESET_BYTES, 129);
    assert_eq!(FADT_X_DSDT_BYTES, 148);
    assert_eq!(SLP_TYP_SHIFT, 10);
    assert_eq!(SLP_ENABLE, 1 << 13);
}
