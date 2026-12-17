//! X.509 server certificate path validation.
//!
//! The input is the chain exactly as the TLS server sent it (leaf first) plus a
//! list of trusted root DER certificates and a trusted UTC time. Every check is
//! mandatory:
//!
//! - DER framing is strict and unknown critical extensions are refused.
//! - Names are matched between issuer and subject RDNs.
//! - Signatures use SHA-256/384/512 RSA PKCS#1 v1.5, RSA-PSS, ECDSA P-256 or
//!   P-384, or Ed25519. SHA-1 and other algorithms are refused as unsupported.
//! - Basic constraints and key usage are enforced for the leaf and every
//!   intermediate CA; extended key usage must allow serverAuth on the leaf and
//!   on any CA that carries the extension.
//! - Validity dates are checked against `now_unix`, which the caller must get
//!   from a trusted clock. There is no accept-all path and no fallback to a
//!   current wall clock.
//! - Host names come from the subjectAltName dNSName entries only. A wildcard
//!   matches exactly one leftmost label and never a bare suffix or a partial
//!   label. The legacy commonName is not a host name source.
//! - The chain must finish in a root whose DER certificate is in the trust
//!   store. A self-signed leaf is never trusted by itself.

use super::pk::{self, Hash, PublicKey};
use super::crypto::sha256;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VerifyError {
    EmptyChain,
    TooManyCertificates,
    MalformedCertificate,
    InvalidTime,
    NotYetValid,
    Expired,
    MissingServerAuth,
    NotServerCertificate,
    NotCA,
    BadKeyUsage,
    PathTooLong,
    UnknownCriticalExtension,
    UnsupportedAlgorithm,
    BadKey,
    BadSignature,
    UntrustedRoot,
    SelfSigned,
    MissingSubjectAltName,
    NameMismatch,
    InvalidHost,
    ClockUntrusted,
    OcspResponderUnauthorized,
}

impl VerifyError {
    pub fn text(&self) -> &'static str {
        match self {
            VerifyError::EmptyChain => "TLS: the server sent no certificate",
            VerifyError::TooManyCertificates => "TLS: the certificate chain is too long",
            VerifyError::MalformedCertificate => "TLS: a certificate is malformed",
            VerifyError::InvalidTime => "TLS: a certificate has an invalid validity period",
            VerifyError::NotYetValid => "TLS: a certificate is not valid yet",
            VerifyError::Expired => "TLS: a certificate has expired",
            VerifyError::MissingServerAuth => "TLS: the certificate is not valid for server authentication (EKU serverAuth)",
            VerifyError::NotServerCertificate => "TLS: the certificate is a CA certificate, not a server certificate",
            VerifyError::NotCA => "TLS: an issuer certificate is not a CA (basicConstraints)",
            VerifyError::BadKeyUsage => "TLS: key usage does not allow this certificate's role",
            VerifyError::PathTooLong => "TLS: the certificate chain exceeds a CA path length limit",
            VerifyError::UnknownCriticalExtension => "TLS: the certificate has an unknown critical extension",
            VerifyError::UnsupportedAlgorithm => "TLS: the certificate uses an unsupported signature or key algorithm",
            VerifyError::BadKey => "TLS: the certificate has a malformed or weak public key",
            VerifyError::BadSignature => "TLS: a certificate signature does not verify",
            VerifyError::UntrustedRoot => "TLS: the certificate chain does not end at a trusted root",
            VerifyError::SelfSigned => "TLS: the certificate is self-signed and not trusted",
            VerifyError::MissingSubjectAltName => "TLS: the certificate has no subjectAltName DNS entry",
            VerifyError::NameMismatch => "TLS: the certificate is for a different host name",
            VerifyError::InvalidHost => "TLS: the requested host name is not valid",
            VerifyError::ClockUntrusted => {
                "TLS: refusing HTTPS because the system clock is not trusted (RTC unavailable or outside 2020-2100)"
            }
            VerifyError::OcspResponderUnauthorized => {
                "TLS: the OCSP responder certificate is not authorized by the issuer"
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Strict DER reader.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct Tlv<'a> {
    pub(crate) tag: u8,
    pub(crate) value: &'a [u8],
    pub(crate) raw: &'a [u8],
}

pub(crate) fn read_tlv<'a>(input: &mut &'a [u8]) -> Result<Tlv<'a>, VerifyError> {
    let data = *input;
    if data.len() < 2 {
        return Err(VerifyError::MalformedCertificate);
    }
    let tag = data[0];
    if tag & 0x1f == 0x1f {
        return Err(VerifyError::MalformedCertificate);
    }
    let (length, header) = match data[1] {
        0..=127 => (data[1] as usize, 2usize),
        0x80 => return Err(VerifyError::MalformedCertificate),
        first => {
            let count = (first & 0x7f) as usize;
            if count == 0 || count > 4 || data.len() < 1 + count {
                return Err(VerifyError::MalformedCertificate);
            }
            if data[2] == 0 {
                return Err(VerifyError::MalformedCertificate);
            }
            let mut value = 0usize;
            for &byte in &data[2..2 + count] {
                value = value
                    .checked_mul(256)
                    .and_then(|v| v.checked_add(byte as usize))
                    .ok_or(VerifyError::MalformedCertificate)?;
            }
            if value < 128 {
                return Err(VerifyError::MalformedCertificate);
            }
            (value, 2 + count)
        }
    };
    let end = header
        .checked_add(length)
        .ok_or(VerifyError::MalformedCertificate)?;
    if data.len() < end {
        return Err(VerifyError::MalformedCertificate);
    }
    let tlv = Tlv {
        tag,
        value: &data[header..end],
        raw: &data[..end],
    };
    *input = &data[end..];
    Ok(tlv)
}

pub(crate) fn expect_tlv<'a>(input: &mut &'a [u8], tag: u8) -> Result<Tlv<'a>, VerifyError> {
    let tlv = read_tlv(input)?;
    if tlv.tag != tag {
        return Err(VerifyError::MalformedCertificate);
    }
    Ok(tlv)
}

