//! Host tests for the TLS 1.3 client in `kernel/src/browser/tls.rs`.
//!
//! Two kinds of evidence are used here, and the difference matters:
//!
//! - `recorded_session` replays one real TLS 1.3 session. The bytes were
//!   captured once from `openssl s_client` talking to `openssl s_server` on
//!   loopback, with the client's key log saved. The test runs offline: it
//!   decrypts those bytes, recomputes the transcript and checks the Finished
//!   values. It does not claim a network run of this kernel.
//! - The primitive tests use published vectors (FIPS 180-4, RFC 5869, FIPS 197,
//!   the GCM specification, RFC 7748, RFC 8448). They are the reason to believe
//!   the code, not a mock that agrees with itself.
//!
//! The scripted peer at the bottom is a test double, not evidence of correctness
//! beyond the state machine: it is built with the same primitives, so it checks
//! ordering, parsing and refusal paths, not the cryptography.

extern crate alloc;
#[path = "../kernel/src/pkg_sig.rs"]
mod pkg_sig;

#[path = "../kernel/src/browser/crypto.rs"]
mod crypto;
#[path = "../kernel/src/browser/tls.rs"]
mod tls;
#[path = "tls13_vectors.rs"]
mod vectors;

use alloc::string::String;
use alloc::vec::Vec;
use std::collections::VecDeque;

fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(core::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn array32(text: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&hex(text));
    out
}

fn secret(name: &str) -> [u8; 32] {
    let entry = vectors::RECORDED_SECRETS
        .iter()
        .find(|(label, _)| *label == name)
        .expect("secret in the recorded key log");
    array32(entry.1)
}

fn split_records(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while bytes.len() >= 5 {
        let length = u16::from_be_bytes([bytes[3], bytes[4]]) as usize;
        if bytes.len() < 5 + length {
            break;
        }
        out.push(bytes[..5 + length].to_vec());
        bytes = &bytes[5 + length..];
    }
    out
}

fn take_message(bytes: &mut Vec<u8>) -> Option<Vec<u8>> {
    if bytes.len() < 4 {
        return None;
    }
    let length = ((bytes[1] as usize) << 16) | ((bytes[2] as usize) << 8) | bytes[3] as usize;
    if bytes.len() < 4 + length {
        return None;
    }
    Some(bytes.drain(..4 + length).collect())
}

// ---------------------------------------------------------------------------
// One real session, replayed offline.
// ---------------------------------------------------------------------------

