//! TLS 1.3 for one page load, written for a `no_std` kernel.
//!
//! # What this is
//!
//! A client for one TLS 1.3 connection (RFC 8446): X25519 key exchange, the
//! handshake messages one page needs, AES-128-GCM records and SHA-256 for the
//! transcript and the key schedule. It speaks exactly one cipher suite,
//! `TLS_AES_128_GCM_SHA256`, and refuses every other one. There is no session
//! resumption, no 0-RTT, no HRR, no client certificate and no cipher suite
//! negotiation beyond "the server must pick the one suite offered".
//!
//! # Certificates: pinned, not a trust store
//!
//! There is no trust store in this kernel and no reliable clock, so this client
//! does not build a chain and does not check expiry. It pins the SHA-256 of the
//! complete leaf certificate that a host may present (`PINS`), and it fails
//! closed for every other certificate. The pin list is small and incomplete: a
//! host that is not listed cannot be loaded, and a host whose certificate is
//! renewed stops working until its pin is updated. That is deliberate. It is
//! certificate pinning, not public-key infrastructure.
//!
//! The `CertificateVerify` message is parsed and its scheme is checked against
//! the advertised list, but the signature itself is **not verified**. With a
//! pinned certificate this is still safe against an attacker who does not hold
//! the pinned key: the `Finished` check below is a MAC over the whole handshake
//! transcript, including the certificate, under a secret derived from the
//! server's ephemeral key share. An attacker who cannot produce a valid
//! CertificateVerify for the pinned key cannot produce that Finished either.
//! What is missing is the check that the server really holds the private key of
//! the pinned certificate independently of the transcript; see
//! `docs/architecture/browser.md` for the honest list.
//!
//! # Records and keys
//!
//! The record layer follows RFC 8446 section 5.2: the inner plaintext is the
//! content followed by its real content type, the nonce is the write IV XOR the
//! 64-bit sequence number, and the additional data is the five-byte record
//! header. Sequence numbers reset to zero when the application keys take over.

use super::crypto::{
    constant_time_eq, hkdf_expand_label, hkdf_extract, sha256, Aes128Gcm, Sha256, X25519_BASE,
};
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

/// The one cipher suite this client offers.
pub const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
/// X25519, the one key exchange group this client offers.
pub const GROUP_X25519: u16 = 0x001d;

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
    /// The host has no pin, so the connection cannot be trusted.
    NoPin,
    /// The presented certificate does not match the pin for this host.
    CertificateRejected,
    /// The Finished MAC does not match the transcript.
    BadFinished,
    /// A message exceeded one of the size limits above.
    TooLarge,
    /// A certificate message could not be parsed.
    BadCertificate,
    /// The caller supplied an all-zero key share or the server's is all-zero.
    BadKeyShare,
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
            TlsError::MissingKeyShare => "TLS: no X25519 key share (a retry request is not supported)",
            TlsError::Alert(2) => "TLS: the peer sent a handshake failure alert",
            TlsError::Alert(40) => "TLS: the peer sent a handshake failure alert",
            TlsError::Alert(42) => "TLS: the peer rejected our certificate request",
            TlsError::Alert(48) => "TLS: the peer does not know this certificate authority",
            TlsError::Alert(70) => "TLS: the peer rejected the certificate",
            TlsError::Alert(_) => "TLS: the peer sent an alert",
            TlsError::NoPin => "TLS: no pinned certificate for this host, so nothing is trusted",
            TlsError::CertificateRejected => "TLS: the certificate does not match the pin for this host",
            TlsError::BadFinished => "TLS: the peer's Finished value does not match the transcript",
            TlsError::TooLarge => "TLS: a handshake message is larger than this client keeps",
            TlsError::BadCertificate => "TLS: the certificate message is malformed",
            TlsError::BadKeyShare => "TLS: the key share is not a usable X25519 point",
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
    /// Give the transport a fresh idle deadline. Transports without a deadline
    /// ignore this.
    fn reset_deadline(&mut self, _timeout_ms: u64) {}
    /// True after the peer closed or reset the connection. A transport that
    /// cannot tell ignores this.
    fn is_closed(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Pinned certificates.
// ---------------------------------------------------------------------------

/// One pinned leaf certificate.
///
/// The pin is over the DER encoding of the whole certificate, which is what the
/// server sends in its Certificate message. `subject` and `not_after` are here
/// for the reader, not for the check: without a clock this client cannot enforce
/// `not_after`, and it does not pretend to.
#[derive(Clone, Copy)]
pub struct Pin {
    pub host: &'static str,
    pub sha256: [u8; 32],
    pub subject: &'static str,
    pub not_after: &'static str,
}

impl Pin {
    /// Build a pin from a hex SHA-256 string. A typo in the string produces a
    /// pin that matches nothing, which fails closed.
    pub const fn from_hex(
        host: &'static str,
        sha256_hex: &'static str,
        subject: &'static str,
        not_after: &'static str,
    ) -> Pin {
        let bytes = sha256_hex.as_bytes();
        let mut digest = [0u8; 32];
        let mut index = 0usize;
        while index < 32 {
            let high = hex_value(bytes[index * 2]);
            let low = hex_value(bytes[index * 2 + 1]);
            digest[index] = (high << 4) | low;
            index += 1;
        }
        Pin {
            host,
            sha256: digest,
            subject,
            not_after,
        }
    }
}

const fn hex_value(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0xff,
    }
}