pub(crate) fn expect_empty(input: &[u8]) -> Result<(), VerifyError> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(VerifyError::MalformedCertificate)
    }
}

fn expect_boolean(value: &[u8]) -> Result<bool, VerifyError> {
    match value {
        [0x00] => Ok(false),
        [0xff] => Ok(true),
        _ => Err(VerifyError::MalformedCertificate),
    }
}

pub(crate) fn nonnegative_integer(value: &[u8]) -> Result<&[u8], VerifyError> {
    if value.is_empty() || value[0] & 0x80 != 0 {
        return Err(VerifyError::MalformedCertificate);
    }
    if value.len() > 1 && value[0] == 0 && value[1] & 0x80 == 0 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut stripped = value;
    while stripped.len() > 1 && stripped[0] == 0 {
        stripped = &stripped[1..];
    }
    Ok(stripped)
}

fn positive_integer_bytes(value: &[u8]) -> Result<&[u8], VerifyError> {
    if value.is_empty() || value[0] & 0x80 != 0 {
        return Err(VerifyError::MalformedCertificate);
    }
    if value.len() > 1 && value[0] == 0 && value[1] & 0x80 == 0 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut bytes = value;
    while bytes.len() > 1 && bytes[0] == 0 {
        bytes = &bytes[1..];
    }
    Ok(bytes)
}

fn validate_oid(content: &[u8]) -> Result<(), VerifyError> {
    if content.is_empty() || content.last().map_or(true, |b| b & 0x80 != 0) {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut index = 0usize;
    while index < content.len() {
        if content[index] == 0x80 {
            return Err(VerifyError::MalformedCertificate);
        }
        while content[index] & 0x80 != 0 {
            index += 1;
            if index >= content.len() {
                return Err(VerifyError::MalformedCertificate);
            }
        }
        index += 1;
    }
    Ok(())
}

pub(crate) fn parse_oid(tlv: Tlv<'_>) -> Result<&[u8], VerifyError> {
    if tlv.tag != 0x06 {
        return Err(VerifyError::MalformedCertificate);
    }
    validate_oid(tlv.value)?;
    Ok(tlv.value)
}

pub(crate) fn algorithm_parts<'a>(tlv: Tlv<'a>) -> Result<(&'a [u8], Option<Tlv<'a>>), VerifyError> {
    if tlv.tag != 0x30 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut inner = tlv.value;
    let oid = parse_oid(read_tlv(&mut inner)?)?;
    let params = if inner.is_empty() {
        None
    } else {
        Some(read_tlv(&mut inner)?)
    };
    expect_empty(inner)?;
    Ok((oid, params))
}

// ---------------------------------------------------------------------------
// Names.
// ---------------------------------------------------------------------------

// RDNSequence: each RDN is a set of (OID, normalized value) attributes.
#[derive(Clone, PartialEq, Eq)]
struct Name {
    rdns: Vec<Vec<Vec<u8>>>,
}

fn normalize_directory_string(tag: u8, value: &[u8]) -> Vec<u8> {
    match tag {
        0x0c | 0x13 | 0x14 | 0x16 | 0x1a => {
            let mut out = Vec::new();
            let mut pending_space = false;
            for &byte in value {
                if byte == b' ' || byte == b'\t' || byte == b'\r' || byte == b'\n' {
                    if !out.is_empty() {
                        pending_space = true;
                    }
                    continue;
                }
                if pending_space {
                    out.push(b' ');
                    pending_space = false;
                }
                out.push(byte.to_ascii_lowercase());
            }
            out
        }
        _ => value.to_vec(),
    }
}

fn parse_name(tlv: Tlv<'_>) -> Result<Name, VerifyError> {
    if tlv.tag != 0x30 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut rdns = Vec::new();
    let mut outer = tlv.value;
    while !outer.is_empty() {
        let set = expect_tlv(&mut outer, 0x31)?;
        let mut attributes = Vec::new();
        let mut inner = set.value;
        if inner.is_empty() {
            return Err(VerifyError::MalformedCertificate);
        }
        while !inner.is_empty() {
            let atv = expect_tlv(&mut inner, 0x30)?;
            let mut pair = atv.value;
            let oid = parse_oid(read_tlv(&mut pair)?)?;
            let value = read_tlv(&mut pair)?;
            expect_empty(pair)?;
            let mut attr = Vec::with_capacity(oid.len() + 1 + value.value.len());
            attr.extend_from_slice(oid);
            attr.push(0);
            attr.extend_from_slice(&normalize_directory_string(value.tag, value.value));
            attributes.push(attr);
        }
        attributes.sort();
        rdns.push(attributes);
    }
    if rdns.is_empty() {
        return Err(VerifyError::MalformedCertificate);
    }
    Ok(Name { rdns })
}

// ---------------------------------------------------------------------------
// Time.
// ---------------------------------------------------------------------------

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_days(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

pub(crate) fn parse_utc_time(tlv: Tlv<'_>) -> Result<i64, VerifyError> {
    let bytes = tlv.value;
    let ascii_digits = |slice: &[u8]| -> Result<i64, VerifyError> {
        if slice.is_empty() || !slice.iter().all(|b| b.is_ascii_digit()) {
            return Err(VerifyError::InvalidTime);
        }
        let mut value = 0i64;
        for &byte in slice {
            value = value * 10 + (byte - b'0') as i64;
        }
        Ok(value)
    };
    let (year, rest): (i64, &[u8]) = match tlv.tag {
        0x17 => {
            if bytes.len() != 13 || bytes[12] != b'Z' {
                return Err(VerifyError::InvalidTime);
            }
            let yy = ascii_digits(&bytes[0..2])?;
            (
                if yy >= 50 { 1900 + yy } else { 2000 + yy },
                &bytes[2..12],
            )
        }
        0x18 => {
            if bytes.len() != 15 || bytes[14] != b'Z' {
                return Err(VerifyError::InvalidTime);
            }
            (ascii_digits(&bytes[0..4])?, &bytes[4..14])
        }
        _ => return Err(VerifyError::InvalidTime),
    };
    let month = ascii_digits(&rest[0..2])?;
    let day = ascii_digits(&rest[2..4])?;
    let hour = ascii_digits(&rest[4..6])?;
    let minute = ascii_digits(&rest[6..8])?;
    let second = ascii_digits(&rest[8..10])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > month_days(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return Err(VerifyError::InvalidTime);
    }
    // A leap second is clamped to the last ordinary second.
    let second = second.min(59);
    Ok(days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second)
}

// ---------------------------------------------------------------------------
// Certificate parsing.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SigAlg {
    RsaPkcs1(Hash),
    RsaPss(Hash, usize),
    Ecdsa(Hash),
    Ed25519,
}

