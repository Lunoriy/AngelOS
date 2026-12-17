//! TLS 1.3 for one page load, written for a `no_std` kernel.
//!
//! # What this is
//!
//! A client for one TLS 1.3 connection (RFC 8446): X25519 and P-256 key
//! exchange, the handshake messages one page needs, AES-128-GCM and
//! ChaCha20-Poly1305 records, and SHA-256 for the transcript and the key
//! schedule. The ClientHello offers `TLS_AES_128_GCM_SHA256` and
//! `TLS_CHACHA20_POLY1305_SHA256`, and both key shares (P-256 and X25519), so
//! the server can pick either without HelloRetryRequest. Other suites and
//! 0-RTT/client certificates/session resumption are refused or not offered.
//!
//! OCSP stapling is requested with the `status_request` extension (type 5). A
//! stapled BasicOCSPResponse is validated in `revocation.rs`; a revoked or
//! invalid staple refuses the handshake. When no staple is sent the handshake
//! succeeds here and `web.rs` applies the documented soft-fail fetch policy.
//!
//! # Certificates: real chain validation
//!
//! The server's certificate chain is validated by `x509`: signatures up to a
//! root in the compiled trust store, basic constraints, extended key usage
//! serverAuth, SAN host name matching with strict wildcard rules, and validity
//! dates against a caller-supplied trusted clock. There is no clock fallback
//! and no accept-all path; an untrusted clock refuses the handshake before a
//! single byte is sent. `CertificateVerify` is checked against the public key
//! in the validated leaf for ECDSA P-256 (SHA-256), RSA-PSS (SHA-256) or
//! Ed25519, whichever scheme the server chose from the ClientHello list.
//!
//! # Records and keys
//!
//! The record layer follows RFC 8446 section 5.2: the inner plaintext is the
//! content followed by its real content type, the nonce is the write IV XOR the
//! 64-bit sequence number, and the additional data is the five-byte record
//! header. Sequence numbers reset to zero when the application keys take over.

use super::crypto::{
    constant_time_eq, hkdf_expand_label, hkdf_extract, sha256, Aes128Gcm, ChaCha20Poly1305, Sha256,
    X25519_BASE,
};
use super::pk::{self, PublicKey};
use super::revocation::{self, RevocationError, RevocationStatus};
use super::x509::{self, VerifyError};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Largest plaintext a record may carry (RFC 8446, section 5.1).
pub const MAX_PLAINTEXT: usize = 16384;
/// Largest ciphertext this client accepts for one record.
pub const MAX_CIPHERTEXT: usize = MAX_PLAINTEXT + 256;
/// Largest certificate chain this client keeps.
pub const MAX_CERTIFICATE: usize = 64 * 1024;
/// Largest handshake flight this client keeps.
pub const MAX_HANDSHAKE: usize = 256 * 1024;

pub const CONTENT_CHANGE_CIPHER_SPEC: u8 = 20;
pub const CONTENT_ALERT: u8 = 21;
pub const CONTENT_HANDSHAKE: u8 = 22;
pub const CONTENT_APPLICATION_DATA: u8 = 23;

pub const HANDSHAKE_CLIENT_HELLO: u8 = 1;
pub const HANDSHAKE_SERVER_HELLO: u8 = 2;
pub const HANDSHAKE_ENCRYPTED_EXTENSIONS: u8 = 8;
pub const HANDSHAKE_CERTIFICATE: u8 = 11;
pub const HANDSHAKE_CERTIFICATE_VERIFY: u8 = 15;
pub const HANDSHAKE_FINISHED: u8 = 20;

/// Cipher suites offered, in preference order.
pub const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
pub const TLS_CHACHA20_POLY1305_SHA256: u16 = 0x1303;
pub const CIPHER_SUITES: [u16; 2] = [TLS_AES_128_GCM_SHA256, TLS_CHACHA20_POLY1305_SHA256];
/// Key exchange groups offered; both key shares are sent in the ClientHello.
pub const GROUP_X25519: u16 = 0x001d;
pub const GROUP_SECP256R1: u16 = 0x0017;
/// Signature schemes offered for CertificateVerify: ECDSA P-256/SHA-256,
/// ECDSA P-384/SHA-384, RSA-PSS/SHA-256, RSA-PSS/SHA-384, RSA-PSS/SHA-512,
/// Ed25519.
pub const OFFERED_SIGNATURE_SCHEMES: [u16; 6] = [0x0403, 0x0503, 0x0804, 0x0805, 0x0806, 0x0807];
/// Largest stapled OCSP response accepted in a CertificateEntry extension.
pub const MAX_OCSP_RESPONSE: usize = revocation::MAX_RESPONSE_BYTES;

/// The ServerHello random value that marks a HelloRetryRequest.
const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TlsError {
    /// The transport gave up: no data, or a refused send.
    Io,
    /// A record or a handshake message is malformed.
    BadRecord,
    /// A version other than TLS 1.3 or a legacy record version this client does
    /// not accept.
    BadVersion,
    /// A handshake message arrived out of order or is not the one expected.
    BadHandshake,
    /// The server picked a cipher suite or a group that was not offered.
    Unsupported,
    /// The ServerHello had no usable X25519 key share (including an HRR).
    MissingKeyShare,
    /// The server sent an alert. The byte is the alert description.
    Alert(u8),
    /// The certificate chain or host name failed validation.
    Certificate(VerifyError),
    /// The system clock is unavailable or outside a sane range, so expiry
    /// cannot be checked honestly.
    ClockUntrusted,
    /// The CertificateVerify signature does not match the validated leaf key.
    CertificateRejected,
    /// The Finished MAC does not match the transcript.
    BadFinished,
    /// A message exceeded one of the size limits above.
    TooLarge,
    /// A certificate message could not be parsed.
    BadCertificate,
    /// The caller supplied an all-zero key share or the server's is all-zero.
    BadKeyShare,
    /// The stapled OCSP response says the leaf certificate was revoked.
    CertificateRevoked,
    /// A stapled OCSP response failed parsing, signature, CertID or time checks.
    Revocation(RevocationError),
}