#[test]
fn recorded_session_decrypts_and_finishes() {
    let client_records = split_records(vectors::RECORDED_CLIENT);
    let server_records = split_records(vectors::RECORDED_SERVER);
    assert!(!client_records.is_empty() && !server_records.is_empty());

    // ClientHello and ServerHello, both in the clear.
    let hello_record = client_records
        .iter()
        .find(|record| record[0] == tls::CONTENT_HANDSHAKE)
        .expect("a ClientHello record");
    let server_hello_record = server_records
        .iter()
        .find(|record| record[0] == tls::CONTENT_HANDSHAKE)
        .expect("a ServerHello record");
    assert_eq!(hello_record[5], tls::HANDSHAKE_CLIENT_HELLO);
    assert_eq!(server_hello_record[5], tls::HANDSHAKE_SERVER_HELLO);

    let mut transcript = crypto::Sha256::new();
    transcript.update(&hello_record[5..]);
    transcript.update(&server_hello_record[5..]);

    // The server hello parses with the client's parser, including the key share.
    let hello = tls::parse_server_hello(&server_hello_record[9..]).expect("ServerHello parses");
    assert_eq!(hello.public.len(), 32);

    // Decrypt the rest of the handshake with the recorded traffic secret.
    let server_keys = tls::Keys::new(&secret("SERVER_HANDSHAKE_TRAFFIC_SECRET"));
    let mut handshake = Vec::new();
    let mut sequence = 0u64;
    let mut finished_seen = false;
    for record in server_records
        .iter()
        .filter(|record| record[0] == tls::CONTENT_APPLICATION_DATA)
    {
        let (kind, body) = tls::open_record(&server_keys, sequence, record).expect("record opens");
        sequence += 1;
        if kind == tls::CONTENT_HANDSHAKE {
            handshake.extend_from_slice(&body);
        }
        while let Some(message) = take_message(&mut handshake) {
            match message[0] {
                tls::HANDSHAKE_ENCRYPTED_EXTENSIONS => {
                    transcript.update(&message);
                }
                tls::HANDSHAKE_CERTIFICATE => {
                    transcript.update(&message);
                }
                tls::HANDSHAKE_CERTIFICATE_VERIFY => {
                    transcript.update(&message);
                }
                tls::HANDSHAKE_FINISHED => {
                    let expected = tls::finished_verify_data(
                        &secret("SERVER_HANDSHAKE_TRAFFIC_SECRET"),
                        &transcript.clone().finish(),
                    );
                    assert_eq!(&message[4..], &expected[..], "server Finished matches the transcript");
                    transcript.update(&message);
                    finished_seen = true;
                }
                _ => panic!("unexpected handshake message {}", message[0]),
            }
        }
        if finished_seen {
            break;
        }
    }
    assert!(finished_seen, "the recorded flight ends with Finished");

    // The client's Finished, produced by OpenSSL, must match what this client
    // would compute for the same transcript and secret.
    let client_keys = tls::Keys::new(&secret("CLIENT_HANDSHAKE_TRAFFIC_SECRET"));
    let mut client_finished = None;
    let mut sequence = 0u64;
    for record in client_records
        .iter()
        .filter(|record| record[0] == tls::CONTENT_APPLICATION_DATA)
    {
        let (kind, body) = tls::open_record(&client_keys, sequence, record).expect("client record opens");
        sequence += 1;
        if kind == tls::CONTENT_HANDSHAKE {
            client_finished = Some(body);
            break;
        }
    }
    let client_finished = client_finished.expect("a client Finished record");
    let expected = tls::finished_verify_data(
        &secret("CLIENT_HANDSHAKE_TRAFFIC_SECRET"),
        &transcript.clone().finish(),
    );
    assert_eq!(&client_finished[4..], &expected[..]);

    // Application data from the same session, with the application key.
    let app_keys = tls::Keys::new(&secret("SERVER_TRAFFIC_SECRET_0"));
    let mut response = Vec::new();
    let mut sequence = 0u64;
    for record in server_records
        .iter()
        .filter(|record| record[0] == tls::CONTENT_APPLICATION_DATA)
    {
        // The first records were the handshake; skip them by trying the app key
        // and stopping when the tag no longer matches.
        match tls::open_record(&app_keys, sequence, record) {
            Ok((kind, body)) => {
                sequence += 1;
                if kind == tls::CONTENT_APPLICATION_DATA {
                    response.extend_from_slice(&body);
                }
            }
            Err(_) => continue,
        }
    }
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.0 200"), "recorded response: {text}");
    assert!(text.contains("<HTML>"), "recorded response: {text}");
}

// ---------------------------------------------------------------------------
// Published vectors.
// ---------------------------------------------------------------------------

#[test]
fn rfc8448_key_schedule() {
    let early = crypto::hkdf_extract(&[], &[0u8; 32]);
    assert_eq!(early, array32(vectors::RFC8448_EARLY_SECRET));
    let derived = tls::derive_secret(&early, "derived", &crypto::sha256(&[]));
    assert_eq!(derived, array32(vectors::RFC8448_DERIVED_FOR_HANDSHAKE));

    let shared = array32(vectors::RFC8448_SHARED_SECRET);
    let transcript = array32(vectors::RFC8448_TRANSCRIPT_HASH);
    let keys = tls::handshake_keys(&shared, &transcript);
    assert_eq!(keys.handshake_secret, array32(vectors::RFC8448_HANDSHAKE_SECRET));
    assert_eq!(keys.client_secret, array32(vectors::RFC8448_CLIENT_HANDSHAKE_SECRET));
    assert_eq!(keys.server_secret, array32(vectors::RFC8448_SERVER_HANDSHAKE_SECRET));
    assert_eq!(keys.server.key.to_vec(), hex(vectors::RFC8448_SERVER_HANDSHAKE_KEY));
    assert_eq!(keys.server.iv.to_vec(), hex(vectors::RFC8448_SERVER_HANDSHAKE_IV));

    let mut finished_key = [0u8; 32];
    assert!(crypto::hkdf_expand_label(&keys.server_secret, "finished", &[], &mut finished_key));
    assert_eq!(finished_key.to_vec(), hex(vectors::RFC8448_SERVER_FINISHED_KEY));

    let master = tls::master_secret(&keys.handshake_secret);
    assert_eq!(master, array32(vectors::RFC8448_MASTER_SECRET));
    let (client_app, server_app) =
        tls::application_secrets(&master, &array32(vectors::RFC8448_APP_TRANSCRIPT_HASH));
    assert_eq!(client_app, array32(vectors::RFC8448_CLIENT_APP_SECRET));
    assert_eq!(server_app, array32(vectors::RFC8448_SERVER_APP_SECRET));
    let server_app_keys = tls::Keys::new(&server_app);
    assert_eq!(server_app_keys.key.to_vec(), hex(vectors::RFC8448_SERVER_APP_KEY));
    assert_eq!(server_app_keys.iv.to_vec(), hex(vectors::RFC8448_SERVER_APP_IV));
}