#[derive(Clone, Copy)]
struct BasicConstraints {
    ca: bool,
    path_len: Option<usize>,
}

struct Certificate {
    raw: Vec<u8>,
    tbs: Vec<u8>,
    signature: Vec<u8>,
    sig_alg: SigAlg,
    issuer: Name,
    subject: Name,
    subject_raw: Vec<u8>,
    serial: Vec<u8>,
    not_before: i64,
    not_after: i64,
    public_key: PublicKey,
    spki_bits: Vec<u8>,
    basic_constraints: Option<BasicConstraints>,
    key_usage: Option<Vec<u8>>,
    ext_key_usage: Option<bool>,
    ext_key_usage_ocsp: bool,
    san_dns: Vec<Vec<u8>>,
    san_ip: Vec<Vec<u8>>,
    ocsp_urls: Vec<String>,
    crl_urls: Vec<String>,
}

const OID_SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_SHA384_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_SHA512_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
pub(crate) const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];

const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const OID_SUBJECT_KEY_ID: &[u8] = &[0x55, 0x1d, 0x0e];
const OID_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];
const OID_CERT_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
const OID_CRL_DISTRIBUTION: &[u8] = &[0x55, 0x1d, 0x1f];
const OID_AUTHORITY_INFO_ACCESS: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01];
const OID_TLS_FEATURE: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x18];
const OID_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_OCSP_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x09];
const OID_OCSP_ACCESS_METHOD: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01];

fn hash_oid(oid: &[u8]) -> Option<Hash> {
    match oid {
        OID_SHA256 => Some(Hash::Sha256),
        OID_SHA384 => Some(Hash::Sha384),
        OID_SHA512 => Some(Hash::Sha512),
        _ => None,
    }
}

pub(crate) fn parse_sig_alg(tlv: Tlv<'_>) -> Result<SigAlg, VerifyError> {
    let (oid, params) = algorithm_parts(tlv)?;
    let pkcs1_hash = |hash: Hash| SigAlg::RsaPkcs1(hash);
    let ecdsa_hash = |hash: Hash| SigAlg::Ecdsa(hash);
    match oid {
        OID_SHA256_RSA => Ok(pkcs1_hash(Hash::Sha256)),
        OID_SHA384_RSA => Ok(pkcs1_hash(Hash::Sha384)),
        OID_SHA512_RSA => Ok(pkcs1_hash(Hash::Sha512)),
        OID_ECDSA_SHA256 => Ok(ecdsa_hash(Hash::Sha256)),
        OID_ECDSA_SHA384 => Ok(ecdsa_hash(Hash::Sha384)),
        OID_ECDSA_SHA512 => Ok(ecdsa_hash(Hash::Sha512)),
        OID_ED25519 => {
            if params.is_some() {
                return Err(VerifyError::MalformedCertificate);
            }
            Ok(SigAlg::Ed25519)
        }
        OID_RSA_PSS => {
            let params = params.ok_or(VerifyError::MalformedCertificate)?;
            parse_pss_params(params)
        }
        _ => Err(VerifyError::UnsupportedAlgorithm),
    }
}

fn parse_pss_params(params: Tlv<'_>) -> Result<SigAlg, VerifyError> {
    if params.tag != 0x30 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut inner = params.value;
    let mut hash: Option<Hash> = None;
    let mut mgf_hash: Option<Hash> = None;
    let mut salt_len: usize = 20;
    let mut trailer = 1usize;
    let mut last_field = 0u8;
    while !inner.is_empty() {
        let field = read_tlv(&mut inner)?;
        if field.tag & 0x80 == 0 || field.tag & 0x40 != 0 || field.tag < 0xa0 || field.tag > 0xa3 {
            return Err(VerifyError::MalformedCertificate);
        }
        if field.tag <= last_field {
            return Err(VerifyError::MalformedCertificate);
        }
        last_field = field.tag;
        let mut value = field.value;
        match field.tag {
            0xa0 => {
                let alg = algorithm_parts(expect_tlv(&mut value, 0x30)?)?;
                expect_empty(value)?;
                if alg.1.is_some() && alg.1.map_or(false, |p| p.tag != 0x05) {
                    return Err(VerifyError::MalformedCertificate);
                }
                hash = Some(hash_oid(alg.0).ok_or(VerifyError::UnsupportedAlgorithm)?);
            }
            0xa1 => {
                let alg = algorithm_parts(expect_tlv(&mut value, 0x30)?)?;
                expect_empty(value)?;
                if alg.0 != OID_MGF1 {
                    return Err(VerifyError::UnsupportedAlgorithm);
                }
                let mgf = alg.1.ok_or(VerifyError::MalformedCertificate)?;
                let inner_alg = algorithm_parts(mgf)?;
                mgf_hash = Some(hash_oid(inner_alg.0).ok_or(VerifyError::UnsupportedAlgorithm)?);
            }
            0xa2 => {
                let integer = expect_tlv(&mut value, 0x02)?;
                expect_empty(value)?;
                let bytes = nonnegative_integer(integer.value)?;
                if bytes.len() > 2 {
                    return Err(VerifyError::MalformedCertificate);
                }
                salt_len = bytes
                    .iter()
                    .fold(0usize, |acc, &b| (acc << 8) | b as usize);
                if salt_len == 0 || salt_len > 64 {
                    return Err(VerifyError::MalformedCertificate);
                }
            }
            0xa3 => {
                let integer = expect_tlv(&mut value, 0x02)?;
                expect_empty(value)?;
                let bytes = nonnegative_integer(integer.value)?;
                trailer = bytes
                    .iter()
                    .fold(0usize, |acc, &b| (acc << 8) | b as usize);
            }
            _ => return Err(VerifyError::MalformedCertificate),
        }
    }
    if trailer != 1 {
        return Err(VerifyError::UnsupportedAlgorithm);
    }
    let hash = hash.unwrap_or(Hash::Sha256);
    let mgf_hash = mgf_hash.unwrap_or(Hash::Sha256);
    if hash != mgf_hash {
        return Err(VerifyError::UnsupportedAlgorithm);
    }
    Ok(SigAlg::RsaPss(hash, salt_len))
}