impl TlsError {
    /// One sentence for the window's status row. No formatting, so this works
    /// before the heap is ready.
    pub fn text(&self) -> &'static str {
        match self {
            TlsError::Io => "TLS: the connection closed or the NIC refused a record",
            TlsError::BadRecord => "TLS: a record is malformed or failed its authentication tag",
            TlsError::BadVersion => "TLS: the peer does not speak TLS 1.3",
            TlsError::BadHandshake => "TLS: a handshake message arrived out of order",
            TlsError::Unsupported => "TLS: the peer chose a cipher suite or group that was not offered",
            TlsError::MissingKeyShare => "TLS: no supported key share (a retry request is not supported)",
            TlsError::Alert(2) => "TLS: the peer sent a handshake failure alert",
            TlsError::Alert(40) => "TLS: the peer sent a handshake failure alert",
            TlsError::Alert(42) => "TLS: the peer rejected our certificate request",
            TlsError::Alert(48) => "TLS: the peer does not know this certificate authority",
            TlsError::Alert(70) => "TLS: the peer rejected the certificate",
            TlsError::Alert(_) => "TLS: the peer sent an alert",
            TlsError::Certificate(error) => error.text(),
            TlsError::ClockUntrusted => {
                "TLS: refusing HTTPS because the system clock is not trusted (RTC unavailable or outside 2020-2100)"
            }
            TlsError::CertificateRejected => {
                "TLS: the server could not prove possession of the certificate key (CertificateVerify failed)"
            }
            TlsError::BadFinished => "TLS: the peer's Finished value does not match the transcript",
            TlsError::TooLarge => "TLS: a handshake message is larger than this client keeps",
            TlsError::BadCertificate => "TLS: the certificate message is malformed",
            TlsError::BadKeyShare => "TLS: the key share is not a usable curve point",
            TlsError::CertificateRevoked => "TLS: the server certificate has been revoked (OCSP)",
            TlsError::Revocation(error) => error.text(),
        }
    }
}

/// The transport a TLS connection runs on. The kernel implements this over its
/// TCP client; the tests implement it over a recorded byte stream.
pub trait Transport {
    /// Send all bytes. False means the bytes did not leave.
    fn send(&mut self, bytes: &[u8]) -> bool;
    /// Return the next bytes from the peer, or `None` when nothing arrived
    /// before the transport's own deadline. A transport must not block forever.
    fn receive(&mut self) -> Option<Vec<u8>>;
}

// ---------------------------------------------------------------------------
// Certificate validation entry point.
// ---------------------------------------------------------------------------

/// Validate a server chain against `roots` for `host` at `now_unix`.
///
/// This wrapper maps every validation refusal into a `TlsError`; it is used by
/// tests and keeps the same checks as `Client::connect`. There is no accept-all
/// behavior and an untrusted clock is refused before any certificate is read.
pub fn verify_certificate(
    roots: &[&[u8]],
    host: &str,
    chain: &[&[u8]],
    now_unix: Option<i64>,
) -> Result<x509::VerifiedServer, TlsError> {
    let now = now_unix.ok_or(TlsError::ClockUntrusted)?;
    x509::verify_server_chain(chain, roots, host, now).map_err(TlsError::Certificate)
}

// ---------------------------------------------------------------------------
// The key schedule (RFC 8446, section 7.1).
// ---------------------------------------------------------------------------

/// Derive-Secret: HKDF-Expand-Label with the transcript hash as context.
pub fn derive_secret(secret: &[u8; 32], label: &str, transcript_hash: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let _ = hkdf_expand_label(secret, label, transcript_hash, &mut out);
    out
}

/// Traffic keys for one direction and one epoch (AES-128-GCM helper kept for
/// the existing record-layer tests and RFC 8448 vectors).
#[derive(Clone, Copy)]
pub struct Keys {
    pub key: [u8; 16],
    pub iv: [u8; 12],
}

impl Keys {
    pub fn new(secret: &[u8; 32]) -> Keys {
        let mut key = [0u8; 16];
        let mut iv = [0u8; 12];
        let _ = hkdf_expand_label(secret, "key", &[], &mut key);
        let _ = hkdf_expand_label(secret, "iv", &[], &mut iv);
        Keys { key, iv }
    }
}

/// The two TLS 1.3 cipher suites this client implements. Both use SHA-256 for
/// the transcript and HKDF, so the key schedule is shared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CipherSuite {
    Aes128GcmSha256,
    ChaCha20Poly1305Sha256,
}

impl CipherSuite {
    pub fn from_id(id: u16) -> Option<Self> {
        match id {
            TLS_AES_128_GCM_SHA256 => Some(CipherSuite::Aes128GcmSha256),
            TLS_CHACHA20_POLY1305_SHA256 => Some(CipherSuite::ChaCha20Poly1305Sha256),
            _ => None,
        }
    }

    pub fn id(self) -> u16 {
        match self {
            CipherSuite::Aes128GcmSha256 => TLS_AES_128_GCM_SHA256,
            CipherSuite::ChaCha20Poly1305Sha256 => TLS_CHACHA20_POLY1305_SHA256,
        }
    }

    fn key_len(self) -> usize {
        match self {
            CipherSuite::Aes128GcmSha256 => 16,
            CipherSuite::ChaCha20Poly1305Sha256 => 32,
        }
    }
}

/// Traffic keys with the suite needed to choose the AEAD. `key[..key_len]` is
/// used; the rest is zero.
#[derive(Clone, Copy)]
pub struct CipherKeys {
    pub suite: CipherSuite,
    pub key: [u8; 32],
    pub iv: [u8; 12],
}

impl CipherKeys {
    pub fn new(suite: CipherSuite, secret: &[u8; 32]) -> CipherKeys {
        let mut key = [0u8; 32];
        let mut iv = [0u8; 12];
        let _ = hkdf_expand_label(secret, "key", &[], &mut key[..suite.key_len()]);
        let _ = hkdf_expand_label(secret, "iv", &[], &mut iv);
        CipherKeys { suite, key, iv }
    }
}

/// The handshake epoch of one connection.
pub struct HandshakeKeys {
    pub handshake_secret: [u8; 32],
    pub client_secret: [u8; 32],
    pub server_secret: [u8; 32],
    pub client: Keys,
    pub server: Keys,
}

