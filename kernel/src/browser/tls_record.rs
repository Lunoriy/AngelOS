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