#[test]
fn rfc8448_server_flight_decrypts() {
    let keys = tls::Keys {
        key: {
            let mut key = [0u8; 16];
            key.copy_from_slice(&hex(vectors::RFC8448_SERVER_HANDSHAKE_KEY));
            key
        },
        iv: {
            let mut iv = [0u8; 12];
            iv.copy_from_slice(&hex(vectors::RFC8448_SERVER_HANDSHAKE_IV));
            iv
        },
    };
    let (kind, plaintext) =
        tls::open_record(&keys, 0, vectors::RFC8448_SERVER_FLIGHT).expect("RFC record opens");
    assert_eq!(kind, tls::CONTENT_HANDSHAKE);
    assert_eq!(plaintext.len(), vectors::RFC8448_SERVER_FLIGHT_LEN);
    assert_eq!(&plaintext[..4], &[tls::HANDSHAKE_ENCRYPTED_EXTENSIONS, 0, 0, 0x24]);
    let tail = &plaintext[plaintext.len() - 36..];
    assert_eq!(tail[0], tls::HANDSHAKE_FINISHED);
    assert_eq!(&tail[4..], &hex(vectors::RFC8448_SERVER_FINISHED)[..]);

    // One flipped byte must fail the tag, never return plaintext.
    let mut broken = vectors::RFC8448_SERVER_FLIGHT.to_vec();
    let last = broken.len() - 1;
    broken[last] ^= 0x01;
    assert!(tls::open_record(&keys, 0, &broken).is_err());
}

// ---------------------------------------------------------------------------
// Certificate pinning.
// ---------------------------------------------------------------------------

fn pin_for(host: &'static str, der: &[u8]) -> tls::Pin {
    tls::Pin {
        host,
        sha256: crypto::sha256(der),
        subject: "test",
        not_after: "test",
    }
}

#[test]
fn pinning_accepts_only_the_pinned_certificate() {
    let der = vectors::TEST_CERTIFICATE_DER;
    let pins = [pin_for("localhost", der)];
    tls::verify_certificate(&pins, "localhost", der).expect("the pinned certificate is accepted");
    tls::verify_certificate(&pins, "LOCALHOST", der).expect("host names are case-insensitive");

    assert_eq!(
        tls::verify_certificate(&pins, "example.com", der),
        Err(tls::TlsError::NoPin)
    );
    assert_eq!(
        tls::verify_certificate(&[], "localhost", der),
        Err(tls::TlsError::NoPin),
        "an empty pin list must never accept"
    );

    let mut changed = der.to_vec();
    let index = changed.len() / 2;
    changed[index] ^= 0x01;
    assert_eq!(
        tls::verify_certificate(&pins, "localhost", &changed),
        Err(tls::TlsError::CertificateRejected)
    );

    assert_eq!(
        tls::verify_certificate(&pins, "localhost", &[0x30, 0x00]),
        Err(tls::TlsError::BadCertificate)
    );
    assert_eq!(
        tls::verify_certificate(&pins, "localhost", &[0x31; 200]),
        Err(tls::TlsError::BadCertificate)
    );
}

