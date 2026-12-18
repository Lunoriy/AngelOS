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
#[path = "../kernel/src/browser/pk.rs"]
mod pk;
#[path = "../kernel/src/browser/x509.rs"]
mod x509;
#[path = "../kernel/src/browser/trust_store.rs"]
mod trust_store;
#[path = "../kernel/src/browser/revocation.rs"]
mod revocation;
#[path = "../kernel/src/browser/tls.rs"]
mod tls;
#[path = "tls13_vectors.rs"]
mod vectors;

const NOW: i64 = 1_800_000_000;
const ROOT: &[u8] = include_bytes!("certs/root_ed.der");
const LEAF: &[u8] = include_bytes!("certs/leaf_ed.der");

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
// Certificate validation and the trust store.
// ---------------------------------------------------------------------------

#[test]
fn certificate_validation_accepts_the_valid_chain_and_refuses_errors() {
    let roots: [&[u8]; 1] = [ROOT];
    let chain: [&[u8]; 1] = [LEAF];
    tls::verify_certificate(&roots, "localhost", &chain, Some(NOW))
        .expect("valid chain and host");
    tls::verify_certificate(&roots, "LOCALHOST", &chain, Some(NOW))
        .expect("host names are case-insensitive");

    assert_eq!(
        tls::verify_certificate(&roots, "example.com", &chain, Some(NOW)).err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::NameMismatch))
    );
    assert_eq!(
        tls::verify_certificate(&[], "localhost", &chain, Some(NOW)).err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::UntrustedRoot)),
        "an empty trust store must never accept"
    );
    assert_eq!(
        tls::verify_certificate(&roots, "localhost", &chain, None).err(),
        Some(tls::TlsError::ClockUntrusted),
        "no trusted clock means no HTTPS"
    );
    assert_eq!(
        tls::verify_certificate(&roots, "localhost", &chain, Some(0)).err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::ClockUntrusted))
    );

    let mut changed = LEAF.to_vec();
    let index = changed.len() / 2;
    changed[index] ^= 0x01;
    let changed_chain: [&[u8]; 1] = [&changed];
    assert!(tls::verify_certificate(&roots, "localhost", &changed_chain, Some(NOW)).is_err());

    assert_eq!(
        tls::verify_certificate(&roots, "localhost", &[&[0x30, 0x00]], Some(NOW)).err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::MalformedCertificate))
    );
    assert_eq!(
        tls::verify_certificate(&roots, "localhost", &[&[0x31; 200]], Some(NOW)).err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::MalformedCertificate))
    );
}

#[test]
fn the_compiled_trust_store_is_not_empty_and_parses() {
    assert!(!trust_store::ROOTS.is_empty());
    for root in trust_store::ROOTS {
        assert!(x509::leaf_public_key(root).is_ok());
    }
}

// ---------------------------------------------------------------------------
// ClientHello and parser cases.
// ---------------------------------------------------------------------------

#[test]
fn client_hello_offers_both_suites_groups_stapling_and_shares() {
    let private = [7u8; 32];
    let public = crypto::x25519(&private, &crypto::X25519_BASE);
    let (_, p256_public) = pk::p256_keypair_from_seed(&private).expect("P-256 key pair");
    let hello = tls::client_hello_with_alpn("example.com", &[3u8; 32], &public, &p256_public, true);
    assert_eq!(hello[0], tls::HANDSHAKE_CLIENT_HELLO);
    let length = ((hello[1] as usize) << 16) | ((hello[2] as usize) << 8) | hello[3] as usize;
    assert_eq!(length + 4, hello.len());
    let text = String::from_utf8_lossy(&hello);
    assert!(text.contains("example.com"));
    assert!(hello.windows(8).any(|window| window == b"http/1.1"));
    assert_eq!(&hello[hello.len() - 32..], &public[..]);
    assert!(hello.windows(65).any(|window| window == &p256_public[..]));
    assert!(hello.windows(2).any(|window| window == [0x13, 0x01]));
    assert!(hello.windows(2).any(|window| window == [0x13, 0x03]));
    assert!(hello.windows(2).any(|window| window == [0x00, 0x1d]));
    assert!(hello.windows(2).any(|window| window == [0x00, 0x17]));
    assert!(hello.windows(2).any(|window| window == [0x03, 0x04]));
    assert!(hello.windows(2).any(|window| window == [0x05, 0x03]));
    assert!(tls::OFFERED_SIGNATURE_SCHEMES.contains(&0x0403));
    assert!(tls::OFFERED_SIGNATURE_SCHEMES.contains(&0x0503));
    // status_request(5), length 5, status_type ocsp(1), empty responder list
    // and empty request extensions.
    assert!(hello
        .windows(9)
        .any(|window| window == [0x00, 0x05, 0x00, 0x05, 0x01, 0x00, 0x00, 0x00, 0x00]));
}