/// Run the key schedule from the ECDHE shared secret to the handshake traffic
/// keys. `transcript_hash` is the hash of ClientHello..ServerHello. Both
/// offered cipher suites use SHA-256, so the suite only selects the AEAD in
/// `Client`; this compatibility wrapper returns AES-128-GCM `Keys`.
pub fn handshake_keys(shared: &[u8; 32], transcript_hash: &[u8; 32]) -> HandshakeKeys {
    handshake_keys_for(CipherSuite::Aes128GcmSha256, shared, transcript_hash)
}

/// Key schedule for a specific cipher suite (the secrets are suite-independent
/// for both SHA-256 suites).
pub fn handshake_keys_for(
    _suite: CipherSuite,
    shared: &[u8; 32],
    transcript_hash: &[u8; 32],
) -> HandshakeKeys {
    let zeros = [0u8; 32];
    let early_secret = hkdf_extract(&[], &zeros);
    let derived = derive_secret(&early_secret, "derived", &sha256(&[]));
    let handshake_secret = hkdf_extract(&derived, shared);
    let client_secret = derive_secret(&handshake_secret, "c hs traffic", transcript_hash);
    let server_secret = derive_secret(&handshake_secret, "s hs traffic", transcript_hash);
    HandshakeKeys {
        handshake_secret,
        client_secret,
        server_secret,
        client: Keys::new(&client_secret),
        server: Keys::new(&server_secret),
    }
}

/// The master secret, derived from the handshake secret.
pub fn master_secret(handshake_secret: &[u8; 32]) -> [u8; 32] {
    let zeros = [0u8; 32];
    let derived = derive_secret(handshake_secret, "derived", &sha256(&[]));
    hkdf_extract(&derived, &zeros)
}

/// The application traffic secrets. `transcript_hash` is the hash through the
/// client's Finished.
pub fn application_secrets(master: &[u8; 32], transcript_hash: &[u8; 32]) -> ([u8; 32], [u8; 32]) {
    (
        derive_secret(master, "c ap traffic", transcript_hash),
        derive_secret(master, "s ap traffic", transcript_hash),
    )
}

/// The Finished verify_data for a traffic secret and transcript hash.
pub fn finished_verify_data(secret: &[u8; 32], transcript_hash: &[u8; 32]) -> [u8; 32] {
    let mut finished_key = [0u8; 32];
    let _ = hkdf_expand_label(secret, "finished", &[], &mut finished_key);
    super::crypto::hmac_sha256(&finished_key, transcript_hash)
}

// ---------------------------------------------------------------------------
// Record layer.
// ---------------------------------------------------------------------------

fn nonce(iv: &[u8; 12], sequence: u64) -> [u8; 12] {
    let mut value = *iv;
    let counter = sequence.to_be_bytes();
    for index in 0..8 {
        value[4 + index] ^= counter[index];
    }
    value
}

/// Seal one record. The header carries the TLS 1.3 legacy record version.
pub fn seal_record(keys: &Keys, sequence: u64, content_type: u8, plaintext: &[u8]) -> Vec<u8> {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&keys.key);
    seal_record_for(
        &CipherKeys {
            suite: CipherSuite::Aes128GcmSha256,
            key,
            iv: keys.iv,
        },
        sequence,
        content_type,
        plaintext,
    )
}

/// Seal one record with either offered AEAD. The header carries the TLS 1.3
/// legacy record version.
pub fn seal_record_for(
    keys: &CipherKeys,
    sequence: u64,
    content_type: u8,
    plaintext: &[u8],
) -> Vec<u8> {
    let mut inner = Vec::with_capacity(plaintext.len() + 1);
    inner.extend_from_slice(plaintext);
    inner.push(content_type);
    let length = inner.len() + 16;
    let mut header = [0u8; 5];
    header[0] = CONTENT_APPLICATION_DATA;
    header[1] = 0x03;
    header[2] = 0x03;
    header[3] = (length >> 8) as u8;
    header[4] = (length & 0xff) as u8;
    let counter = nonce(&keys.iv, sequence);
    let sealed = match keys.suite {
        CipherSuite::Aes128GcmSha256 => {
            let mut key = [0u8; 16];
            key.copy_from_slice(&keys.key[..16]);
            Aes128Gcm::new(&key).seal(&counter, &header, &inner)
        }
        CipherSuite::ChaCha20Poly1305Sha256 => {
            ChaCha20Poly1305::new(&keys.key).seal(&counter, &header, &inner)
        }
    };
    let mut record = Vec::with_capacity(5 + sealed.len());
    record.extend_from_slice(&header);
    record.extend_from_slice(&sealed);
    record
}

/// Open one record and return `(content_type, plaintext)`.
///
/// The caller passes the complete record, header included, because the header is
/// the additional data of the AEAD.
pub fn open_record(keys: &Keys, sequence: u64, record: &[u8]) -> Result<(u8, Vec<u8>), TlsError> {
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&keys.key);
    open_record_for(
        &CipherKeys {
            suite: CipherSuite::Aes128GcmSha256,
            key,
            iv: keys.iv,
        },
        sequence,
        record,
    )
}

/// Open one record with either offered AEAD and return `(content_type,
/// plaintext)`.
pub fn open_record_for(
    keys: &CipherKeys,
    sequence: u64,
    record: &[u8],
) -> Result<(u8, Vec<u8>), TlsError> {
    if record.len() < 5 + 16 || record.len() > 5 + MAX_CIPHERTEXT {
        return Err(TlsError::BadRecord);
    }
    if record[0] != CONTENT_APPLICATION_DATA || record[1] != 0x03 || record[2] != 0x03 {
        return Err(TlsError::BadRecord);
    }
    let declared = u16::from_be_bytes([record[3], record[4]]) as usize;
    if declared + 5 != record.len() {
        return Err(TlsError::BadRecord);
    }
    let counter = nonce(&keys.iv, sequence);
    let plaintext = match keys.suite {
        CipherSuite::Aes128GcmSha256 => {
            let mut key = [0u8; 16];
            key.copy_from_slice(&keys.key[..16]);
            Aes128Gcm::new(&key).open(&counter, &record[..5], &record[5..])
        }
        CipherSuite::ChaCha20Poly1305Sha256 => {
            ChaCha20Poly1305::new(&keys.key).open(&counter, &record[..5], &record[5..])
        }
    };
    let Some(plaintext) = plaintext else {
        return Err(TlsError::BadRecord);
    };
    // Strip the zero padding and read the real content type.
    let mut end = plaintext.len();
    while end > 0 && plaintext[end - 1] == 0 {
        end -= 1;
    }
    if end == 0 {
        return Err(TlsError::BadRecord);
    }
    let content_type = plaintext[end - 1];
    if content_type == 0 {
        return Err(TlsError::BadRecord);
    }
    Ok((content_type, plaintext[..end - 1].to_vec()))
}