fn parse_spki(tlv: Tlv<'_>) -> Result<(PublicKey, Vec<u8>), VerifyError> {
    if tlv.tag != 0x30 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut inner = tlv.value;
    let alg = expect_tlv(&mut inner, 0x30)?;
    let bits = expect_tlv(&mut inner, 0x03)?;
    expect_empty(inner)?;
    let (oid, params) = algorithm_parts(alg)?;
    if bits.value.is_empty() || bits.value[0] != 0 {
        return Err(VerifyError::BadKey);
    }
    let key_bytes = &bits.value[1..];
    let key = match oid {
        OID_RSA_ENCRYPTION => {
            if let Some(params) = params {
                if params.tag != 0x05 || !params.value.is_empty() {
                    return Err(VerifyError::MalformedCertificate);
                }
            }
            let mut key_input = key_bytes;
            let sequence = expect_tlv(&mut key_input, 0x30)?;
            expect_empty(key_input)?;
            let mut fields = sequence.value;
            let modulus = expect_tlv(&mut fields, 0x02)?;
            let exponent = expect_tlv(&mut fields, 0x02)?;
            expect_empty(fields)?;
            pk::rsa_from_parts(
                positive_integer_bytes(modulus.value)?,
                positive_integer_bytes(exponent.value)?,
            )
            .map_err(|_| VerifyError::BadKey)?
        }
        OID_EC_PUBLIC_KEY => {
            let params = params.ok_or(VerifyError::MalformedCertificate)?;
            if params.tag != 0x06 {
                return Err(VerifyError::MalformedCertificate);
            }
            if params.value == OID_P256 {
                pk::p256_from_point(key_bytes).map_err(|_| VerifyError::BadKey)?
            } else if params.value == OID_P384 {
                pk::p384_from_point(key_bytes).map_err(|_| VerifyError::BadKey)?
            } else {
                return Err(VerifyError::UnsupportedAlgorithm);
            }
        }
        OID_ED25519 => {
            if params.is_some() {
                return Err(VerifyError::MalformedCertificate);
            }
            pk::ed25519_from_bytes(key_bytes).map_err(|_| VerifyError::BadKey)?
        }
        _ => return Err(VerifyError::UnsupportedAlgorithm),
    };
    Ok((key, key_bytes.to_vec()))
}

fn key_usage_has(bits: &[u8], index: usize) -> bool {
    if bits.is_empty() {
        return false;
    }
    let unused = bits[0] as usize;
    if unused > 7 {
        return false;
    }
    let total = (bits.len().saturating_sub(1)) * 8;
    if index >= total.saturating_sub(unused) {
        return false;
    }
    let byte = bits[1 + index / 8];
    byte & (0x80 >> (index % 8)) != 0
}

fn parse_extensions(cert: &mut Certificate, tlv: Tlv<'_>) -> Result<(), VerifyError> {
    // [3] EXPLICIT Extensions
    if tlv.tag != 0xa3 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut explicit = tlv.value;
    let extensions = expect_tlv(&mut explicit, 0x30)?;
    expect_empty(explicit)?;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut inner = extensions.value;
    while !inner.is_empty() {
        let extension = expect_tlv(&mut inner, 0x30)?;
        let mut fields = extension.value;
        let oid_tlv = read_tlv(&mut fields)?;
        let oid = parse_oid(oid_tlv)?;
        if seen.iter().any(|existing| existing.as_slice() == oid) {
            return Err(VerifyError::MalformedCertificate);
        }
        seen.push(oid.to_vec());
        let critical = if fields.first() == Some(&0x01) {
            expect_boolean(expect_tlv(&mut fields, 0x01)?.value)?
        } else {
            false
        };
        let value = expect_tlv(&mut fields, 0x04)?;
        expect_empty(fields)?;
        match oid {
            OID_BASIC_CONSTRAINTS => {
                let mut input = value.value;
                let sequence = expect_tlv(&mut input, 0x30)?;
                expect_empty(input)?;
                let mut items = sequence.value;
                let mut ca = false;
                let mut path_len = None;
                if items.first() == Some(&0x01) {
                    ca = expect_boolean(expect_tlv(&mut items, 0x01)?.value)?;
                }
                if !items.is_empty() {
                    let integer = expect_tlv(&mut items, 0x02)?;
                    let bytes = nonnegative_integer(integer.value)?;
                    if bytes.len() > 4 {
                        return Err(VerifyError::MalformedCertificate);
                    }
                    let value = bytes
                        .iter()
                        .fold(0usize, |acc, &b| (acc << 8) | b as usize);
                    path_len = Some(value);
                }
                expect_empty(items)?;
                if cert.basic_constraints.is_some() {
                    return Err(VerifyError::MalformedCertificate);
                }
                cert.basic_constraints = Some(BasicConstraints { ca, path_len });
            }
            OID_KEY_USAGE => {
                let mut input = value.value;
                let bits = expect_tlv(&mut input, 0x03)?;
                expect_empty(input)?;
                if bits.value.is_empty() || bits.value[0] > 7 {
                    return Err(VerifyError::MalformedCertificate);
                }
                if bits.value.len() == 1 && bits.value[0] != 0 {
                    return Err(VerifyError::MalformedCertificate);
                }
                if bits.value.len() > 1 {
                    let unused = bits.value[0];
                    let last = bits.value[bits.value.len() - 1];
                    if unused > 0 && last & ((1u8 << unused) - 1) != 0 {
                        return Err(VerifyError::MalformedCertificate);
                    }
                }
                cert.key_usage = Some(bits.value.to_vec());
            }
            OID_EXT_KEY_USAGE => {
                let mut input = value.value;
                let sequence = expect_tlv(&mut input, 0x30)?;
                expect_empty(input)?;
                if sequence.value.is_empty() {
                    return Err(VerifyError::MalformedCertificate);
                }
                let mut server_auth = false;
                let mut ocsp_signing = false;
                let mut list = sequence.value;
                while !list.is_empty() {
                    let oid = parse_oid(read_tlv(&mut list)?)?;
                    if oid == OID_SERVER_AUTH {
                        server_auth = true;
                    }
                    if oid == OID_OCSP_SIGNING {
                        ocsp_signing = true;
                    }
                }
                if cert.ext_key_usage.is_some() {
                    return Err(VerifyError::MalformedCertificate);
                }
                cert.ext_key_usage = Some(server_auth);
                cert.ext_key_usage_ocsp = ocsp_signing;
            }
            OID_SUBJECT_ALT_NAME => {
                let mut input = value.value;
                let sequence = expect_tlv(&mut input, 0x30)?;
                expect_empty(input)?;
                let mut names = sequence.value;
                while !names.is_empty() {
                    let name = read_tlv(&mut names)?;
                    match name.tag {
                        0x82 => {
                            if name.value.is_empty()
                                || !name.value.is_ascii()
                                || name.value.contains(&0)
                            {
                                return Err(VerifyError::MalformedCertificate);
                            }
                            cert.san_dns.push(name.value.to_vec());
                        }
                        0x87 => {
                            if name.value.len() != 4 && name.value.len() != 16 {
                                return Err(VerifyError::MalformedCertificate);
                            }
                            cert.san_ip.push(name.value.to_vec());
                        }
                        _ => {}
                    }
                }
            }
            OID_AUTHORITY_INFO_ACCESS => {
                cert.ocsp_urls = parse_aia_ocsp_urls(value.value);
            }
            OID_CRL_DISTRIBUTION => {
                cert.crl_urls = parse_crl_urls(value.value);
            }
            OID_SUBJECT_KEY_ID
            | OID_AUTHORITY_KEY_ID
            | OID_CERT_POLICIES
            | OID_TLS_FEATURE => {
                // Known extension. Its content is not used by this validator;
                // criticality is still allowed because its meaning is known
                // not to relax any check above.
            }
            _ => {
                if critical {
                    return Err(VerifyError::UnknownCriticalExtension);
                }
            }
        }
    }
    Ok(())
}