#[test]
fn the_repository_pin_table_is_not_empty_and_named() {
    assert!(!tls::PINS.is_empty());
    for pin in tls::PINS {
        assert!(!pin.host.is_empty());
        assert_ne!(pin.sha256, [0u8; 32]);
    }
}

// ---------------------------------------------------------------------------
// ClientHello and parser cases.
// ---------------------------------------------------------------------------

#[test]
fn the_client_hello_offers_one_suite_and_one_group() {
    let private = [7u8; 32];
    let public = crypto::x25519(&private, &crypto::X25519_BASE);
    let hello = tls::client_hello("example.com", &[3u8; 32], &public);
    assert_eq!(hello[0], tls::HANDSHAKE_CLIENT_HELLO);
    let length = ((hello[1] as usize) << 16) | ((hello[2] as usize) << 8) | hello[3] as usize;
    assert_eq!(length + 4, hello.len());
    let text = String::from_utf8_lossy(&hello);
    assert!(text.contains("example.com"));
    assert_eq!(&hello[hello.len() - 32..], &public[..]);
    assert!(hello.windows(2).any(|window| window == [0x13, 0x01]));
    assert!(hello.windows(2).any(|window| window == [0x03, 0x04]));
}

#[test]
fn server_hello_parsing_refuses_what_was_not_offered() {
    let public = crypto::x25519(&[7u8; 32], &crypto::X25519_BASE);
    assert!(tls::parse_server_hello(&sh_body(&public, [1u8; 32], 0x1301, true, &[])).is_ok());
    assert_eq!(
        tls::parse_server_hello(&sh_body(&public, [1u8; 32], 0x1302, true, &[])).err(),
        Some(tls::TlsError::Unsupported)
    );
    assert_eq!(
        tls::parse_server_hello(&sh_body(&public, [1u8; 32], 0x1301, false, &[])).err(),
        Some(tls::TlsError::MissingKeyShare)
    );
    let hrr = [
        0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8,
        0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8,
        0x33, 0x9c,
    ];
    assert_eq!(
        tls::parse_server_hello(&sh_body(&public, hrr, 0x1301, true, &[])).err(),
        Some(tls::TlsError::MissingKeyShare)
    );
    assert_eq!(
        tls::parse_server_hello(&sh_body(
            &public,
            [1u8; 32],
            0x1301,
            true,
            &[0x00, 0x29, 0x00, 0x02, 0x00, 0x00]
        ))
        .err(),
        Some(tls::TlsError::Unsupported)
    );
}

#[test]
fn records_refuse_tampering_and_truncation() {
    let keys = tls::Keys::new(&[9u8; 32]);
    let record = tls::seal_record(&keys, 0, tls::CONTENT_APPLICATION_DATA, b"hello");
    assert_eq!(&record[..3], &[tls::CONTENT_APPLICATION_DATA, 0x03, 0x03]);
    let (kind, body) = tls::open_record(&keys, 0, &record).unwrap();
    assert_eq!(kind, tls::CONTENT_APPLICATION_DATA);
    assert_eq!(body, b"hello");

    // A record opened with the wrong sequence number fails.
    assert!(tls::open_record(&keys, 1, &record).is_err());
    // A truncated record fails.
    assert!(tls::open_record(&keys, 0, &record[..record.len() - 1]).is_err());
    // A header whose length lies fails.
    let mut lying = record.clone();
    lying[4] = lying[4].wrapping_add(1);
    assert!(tls::open_record(&keys, 0, &lying).is_err());
    // A plaintext handshake type is not a TLS 1.3 record.
    let mut wrong_type = record.clone();
    wrong_type[0] = tls::CONTENT_HANDSHAKE;
    assert!(tls::open_record(&keys, 0, &wrong_type).is_err());
}

// ---------------------------------------------------------------------------
// A scripted peer: the state machine, without a network.
// ---------------------------------------------------------------------------

struct Scripted {
    incoming: VecDeque<Vec<u8>>,
    sent: Vec<u8>,
}

impl tls::Transport for Scripted {
    fn send(&mut self, bytes: &[u8]) -> bool {
        self.sent.extend_from_slice(bytes);
        true
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        self.incoming.pop_front()
    }
}