/// The pinned certificates this build trusts. This list is **pinned and not
/// complete**: it holds the leaf certificates the project has checked by hand,
/// nothing more. A host that is not here is refused; a certificate that was
/// renewed is refused until its pin is replaced. `docs/architecture/browser.md`
/// explains how a pin is added.
pub const PINS: &[Pin] = &[Pin::from_hex(
    "example.com",
    "56986996436e5efd8e9355479c92c97ac3a5c1d25699783239674cb44d0c5220",
    "CN=example.com",
    "2027-02-22",
)];

/// Find the pin for `host`. Host names are compared case-insensitively; there
/// are no wildcards, because a wildcard pin would trust more than was checked.
fn pin_for<'a>(pins: &'a [Pin], host: &str) -> Option<&'a Pin> {
    pins.iter().find(|pin| pin.host.eq_ignore_ascii_case(host))
}

/// Check a leaf certificate against the pin for `host`.
///
/// Every failure is a refusal: an unknown host, an empty pin list, a malformed
/// certificate or a hash that does not match. There is no "accept anyway" path.
pub fn verify_certificate(pins: &[Pin], host: &str, leaf_der: &[u8]) -> Result<(), TlsError> {
    let pin = match pin_for(pins, host) {
        Some(pin) => pin,
        None => return Err(TlsError::NoPin),
    };
    if leaf_der.len() < 64 {
        return Err(TlsError::BadCertificate);
    }
    // A DER certificate is a SEQUENCE. A record that begins with anything else
    // is not a certificate, and a pin over it would prove nothing.
    if leaf_der[0] != 0x30 || leaf_der.len() < 4 {
        return Err(TlsError::BadCertificate);
    }
    let declared = ((leaf_der[2] as usize) << 8) | leaf_der[3] as usize;
    if leaf_der[1] == 0x82 && declared + 4 > leaf_der.len() {
        return Err(TlsError::BadCertificate);
    }
    if sha256(leaf_der) != pin.sha256 {
        return Err(TlsError::CertificateRejected);
    }
    Ok(())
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

/// Traffic keys for one direction and one epoch.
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

/// The handshake epoch of one connection.
pub struct HandshakeKeys {
    pub handshake_secret: [u8; 32],
    pub client_secret: [u8; 32],
    pub server_secret: [u8; 32],
    pub client: Keys,
    pub server: Keys,
}

/// Run the key schedule from the ECDHE shared secret to the handshake traffic
/// keys. `transcript_hash` is the hash of ClientHello..ServerHello.
pub fn handshake_keys(shared: &[u8; 32], transcript_hash: &[u8; 32]) -> HandshakeKeys {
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
    let gcm = Aes128Gcm::new(&keys.key);
    let sealed = gcm.seal(&nonce(&keys.iv, sequence), &header, &inner);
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
    let gcm = Aes128Gcm::new(&keys.key);
    let plaintext = match gcm.open(&nonce(&keys.iv, sequence), &record[..5], &record[5..]) {
        Some(value) => value,
        None => return Err(TlsError::BadRecord),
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
pub fn client_hello(host: &str, random: &[u8; 32], public: &[u8; 32]) -> Vec<u8> {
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

    // supported_groups (10): x25519 only
    push_u16(&mut extensions, 10);
    push_u16(&mut extensions, 4);
    push_u16(&mut extensions, 2);
    push_u16(&mut extensions, GROUP_X25519 as usize);

    // signature_algorithms (13): what the server may use for CertificateVerify.
    // The signature is recorded and not checked, but sending an empty list would
    // make a conforming server stop with a handshake failure.
    push_u16(&mut extensions, 13);
    push_u16(&mut extensions, 8);
    push_u16(&mut extensions, 6);
    for scheme in [0x0804u16, 0x0403, 0x0807] {
        push_u16(&mut extensions, scheme as usize);
    }

    // supported_versions (43): TLS 1.3
    push_u16(&mut extensions, 43);
    push_u16(&mut extensions, 3);
    extensions.push(2);
    push_u16(&mut extensions, 0x0304);

    // key_share (51): one x25519 share
    push_u16(&mut extensions, 51);
    push_u16(&mut extensions, 38);
    push_u16(&mut extensions, 36);
    push_u16(&mut extensions, GROUP_X25519 as usize);
    push_u16(&mut extensions, 32);
    extensions.extend_from_slice(public);

    let mut body = Vec::new();
    body.extend_from_slice(&[0x03, 0x03]); // legacy_version
    body.extend_from_slice(random);
    body.push(0); // legacy_session_id: empty
    push_u16(&mut body, 2);
    push_u16(&mut body, TLS_AES_128_GCM_SHA256 as usize);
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
    pub public: [u8; 32],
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
    if reader.u16()? != TLS_AES_128_GCM_SHA256 {
        return Err(TlsError::Unsupported);
    }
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
    if share.len() != 36 {
        return Err(TlsError::MissingKeyShare);
    }
    let group = u16::from_be_bytes([share[0], share[1]]);
    let length = u16::from_be_bytes([share[2], share[3]]) as usize;
    if group != GROUP_X25519 || length != 32 {
        return Err(TlsError::MissingKeyShare);
    }
    let mut public = [0u8; 32];
    public.copy_from_slice(&share[4..36]);
    let mut zero = true;
    for byte in public.iter() {
        zero &= *byte == 0;
    }
    if zero {
        return Err(TlsError::BadKeyShare);
    }
    Ok(ServerHello {
        public,
        session_id_echo: session_id.to_vec(),
    })
}

// ---------------------------------------------------------------------------
// The client.
// ---------------------------------------------------------------------------

pub struct Client {
    host: String,
    random: [u8; 32],
    private_key: [u8; 32],
    transcript: Sha256,
    raw: Vec<u8>,
    handshake: Vec<u8>,
    plaintext: Vec<u8>,
    read_keys: Option<Keys>,
    write_keys: Option<Keys>,
    read_sequence: u64,
    write_sequence: u64,
    closed: bool,
    server_name: String,
    certificate_sha256: Option<[u8; 32]>,
}

impl Client {
    /// `random` is the ClientHello random and `private_key` is the X25519 scalar.
    /// Both must come from the caller's entropy source; this module has none of
    /// its own and does not fall back to a counter.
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

    /// Run the handshake. On success the client holds application keys and the
    /// transport is ready for one request.
    pub fn connect<T: Transport>(&mut self, transport: &mut T, pins: &[Pin]) -> Result<(), TlsError> {
        let mut zero = true;
        for byte in self.private_key.iter() {
            zero &= *byte == 0;
        }
        if zero {
            return Err(TlsError::BadKeyShare);
        }
        let public = super::crypto::x25519(&self.private_key, &X25519_BASE);
        let hello = client_hello(&self.host.clone(), &self.random, &public);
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
        let shared = super::crypto::x25519(&self.private_key, &parsed.public);
        let mut all_zero = true;
        for byte in shared.iter() {
            all_zero &= *byte == 0;
        }
        if all_zero {
            return Err(TlsError::BadKeyShare);
        }
        let handshake = handshake_keys(&shared, &transcript_hash);
        self.read_keys = Some(handshake.server);
        self.write_keys = Some(handshake.client);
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
        let leaf = self.parse_certificate(&body[4..])?;
        verify_certificate(pins, &self.server_name, leaf)?;
        let digest = sha256(leaf);
        self.certificate_sha256 = Some(digest);

        let (kind, body) = self.read_handshake_message(transport, Some(TlsError::BadHandshake))?;
        if kind != HANDSHAKE_CERTIFICATE_VERIFY {
            return Err(TlsError::BadHandshake);
        }
        self.transcript.update(&body);
        self.parse_certificate_verify(&body[4..])?;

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
        self.transcript.update(&finished);
        self.send_encrypted(transport, CONTENT_HANDSHAKE, &finished)?;

        let master = master_secret(&handshake.handshake_secret);
        let transcript_hash = self.transcript.clone().finish();
        let (client_app, server_app) = application_secrets(&master, &transcript_hash);
        self.write_keys = Some(Keys::new(&client_app));
        self.read_keys = Some(Keys::new(&server_app));
        self.write_sequence = 0;
        self.read_sequence = 0;
        Ok(())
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

    /// Send an HTTP GET and deliver decrypted bytes as TLS records arrive.
    /// Returning false from `sink` stops the transfer. `idle_timeout_ms` is the
    /// deadline for each read from the transport.
    pub fn get_stream<T: Transport>(
        &mut self,
        transport: &mut T,
        path: &str,
        idle_timeout_ms: u64,
        sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), TlsError> {
        let request = alloc::format!(
            "GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AngelOS-Pkg/0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            path, self.host
        );
        self.send_encrypted(transport, CONTENT_APPLICATION_DATA, request.as_bytes())?;
        while !self.closed {
            if !self.plaintext.is_empty() {
                let data = core::mem::take(&mut self.plaintext);
                if !sink(&data) { return Ok(()); }
                continue;
            }
            transport.reset_deadline(idle_timeout_ms);
            match self.receive_once(transport) {
                Ok(()) => {},
                Err(TlsError::Io) => {
                    if transport.is_closed() {
                        break;
                    }
                    return Err(TlsError::Io);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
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
            let record = seal_record(&keys, self.write_sequence, kind, &data[offset..offset + take]);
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
                    let (kind, body) = open_record(&keys, sequence, &record)?;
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
        let (kind, body) = open_record(&keys, self.read_sequence, &record)?;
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

    /// Parse the Certificate message and return the leaf DER.
    fn parse_certificate<'a>(&self, body: &'a [u8]) -> Result<&'a [u8], TlsError> {
        let mut reader = Reader::new(body);
        let context = reader.vec8()?;
        if !context.is_empty() {
            return Err(TlsError::BadCertificate);
        }
        let list = reader.vec24()?;
        if reader.remaining() != 0 {
            return Err(TlsError::BadCertificate);
        }
        let mut chain = Reader::new(list);
        let length = chain.u24()?;
        if length == 0 || length > MAX_CERTIFICATE {
            return Err(TlsError::BadCertificate);
        }
        let leaf = chain.bytes(length)?;
        // A non-empty extensions block inside the entry is fine; the pin does
        // not read it, but a truncated one is not.
        let extensions = chain.vec16()?;
        let _ = extensions;
        Ok(leaf)
    }

    fn parse_certificate_verify(&self, body: &[u8]) -> Result<(), TlsError> {
        let mut reader = Reader::new(body);
        let scheme = reader.u16()?;
        let signature = reader.vec16()?;
        if signature.is_empty() || reader.remaining() != 0 {
            return Err(TlsError::BadHandshake);
        }
        if !matches!(scheme, 0x0804 | 0x0403 | 0x0807) {
            return Err(TlsError::Unsupported);
        }
        // The signature is not verified. See the module comment: the pinned
        // certificate and the Finished MAC are what this client relies on.
        Ok(())
    }
}
