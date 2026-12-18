//! Host tests for `kernel/src/sys_update.rs`.
//!
//! The kernel module is compiled into this test binary with the real Ed25519
//! and minisign implementation from `pkg_sig.rs`. The fixtures are a tiny
//! valid kernel-shaped ELF, a throwaway public key and a matching minisign
//! signature made with that throwaway key; the project release key is never
//! used for signing here.
//!
//!   rustc --edition 2021 --test tests/sys_update.rs -o build/sys_update_test
//!   ./build/sys_update_test
//!
//! Marker transitions live in `libs/angel-update` and run with
//! `cargo test -p angel-update`.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/pkg.rs"]
mod pkg;
#[path = "../kernel/src/pkg_sig.rs"]
mod pkg_sig;
#[path = "../kernel/src/sys_update.rs"]
mod sys_update;

use pkg_sig::{PublicKey, SigError};
use sys_update::{verify_image, UpdateError, KERNEL_LINK_BASE, MAX_IMAGE_BYTES};

const TEST_IMAGE: &[u8] = include_bytes!("assets/sys-update/test-kernel.elf");
const TEST_SIGNATURE: &str = include_str!("assets/sys-update/test-kernel.elf.minisig");
const TEST_PUBLIC_KEY: &str = include_str!("assets/sys-update/test.pub");
const RELEASE_PUBLIC_KEY: &str = include_str!("../docs/keys/angelos-release.pub");

fn test_key() -> PublicKey {
    pkg_sig::parse_public_key(TEST_PUBLIC_KEY).expect("test public key parses")
}

#[test]
fn valid_signed_kernel_is_accepted() {
    let key = test_key();
    let verified = verify_image(&key, TEST_IMAGE, TEST_SIGNATURE).expect("valid image accepted");
    assert_eq!(verified.size, TEST_IMAGE.len());
    assert_eq!(verified.sha256, pkg::sha256(TEST_IMAGE));
    assert_eq!(verified.entry, KERNEL_LINK_BASE);
    assert_eq!(verified.load_base, KERNEL_LINK_BASE);
    assert!(verified.load_size > 0);
    assert_eq!(
        sys_update::sha256_hex(&verified.sha256),
        pkg::sha256_hex(TEST_IMAGE)
    );
}

#[test]
fn changed_image_is_refused_by_the_signature() {
    let key = test_key();
    let mut changed = TEST_IMAGE.to_vec();
    let last = changed.len() - 1;
    changed[last] ^= 0x01;
    assert_eq!(
        verify_image(&key, &changed, TEST_SIGNATURE),
        Err(UpdateError::Signature(SigError::BadSignature))
    );
}

#[test]
fn changed_signature_is_refused_by_the_signature() {
    let key = test_key();
    let mut text = String::from(TEST_SIGNATURE);
    // Flip one base64 digit in the signature body line.
    let line_start = text.find('\n').unwrap() + 1;
    let bytes = unsafe { text.as_bytes_mut() };
    let index = line_start + 24;
    bytes[index] = if bytes[index] == b'A' { b'B' } else { b'A' };
    match verify_image(&key, TEST_IMAGE, &text) {
        Err(UpdateError::Signature(SigError::BadSignature))
        | Err(UpdateError::Signature(SigError::Malformed)) => {}
        other => panic!("tampered signature must be refused, got {other:?}"),
    }
}

#[test]
fn release_key_refuses_the_throwaway_signature() {
    let key = pkg_sig::parse_public_key(RELEASE_PUBLIC_KEY).expect("release key parses");
    assert_eq!(key.key_id_text(), "528903C2D3F6CC92");
    // A signature from the wrong key is refused: wrong key id or bad signature.
    match verify_image(&key, TEST_IMAGE, TEST_SIGNATURE) {
        Err(UpdateError::Signature(SigError::WrongKeyId))
        | Err(UpdateError::Signature(SigError::BadSignature)) => {}
        other => panic!("wrong-key signature must be refused, got {other:?}"),
    }
}

#[test]
fn unsigned_and_malformed_signatures_are_refused() {
    let key = test_key();
    assert!(matches!(
        verify_image(&key, TEST_IMAGE, ""),
        Err(UpdateError::Signature(SigError::Malformed))
    ));
    assert!(matches!(
        verify_image(&key, TEST_IMAGE, "not a minisign signature\n"),
        Err(UpdateError::Signature(SigError::Malformed))
    ));
}

#[test]
fn size_limits_are_checked_before_acceptance() {
    let key = test_key();
    assert_eq!(
        verify_image(&key, b"tiny", TEST_SIGNATURE),
        Err(UpdateError::TooSmall {
            size: 4,
            minimum: sys_update::MIN_IMAGE_BYTES
        })
    );
    let huge = vec![0u8; MAX_IMAGE_BYTES + 1];
    assert_eq!(
        verify_image(&key, &huge, TEST_SIGNATURE),
        Err(UpdateError::TooLarge {
            size: MAX_IMAGE_BYTES + 1,
            maximum: MAX_IMAGE_BYTES
        })
    );
}

#[test]
fn refused_image_never_produces_verified_metadata() {
    // The update handler only opens the ESP and writes after `verify_image`
    // returns Ok. A tampered image therefore yields no size, hash or entry
    // that could be passed to the FAT writer or marker writer.
    let key = test_key();
    let mut changed = TEST_IMAGE.to_vec();
    changed[100] ^= 0x80;
    let result = verify_image(&key, &changed, TEST_SIGNATURE);
    assert!(result.is_err());
}