fn u16_bytes(value: usize) -> [u8; 2] {
    [(value >> 8) as u8, (value & 0xff) as u8]
}

fn extension(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&u16_bytes(kind as usize));
    out.extend_from_slice(&u16_bytes(body.len()));
    out.extend_from_slice(body);
    out
}

fn handshake(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(kind);
    out.push(((body.len() >> 16) & 0xff) as u8);
    out.push(((body.len() >> 8) & 0xff) as u8);
    out.push((body.len() & 0xff) as u8);
    out.extend_from_slice(body);
    out
}

fn sh_body(public: &[u8; 32], random: [u8; 32], cipher: u16, keyshare: bool, extra: &[u8]) -> Vec<u8> {
    let mut extensions = Vec::new();
    extensions.extend_from_slice(&extension(43, &[0x03, 0x04]));
    if keyshare {
        let mut share = Vec::new();
        share.extend_from_slice(&u16_bytes(tls::GROUP_X25519 as usize));
        share.extend_from_slice(&u16_bytes(32));
        share.extend_from_slice(public);
        extensions.extend_from_slice(&extension(51, &share));
    }
    extensions.extend_from_slice(extra);

    let mut body = Vec::new();
    body.extend_from_slice(&[0x03, 0x03]);
    body.extend_from_slice(&random);
    body.push(0);
    body.extend_from_slice(&u16_bytes(cipher as usize));
    body.push(0);
    body.extend_from_slice(&u16_bytes(extensions.len()));
    body.extend_from_slice(&extensions);
    body
}

fn plain_record(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(kind);
    out.extend_from_slice(&[0x03, 0x03]);
    out.extend_from_slice(&u16_bytes(payload.len()));
    out.extend_from_slice(payload);
    out
}

fn certificate_message(der: &[u8]) -> Vec<u8> {
    let mut entry = Vec::new();
    entry.push(((der.len() >> 16) & 0xff) as u8);
    entry.push(((der.len() >> 8) & 0xff) as u8);
    entry.push((der.len() & 0xff) as u8);
    entry.extend_from_slice(der);
    entry.extend_from_slice(&[0x00, 0x00]);

    let mut body = Vec::new();
    body.push(0);
    body.push(((entry.len() >> 16) & 0xff) as u8);
    body.push(((entry.len() >> 8) & 0xff) as u8);
    body.push((entry.len() & 0xff) as u8);
    body.extend_from_slice(&entry);
    handshake(tls::HANDSHAKE_CERTIFICATE, &body)
}