fn parse_aia_ocsp_urls(value: &[u8]) -> Vec<String> {
    let mut urls = Vec::new();
    let mut input = value;
    let Ok(sequence) = expect_tlv(&mut input, 0x30) else {
        return urls;
    };
    if !input.is_empty() {
        return urls;
    }
    let mut list = sequence.value;
    while !list.is_empty() {
        let Ok(entry) = expect_tlv(&mut list, 0x30) else {
            return Vec::new();
        };
        let mut fields = entry.value;
        let Ok(method_tlv) = read_tlv(&mut fields) else {
            return Vec::new();
        };
        let Ok(method) = parse_oid(method_tlv) else {
            return Vec::new();
        };
        let Ok(location) = read_tlv(&mut fields) else {
            return Vec::new();
        };
        if !fields.is_empty() {
            return Vec::new();
        }
        if method == OID_OCSP_ACCESS_METHOD && location.tag == 0x86 {
            if location.value.is_empty()
                || location.value.len() > 512
                || !location.value.is_ascii()
            {
                continue;
            }
            if let Ok(text) = core::str::from_utf8(location.value) {
                urls.push(String::from(text));
                if urls.len() >= 4 {
                    break;
                }
            }
        }
    }
    urls
}

fn parse_crl_urls(value: &[u8]) -> Vec<String> {
    fn collect_names(mut input: &[u8], urls: &mut Vec<String>) -> bool {
        while !input.is_empty() {
            let Ok(name) = read_tlv(&mut input) else {
                return false;
            };
            if name.tag == 0x86 {
                if name.value.is_empty() || name.value.len() > 512 || !name.value.is_ascii() {
                    continue;
                }
                if let Ok(text) = core::str::from_utf8(name.value) {
                    if !urls.iter().any(|existing| existing == text) {
                        urls.push(String::from(text));
                        if urls.len() >= 4 {
                            return true;
                        }
                    }
                }
            }
        }
        true
    }
    let mut urls = Vec::new();
    let mut input = value;
    let Ok(sequence) = expect_tlv(&mut input, 0x30) else {
        return urls;
    };
    if !input.is_empty() {
        return urls;
    }
    let mut points = sequence.value;
    while !points.is_empty() {
        let Ok(point) = expect_tlv(&mut points, 0x30) else {
            return Vec::new();
        };
        let mut fields = point.value;
        if fields.first() != Some(&0xa0) {
            continue;
        }
        let Ok(wrap) = read_tlv(&mut fields) else {
            return Vec::new();
        };
        let mut inner = wrap.value;
        let Ok(choice) = read_tlv(&mut inner) else {
            return Vec::new();
        };
        match choice.tag {
            0xa0 => {
                if !collect_names(choice.value, &mut urls) || urls.len() >= 4 {
                    return urls;
                }
            }
            // Some encoders wrap fullName in a SEQUENCE explicitly.
            0x30 => {
                if !collect_names(choice.value, &mut urls) || urls.len() >= 4 {
                    return urls;
                }
            }
            _ => {}
        }
    }
    urls
}