#[test]
fn alpn_accepts_http11_and_refuses_other_protocols() {
    let client = tls::Client::new("example.com", [3; 32], [7; 32]);
    assert_eq!(client.parse_encrypted_extensions(&[0, 0]), Ok(()));
    let http11 = [0, 15, 0, 16, 0, 11, 0, 9, 8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'];
    assert_eq!(client.parse_encrypted_extensions(&http11), Ok(()));
    let h2 = [0, 9, 0, 16, 0, 5, 0, 3, 2, b'h', b'2'];
    assert_eq!(client.parse_encrypted_extensions(&h2), Err(tls::TlsError::UnsupportedAlpn));
    assert_eq!(client.parse_encrypted_extensions(&[0, 5, 0, 16, 0, 1, 0]), Err(tls::TlsError::BadHandshake));
    let mut duplicate = http11.to_vec();
    duplicate[1] = 30;
    duplicate.extend_from_slice(&http11[2..]);
    assert_eq!(client.parse_encrypted_extensions(&duplicate), Err(tls::TlsError::BadHandshake));
}

#[test]
fn server_hello_accepts_chacha_and_p256_or_refuses_bad_points() {
    let private = [7u8; 32];
    let public = crypto::x25519(&private, &crypto::X25519_BASE);
    let (_, p256_public) = pk::p256_keypair_from_seed(&private).expect("P-256 key pair");
    // The helper builds an X25519 key share; also test a valid P-256 one and
    // the ChaCha suite by constructing the body directly.
    assert_eq!(
        tls::parse_server_hello(&sh_body(&public, [1u8; 32], 0x1303, true, &[]))
            .expect("ChaCha suite is accepted")
            .cipher,
        tls::CipherSuite::ChaCha20Poly1305Sha256
    );
    let mut share = Vec::new();
    share.extend_from_slice(&u16_bytes(tls::GROUP_SECP256R1 as usize));
    share.extend_from_slice(&u16_bytes(65));
    share.extend_from_slice(&p256_public);
    let parsed = tls::parse_server_hello(&sh_body(
        &public,
        [1u8; 32],
        0x1301,
        false,
        &extension(51, &share),
    ))
    .expect("P-256 key share is accepted");
    assert_eq!(parsed.group, tls::GROUP_SECP256R1);
    assert_eq!(parsed.p256_public, Some(p256_public));

    let mut bad = p256_public;
    bad[64] ^= 1;
    let mut bad_share = Vec::new();
    bad_share.extend_from_slice(&u16_bytes(tls::GROUP_SECP256R1 as usize));
    bad_share.extend_from_slice(&u16_bytes(65));
    bad_share.extend_from_slice(&bad);
    assert_eq!(
        tls::parse_server_hello(&sh_body(
            &public,
            [1u8; 32],
            0x1301,
            false,
            &extension(51, &bad_share)
        ))
        .err(),
        Some(tls::TlsError::BadKeyShare)
    );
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

// Ed25519 signature over the exact CertificateVerify input for the scripted
// handshake below (fixed keys and randoms). Generated once with OpenSSL from
// tests/certs/leaf_ed.der's key; the client verifies it with the leaf public
// key from the certificate, not with a test shortcut.
fn certificate_verify_message() -> Vec<u8> {
    let mut body = vec![0x08, 0x07, 0x00, 0x40];
    body.extend_from_slice(&[
        0x0b, 0xf2, 0xa8, 0xb4, 0xb8, 0x4c, 0x92, 0x3a, 0x3c, 0xe6, 0x06, 0x8c, 0x00, 0x3f, 0x96, 0x73,
        0xf8, 0xfe, 0x21, 0x7a, 0x91, 0xa6, 0x98, 0xe9, 0xb4, 0xaf, 0x05, 0x84, 0xab, 0x92, 0xea, 0x7b,
        0x6f, 0x63, 0x13, 0xcc, 0x2c, 0x49, 0xdc, 0x07, 0xa2, 0xa7, 0x46, 0xa8, 0xa4, 0x74, 0xb5, 0x5c,
        0xc1, 0x50, 0x3c, 0x02, 0xcc, 0x57, 0x20, 0xd4, 0x2c, 0x65, 0xc0, 0xd1, 0xbe, 0xb2, 0x1d, 0x04,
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
    roots: Vec<&'static [u8]>,
}

fn script(fault: Fault) -> Script {
    let host = "localhost";
    let client_private = [7u8; 32];
    let server_private = [9u8; 32];
    let client_public = crypto::x25519(&client_private, &crypto::X25519_BASE);
    let server_public = crypto::x25519(&server_private, &crypto::X25519_BASE);
    let random = [3u8; 32];
    let (_, client_p256_public) = pk::p256_keypair_from_seed(&client_private).expect("P-256 key pair");
    let hello = tls::client_hello(host, &random, &client_public, &client_p256_public);

    let der = if fault == Fault::WrongCertificate {
        let mut changed = LEAF.to_vec();
        let index = changed.len() / 2;
        changed[index] ^= 0x01;
        changed
    } else {
        LEAF.to_vec()
    };
    let roots = vec![ROOT];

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
            client: tls::Client::without_alpn_for_recorded_fixture(host, random, client_private),
            roots,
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
            client: tls::Client::without_alpn_for_recorded_fixture(host, random, client_private),
            roots,
        };
    }
    if fault == Fault::Alert {
        incoming.push_back(plain_record(tls::CONTENT_ALERT, &[2, 70]));
        return Script {
            transport: Scripted {
                incoming,
                sent: Vec::new(),
            },
            client: tls::Client::without_alpn_for_recorded_fixture(host, random, client_private),
            roots,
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
        client: tls::Client::without_alpn_for_recorded_fixture(host, random, client_private),
        roots,
    }
}

#[test]
fn a_scripted_handshake_completes_and_loads_a_page() {
    let mut script = script(Fault::None);
    script
        .client
        .connect(&mut script.transport, Some(NOW), &script.roots)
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
    let (_, client_p256_public) = pk::p256_keypair_from_seed(&client_private).expect("P-256 key pair");
    let hello = tls::client_hello("localhost", &[3u8; 32], &client_public, &client_p256_public);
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
        let result = script.client.connect(&mut script.transport, Some(NOW), &script.roots);
        assert!(result.is_err(), "fault {:?} must fail", fault as u8);
    }
}

#[test]
fn no_trusted_root_means_no_connection() {
    let mut script = script(Fault::None);
    let result = script.client.connect(&mut script.transport, Some(NOW), &[]);
    assert_eq!(
        result,
        Err(tls::TlsError::Certificate(x509::VerifyError::UntrustedRoot))
    );
    assert!(script.client.certificate_sha256().is_none());
    // Only the ClientHello left; no client Finished was sent.
    assert_eq!(split_records(&script.transport.sent).len(), 1);
}

#[test]
fn untrusted_clock_refuses_before_sending_anything() {
    let mut first = script(Fault::None);
    let result = first.client.connect(&mut first.transport, None, &first.roots);
    assert_eq!(result, Err(tls::TlsError::ClockUntrusted));
    assert!(first.transport.sent.is_empty());
    assert!(first.client.certificate_sha256().is_none());

    let mut second = script(Fault::None);
    let result = second
        .client
        .connect(&mut second.transport, Some(100), &second.roots);
    assert_eq!(result, Err(tls::TlsError::ClockUntrusted));
    assert!(second.transport.sent.is_empty());
}

#[test]
fn valid_chain_cannot_mask_an_invalid_certificate_verify_signature() {
    let mut peer = script(Fault::BadSignature);
    assert_eq!(
        peer.client.connect(&mut peer.transport, Some(NOW), &peer.roots),
        Err(tls::TlsError::CertificateRejected)
    );
    assert!(peer.client.certificate_sha256().is_none());
    assert_eq!(peer.client.get(&mut peer.transport, "/", &|_| true, 1024),
               Err(tls::TlsError::BadHandshake));
    assert_eq!(split_records(&peer.transport.sent).len(), 1);
}

// ---------------------------------------------------------------------------
// B2: SHA-1, ChaCha20-Poly1305 and P-256 ECDH.
// ---------------------------------------------------------------------------

#[test]
fn sha1_and_chacha20_poly1305_match_published_vectors() {
    // FIPS 180-4 / SHA-1 published vectors.
    assert_eq!(
        crypto::sha1(b"abc").to_vec(),
        hex("a9993e364706816aba3e25717850c26c9cd0d89d")
    );
    assert_eq!(
        crypto::sha1(b"").to_vec(),
        hex("da39a3ee5e6b4b0d3255bfef95601890afd80709")
    );

    // RFC 8439 section 2.8.2 AEAD_CHACHA20_POLY1305 test vector.
    let key: [u8; 32] = {
        let mut key = [0u8; 32];
        for (index, slot) in key.iter_mut().enumerate() {
            *slot = 0x80 + index as u8;
        }
        key
    };
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&hex("070000004041424344454647"));
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
    let mut expected = hex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6\
         3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36\
         92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc\
         3ff4def08e4b7a9de576d26586cec64b6116",
    );
    expected.extend_from_slice(&hex("1ae10b594f09e26a7e902ecbd0600691"));
    let aead = crypto::ChaCha20Poly1305::new(&key);
    let sealed = aead.seal(&nonce, &aad, plaintext);
    assert_eq!(sealed, expected);
    assert_eq!(aead.open(&nonce, &aad, &sealed).as_deref(), Some(&plaintext[..]));
    let mut broken = sealed.clone();
    broken[0] ^= 1;
    assert!(aead.open(&nonce, &aad, &broken).is_none());
    let mut bad_tag = sealed.clone();
    let last = bad_tag.len() - 1;
    bad_tag[last] ^= 1;
    assert!(aead.open(&nonce, &aad, &bad_tag).is_none());

    // The TLS record layer must use the selected AEAD for both directions.
    let keys = tls::CipherKeys::new(tls::CipherSuite::ChaCha20Poly1305Sha256, &[7u8; 32]);
    let record = tls::seal_record_for(&keys, 3, tls::CONTENT_APPLICATION_DATA, b"hello");
    let (kind, body) = tls::open_record_for(&keys, 3, &record).expect("ChaCha record opens");
    assert_eq!(kind, tls::CONTENT_APPLICATION_DATA);
    assert_eq!(body, b"hello");
    assert!(tls::open_record_for(&keys, 4, &record).is_err());
    let mut tampered = record.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(tls::open_record_for(&keys, 3, &tampered).is_err());
}