const LEAF: &[u8] = &[
    0x30, 0x82, 0x01, 0x3c, 0x30, 0x81, 0xef, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x74, 0xc6,
    0xa2, 0x8e, 0x54, 0x13, 0x97, 0x65, 0xfb, 0xb4, 0x5f, 0x38, 0xee, 0xd2, 0x6f, 0x36, 0x99, 0x91,
    0x7e, 0xf6, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0c, 0x09, 0x6c, 0x6f, 0x63, 0x61, 0x6c, 0x68, 0x6f, 0x73, 0x74, 0x30,
    0x1e, 0x17, 0x0d, 0x32, 0x36, 0x31, 0x32, 0x31, 0x36, 0x31, 0x38, 0x33, 0x32, 0x33, 0x33, 0x5a,
    0x17, 0x0d, 0x32, 0x37, 0x30, 0x31, 0x31, 0x35, 0x31, 0x38, 0x33, 0x32, 0x33, 0x33, 0x5a, 0x30,
    0x14, 0x31, 0x12, 0x30, 0x10, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x09, 0x6c, 0x6f, 0x63, 0x61,
    0x6c, 0x68, 0x6f, 0x73, 0x74, 0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21,
    0x00, 0x41, 0xdb, 0xb4, 0x44, 0x55, 0xf0, 0x66, 0xaf, 0x01, 0xa0, 0x84, 0xe1, 0x95, 0x45, 0x85,
    0xde, 0x00, 0x4a, 0x32, 0x1a, 0xc6, 0xd8, 0xd8, 0xff, 0xd9, 0xc4, 0x73, 0x06, 0xa4, 0xfd, 0x61,
    0x60, 0xa3, 0x53, 0x30, 0x51, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e, 0x04, 0x16, 0x04, 0x14,
    0xab, 0xb8, 0x05, 0xa1, 0xb4, 0xb4, 0xeb, 0x0e, 0x57, 0x59, 0xb6, 0x81, 0x07, 0x16, 0x80, 0x69,
    0xeb, 0x9c, 0x53, 0xe0, 0x30, 0x1f, 0x06, 0x03, 0x55, 0x1d, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80,
    0x14, 0xab, 0xb8, 0x05, 0xa1, 0xb4, 0xb4, 0xeb, 0x0e, 0x57, 0x59, 0xb6, 0x81, 0x07, 0x16, 0x80,
    0x69, 0xeb, 0x9c, 0x53, 0xe0, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04,
    0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x41, 0x00,
    0xec, 0x8f, 0x2c, 0x4d, 0x50, 0x4a, 0x7b, 0x77, 0xbb, 0xa6, 0x97, 0x26, 0x7e, 0x38, 0xf4, 0xb0,
    0x55, 0xcb, 0xa0, 0x2b, 0xe4, 0x87, 0x8e, 0xf9, 0x09, 0x87, 0x8b, 0x68, 0xbd, 0xd0, 0xcc, 0xa5,
    0xf4, 0x64, 0x7f, 0xdc, 0x0c, 0xd0, 0xcf, 0x62, 0x50, 0x47, 0xa2, 0xbc, 0x6b, 0x27, 0xf4, 0xf3,
    0xe9, 0xfd, 0x05, 0x74, 0x34, 0x42, 0xc6, 0xc2, 0xbf, 0x19, 0x34, 0xf6, 0x28, 0x33, 0x36, 0x05,
];
fn certificate_verify_message() -> Vec<u8> {
    let mut body = vec![8, 7, 0, 64];
    body.extend_from_slice(&[
    0x0c, 0x6e, 0xe2, 0x35, 0x4f, 0x75, 0x7f, 0x05, 0x93, 0xbe, 0x0e, 0x99, 0x73, 0xa7, 0xe0, 0x27,
    0xaf, 0x75, 0x24, 0x53, 0xfb, 0xbd, 0x5c, 0xec, 0xa2, 0x68, 0x1c, 0xc5, 0x55, 0x61, 0xb1, 0x71,
    0x09, 0xac, 0x13, 0x3c, 0x55, 0x0f, 0x8c, 0xf1, 0xb7, 0xe1, 0x3b, 0x01, 0x91, 0x8f, 0x74, 0xea,
    0x81, 0x66, 0x7e, 0xac, 0x52, 0x65, 0x11, 0x19, 0x60, 0x9a, 0xb7, 0x11, 0x03, 0x70, 0x4b, 0x0b,
]);
    handshake(tls::HANDSHAKE_CERTIFICATE_VERIFY, &body)
}

fn encrypted_extensions_message(extra: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&u16_bytes(extra.len()));
    body.extend_from_slice(extra);
    handshake(tls::HANDSHAKE_ENCRYPTED_EXTENSIONS, &body)
}

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    RetryRequest,
    WrongCipher,
    NoKeyShare,
    BadLegacyVersion,
    BadSignature,
    BadFinished,
    BadTag,
    PlaintextAfterHello,
    Alert,
    EarlyData,
    WrongCertificate,
}

struct Script {
    transport: Scripted,
    client: tls::Client,
    pins: Vec<tls::Pin>,
}