fn parse_certificate(der: &[u8]) -> Result<Certificate, VerifyError> {
    if der.is_empty() || der.len() > 64 * 1024 {
        return Err(VerifyError::MalformedCertificate);
    }
    let mut outer = der;
    let cert_seq = expect_tlv(&mut outer, 0x30)?;
    expect_empty(outer)?;
    let mut parts = cert_seq.value;
    let tbs_tlv = expect_tlv(&mut parts, 0x30)?;
    let sig_alg_tlv = expect_tlv(&mut parts, 0x30)?;
    let sig_bits = expect_tlv(&mut parts, 0x03)?;
    expect_empty(parts)?;
    if sig_bits.value.is_empty() || sig_bits.value[0] != 0 {
        return Err(VerifyError::MalformedCertificate);
    }
    let signature = sig_bits.value[1..].to_vec();
    if signature.is_empty() {
        return Err(VerifyError::MalformedCertificate);
    }
    let outer_alg = parse_sig_alg(sig_alg_tlv)?;

    let mut tbs = tbs_tlv.value;
    let version = if tbs.first() == Some(&0xa0) {
        let version_tlv = expect_tlv(&mut tbs, 0xa0)?;
        let mut inner = version_tlv.value;
        let integer = expect_tlv(&mut inner, 0x02)?;
        expect_empty(inner)?;
        let bytes = nonnegative_integer(integer.value)?;
        if bytes.len() != 1 || bytes[0] > 2 {
            return Err(VerifyError::MalformedCertificate);
        }
        bytes[0]
    } else {
        0
    };
    if version > 2 {
        return Err(VerifyError::MalformedCertificate);
    }
    let serial_tlv = expect_tlv(&mut tbs, 0x02)?;
    if serial_tlv.value.is_empty() {
        return Err(VerifyError::MalformedCertificate);
    }
    let serial_bytes = nonnegative_integer(serial_tlv.value)?.to_vec();
    let tbs_alg_tlv = expect_tlv(&mut tbs, 0x30)?;
    let tbs_alg = parse_sig_alg(tbs_alg_tlv)?;
    if tbs_alg != outer_alg {
        return Err(VerifyError::MalformedCertificate);
    }
    let issuer_tlv = expect_tlv(&mut tbs, 0x30)?;
    let issuer = parse_name(issuer_tlv)?;
    let validity = expect_tlv(&mut tbs, 0x30)?;
    let mut validity_inner = validity.value;
    let not_before_tlv = read_tlv(&mut validity_inner)?;
    let not_after_tlv = read_tlv(&mut validity_inner)?;
    expect_empty(validity_inner)?;
    let not_before = parse_utc_time(not_before_tlv)?;
    let not_after = parse_utc_time(not_after_tlv)?;
    if not_before > not_after {
        return Err(VerifyError::InvalidTime);
    }
    let subject_tlv = expect_tlv(&mut tbs, 0x30)?;
    let subject_raw = subject_tlv.raw.to_vec();
    let subject = parse_name(subject_tlv)?;
    let spki_tlv = expect_tlv(&mut tbs, 0x30)?;
    let (spki, spki_bits) = parse_spki(spki_tlv)?;
    // Optional issuerUniqueID [1], subjectUniqueID [2], extensions [3].
    let mut extensions_tlv = None;
    while !tbs.is_empty() {
        let tag = tbs.first().copied().unwrap_or(0);
        match tag {
            0x81 | 0x82 => {
                let _ = read_tlv(&mut tbs)?;
            }
            0xa3 => {
                if extensions_tlv.is_some() {
                    return Err(VerifyError::MalformedCertificate);
                }
                extensions_tlv = Some(read_tlv(&mut tbs)?);
            }
            _ => return Err(VerifyError::MalformedCertificate),
        }
    }
    let mut certificate = Certificate {
        raw: der.to_vec(),
        tbs: tbs_tlv.raw.to_vec(),
        signature,
        sig_alg: outer_alg,
        issuer,
        subject,
        subject_raw,
        serial: serial_bytes,
        not_before,
        not_after,
        public_key: spki,
        spki_bits,
        basic_constraints: None,
        key_usage: None,
        ext_key_usage: None,
        ext_key_usage_ocsp: false,
        san_dns: Vec::new(),
        san_ip: Vec::new(),
        ocsp_urls: Vec::new(),
        crl_urls: Vec::new(),
    };
    if let Some(extensions) = extensions_tlv {
        parse_extensions(&mut certificate, extensions)?;
    } else if version == 2 {
        // v3 permits an empty extensions sequence, but an entirely absent
        // block is handled by the checks below (missing SAN/EKU fails closed).
    }
    Ok(certificate)
}

// ---------------------------------------------------------------------------
// Validation rules.
// ---------------------------------------------------------------------------

fn check_validity(cert: &Certificate, now_unix: i64) -> Result<(), VerifyError> {
    if now_unix < cert.not_before {
        return Err(VerifyError::NotYetValid);
    }
    if now_unix > cert.not_after {
        return Err(VerifyError::Expired);
    }
    Ok(())
}

fn check_leaf(cert: &Certificate) -> Result<(), VerifyError> {
    if let Some(bc) = cert.basic_constraints {
        if bc.ca {
            return Err(VerifyError::NotServerCertificate);
        }
    }
    if let Some(usage) = &cert.key_usage {
        if !key_usage_has(usage, 0) || key_usage_has(usage, 5) {
            return Err(VerifyError::BadKeyUsage);
        }
    }
    match cert.ext_key_usage {
        Some(true) => {}
        _ => return Err(VerifyError::MissingServerAuth),
    }
    Ok(())
}

fn check_ca(cert: &Certificate, chain_index: usize) -> Result<(), VerifyError> {
    let basic = cert.basic_constraints.ok_or(VerifyError::NotCA)?;
    if !basic.ca {
        return Err(VerifyError::NotCA);
    }
    if let Some(usage) = &cert.key_usage {
        if !key_usage_has(usage, 5) {
            return Err(VerifyError::BadKeyUsage);
        }
    }
    if let Some(false) = cert.ext_key_usage {
        return Err(VerifyError::MissingServerAuth);
    }
    if let Some(limit) = basic.path_len {
        // `chain_index` is the leaf-first index; 0 is the leaf (not a CA), so
        // a CA at index i has i - 1 intermediate CA certificates below it.
        if limit < chain_index.saturating_sub(1) {
            return Err(VerifyError::PathTooLong);
        }
    }
    Ok(())
}

