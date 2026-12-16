//! Host-side unit tests for `kernel/src/storage/nvme/protocol.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same protocol source into a host binary:
//!
//!   rustc --edition 2021 --test tests/nvme_logic.rs -o build/nvme_logic_test
//!   ./build/nvme_logic_test
//!
//! It needs no crate, no target and no device. `scripts/test-nvme.sh` runs it,
//! then runs the QEMU NVMe proof.

#![allow(dead_code)]

#[path = "../kernel/src/storage/nvme/protocol.rs"]
mod protocol;

use protocol::*;

fn u32_at(entry: &[u8; SQE_BYTES], offset: usize) -> u32 {
    u32::from_le_bytes([
        entry[offset],
        entry[offset + 1],
        entry[offset + 2],
        entry[offset + 3],
    ])
}

fn u64_at(entry: &[u8; SQE_BYTES], offset: usize) -> u64 {
    u64::from_le_bytes([
        entry[offset],
        entry[offset + 1],
        entry[offset + 2],
        entry[offset + 3],
        entry[offset + 4],
        entry[offset + 5],
        entry[offset + 6],
        entry[offset + 7],
    ])
}

#[test]
fn identify_controller_packs_opcode_cid_and_nsid() {
    let entry = identify_controller_sqe(0x1234, 0x1122_3344_5566_7788);
    assert_eq!(u32_at(&entry, 0), 0x1234_0006);
    assert_eq!(u32_at(&entry, 4), 0);
    assert_eq!(u64_at(&entry, 24), 0x1122_3344_5566_7788);
    assert_eq!(u32_at(&entry, 40), CNS_CONTROLLER);
    assert_eq!(u32_at(&entry, 44), 0);
}

#[test]
fn identify_namespace_sets_nsid_one_and_cns_zero() {
    let entry = identify_namespace_sqe(7, 1, 0x2000);
    assert_eq!(u32_at(&entry, 0), (7 << 16) | ADMIN_OP_IDENTIFY as u32);
    assert_eq!(u32_at(&entry, 4), 1);
    assert_eq!(u64_at(&entry, 24), 0x2000);
    assert_eq!(u32_at(&entry, 40), CNS_NAMESPACE);
    assert_eq!(u32_at(&entry, 44), 0);
}

#[test]
fn set_features_number_of_queues_requests_zero_based_one_pair() {
    let entry = set_features_num_queues_sqe(3);
    assert_eq!(u32_at(&entry, 0), (3 << 16) | ADMIN_OP_SET_FEATURES as u32);
    assert_eq!(u32_at(&entry, 4), 0);
    assert_eq!(u64_at(&entry, 24), 0);
    assert_eq!(u32_at(&entry, 40), FEATURE_NUM_QUEUES as u32);
    assert_eq!(u32_at(&entry, 44), 0);
    assert_eq!(u32_at(&entry, 48), 0);
}

#[test]
fn create_io_cq_packs_queue_id_depth_and_pc() {
    let entry = create_io_cq_sqe(9, 1, 4, 0xABCD_0000);
    assert_eq!(u32_at(&entry, 0), (9 << 16) | ADMIN_OP_CREATE_CQ as u32);
    assert_eq!(u64_at(&entry, 24), 0xABCD_0000);
    assert_eq!(u32_at(&entry, 40), 1 | (3 << 16));
    assert_eq!(u32_at(&entry, 44), 1);
}

#[test]
fn create_io_sq_packs_queue_id_depth_pc_and_cqid() {
    let entry = create_io_sq_sqe(10, 1, 4, 1, 0xDEAD_0000);
    assert_eq!(u32_at(&entry, 0), (10 << 16) | ADMIN_OP_CREATE_SQ as u32);
    assert_eq!(u64_at(&entry, 24), 0xDEAD_0000);
    assert_eq!(u32_at(&entry, 40), 1 | (3 << 16));
    assert_eq!(u32_at(&entry, 44), 1 | (1 << 16));
}

