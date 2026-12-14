//! Host tests for `kernel/src/crypto.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the crypto module into a host binary and checks
//! it against published vectors:
//!
//!   rustc --edition 2021 --test tests/crypto.rs -o build/crypto_test
//!   ./build/crypto_test
//!
//! - SHA-256: FIPS 180-4 / NIST CAVP examples. Empty, one block, two blocks,
//!   the million-'a' message, and a streaming split.
//! - HMAC-SHA-256: RFC 4231 test cases 1, 2, 3, 6 and 7.
//! - PBKDF2-HMAC-SHA256: RFC 7914 section 11 (two vectors, one with a 64-byte
//!   output) and the widely published `password`/`salt` vectors at 1, 2 and
//!   4096 iterations.
//!
//! If one of these fails, the stored password hashes are not what the kernel
//! claims they are. Do not "fix" the test.

#![allow(dead_code)]

#[path = "../kernel/src/crypto.rs"]
mod crypto;

use crypto::{equal_constant_time, hmac_sha256, pbkdf2_hmac_sha256, sha256, Sha256, SHA256_OUT};

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        text.push_str(&format!("{:02x}", byte));
    }
    text
}

fn unhex(text: &str) -> Vec<u8> {
    let digits: Vec<char> = text
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).expect("hex pair"))
        .collect()
}

#[test]
fn sha256_of_the_empty_message() {
    assert_eq!(
        hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn sha256_of_abc() {
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn sha256_of_the_two_block_nist_message() {
    assert_eq!(
        hex(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn sha256_of_one_million_a() {
    let mut hasher = Sha256::new();
    let block = [b'a'; 1000];
    for _ in 0..1000 {
        hasher.update(&block);
    }
    assert_eq!(
        hex(&hasher.finish()),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn sha256_streaming_matches_one_shot_for_every_split() {
    let message: Vec<u8> = (0..200u32).map(|value| (value % 251) as u8).collect();
    let expected = sha256(&message);
    for split in 0..message.len() {
        let mut hasher = Sha256::new();
        hasher.update(&message[..split]);
        hasher.update(&message[split..]);
        assert_eq!(hasher.finish(), expected, "split at {}", split);
    }
}

#[test]
fn hmac_rfc4231_case_1() {
    let key = [0x0b; 20];
    assert_eq!(
        hex(&hmac_sha256(&key, b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
}

#[test]
fn hmac_rfc4231_case_2() {
    assert_eq!(
        hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn hmac_rfc4231_case_3() {
    let key = [0xaa; 20];
    let data = [0xdd; 50];
    assert_eq!(
        hex(&hmac_sha256(&key, &data)),
        "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
    );
}

#[test]
fn hmac_rfc4231_case_6_long_key() {
    let key = [0xaa; 131];
    assert_eq!(
        hex(&hmac_sha256(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn hmac_rfc4231_case_7_long_key_and_data() {
    let key = [0xaa; 131];
    let data = b"This is a test using a larger than block-size key and a larger \
than block-size data. The key needs to be hashed before being used by the HMAC \
algorithm.";
    assert_eq!(
        hex(&hmac_sha256(&key, data)),
        "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2"
    );
}

#[test]
fn pbkdf2_rfc7914_passwd_64_byte_output() {
    let mut output = [0u8; 64];
    pbkdf2_hmac_sha256(b"passwd", b"salt", 1, &mut output);
    assert_eq!(
        hex(&output),
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc\
49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783"
    );
}

#[test]
fn pbkdf2_rfc7914_password_nacl_80000() {
    let mut output = [0u8; 64];
    pbkdf2_hmac_sha256(b"Password", b"NaCl", 80_000, &mut output);
    assert_eq!(
        hex(&output),
        "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56\
a1d425a1225833549adb841b51c9b3176a272bdebba1d078478f62b397f33c8d"
    );
}

#[test]
fn pbkdf2_password_salt_iteration_counts() {
    let mut output = [0u8; SHA256_OUT];
    pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut output);
    assert_eq!(
        hex(&output),
        "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
    );
    pbkdf2_hmac_sha256(b"password", b"salt", 2, &mut output);
    assert_eq!(
        hex(&output),
        "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
    );
    pbkdf2_hmac_sha256(b"password", b"salt", 4096, &mut output);
    assert_eq!(
        hex(&output),
        "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
    );
}

#[test]
fn pbkdf2_output_longer_than_one_block_matches_the_short_prefix() {
    let mut long = [0u8; 48];
    pbkdf2_hmac_sha256(b"password", b"salt", 3, &mut long);
    let mut short = [0u8; 16];
    pbkdf2_hmac_sha256(b"password", b"salt", 3, &mut short);
    assert_eq!(
        &long[..16],
        &short[..],
        "block one is the same for both lengths"
    );
}

#[test]
fn constant_time_compare_handles_length_and_content() {
    assert!(equal_constant_time(b"same", b"same"));
    assert!(!equal_constant_time(b"same", b"different"));
    assert!(!equal_constant_time(b"same", b"sam"));
    assert!(!equal_constant_time(b"", b"\0"));
    assert!(equal_constant_time(b"", b""));
}

#[test]
fn a_password_hash_is_not_the_password() {
    let hash = sha256(b"angelos");
    assert_ne!(&hash[..], b"angelos".as_slice());
    // The digest is 32 bytes, not the message with padding appended.
    assert_eq!(hash.len(), SHA256_OUT);
    let vector = unhex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(&sha256(b"abc")[..], &vector[..]);
}