// ---------------------------------------------------------------------------
// Byte readers for the handshake messages.
// ---------------------------------------------------------------------------

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Reader { data, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }

    fn u8(&mut self) -> Result<u8, TlsError> {
        if self.remaining() < 1 {
            return Err(TlsError::BadHandshake);
        }
        let value = self.data[self.position];
        self.position += 1;
        Ok(value)
    }

    fn u16(&mut self) -> Result<u16, TlsError> {
        if self.remaining() < 2 {
            return Err(TlsError::BadHandshake);
        }
        let value = u16::from_be_bytes([self.data[self.position], self.data[self.position + 1]]);
        self.position += 2;
        Ok(value)
    }

    fn u24(&mut self) -> Result<usize, TlsError> {
        if self.remaining() < 3 {
            return Err(TlsError::BadHandshake);
        }
        let value = ((self.data[self.position] as usize) << 16)
            | ((self.data[self.position + 1] as usize) << 8)
            | self.data[self.position + 2] as usize;
        self.position += 3;
        Ok(value)
    }

    fn vec8(&mut self) -> Result<&'a [u8], TlsError> {
        let length = self.u8()? as usize;
        self.bytes(length)
    }

    fn vec16(&mut self) -> Result<&'a [u8], TlsError> {
        let length = self.u16()? as usize;
        self.bytes(length)
    }

    fn vec24(&mut self) -> Result<&'a [u8], TlsError> {
        let length = self.u24()?;
        self.bytes(length)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], TlsError> {
        if self.remaining() < length {
            return Err(TlsError::BadHandshake);
        }
        let value = &self.data[self.position..self.position + length];
        self.position += length;
        Ok(value)
    }
}

fn push_u16(out: &mut Vec<u8>, value: usize) {
    out.push((value >> 8) as u8);
    out.push((value & 0xff) as u8);
}

fn push_u24(out: &mut Vec<u8>, value: usize) {
    out.push((value >> 16) as u8);
    out.push(((value >> 8) & 0xff) as u8);
    out.push((value & 0xff) as u8);
}

// ---------------------------------------------------------------------------
// ClientHello, ServerHello.
// ---------------------------------------------------------------------------

/// Build the ClientHello handshake message (type and length included).
///
/// Offers both SHA-256 cipher suites, both groups with one key share each, the
/// five signature schemes, and `status_request` (OCSP, no responder IDs, no
/// request extensions). The P-256 share comes before X25519; the X25519 share
/// stays last so the extension ends with its 32 public bytes.
pub fn client_hello(
    host: &str,
    random: &[u8; 32],
    public: &[u8; 32],
    p256_public: &[u8; 65],
) -> Vec<u8> {
    let mut extensions = Vec::new();

    // server_name (0)
    let mut name = Vec::new();
    push_u16(&mut name, host.len() + 3);
    name.push(0); // host_name
    push_u16(&mut name, host.len());
    name.extend_from_slice(host.as_bytes());
    push_u16(&mut extensions, 0);
    push_u16(&mut extensions, name.len());
    extensions.extend_from_slice(&name);

    // status_request (5): status_type = ocsp(1), no responder_id_list, no
    // request_extensions. This asks for a stapled OCSPResponse.
    push_u16(&mut extensions, 5);
    push_u16(&mut extensions, 5);
    extensions.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00]);

    // supported_groups (10): x25519, secp256r1
    push_u16(&mut extensions, 10);
    push_u16(&mut extensions, 6);
    push_u16(&mut extensions, 4);
    push_u16(&mut extensions, GROUP_X25519 as usize);
    push_u16(&mut extensions, GROUP_SECP256R1 as usize);

    // signature_algorithms (13): ECDSA P-256/SHA-256, ECDSA P-384/SHA-384,
    // RSA-PSS/SHA-256/384/512, Ed25519.
    push_u16(&mut extensions, 13);
    push_u16(&mut extensions, 2 + OFFERED_SIGNATURE_SCHEMES.len() * 2);
    push_u16(&mut extensions, OFFERED_SIGNATURE_SCHEMES.len() * 2);
    for scheme in OFFERED_SIGNATURE_SCHEMES {
        push_u16(&mut extensions, scheme as usize);
    }

    // supported_versions (43): TLS 1.3
    push_u16(&mut extensions, 43);
    push_u16(&mut extensions, 3);
    extensions.push(2);
    push_u16(&mut extensions, 0x0304);

    // key_share (51): one P-256 share and one X25519 share.
    let shares_len = 4 + 65 + 4 + 32;
    push_u16(&mut extensions, 51);
    push_u16(&mut extensions, 2 + shares_len);
    push_u16(&mut extensions, shares_len);
    push_u16(&mut extensions, GROUP_SECP256R1 as usize);
    push_u16(&mut extensions, 65);
    extensions.extend_from_slice(p256_public);
    push_u16(&mut extensions, GROUP_X25519 as usize);
    push_u16(&mut extensions, 32);
    extensions.extend_from_slice(public);

    let mut body = Vec::new();
    body.extend_from_slice(&[0x03, 0x03]); // legacy_version
    body.extend_from_slice(random);
    body.push(0); // legacy_session_id: empty
    push_u16(&mut body, CIPHER_SUITES.len() * 2);
    for suite in CIPHER_SUITES {
        push_u16(&mut body, suite as usize);
    }
    body.push(1);
    body.push(0); // null compression
    push_u16(&mut body, extensions.len());
    body.extend_from_slice(&extensions);

    let mut message = Vec::with_capacity(body.len() + 4);
    message.push(HANDSHAKE_CLIENT_HELLO);
    push_u24(&mut message, body.len());
    message.extend_from_slice(&body);
    message
}