#[test]
fn p256_ecdh_matches_openssl_vector_and_rejects_bad_points() {
    // Vector generated with OpenSSL 3.0.13: P-256 key A multiplied by B's
    // public point gives this x coordinate (same as `openssl pkeyutl -derive`).
    let scalar_a: [u8; 32] = array32("92ded5f90d52735ce8ae93f9e4965cb640faf9e148fb4daeaf8eca1ddb06e3ef");
    let public_b = hex(
        "04ef45b7910032b4c824d1a7a3dfd0c8d14bfef19d1a9cfd9a78eb2e12aedceefa\
         b390584bc7089c6a2bbe6860e353659aec39872134e9f400e0ede2a7fc69b0d8",
    );
    let shared = pk::p256_ecdh(&scalar_a, &public_b).expect("valid P-256 ECDH");
    assert_eq!(
        shared.to_vec(),
        hex("ae91e62b4386edf694a692c5e4f772bd1c14236f10e76834f43d1858eccce284")
    );
    // A point not on the curve must be rejected.
    let mut bad = public_b.clone();
    bad[64] ^= 1;
    assert!(pk::p256_ecdh(&scalar_a, &bad).is_err());
    // A zero scalar must be rejected.
    assert!(pk::p256_ecdh(&[0u8; 32], &public_b).is_err());

    // Seed-derived key pairs are deterministic, on-curve, and agree on ECDH.
    let seed_a = [11u8; 32];
    let seed_b = [22u8; 32];
    let (scalar_a, public_a) = pk::p256_keypair_from_seed(&seed_a).expect("key A");
    let (scalar_b, public_b) = pk::p256_keypair_from_seed(&seed_b).expect("key B");
    assert_eq!(
        pk::p256_keypair_from_seed(&seed_a).expect("deterministic"),
        (scalar_a, public_a)
    );
    assert!(pk::p256_from_point(&public_a).is_ok());
    assert!(pk::p256_from_point(&public_b).is_ok());
    assert_eq!(public_a[0], 0x04);
    let ab = pk::p256_ecdh(&scalar_a, &public_b).expect("ECDH A*B");
    let ba = pk::p256_ecdh(&scalar_b, &public_a).expect("ECDH B*A");
    assert_eq!(ab, ba);
    assert_ne!(ab, [0u8; 32]);
}