#[test]
fn io_read_and_write_pack_nsid_lba_and_nlb() {
    let lba = 0x0000_0001_2345_6789u64;
    let read = io_read_sqe(0x55, 1, lba, 0x4000);
    assert_eq!(u32_at(&read, 0), (0x55 << 16) | IO_OP_READ as u32);
    assert_eq!(u32_at(&read, 4), 1);
    assert_eq!(u64_at(&read, 24), 0x4000);
    assert_eq!(u32_at(&read, 40), 0x2345_6789);
    assert_eq!(u32_at(&read, 44), 0x0000_0001);
    assert_eq!(u32_at(&read, 48), 0);

    let write = io_write_sqe(0x56, 1, 0x42, 0x8000);
    assert_eq!(u32_at(&write, 0), (0x56 << 16) | IO_OP_WRITE as u32);
    assert_eq!(u32_at(&write, 4), 1);
    assert_eq!(u64_at(&write, 24), 0x8000);
    assert_eq!(u32_at(&write, 40), 0x42);
    assert_eq!(u32_at(&write, 44), 0);
    assert_eq!(u32_at(&write, 48), 0);
}

#[test]
fn io_flush_has_no_data_pointer_or_lba() {
    let entry = io_flush_sqe(0x77, 1);
    assert_eq!(u32_at(&entry, 0), (0x77 << 16) | IO_OP_FLUSH as u32);
    assert_eq!(u32_at(&entry, 4), 1);
    assert_eq!(u64_at(&entry, 24), 0);
    assert_eq!(u32_at(&entry, 40), 0);
    assert_eq!(u32_at(&entry, 44), 0);
    assert_eq!(u32_at(&entry, 48), 0);
}

#[test]
fn completion_phase_tag_accepts_only_the_expected_phase() {
    let good = 0x0000_0000 | (1 << 16) | (5 << 17) | 0x0042;
    assert!(completion_phase(good));
    assert_eq!(completion_cid(good), 0x0042);
    assert_eq!(completion_status(good), 5);
    assert!(decode_cqe(good, true).is_some());
    assert!(decode_cqe(good, false).is_none());

    let stale = 0x0000_0000 | 0x0042;
    assert!(!completion_phase(stale));
    assert!(decode_cqe(stale, false).is_some());
    assert!(decode_cqe(stale, true).is_none());
}

#[test]
fn completion_status_maps_to_typed_errors() {
    let ok = decode_cqe((1 << 16) | (0 << 17) | 9, true).expect("phase matches");
    assert_eq!(ok.cid, 9);
    assert_eq!(ok.status, Ok(()));

    let invalid_opcode = decode_cqe((1 << 16) | ((SC_INVALID_OPCODE as u32) << 17) | 4, true)
        .expect("phase matches");
    assert_eq!(
        invalid_opcode.status,
        Err(Error::ControllerError { status: 0x0001 })
    );

    let lba_range = decode_cqe(
        (1 << 16) | ((((SCT_COMMAND_SPECIFIC as u32) << 8) | SC_LBA_OUT_OF_RANGE as u32) << 17),
        true,
    )
    .expect("phase matches");
    assert_eq!(
        lba_range.status,
        Err(Error::ControllerError { status: 0x0180 })
    );
    assert_eq!(status_type(0x0180), SCT_COMMAND_SPECIFIC);
    assert_eq!(status_code(0x0180), SC_LBA_OUT_OF_RANGE);

    let dnr = decode_status(STATUS_DNR | ((SCT_MEDIA as u16) << 8) | 0x81);
    assert_eq!(dnr, Err(Error::ControllerError { status: 0x4281 }));
    assert!(status_dnr(0x4281));
    assert_eq!(status_type(0x4281), SCT_MEDIA);
    assert_eq!(status_code(0x4281), 0x81);
}