/// The parts of ServerHello this client needs.
pub struct ServerHello {
    /// X25519 public value (all zero when the server chose P-256).
    pub public: [u8; 32],
    /// P-256 uncompressed public point when the server chose secp256r1.
    pub p256_public: Option<[u8; 65]>,
    pub group: u16,
    pub cipher: CipherSuite,
    /// The legacy session id the server echoed. TLS 1.3 middlebox
    /// compatibility requires the client to check it against its own; this
    /// client sends an empty one, so `connect` requires an empty echo.
    pub session_id_echo: Vec<u8>,
}

fn find_extension<'a>(extensions: &'a [u8], wanted: u16) -> Option<&'a [u8]> {
    let mut reader = Reader::new(extensions);
    while reader.remaining() >= 4 {
        let kind = reader.u16().ok()?;
        let length = reader.u16().ok()? as usize;
        let value = reader.bytes(length).ok()?;
        if kind == wanted {
            return Some(value);
        }
    }
    None
}

/// Parse a ServerHello message body (without the four-byte handshake header).
pub fn parse_server_hello(body: &[u8]) -> Result<ServerHello, TlsError> {
    let mut reader = Reader::new(body);
    if reader.u16()? != 0x0303 {
        return Err(TlsError::BadVersion);
    }
    let random = reader.bytes(32)?;
    if random == HRR_RANDOM {
        return Err(TlsError::MissingKeyShare);
    }
    let session_id = reader.vec8()?;
    let cipher_id = reader.u16()?;
    let cipher = CipherSuite::from_id(cipher_id).ok_or(TlsError::Unsupported)?;
    if reader.u8()? != 0 {
        return Err(TlsError::BadHandshake);
    }
    let extensions = reader.vec16()?;
    if reader.remaining() != 0 {
        return Err(TlsError::BadHandshake);
    }
    match find_extension(extensions, 43) {
        Some([0x03, 0x04]) => {}
        _ => return Err(TlsError::BadVersion),
    }
    if find_extension(extensions, 41).is_some() {
        return Err(TlsError::Unsupported);
    }
    let share = find_extension(extensions, 51).ok_or(TlsError::MissingKeyShare)?;
    if share.len() < 4 {
        return Err(TlsError::MissingKeyShare);
    }
    let group = u16::from_be_bytes([share[0], share[1]]);
    let length = u16::from_be_bytes([share[2], share[3]]) as usize;
    if length + 4 != share.len() {
        return Err(TlsError::MissingKeyShare);
    }
    let key_bytes = &share[4..];
    let mut public = [0u8; 32];
    let mut p256_public = None;
    match group {
        GROUP_X25519 => {
            if length != 32 {
                return Err(TlsError::MissingKeyShare);
            }
            public.copy_from_slice(key_bytes);
            let mut zero = true;
            for byte in public.iter() {
                zero &= *byte == 0;
            }
            if zero {
                return Err(TlsError::BadKeyShare);
            }
        }
        GROUP_SECP256R1 => {
            if length != 65 {
                return Err(TlsError::MissingKeyShare);
            }
            let mut point = [0u8; 65];
            point.copy_from_slice(key_bytes);
            if pk::p256_from_point(&point).is_err() {
                return Err(TlsError::BadKeyShare);
            }
            p256_public = Some(point);
        }
        _ => return Err(TlsError::Unsupported),
    }
    Ok(ServerHello {
        public,
        p256_public,
        group,
        cipher,
        session_id_echo: session_id.to_vec(),
    })
}

// ---------------------------------------------------------------------------
// The client.
// ---------------------------------------------------------------------------

/// What the handshake learned about OCSP stapling. When no staple was sent,
/// `web.rs` may try the leaf's OCSP URL under the documented soft-fail policy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RevocationOutcome {
    NoStaple,
    StapleGood,
    StapleUnknown,
}

pub struct Client {
    host: String,
    random: [u8; 32],
    private_key: [u8; 32],
    transcript: Sha256,
    raw: Vec<u8>,
    handshake: Vec<u8>,
    plaintext: Vec<u8>,
    read_keys: Option<CipherKeys>,
    write_keys: Option<CipherKeys>,
    read_sequence: u64,
    write_sequence: u64,
    closed: bool,
    server_name: String,
    certificate_sha256: Option<[u8; 32]>,
    verified: Option<x509::VerifiedServer>,
    revocation_outcome: RevocationOutcome,
}