fn check_anchor_constraints(cert: &Certificate, chain_index: usize) -> Result<(), VerifyError> {
    if let Some(basic) = cert.basic_constraints {
        if !basic.ca {
            return Err(VerifyError::NotCA);
        }
        if let Some(limit) = basic.path_len {
            if limit < chain_index.saturating_sub(1) {
                return Err(VerifyError::PathTooLong);
            }
        }
    }
    if let Some(usage) = &cert.key_usage {
        if !key_usage_has(usage, 5) {
            return Err(VerifyError::BadKeyUsage);
        }
    }
    Ok(())
}

pub(crate) fn verify_signature(
    alg: SigAlg,
    key: &PublicKey,
    message: &[u8],
    signature: &[u8],
) -> Result<(), VerifyError> {
    let ok = match alg {
        SigAlg::RsaPkcs1(hash) => pk::verify_x509_rsa_pkcs1(key, hash, message, signature),
        SigAlg::RsaPss(hash, salt_len) => {
            pk::verify_x509_pss(key, hash, message, signature, Some(salt_len))
        }
        SigAlg::Ecdsa(hash) => pk::verify_x509_ecdsa(key, hash, message, signature),
        SigAlg::Ed25519 => pk::verify_x509_ed25519(key, message, signature),
    };
    if ok {
        Ok(())
    } else {
        Err(VerifyError::BadSignature)
    }
}

// ---------------------------------------------------------------------------
// Host names.
// ---------------------------------------------------------------------------

fn valid_dns_label(label: &[u8]) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label[0] != b'-'
        && label[label.len() - 1] != b'-'
        && label
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn valid_hostname(host: &str) -> Option<&str> {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return None;
    }
    for label in host.split('.') {
        if !valid_dns_label(label.as_bytes()) {
            return None;
        }
    }
    Some(host)
}

/// Match one certificate DNS name pattern against a host name.
///
/// Exact names compare case-insensitively. A wildcard is allowed only as the
/// complete leftmost label (`*.example.com`); it matches exactly one label and
/// requires at least two suffix labels. Partial-label wildcards, multiple
/// wildcards, `*.com` and a wildcard matching the bare suffix all return false.
pub fn hostname_matches(pattern: &str, host: &str) -> bool {
    let Some(host) = valid_hostname(host) else {
        return false;
    };
    let pattern = pattern.strip_suffix('.').unwrap_or(pattern);
    if pattern.is_empty() || !pattern.is_ascii() {
        return false;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        if suffix.contains('*') || valid_hostname(suffix).is_none() {
            return false;
        }
        let suffix_labels = suffix.split('.').count();
        if suffix_labels < 2 {
            return false;
        }
        let Some(dot) = host.find('.') else {
            return false;
        };
        let first = &host[..dot];
        let rest = &host[dot + 1..];
        if first.is_empty() || first.contains('.') {
            return false;
        }
        return rest.eq_ignore_ascii_case(suffix) && !first.eq_ignore_ascii_case(suffix);
    }
    if pattern.contains('*') {
        return false;
    }
    valid_hostname(pattern).is_some()
        && host.eq_ignore_ascii_case(pattern)
}

fn is_ipv4(host: &str) -> Option<[u8; 4]> {
    let mut parts = host.split('.');
    let mut out = [0u8; 4];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value: u16 = part.parse().ok()?;
        if value > 255 {
            return None;
        }
        *slot = value as u8;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

fn check_hostname(cert: &Certificate, host: &str) -> Result<(), VerifyError> {
    let Some(host) = valid_hostname(host) else {
        return Err(VerifyError::InvalidHost);
    };
    if cert.san_dns.is_empty() && cert.san_ip.is_empty() {
        return Err(VerifyError::MissingSubjectAltName);
    }
    if let Some(ip) = is_ipv4(host) {
        if cert.san_ip.iter().any(|entry| entry.as_slice() == ip) {
            return Ok(());
        }
        return Err(VerifyError::NameMismatch);
    }
    for name in &cert.san_dns {
        let Ok(pattern) = core::str::from_utf8(name) else {
            continue;
        };
        if hostname_matches(pattern, host) {
            return Ok(());
        }
    }
    Err(VerifyError::NameMismatch)
}

// ---------------------------------------------------------------------------
// Path building.
// ---------------------------------------------------------------------------

pub struct VerifiedServer {
    pub public_key: PublicKey,
    pub leaf_sha256: [u8; 32],
    /// Public key of the certificate that signed the leaf (the issuer).
    pub issuer_public_key: PublicKey,
    /// DER of the issuer certificate, used to validate delegated OCSP signers.
    pub issuer_der: Vec<u8>,
    /// DER Name of the issuer's subject, the RFC 6960 issuerNameHash input.
    pub issuer_name_der: Vec<u8>,
    /// SubjectPublicKey BIT STRING contents (no unused-bits byte), the RFC 6960
    /// issuerKeyHash input.
    pub issuer_key_bits: Vec<u8>,
    /// Leaf serial magnitude, without the DER sign padding byte.
    pub serial: Vec<u8>,
    /// OCSP responder URIs from the leaf AuthorityInfoAccess extension.
    pub ocsp_urls: Vec<String>,
    /// CRL distribution point URIs from the leaf cRLDistributionPoints extension.
    pub crl_urls: Vec<String>,
}

/// Earliest UTC time accepted for certificate validation (2020-01-01).
pub const TRUSTED_FROM_UNIX: i64 = 1_577_836_800;
/// Latest UTC time accepted for certificate validation (2100-01-01, exclusive).
pub const TRUSTED_UNTIL_UNIX: i64 = 4_102_444_800;

/// True when a wall-clock reading is sane enough to judge certificate dates.
pub fn clock_sane(now_unix: i64) -> bool {
    (TRUSTED_FROM_UNIX..TRUSTED_UNTIL_UNIX).contains(&now_unix)
}

pub const MAX_CHAIN: usize = 10;

fn build_path<'a>(
    path: &mut Vec<&'a Certificate>,
    chain: &'a [Certificate],
    roots: &'a [Certificate],
    now_unix: i64,
) -> Result<(), VerifyError> {
    let current = *path.last().ok_or(VerifyError::EmptyChain)?;
    let mut last_error = VerifyError::UntrustedRoot;

    // Prefer a supplied intermediate CA before trying a root directly.
    for candidate in &chain[1..] {
        if path.iter().any(|seen| seen.raw == candidate.raw) {
            continue;
        }
        if candidate.subject != current.issuer {
            continue;
        }
        if let Err(error) =
            verify_signature(current.sig_alg, &candidate.public_key, &current.tbs, &current.signature)
        {
            last_error = error;
            continue;
        }
        let new_index = path.len();
        if let Err(error) = check_validity(candidate, now_unix) {
            last_error = error;
            continue;
        }
        if let Err(error) = check_ca(candidate, new_index) {
            last_error = error;
            continue;
        }
        if new_index + 1 >= MAX_CHAIN {
            last_error = VerifyError::TooManyCertificates;
            continue;
        }
        path.push(candidate);
        match build_path(path, chain, roots, now_unix) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = error;
                path.pop();
            }
        }
    }

    for root in roots {
        if root.subject != current.issuer {
            continue;
        }
        if let Err(error) =
            verify_signature(current.sig_alg, &root.public_key, &current.tbs, &current.signature)
        {
            last_error = error;
            continue;
        }
        if let Err(error) = check_validity(root, now_unix) {
            last_error = error;
            continue;
        }
        let new_index = path.len();
        if let Err(error) = check_anchor_constraints(root, new_index) {
            last_error = error;
            continue;
        }
        if new_index >= MAX_CHAIN {
            last_error = VerifyError::TooManyCertificates;
            continue;
        }
        path.push(root);
        return Ok(());
    }

    if last_error == VerifyError::UntrustedRoot && current.issuer == current.subject {
        return Err(VerifyError::SelfSigned);
    }
    Err(last_error)
}