#[test]
fn invalid_namespace_status_maps_to_namespace_missing() {
    let entry = decode_cqe((1 << 16) | ((SC_INVALID_NAMESPACE as u32) << 17), true)
        .expect("phase matches");
    assert_eq!(entry.status, Err(Error::NamespaceMissing));
    assert_eq!(decode_status(0), Ok(()));
    assert_eq!(Error::Timeout.controller_status(), None);
    assert_eq!(
        Error::ControllerError { status: 0x7 }.controller_status(),
        Some(0x7)
    );
}

#[test]
fn queue_cursor_flips_phase_only_after_a_full_wrap() {
    let mut cursor = QueueCursor::new();
    assert_eq!((cursor.index, cursor.phase), (0, true));
    cursor.advance(4);
    assert_eq!((cursor.index, cursor.phase), (1, true));
    cursor.advance(4);
    cursor.advance(4);
    assert_eq!((cursor.index, cursor.phase), (3, true));
    cursor.advance(4);
    assert_eq!((cursor.index, cursor.phase), (0, false));
    for _ in 0..3 {
        cursor.advance(4);
    }
    assert_eq!((cursor.index, cursor.phase), (3, false));
    cursor.advance(4);
    assert_eq!((cursor.index, cursor.phase), (0, true));
}

#[test]
fn doorbell_offsets_follow_the_queue_id_and_stride() {
    assert_eq!(sq_doorbell(0, 0), 0x1000);
    assert_eq!(cq_doorbell(0, 0), 0x1004);
    assert_eq!(sq_doorbell(1, 0), 0x1008);
    assert_eq!(cq_doorbell(1, 0), 0x100C);
    // DSTRD 1: stride 8 bytes, so SQ1 is 0x1000 + 2*8 and CQ1 is 0x1000 + 3*8.
    assert_eq!(doorbell_stride(1), 8);
    assert_eq!(sq_doorbell(1, 1), 0x1010);
    assert_eq!(cq_doorbell(1, 1), 0x1018);
}

#[test]
fn identify_data_decodes_model_serial_namespace_and_lba_size() {
    let mut controller = [0u8; IDENTIFY_BYTES];
    let model = b"QEMU NVMe Ctrl                            ";
    controller[24..24 + 40].copy_from_slice(&model[..40]);
    controller[4..24].copy_from_slice(b"angel               ");
    let identity = decode_controller(&controller).expect("controller data decodes");
    assert_eq!(&identity.model[..4], b"QEMU");
    assert_eq!(&identity.serial[..5], b"angel");

    let mut namespace = [0u8; IDENTIFY_BYTES];
    namespace[0..8].copy_from_slice(&2048u64.to_le_bytes());
    namespace[26] = 0x02; // FLBAS low nibble selects LBAF 2
    let format_offset = 128 + 2 * 4;
    let lbads = 9u32; // 2^9 = 512 bytes
    namespace[format_offset..format_offset + 4]
        .copy_from_slice(&(lbads << 16).to_le_bytes());
    let parsed = decode_namespace(&namespace).expect("namespace data decodes");
    assert_eq!(parsed.blocks, 2048);
    assert_eq!(parsed.lba_size, 512);

    namespace[0..8].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(decode_namespace(&namespace), Err(Error::NamespaceMissing));

    namespace[0..8].copy_from_slice(&2048u64.to_le_bytes());
    namespace[format_offset..format_offset + 4].copy_from_slice(&(8u32 << 16).to_le_bytes());
    assert_eq!(decode_namespace(&namespace), Err(Error::UnsupportedLbaFormat));
    assert_eq!(decode_namespace(&[]), Err(Error::InvalidBuffer));
}

#[test]
fn lba_bounds_are_checked_against_namespace_size() {
    assert_eq!(check_lba(0, 2048), Ok(()));
    assert_eq!(check_lba(2047, 2048), Ok(()));
    assert_eq!(check_lba(2048, 2048), Err(Error::OutOfRange));
    assert_eq!(check_lba(0, 0), Err(Error::OutOfRange));
}