impl Client {
    /// `random` is the ClientHello random and `private_key` is the X25519 scalar
    /// (the P-256 ECDH scalar is derived from it under a separate label). Both
    /// must come from the caller's entropy source; this module has none of its
    /// own and does not fall back to a counter.
    pub fn new(host: &str, random: [u8; 32], private_key: [u8; 32]) -> Client {
        let mut zero = true;
        for byte in private_key.iter() {
            zero &= *byte == 0;
        }
        let mut client = Client {
            host: host.to_string(),
            random,
            private_key,
            transcript: Sha256::new(),
            raw: Vec::new(),
            handshake: Vec::new(),
            plaintext: Vec::new(),
            read_keys: None,
            write_keys: None,
            read_sequence: 0,
            write_sequence: 0,
            closed: false,
            server_name: host.to_string(),
            certificate_sha256: None,
            verified: None,
            revocation_outcome: RevocationOutcome::NoStaple,
        };
        if zero {
            // An all-zero scalar is not a key. Mark it by failing at connect.
            client.private_key = [0u8; 32];
        }
        client
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// SHA-256 of the leaf certificate the server presented, once verified.
    pub fn certificate_sha256(&self) -> Option<[u8; 32]> {
        self.certificate_sha256
    }

    /// Validated leaf and issuer data, available after `connect` succeeds.
    pub fn verified_server(&self) -> Option<&x509::VerifiedServer> {
        self.verified.as_ref()
    }

    /// What the handshake learned about stapled OCSP.
    pub fn revocation_outcome(&self) -> RevocationOutcome {
        self.revocation_outcome
    }

    /// Run the handshake. On success the client holds application keys and the
    /// transport is ready for one request.
    pub fn connect<T: Transport>(
        &mut self,
        transport: &mut T,
        now_unix: Option<i64>,
        roots: &[&[u8]],
    ) -> Result<(), TlsError> {
        self.certificate_sha256 = None;
        self.verified = None;
        self.revocation_outcome = RevocationOutcome::NoStaple;
        if self.write_keys.is_some() || self.closed {
            return Err(TlsError::BadHandshake);
        }
        let mut zero = true;
        for byte in self.private_key.iter() {
            zero &= *byte == 0;
        }
        if zero {
            return Err(TlsError::BadKeyShare);
        }
        let now = now_unix.ok_or(TlsError::ClockUntrusted)?;
        if !x509::clock_sane(now) {
            return Err(TlsError::ClockUntrusted);
        }
        let public = super::crypto::x25519(&self.private_key, &X25519_BASE);
        let (p256_scalar, p256_public) =
            pk::p256_keypair_from_seed(&self.private_key).map_err(|_| TlsError::BadKeyShare)?;
        let hello = client_hello(&self.host.clone(), &self.random, &public, &p256_public);
        self.transcript.update(&hello);
        self.send_plain(transport, CONTENT_HANDSHAKE, &hello)?;

        // ServerHello, in the clear.
        let (server_hello, sh_bytes) = self.read_handshake_message(transport, None)?;
        if server_hello != HANDSHAKE_SERVER_HELLO {
            return Err(TlsError::BadHandshake);
        }
        let parsed = parse_server_hello(&sh_bytes[4..])?;
        if !parsed.session_id_echo.is_empty() {
            return Err(TlsError::BadHandshake);
        }
        self.transcript.update(&sh_bytes);
        let transcript_hash = self.transcript.clone().finish();
        let shared = match parsed.group {
            GROUP_X25519 => {
                let value = super::crypto::x25519(&self.private_key, &parsed.public);
                let mut all_zero = true;
                for byte in value.iter() {
                    all_zero &= *byte == 0;
                }
                if all_zero {
                    return Err(TlsError::BadKeyShare);
                }
                value
            }
            GROUP_SECP256R1 => {
                let peer = parsed.p256_public.as_ref().ok_or(TlsError::MissingKeyShare)?;
                let value = pk::p256_ecdh(&p256_scalar, peer).map_err(|_| TlsError::BadKeyShare)?;
                let mut all_zero = true;
                for byte in value.iter() {
                    all_zero &= *byte == 0;
                }
                if all_zero {
                    return Err(TlsError::BadKeyShare);
                }
                value
            }
            _ => return Err(TlsError::Unsupported),
        };
        let suite = parsed.cipher;
        let handshake = handshake_keys_for(suite, &shared, &transcript_hash);
        self.read_keys = Some(CipherKeys::new(suite, &handshake.server_secret));
        self.write_keys = Some(CipherKeys::new(suite, &handshake.client_secret));
        self.read_sequence = 0;
        self.write_sequence = 0;

        // EncryptedExtensions, Certificate, CertificateVerify, Finished.
        let (kind, body) = self.read_handshake_message(transport, Some(TlsError::BadHandshake))?;
        if kind != HANDSHAKE_ENCRYPTED_EXTENSIONS {
            return Err(TlsError::BadHandshake);
        }
        self.transcript.update(&body);
        self.parse_encrypted_extensions(&body[4..])?;

        let (kind, body) = self.read_handshake_message(transport, Some(TlsError::BadHandshake))?;
        if kind != HANDSHAKE_CERTIFICATE {
            return Err(TlsError::BadHandshake);
        }
        self.transcript.update(&body);
        let (certificates, stapled_ocsp) = self.parse_certificate(&body[4..])?;
        let verified = x509::verify_server_chain(&certificates, roots, &self.server_name, now)
            .map_err(TlsError::Certificate)?;
        let revocation_outcome = match stapled_ocsp {
            Some(response) => match revocation::verify_ocsp_response(&response, &verified, now) {
                Ok(RevocationStatus::Good) => RevocationOutcome::StapleGood,
                Ok(RevocationStatus::Unknown) => RevocationOutcome::StapleUnknown,
                Ok(RevocationStatus::Revoked { .. }) => return Err(TlsError::CertificateRevoked),
                Err(error) => return Err(TlsError::Revocation(error)),
            },
            None => RevocationOutcome::NoStaple,
        };
        let digest = verified.leaf_sha256;
        let public_key = verified.public_key.clone();

        let (kind, body) = self.read_handshake_message(transport, Some(TlsError::BadHandshake))?;
        if kind != HANDSHAKE_CERTIFICATE_VERIFY {
            return Err(TlsError::BadHandshake);
        }
        self.parse_certificate_verify(&body[4..], &public_key)?;
        self.transcript.update(&body);

        let (kind, body) = self.read_handshake_message(transport, Some(TlsError::BadHandshake))?;
        if kind != HANDSHAKE_FINISHED {
            return Err(TlsError::BadHandshake);
        }
        if body.len() != 4 + 32 {
            return Err(TlsError::BadFinished);
        }
        let transcript_hash = self.transcript.clone().finish();
        let expected = finished_verify_data(&handshake.server_secret, &transcript_hash);
        if !constant_time_eq(&expected, &body[4..]) {
            return Err(TlsError::BadFinished);
        }
        self.transcript.update(&body);

        // Client Finished.
        let transcript_hash = self.transcript.clone().finish();
        let verify = finished_verify_data(&handshake.client_secret, &transcript_hash);
        let mut finished = Vec::with_capacity(36);
        finished.push(HANDSHAKE_FINISHED);
        push_u24(&mut finished, 32);
        finished.extend_from_slice(&verify);
        self.send_encrypted(transport, CONTENT_HANDSHAKE, &finished)?;

        self.certificate_sha256 = Some(digest);
        self.verified = Some(verified);
        self.revocation_outcome = revocation_outcome;
        // RFC 8446 section 7.1 ends the application traffic transcript at
        // server Finished, before the client Finished message.
        let master = master_secret(&handshake.handshake_secret);
        let (client_app, server_app) = application_secrets(&master, &transcript_hash);
        self.write_keys = Some(CipherKeys::new(suite, &client_app));
        self.read_keys = Some(CipherKeys::new(suite, &server_app));
        self.write_sequence = 0;
        self.read_sequence = 0;
        Ok(())
    }

    /// Send raw HTTP request bytes and read until `stop` accepts the response,
    /// the peer closes, or `max` bytes arrived. Reuses the encrypted TLS 1.3
    /// session of this client.
    pub fn request<T: Transport>(
        &mut self,
        transport: &mut T,
        raw: &[u8],
        stop: &dyn Fn(&[u8]) -> bool,
        max: usize,
    ) -> Result<Vec<u8>, TlsError> {
        if self.certificate_sha256.is_none() || self.closed {
            return Err(TlsError::BadHandshake);
        }
        self.send_encrypted(transport, CONTENT_APPLICATION_DATA, raw)?;
        let mut response = Vec::new();
        while !self.closed && response.len() < max {
            if !self.plaintext.is_empty() {
                let take = (max - response.len()).min(self.plaintext.len());
                response.extend_from_slice(&self.plaintext[..take]);
                self.plaintext.drain(..take);
                if stop(&response) {
                    break;
                }
                continue;
            }
            match self.receive_once(transport) {
                Ok(()) => {}
                Err(TlsError::Io) => break,
                Err(error) => return Err(error),
            }
        }
        if response.is_empty() {
            return Err(TlsError::Io);
        }
        Ok(response)
    }

    /// Send the request and read the response until `stop` accepts it, the peer
    /// closes, or `max` bytes arrived.
    pub fn get<T: Transport>(
        &mut self,
        transport: &mut T,
        path: &str,
        stop: &dyn Fn(&[u8]) -> bool,
        max: usize,
    ) -> Result<Vec<u8>, TlsError> {
        if self.certificate_sha256.is_none() || self.closed {
            return Err(TlsError::BadHandshake);
        }
        let host = self.host.clone();
        let request = alloc::format!(
            "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AngelOS-Browser/0.1\r\nAccept: text/html,text/plain\r\nConnection: close\r\n\r\n",
            path, host
        );
        self.send_encrypted(transport, CONTENT_APPLICATION_DATA, request.as_bytes())?;
        let mut response = Vec::new();
        while !self.closed && response.len() < max {
            if !self.plaintext.is_empty() {
                let take = (max - response.len()).min(self.plaintext.len());
                response.extend_from_slice(&self.plaintext[..take]);
                self.plaintext.drain(..take);
                if stop(&response) {
                    break;
                }
                continue;
            }
            match self.receive_once(transport) {
                Ok(()) => {}
                Err(TlsError::Io) => break,
                Err(error) => return Err(error),
            }
        }
        if response.is_empty() {
            return Err(TlsError::Io);
        }
        Ok(response)
    }

    fn send_plain<T: Transport>(&mut self, transport: &mut T, kind: u8, data: &[u8]) -> Result<(), TlsError> {
        let mut record = Vec::with_capacity(5 + data.len());
        record.push(kind);
        record.extend_from_slice(&[0x03, 0x03]);
        push_u16(&mut record, data.len());
        record.extend_from_slice(data);
        if !transport.send(&record) {
            return Err(TlsError::Io);
        }
        Ok(())
    }

    fn send_encrypted<T: Transport>(&mut self, transport: &mut T, kind: u8, data: &[u8]) -> Result<(), TlsError> {
        let keys = self.write_keys.ok_or(TlsError::BadHandshake)?;
        let mut offset = 0usize;
        loop {
            let take = (data.len() - offset).min(MAX_PLAINTEXT);
            let record = seal_record_for(&keys, self.write_sequence, kind, &data[offset..offset + take]);
            self.write_sequence = self.write_sequence.wrapping_add(1);
            if !transport.send(&record) {
                return Err(TlsError::Io);
            }
            offset += take;
            if offset >= data.len() {
                break;
            }
        }
        Ok(())
    }

    /// Read one raw record, either plaintext or encrypted with the current keys.
    fn read_record<T: Transport>(&mut self, transport: &mut T) -> Result<Vec<u8>, TlsError> {
        loop {
            if self.raw.len() >= 5 {
                let length = u16::from_be_bytes([self.raw[3], self.raw[4]]) as usize;
                if length > MAX_CIPHERTEXT {
                    return Err(TlsError::TooLarge);
                }
                if self.raw.len() >= 5 + length {
                    let record: Vec<u8> = self.raw.drain(..5 + length).collect();
                    if record[1] != 3 || record[2] > 3 {
                        return Err(TlsError::BadVersion);
                    }
                    return Ok(record);
                }
            }
            match transport.receive() {
                Some(chunk) if !chunk.is_empty() => self.raw.extend_from_slice(&chunk),
                _ => return Err(TlsError::Io),
            }
        }
    }

    /// Read one handshake message. `encrypted` is `None` before the ServerHello
    /// and `Some(error)` afterwards, where a plaintext handshake record is an
    /// error and ChangeCipherSpec is skipped.
    fn read_handshake_message<T: Transport>(
        &mut self,
        transport: &mut T,
        encrypted: Option<TlsError>,
    ) -> Result<(u8, Vec<u8>), TlsError> {
        loop {
            // A complete message may already be buffered.
            if self.handshake.len() >= 4 {
                let length = ((self.handshake[1] as usize) << 16)
                    | ((self.handshake[2] as usize) << 8)
                    | self.handshake[3] as usize;
                if length > MAX_HANDSHAKE {
                    return Err(TlsError::TooLarge);
                }
                if self.handshake.len() >= 4 + length {
                    let message: Vec<u8> = self.handshake.drain(..4 + length).collect();
                    return Ok((message[0], message));
                }
            }
            let record = self.read_record(transport)?;
            if record[0] == CONTENT_CHANGE_CIPHER_SPEC {
                // Middlebox compatibility; the payload is a single 0x01 byte.
                continue;
            }
            if record[0] == CONTENT_ALERT {
                return Err(TlsError::Alert(if record.len() > 6 { record[6] } else { 0 }));
            }
            match (encrypted, &self.read_keys) {
                (None, _) => {
                    if record[0] != CONTENT_HANDSHAKE {
                        return Err(TlsError::BadHandshake);
                    }
                    self.handshake.extend_from_slice(&record[5..]);
                }
                (Some(plaintext_error), Some(keys)) => {
                    if record[0] != CONTENT_APPLICATION_DATA {
                        return Err(plaintext_error);
                    }
                    let sequence = self.read_sequence;
                    let (kind, body) = open_record_for(&keys, sequence, &record)?;
                    self.read_sequence = self.read_sequence.wrapping_add(1);
                    match kind {
                        CONTENT_HANDSHAKE => self.handshake.extend_from_slice(&body),
                        CONTENT_ALERT => return Err(TlsError::Alert(body[0])),
                        _ => return Err(TlsError::BadHandshake),
                    }
                }
                (Some(_), None) => return Err(TlsError::BadHandshake),
            }
        }
    }

    fn receive_once<T: Transport>(&mut self, transport: &mut T) -> Result<(), TlsError> {
        let record = self.read_record(transport)?;
        if record[0] == CONTENT_CHANGE_CIPHER_SPEC {
            return Ok(());
        }
        if record[0] == CONTENT_ALERT {
            let body = &record[5..];
            if body.len() >= 2 && body[1] == 0 {
                self.closed = true;
                return Ok(());
            }
            return Err(TlsError::Alert(if body.is_empty() { 0 } else { body[1] }));
        }
        if record[0] != CONTENT_APPLICATION_DATA {
            return Err(TlsError::BadRecord);
        }
        let keys = self.read_keys.ok_or(TlsError::BadHandshake)?;
        let (kind, body) = open_record_for(&keys, self.read_sequence, &record)?;
        self.read_sequence = self.read_sequence.wrapping_add(1);
        match kind {
            CONTENT_APPLICATION_DATA => self.plaintext.extend_from_slice(&body),
            CONTENT_HANDSHAKE => {
                // NewSessionTicket arrives after the handshake and is not used.
            }
            CONTENT_ALERT => {
                if body.len() >= 2 && body[1] == 0 {
                    self.closed = true;
                } else {
                    return Err(TlsError::Alert(if body.is_empty() { 0 } else { body[1] }));
                }
            }
            _ => return Err(TlsError::BadRecord),
        }
        Ok(())
    }

    fn parse_encrypted_extensions(&self, body: &[u8]) -> Result<(), TlsError> {
        let mut reader = Reader::new(body);
        let extensions = reader.vec16()?;
        if reader.remaining() != 0 {
            return Err(TlsError::BadHandshake);
        }
        if find_extension(extensions, 42).is_some() {
            // early_data: not offered, so it must not be accepted.
            return Err(TlsError::BadHandshake);
        }
        Ok(())
    }

    /// Parse the Certificate message and return every DER certificate (leaf
    /// first) and the leaf's stapled OCSPResponse, if status_request was sent.
    /// The list may hold a leaf and intermediates; the trust anchor is looked
    /// up in the trust store, not trusted because the server sent it.
    fn parse_certificate<'a>(
        &self,
        body: &'a [u8],
    ) -> Result<(Vec<&'a [u8]>, Option<Vec<u8>>), TlsError> {
        let mut reader = Reader::new(body);
        let context = reader.vec8().map_err(|_| TlsError::BadCertificate)?;
        if !context.is_empty() {
            return Err(TlsError::BadCertificate);
        }
        let list = reader.vec24().map_err(|_| TlsError::BadCertificate)?;
        if reader.remaining() != 0 {
            return Err(TlsError::BadCertificate);
        }
        let mut entries = Reader::new(list);
        let mut chain = Vec::new();
        let mut stapled = None;
        while entries.remaining() > 0 {
            let length = entries.u24().map_err(|_| TlsError::BadCertificate)?;
            if length == 0 || length > MAX_CERTIFICATE {
                return Err(TlsError::BadCertificate);
            }
            let der = entries.bytes(length).map_err(|_| TlsError::BadCertificate)?;
            let extensions = entries.vec16().map_err(|_| TlsError::BadCertificate)?;
            let leaf_index = chain.len();
            let mut ext_reader = Reader::new(extensions);
            while ext_reader.remaining() > 0 {
                let kind = ext_reader.u16().map_err(|_| TlsError::BadCertificate)?;
                let length = ext_reader.u16().map_err(|_| TlsError::BadCertificate)? as usize;
                let body = ext_reader.bytes(length).map_err(|_| TlsError::BadCertificate)?;
                if kind == 5 {
                    // status_request in a CertificateEntry: CertificateStatus
                    // from RFC 6066/8446 = status_type(1) + OCSPResponse<1..2^24-1>.
                    if leaf_index != 0 || stapled.is_some() {
                        return Err(TlsError::BadCertificate);
                    }
                    let mut status = Reader::new(body);
                    let status_type = status.u8().map_err(|_| TlsError::BadCertificate)?;
                    if status_type != 1 {
                        return Err(TlsError::BadCertificate);
                    }
                    let ocsp = status.vec24().map_err(|_| TlsError::BadCertificate)?;
                    if status.remaining() != 0
                        || ocsp.is_empty()
                        || ocsp.len() > MAX_OCSP_RESPONSE
                    {
                        return Err(TlsError::BadCertificate);
                    }
                    stapled = Some(ocsp.to_vec());
                }
            }
            chain.push(der);
            if chain.len() > x509::MAX_CHAIN {
                return Err(TlsError::BadCertificate);
            }
        }
        if chain.is_empty() {
            return Err(TlsError::BadCertificate);
        }
        Ok((chain, stapled))
    }

    fn parse_certificate_verify(&self, body: &[u8], key: &PublicKey) -> Result<(), TlsError> {
        let mut reader = Reader::new(body);
        let scheme = reader.u16()?;
        let signature = reader.vec16()?;
        if signature.is_empty() || reader.remaining() != 0 {
            return Err(TlsError::BadHandshake);
        }
        if !OFFERED_SIGNATURE_SCHEMES.contains(&scheme) {
            return Err(TlsError::Unsupported);
        }
        // RFC 8446 section 4.4.3: 64 spaces, the label with its zero
        // separator, and the transcript hash through Certificate.
        let mut signed = Vec::with_capacity(130);
        signed.extend_from_slice(&[0x20; 64]);
        signed.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        signed.extend_from_slice(&self.transcript.clone().finish());
        if !pk::verify_tls(key, scheme, &signed, signature) {
            return Err(TlsError::CertificateRejected);
        }
        Ok(())
    }
}