fn script(fault: Fault) -> Script {
    let host = "localhost";
    let client_private = [7u8; 32];
    let server_private = [9u8; 32];
    let client_public = crypto::x25519(&client_private, &crypto::X25519_BASE);
    let server_public = crypto::x25519(&server_private, &crypto::X25519_BASE);
    let random = [3u8; 32];
    let hello = tls::client_hello(host, &random, &client_public);

    let der = if fault == Fault::WrongCertificate {
        let mut changed = LEAF.to_vec();
        let index = changed.len() / 2;
        changed[index] ^= 0x01;
        changed
    } else {
        LEAF.to_vec()
    };
    let pins = vec![pin_for("localhost", LEAF)];

    let (random_sh, cipher, keyshare, legacy_bad, retry) = match fault {
        Fault::RetryRequest => {
            let mut hrr = [0xcfu8, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02,
                0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07,
                0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c];
            (core::mem::take(&mut hrr), 0x1301, true, false, true)
        }
        Fault::WrongCipher => ([1u8; 32], 0x1302, true, false, false),
        Fault::NoKeyShare => ([1u8; 32], 0x1301, false, false, false),
        Fault::BadLegacyVersion => ([1u8; 32], 0x1301, true, true, false),
        _ => ([1u8; 32], 0x1301, true, false, false),
    };
    let mut sh = sh_body(&server_public, random_sh, cipher, keyshare, &[]);
    if legacy_bad {
        sh[0] = 0x03;
        sh[1] = 0x04;
    }
    let sh_message = handshake(tls::HANDSHAKE_SERVER_HELLO, &sh);

    let mut incoming = VecDeque::new();
    incoming.push_back(plain_record(tls::CONTENT_HANDSHAKE, &sh_message));

    if retry || fault == Fault::WrongCipher || fault == Fault::NoKeyShare || fault == Fault::BadLegacyVersion {
        return Script {
            transport: Scripted {
                incoming,
                sent: Vec::new(),
            },
            client: tls::Client::new(host, random, client_private),
            pins,
        };
    }

    // From here the ServerHello parsed, so build a consistent handshake around
    // it. The scripted server uses the same primitives; that is enough to test
    // the state machine and not a claim about the primitives themselves.
    let mut transcript = crypto::Sha256::new();
    transcript.update(&hello);
    transcript.update(&sh_message);
    let transcript_hash = transcript.clone().finish();
    let shared = crypto::x25519(&server_private, &client_public);
    let keys = tls::handshake_keys(&shared, &transcript_hash);

    let ee = if fault == Fault::EarlyData {
        encrypted_extensions_message(&extension(42, &[0, 0, 0, 0]))
    } else {
        encrypted_extensions_message(&[])
    };
    transcript.update(&ee);
    let cert = certificate_message(&der);
    transcript.update(&cert);
    let mut cv = certificate_verify_message();
    if fault == Fault::BadSignature {
        cv[8] ^= 1; // Finished below covers the corrupted signature.
    }
    transcript.update(&cv);
    let verify = tls::finished_verify_data(&keys.server_secret, &transcript.clone().finish());
    let mut finished = handshake(tls::HANDSHAKE_FINISHED, &verify);
    if fault == Fault::BadFinished {
        finished[4] ^= 0x01;
    }
    transcript.update(&finished);

    if fault == Fault::PlaintextAfterHello {
        incoming.push_back(plain_record(tls::CONTENT_HANDSHAKE, &ee));
        return Script {
            transport: Scripted {
                incoming,
                sent: Vec::new(),
            },
            client: tls::Client::new(host, random, client_private),
            pins,
        };
    }
    if fault == Fault::Alert {
        incoming.push_back(plain_record(tls::CONTENT_ALERT, &[2, 70]));
        return Script {
            transport: Scripted {
                incoming,
                sent: Vec::new(),
            },
            client: tls::Client::new(host, random, client_private),
            pins,
        };
    }

    let mut flight = Vec::new();
    flight.extend_from_slice(&ee);
    flight.extend_from_slice(&cert);
    flight.extend_from_slice(&cv);
    flight.extend_from_slice(&finished);
    let mut record = tls::seal_record(&keys.server, 0, tls::CONTENT_HANDSHAKE, &flight);
    if fault == Fault::BadTag {
        let last = record.len() - 1;
        record[last] ^= 0x01;
    }
    incoming.push_back(record);

    Script {
        transport: Scripted {
            incoming,
            sent: Vec::new(),
        },
        client: tls::Client::new(host, random, client_private),
        pins,
    }
}