/// Validate a server certificate chain and the requested host name.
///
/// `chain_der` is leaf first, as sent in the TLS Certificate message. At least
/// one element is required. `roots_der` is the trust store. `now_unix` is the
/// trusted UTC time in seconds; callers must refuse to call this with a clock
/// they do not trust.
pub fn verify_server_chain(
    chain_der: &[&[u8]],
    roots_der: &[&[u8]],
    host: &str,
    now_unix: i64,
) -> Result<VerifiedServer, VerifyError> {
    if !clock_sane(now_unix) {
        return Err(VerifyError::ClockUntrusted);
    }
    if chain_der.is_empty() {
        return Err(VerifyError::EmptyChain);
    }
    if chain_der.len() > MAX_CHAIN {
        return Err(VerifyError::TooManyCertificates);
    }
    if roots_der.is_empty() {
        return Err(VerifyError::UntrustedRoot);
    }
    let mut chain = Vec::with_capacity(chain_der.len());
    for der in chain_der {
        chain.push(parse_certificate(der)?);
    }
    let mut roots = Vec::with_capacity(roots_der.len());
    for der in roots_der {
        roots.push(parse_certificate(der)?);
    }
    let leaf = &chain[0];
    check_validity(leaf, now_unix)?;
    check_leaf(leaf)?;
    check_hostname(leaf, host)?;
    let mut path = vec![leaf];
    build_path(&mut path, &chain, &roots, now_unix)?;
    let issuer = *path.get(1).ok_or(VerifyError::UntrustedRoot)?;
    Ok(VerifiedServer {
        public_key: leaf.public_key.clone(),
        leaf_sha256: sha256(&leaf.raw),
        issuer_public_key: issuer.public_key.clone(),
        issuer_der: issuer.raw.clone(),
        issuer_name_der: issuer.subject_raw.clone(),
        issuer_key_bits: issuer.spki_bits.clone(),
        serial: leaf.serial.clone(),
        ocsp_urls: leaf.ocsp_urls.clone(),
        crl_urls: leaf.crl_urls.clone(),
    })
}

/// Validate a delegated OCSP responder certificate against the issuer.
///
/// RFC 6960 section 4.2.2.2: the responder certificate must be issued directly
/// by the CA whose certificate is being checked, be currently valid, carry
/// ExtendedKeyUsage id-kp-OCSPSigning, and allow digitalSignature in KeyUsage
/// when that extension is present. An issuer certificate itself is not a
/// delegated responder and is handled by the caller's direct-key path.
pub fn verify_ocsp_responder(
    responder_der: &[u8],
    issuer_der: &[u8],
    now_unix: i64,
) -> Result<PublicKey, VerifyError> {
    if !clock_sane(now_unix) {
        return Err(VerifyError::ClockUntrusted);
    }
    let responder = parse_certificate(responder_der)?;
    let issuer = parse_certificate(issuer_der)?;
    if responder.issuer != issuer.subject {
        return Err(VerifyError::OcspResponderUnauthorized);
    }
    if let Some(basic) = responder.basic_constraints {
        if basic.ca {
            return Err(VerifyError::OcspResponderUnauthorized);
        }
    }
    if let Some(usage) = &responder.key_usage {
        if !key_usage_has(usage, 0) {
            return Err(VerifyError::BadKeyUsage);
        }
    }
    if !responder.ext_key_usage_ocsp {
        return Err(VerifyError::OcspResponderUnauthorized);
    }
    check_validity(&responder, now_unix)?;
    verify_signature(
        responder.sig_alg,
        &issuer.public_key,
        &responder.tbs,
        &responder.signature,
    )?;
    Ok(responder.public_key)
}

/// Compare a CRL issuer Name TLV with the issuer certificate subject DER.
pub(crate) fn crl_issuer_matches(issuer_name_der: &[u8], crl_issuer_tlv: Tlv<'_>) -> Result<bool, VerifyError> {
    let mut expected_input = issuer_name_der;
    let expected = parse_name(read_tlv(&mut expected_input)?)?;
    expect_empty(expected_input)?;
    let actual = parse_name(crl_issuer_tlv)?;
    Ok(expected == actual)
}

/// Parse the leaf only, for callers that already validated a chain and need the
/// public key or names again.
pub fn leaf_public_key(der: &[u8]) -> Result<PublicKey, VerifyError> {
    Ok(parse_certificate(der)?.public_key)
}