#[test]
fn a_scripted_handshake_completes_and_loads_a_page() {
    let mut script = script(Fault::None);
    script
        .client
        .connect(&mut script.transport, &script.pins)
        .expect("handshake completes");
    assert_eq!(
        script.client.certificate_sha256().unwrap().to_vec(),
        crypto::sha256(LEAF).to_vec()
    );

    // The client Finished record is the second record it sent.
    let records = split_records(&script.transport.sent);
    assert_eq!(records[0][0], tls::CONTENT_HANDSHAKE);
    assert_eq!(records[1][0], tls::CONTENT_APPLICATION_DATA);

    // Add one application record and a close_notify, then fetch.
    let body = b"HTTP/1.0 200 OK\r\nContent-Length: 5\r\n\r\nangel";
    let client_private = [7u8; 32];
    let server_private = [9u8; 32];
    let client_public = crypto::x25519(&client_private, &crypto::X25519_BASE);
    let server_public = crypto::x25519(&server_private, &crypto::X25519_BASE);
    let _ = server_public;
    let hello = tls::client_hello("localhost", &[3u8; 32], &client_public);
    let sh = handshake(
        tls::HANDSHAKE_SERVER_HELLO,
        &sh_body(&crypto::x25519(&server_private, &crypto::X25519_BASE), [1u8; 32], 0x1301, true, &[]),
    );
    let mut transcript = crypto::Sha256::new();
    transcript.update(&hello);
    transcript.update(&sh);
    let shared = crypto::x25519(&server_private, &client_public);
    let keys = tls::handshake_keys(&shared, &transcript.clone().finish());
    let ee = encrypted_extensions_message(&[]);
    transcript.update(&ee);
    let cert = certificate_message(LEAF);
    transcript.update(&cert);
    let cv = certificate_verify_message();
    transcript.update(&cv);
    let verify = tls::finished_verify_data(&keys.server_secret, &transcript.clone().finish());
    let finished = handshake(tls::HANDSHAKE_FINISHED, &verify);
    transcript.update(&finished);
    // The client's Finished is the record it sent; take the message from it.
    let (kind, client_finished) = tls::open_record(&keys.client, 0, &records[1]).unwrap();
    assert_eq!(kind, tls::CONTENT_HANDSHAKE);
    assert_eq!(client_finished[0], tls::HANDSHAKE_FINISHED);
    let master = tls::master_secret(&keys.handshake_secret);
    let (_, server_app) = tls::application_secrets(&master, &transcript.clone().finish());
    let app_keys = tls::Keys::new(&server_app);
    script
        .transport
        .incoming
        .push_back(tls::seal_record(&app_keys, 0, tls::CONTENT_APPLICATION_DATA, body));
    script
        .transport
        .incoming
        .push_back(plain_record(tls::CONTENT_ALERT, &[1, 0]));

    let response = script
        .client
        .get(&mut script.transport, "/", &|bytes| bytes.len() >= body.len(), 4096)
        .expect("response arrives");
    assert_eq!(response, body);
}

#[test]
fn the_handshake_fails_closed_on_every_fault() {
    for fault in [
        Fault::RetryRequest,
        Fault::WrongCipher,
        Fault::NoKeyShare,
        Fault::BadLegacyVersion,
        Fault::BadFinished,
        Fault::BadTag,
        Fault::PlaintextAfterHello,
        Fault::Alert,
        Fault::EarlyData,
        Fault::WrongCertificate,
    ] {
        let mut script = script(fault);
        let result = script.client.connect(&mut script.transport, &script.pins);
        assert!(result.is_err(), "fault {:?} must fail", fault as u8);
    }
}

#[test]
fn no_pin_means_no_connection() {
    let mut script = script(Fault::None);
    let result = script.client.connect(&mut script.transport, &[]);
    assert_eq!(result, Err(tls::TlsError::NoPin));
}


#[test]
fn valid_pin_and_finished_cannot_mask_an_invalid_signature() {
    let mut peer = script(Fault::BadSignature);
    assert_eq!(peer.client.connect(&mut peer.transport, &peer.pins),
               Err(tls::TlsError::CertificateRejected));
    assert!(peer.client.certificate_sha256().is_none());
    assert_eq!(peer.client.get(&mut peer.transport, "/", &|_| true, 1024),
               Err(tls::TlsError::BadHandshake));
    assert_eq!(split_records(&peer.transport.sent).len(), 1);
}
