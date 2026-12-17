//! OCSP certificate revocation checking for browser B2 (RFC 6960).
//!
//! # Revocation policy
//!
//! The browser uses OCSP with a clear split between stapled and fetched
//! responses:
//!
//! - **Stapled OCSP (TLS `status_request`) is enforced.** A valid `good`
//!   response is accepted, an `unknown` response is a soft-fail and is logged,
//!   a `revoked` response refuses the page, and a malformed, stale or
//!   badly-signed stapled response, or one whose CertID does not match the leaf
//!   and issuer, refuses the page. The server chose to staple it, so a broken
//!   staple is a hard failure.
//! - **Fetching the leaf's OCSP URL is best-effort soft-fail.** If no staple
//!   was sent, `web.rs` tries the leaf's first `http://` OCSP URL once within a
//!   short budget. An authentic `revoked` answer refuses the page; `good`,
//!   `unknown`, a missing URL, an `https://` URL (not fetched in B2), a
//!   timeout, a connection/HTTP error and a response that does not verify are
//!   soft-fail: the page is allowed and a `[web ] OCSP SOFT-FAIL` line says why.
//!   This keeps normal public HTTPS usable when revocation data is unavailable.
//! - **CRL fetching is best-effort soft-fail.** When OCSP gives no good answer,
//!   `web.rs` tries the leaf's first `http://` CRL Distribution Point once
//!   within a short budget. An authentic CRL that lists the leaf serial
//!   refuses the page; a valid CRL that does not list it logs `CRL fetched
//!   good`; a missing URL, an `https://` URL, a timeout, an HTTP error and a
//!   response that does not verify are soft-fail and logged as `CRL SOFT-FAIL`.
//!
//! Response verification always checks the BasicOCSPResponse signature over the
//! DER `tbsResponseData`: first directly against the validated issuer public
//! key, then against a delegated responder certificate included in the
//! response when that certificate is issued by the issuer, currently valid and
//! carries ExtendedKeyUsage `id-kp-OCSPSigning`. The CertID must match the leaf
//! serial and the issuer name/key hashes (SHA-1 or SHA-256 CertID). Times are
//! checked against the caller's trusted clock with a small clock skew.

use super::crypto::{self, constant_time_eq};
use super::x509::{self, Tlv, VerifiedServer, VerifyError};
use alloc::string::String;
use alloc::vec::Vec;

/// Allowed clock skew for OCSP producedAt/thisUpdate/nextUpdate/revocationTime.
pub const CLOCK_SKEW_SECONDS: i64 = 300;
/// A response without nextUpdate is accepted for at most this long.
pub const MAX_AGE_WITHOUT_NEXT_UPDATE: i64 = 24 * 60 * 60;
/// Largest OCSP response accepted in one status_request extension or HTTP body.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Largest CRL accepted from one HTTP distribution point fetch.
pub const MAX_CRL_BYTES: usize = 512 * 1024;
const OID_CRL_NUMBER: &[u8] = &[0x55, 0x1d, 0x14];
const OID_CRL_REASON: &[u8] = &[0x55, 0x1d, 0x15];
const OID_DELTA_CRL_INDICATOR: &[u8] = &[0x55, 0x1d, 0x1b];
const OID_CRL_DISTRIBUTION: &[u8] = &[0x55, 0x1d, 0x1f];
const OID_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];
const OID_ISSUING_DISTRIBUTION_POINT: &[u8] = &[0x55, 0x1d, 0x28];

const OID_SHA1: &[u8] = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
const OID_BASIC_OCSP_RESPONSE: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x01];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CertIdHash {
    Sha1,
    Sha256,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RevocationError {
    MalformedResponse,
    UnsupportedResponse,
    NonSuccess(u8),
    BadSignature,
    ResponderUnauthorized,
    CertIdMismatch,
    Stale,
}

impl RevocationError {
    pub fn text(&self) -> &'static str {
        match self {
            RevocationError::MalformedResponse => "OCSP: the response is malformed",
            RevocationError::UnsupportedResponse => "OCSP: the response type or algorithm is not supported",
            RevocationError::NonSuccess(_) => "OCSP: the responder returned an error status",
            RevocationError::BadSignature => "OCSP: the response signature does not verify against the issuer",
            RevocationError::ResponderUnauthorized => {
                "OCSP: the delegated responder certificate is not authorized by the issuer"
            }
            RevocationError::CertIdMismatch => "OCSP: the response is for a different certificate",
            RevocationError::Stale => "OCSP: the response is stale or not yet valid",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RevocationStatus {
    Good,
    Revoked {
        revocation_time: i64,
        reason: Option<u8>,
    },
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CrlError {
    MalformedCrl,
    UnsupportedCrl,
    IssuerMismatch,
    BadSignature,
    Stale,
}

impl From<RevocationError> for CrlError {
    fn from(_: RevocationError) -> Self {
        CrlError::MalformedCrl
    }
}

impl CrlError {
    pub fn text(&self) -> &'static str {
        match self {
            CrlError::MalformedCrl => "CRL: the distribution point response is malformed",
            CrlError::UnsupportedCrl => "CRL: the CRL uses an unsupported or delta extension",
            CrlError::IssuerMismatch => "CRL: the CRL issuer does not match the certificate issuer",
            CrlError::BadSignature => "CRL: the CRL signature does not verify against the issuer",
            CrlError::Stale => "CRL: the CRL is stale or not yet valid",
        }
    }
}

fn issuer_hashes(server: &VerifiedServer, hash: CertIdHash) -> (Vec<u8>, Vec<u8>) {
    match hash {
        CertIdHash::Sha1 => (
            crypto::sha1(&server.issuer_name_der).to_vec(),
            crypto::sha1(&server.issuer_key_bits).to_vec(),
        ),
        CertIdHash::Sha256 => (
            crypto::sha256(&server.issuer_name_der).to_vec(),
            crypto::sha256(&server.issuer_key_bits).to_vec(),
        ),
    }
}

/// Encode one DER TLV. Lengths are minimal (DER); OCSP messages are small, so
/// a four-byte length is the practical upper bound and oversized payloads are
/// clamped by the callers' 64 KiB response limit.
fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 6);
    out.push(tag);
    let length = content.len();
    if length < 0x80 {
        out.push(length as u8);
    } else if length <= 0xff {
        out.push(0x81);
        out.push(length as u8);
    } else if length <= 0xffff {
        out.push(0x82);
        out.push((length >> 8) as u8);
        out.push(length as u8);
    } else {
        out.push(0x83);
        out.push((length >> 16) as u8);
        out.push(((length >> 8) & 0xff) as u8);
        out.push(length as u8);
    }
    out.extend_from_slice(content);
    out
}

fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut content = Vec::new();
    for part in parts {
        content.extend_from_slice(part);
    }
    der_tlv(0x30, &content)
}

fn der_integer_bytes(magnitude: &[u8]) -> Vec<u8> {
    let mut value = magnitude;
    while value.len() > 1 && value[0] == 0 {
        value = &value[1..];
    }
    let mut content = Vec::with_capacity(value.len() + 1);
    if value.is_empty() {
        content.push(0);
    } else {
        if value[0] & 0x80 != 0 {
            content.push(0);
        }
        content.extend_from_slice(value);
    }
    der_tlv(0x02, &content)
}

/// Build the DER OCSPRequest for one already-validated leaf and issuer.
///
/// Layout: `OCSPRequest -> SEQUENCE { tbsRequest }`,
/// `tbsRequest -> SEQUENCE { requestList }`,
/// `requestList -> SEQUENCE OF Request`, `Request -> SEQUENCE { CertID }`,
/// and `CertID` with the issuer name hash, issuer public-key hash and serial.
pub fn build_ocsp_request(server: &VerifiedServer, hash: CertIdHash) -> Vec<u8> {
    let (name_hash, key_hash) = issuer_hashes(server, hash);
    let hash_oid = match hash {
        CertIdHash::Sha1 => OID_SHA1,
        CertIdHash::Sha256 => x509::OID_SHA256,
    };
    let algorithm = der_sequence(&[der_tlv(0x06, hash_oid), der_tlv(0x05, &[])]);
    let cert_id = der_sequence(&[
        algorithm,
        der_tlv(0x04, &name_hash),
        der_tlv(0x04, &key_hash),
        der_integer_bytes(&server.serial),
    ]);
    let request = der_sequence(&[cert_id]);
    let request_list = der_sequence(&[request]);
    let tbs_request = der_sequence(&[request_list]);
    der_sequence(&[tbs_request])
}

fn dr_tlv<'a>(input: &mut &'a [u8]) -> Result<Tlv<'a>, RevocationError> {
    x509::read_tlv(input).map_err(|_| RevocationError::MalformedResponse)
}

fn dr_expect<'a>(input: &mut &'a [u8], tag: u8) -> Result<Tlv<'a>, RevocationError> {
    let tlv = dr_tlv(input)?;
    if tlv.tag != tag {
        return Err(RevocationError::MalformedResponse);
    }
    Ok(tlv)
}

fn ocsp_time(tlv: Tlv<'_>) -> Result<i64, RevocationError> {
    if tlv.tag != 0x18 {
        return Err(RevocationError::MalformedResponse);
    }
    x509::parse_utc_time(tlv).map_err(|_| RevocationError::MalformedResponse)
}

fn parse_cert_id(tlv: Tlv<'_>, server: &VerifiedServer) -> Result<bool, RevocationError> {
    if tlv.tag != 0x30 {
        return Err(RevocationError::MalformedResponse);
    }
    let mut fields = tlv.value;
    let algorithm_tlv = dr_expect(&mut fields, 0x30)?;
    let (oid, params) = x509::algorithm_parts(algorithm_tlv).map_err(|_| RevocationError::MalformedResponse)?;
    if let Some(params) = params {
        if params.tag != 0x05 || !params.value.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
    }
    let hash = if oid == OID_SHA1 {
        CertIdHash::Sha1
    } else if oid == x509::OID_SHA256 {
        CertIdHash::Sha256
    } else {
        return Err(RevocationError::UnsupportedResponse);
    };
    let name_hash = dr_expect(&mut fields, 0x04)?;
    let key_hash = dr_expect(&mut fields, 0x04)?;
    let serial_tlv = dr_expect(&mut fields, 0x02)?;
    if !fields.is_empty() || serial_tlv.value.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    let serial = x509::nonnegative_integer(serial_tlv.value).map_err(|_| RevocationError::MalformedResponse)?;
    let (expected_name, expected_key) = issuer_hashes(server, hash);
    Ok(constant_time_eq(name_hash.value, &expected_name)
        && constant_time_eq(key_hash.value, &expected_key)
        && serial == server.serial.as_slice())
}

struct ParsedSingle {
    status: RevocationStatus,
    this_update: i64,
    next_update: Option<i64>,
}

fn parse_revoked_info(value: &[u8]) -> Result<RevocationStatus, RevocationError> {
    let mut fields = value;
    let time_tlv = dr_expect(&mut fields, 0x18)?;
    let revocation_time = ocsp_time(time_tlv)?;
    let mut reason = None;
    if !fields.is_empty() {
        let wrap = dr_expect(&mut fields, 0xa0)?;
        let mut inner = wrap.value;
        let enumerated = dr_expect(&mut inner, 0x0a)?;
        if !inner.is_empty() || enumerated.value.len() != 1 || enumerated.value[0] > 10 {
            return Err(RevocationError::MalformedResponse);
        }
        reason = Some(enumerated.value[0]);
        if !fields.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
    }
    Ok(RevocationStatus::Revoked {
        revocation_time,
        reason,
    })
}

fn parse_single(value: &[u8], server: &VerifiedServer) -> Result<(bool, ParsedSingle), RevocationError> {
    let mut fields = value;
    let cert_id = dr_expect(&mut fields, 0x30)?;
    let matched = parse_cert_id(cert_id, server)?;
    let status_tlv = dr_tlv(&mut fields)?;
    let status = match status_tlv.tag {
        0x80 => {
            if !status_tlv.value.is_empty() {
                return Err(RevocationError::MalformedResponse);
            }
            RevocationStatus::Good
        }
        0xa1 => parse_revoked_info(status_tlv.value)?,
        0x82 => {
            if !status_tlv.value.is_empty() {
                return Err(RevocationError::MalformedResponse);
            }
            RevocationStatus::Unknown
        }
        _ => return Err(RevocationError::MalformedResponse),
    };
    let this_update_tlv = dr_tlv(&mut fields)?;
    let this_update = ocsp_time(this_update_tlv)?;
    let mut next_update = None;
    if fields.first() == Some(&0xa0) {
        let wrap = dr_expect(&mut fields, 0xa0)?;
        let mut inner = wrap.value;
        let next_tlv = dr_expect(&mut inner, 0x18)?;
        if !inner.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
        next_update = Some(ocsp_time(next_tlv)?);
    }
    if fields.first() == Some(&0xa1) {
        let wrap = dr_expect(&mut fields, 0xa1)?;
        let mut inner = wrap.value;
        let _extensions = dr_expect(&mut inner, 0x30)?;
        if !inner.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
    }
    if !fields.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    Ok((
        matched,
        ParsedSingle {
            status,
            this_update,
            next_update,
        },
    ))
}

/// Parse and verify one DER OCSPResponse against the validated server chain.
///
/// Returns `Good`, `Revoked` or `Unknown` only after the BasicOCSPResponse
/// signature, the CertID, the response status and the time window have all
/// been checked. Any error means the response must not be trusted.
pub fn verify_ocsp_response(
    response_der: &[u8],
    server: &VerifiedServer,
    now_unix: i64,
) -> Result<RevocationStatus, RevocationError> {
    if !x509::clock_sane(now_unix) || response_der.is_empty() || response_der.len() > MAX_RESPONSE_BYTES {
        return Err(RevocationError::MalformedResponse);
    }
    let mut outer = response_der;
    let response = dr_expect(&mut outer, 0x30)?;
    if !outer.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    let mut fields = response.value;
    let response_status = dr_expect(&mut fields, 0x0a)?;
    if response_status.value.len() != 1 {
        return Err(RevocationError::MalformedResponse);
    }
    if response_status.value[0] != 0 {
        return Err(RevocationError::NonSuccess(response_status.value[0]));
    }
    let response_bytes_wrap = dr_expect(&mut fields, 0xa0)?;
    if !fields.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    let mut wrap_inner = response_bytes_wrap.value;
    let response_bytes = dr_expect(&mut wrap_inner, 0x30)?;
    if !wrap_inner.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    let mut rb_fields = response_bytes.value;
    let response_type = dr_expect(&mut rb_fields, 0x06)?;
    let response_type_oid = x509::parse_oid(response_type).map_err(|_| RevocationError::MalformedResponse)?;
    if response_type_oid != OID_BASIC_OCSP_RESPONSE {
        return Err(RevocationError::UnsupportedResponse);
    }
    let response_octets = dr_expect(&mut rb_fields, 0x04)?;
    if !rb_fields.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }

    let mut basic_input = response_octets.value;
    let basic = dr_expect(&mut basic_input, 0x30)?;
    if !basic_input.is_empty() {
        return Err(RevocationError::MalformedResponse);
    }
    let mut basic_fields = basic.value;
    let tbs_response_data = dr_expect(&mut basic_fields, 0x30)?;
    let signature_algorithm_tlv = dr_expect(&mut basic_fields, 0x30)?;
    let signature_bits = dr_expect(&mut basic_fields, 0x03)?;
    if signature_bits.value.len() < 2 || signature_bits.value[0] != 0 {
        return Err(RevocationError::MalformedResponse);
    }
    let signature = &signature_bits.value[1..];
    let mut certificates: Vec<&[u8]> = Vec::new();
    if !basic_fields.is_empty() {
        let certs_wrap = dr_expect(&mut basic_fields, 0xa0)?;
        if !basic_fields.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
        let mut certs_inner = certs_wrap.value;
        let cert_sequence = dr_expect(&mut certs_inner, 0x30)?;
        if !certs_inner.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
        let mut certs = cert_sequence.value;
        while !certs.is_empty() {
            let cert = dr_tlv(&mut certs)?;
            if cert.tag != 0x30 {
                return Err(RevocationError::MalformedResponse);
            }
            certificates.push(cert.raw);
        }
    }
    let signature_algorithm = match x509::parse_sig_alg(signature_algorithm_tlv) {
        Ok(algorithm) => algorithm,
        Err(VerifyError::UnsupportedAlgorithm) => return Err(RevocationError::UnsupportedResponse),
        Err(_) => return Err(RevocationError::MalformedResponse),
    };

    // ResponseData
    let mut data = tbs_response_data.value;
    if data.first() == Some(&0xa0) {
        let version_wrap = dr_expect(&mut data, 0xa0)?;
        let mut version_inner = version_wrap.value;
        let version_integer = dr_expect(&mut version_inner, 0x02)?;
        if !version_inner.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
        let version = x509::nonnegative_integer(version_integer.value)
            .map_err(|_| RevocationError::MalformedResponse)?;
        if version != [0u8].as_slice() {
            return Err(RevocationError::UnsupportedResponse);
        }
    }
    let responder_id = dr_tlv(&mut data)?;
    match responder_id.tag {
        0xa1 => {
            let mut name_inner = responder_id.value;
            let _name = dr_expect(&mut name_inner, 0x30)?;
            if !name_inner.is_empty() {
                return Err(RevocationError::MalformedResponse);
            }
        }
        // RFC 6960's module uses EXPLICIT TAGS, so byKey is [2] wrapping an
        // OCTET STRING (OpenSSL and public responders emit 0xA2 04 14 ...).
        // Accept the implicit primitive form 0x82 as well for robustness.
        0xa2 => {
            let mut key_inner = responder_id.value;
            let key_hash = dr_expect(&mut key_inner, 0x04)?;
            if !key_inner.is_empty() || key_hash.value.is_empty() || key_hash.value.len() > 64 {
                return Err(RevocationError::MalformedResponse);
            }
        }
        0x82 => {
            if responder_id.value.is_empty() || responder_id.value.len() > 64 {
                return Err(RevocationError::MalformedResponse);
            }
        }
        _ => return Err(RevocationError::MalformedResponse),
    }
    let produced_at_tlv = dr_tlv(&mut data)?;
    let produced_at = ocsp_time(produced_at_tlv)?;
    let responses_tlv = dr_expect(&mut data, 0x30)?;
    if !data.is_empty() {
        let extensions_wrap = dr_expect(&mut data, 0xa1)?;
        if !data.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
        let mut extensions_inner = extensions_wrap.value;
        let _extensions = dr_expect(&mut extensions_inner, 0x30)?;
        if !extensions_inner.is_empty() {
            return Err(RevocationError::MalformedResponse);
        }
    }

    // Signature first: a malformed, unauthorized or tampered response must
    // never influence the status decision.
    let mut signed = x509::verify_signature(
        signature_algorithm,
        &server.issuer_public_key,
        tbs_response_data.raw,
        signature,
    )
    .is_ok();
    if !signed && !certificates.is_empty() {
        let mut saw_delegated_candidate = false;
        let mut authorized_any = false;
        for certificate in &certificates {
            // Some responders include the issuer certificate itself in the
            // BasicOCSPResponse certs list. It is already the direct-signature
            // key above, not a delegated responder.
            if *certificate == server.issuer_der.as_slice() {
                continue;
            }
            saw_delegated_candidate = true;
            if let Ok(key) = x509::verify_ocsp_responder(certificate, &server.issuer_der, now_unix) {
                authorized_any = true;
                if x509::verify_signature(signature_algorithm, &key, tbs_response_data.raw, signature).is_ok() {
                    signed = true;
                    break;
                }
            }
        }
        if !signed {
            return Err(if saw_delegated_candidate && !authorized_any {
                RevocationError::ResponderUnauthorized
            } else {
                RevocationError::BadSignature
            });
        }
    }
    if !signed {
        return Err(RevocationError::BadSignature);
    }

    if produced_at > now_unix.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(RevocationError::Stale);
    }

    let mut single_responses = responses_tlv.value;
    let mut matched: Option<ParsedSingle> = None;
    while !single_responses.is_empty() {
        let single = dr_expect(&mut single_responses, 0x30)?;
        let (is_match, parsed) = parse_single(single.value, server)?;
        if is_match {
            if matched.is_some() {
                return Err(RevocationError::MalformedResponse);
            }
            matched = Some(parsed);
        }
    }
    let Some(single) = matched else {
        return Err(RevocationError::CertIdMismatch);
    };
    if single.this_update > now_unix.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(RevocationError::Stale);
    }
    match single.next_update {
        Some(next_update) => {
            if next_update < single.this_update {
                return Err(RevocationError::MalformedResponse);
            }
            if now_unix > next_update.saturating_add(CLOCK_SKEW_SECONDS) {
                return Err(RevocationError::Stale);
            }
        }
        None => {
            if now_unix.saturating_sub(single.this_update) > MAX_AGE_WITHOUT_NEXT_UPDATE {
                return Err(RevocationError::Stale);
            }
        }
    }
    if let RevocationStatus::Revoked { revocation_time, .. } = single.status {
        if revocation_time > now_unix.saturating_add(CLOCK_SKEW_SECONDS) {
            return Err(RevocationError::Stale);
        }
    }
    Ok(single.status)
}

/// One parsed plain-HTTP OCSP responder URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcspHttpTarget {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Parse an OCSP responder URL. Only `http://host[:port][/path]` is fetched in
/// B2; `https://` and every other scheme return an error so the caller can log
/// a soft-fail.
pub fn parse_ocsp_url(url: &str) -> Result<OcspHttpTarget, &'static str> {
    let rest = url.strip_prefix("http://").ok_or("OCSP responder is not an http:// URL")?;
    let (authority, raw_path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("OCSP responder URL has no usable host");
    }
    if authority.contains('?') || authority.contains('#') {
        return Err("OCSP responder URL has an invalid authority");
    }
    let (host, port) = if let Some((host, port_text)) = authority.rsplit_once(':') {
        if host.is_empty() || port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err("OCSP responder URL has an invalid port");
        }
        let port: u16 = port_text.parse().map_err(|_| "OCSP responder URL has an invalid port")?;
        if port == 0 {
            return Err("OCSP responder URL has an invalid port");
        }
        (host, port)
    } else {
        (authority, 80)
    };
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return Err("OCSP responder URL has an invalid host");
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("OCSP responder URL has an invalid host");
    }
    let raw_path = match raw_path.find('#') {
        Some(index) => &raw_path[..index],
        None => raw_path,
    };
    let path = if raw_path.is_empty() { "/" } else { raw_path };
    if path.len() > 1024 || path.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
        return Err("OCSP responder URL has an invalid path");
    }
    Ok(OcspHttpTarget {
        host: String::from(host),
        port,
        path: String::from(path),
    })
}

/// Build the HTTP/1.0 POST request for a DER OCSPRequest.
pub fn ocsp_http_request(target: &OcspHttpTarget, request_der: &[u8]) -> Vec<u8> {
    let host_header = if target.port == 80 {
        target.host.clone()
    } else {
        alloc::format!("{}:{}", target.host, target.port)
    };
    let head = alloc::format!(
        "POST {} HTTP/1.0\r\nHost: {}\r\nContent-Type: application/ocsp-request\r\nAccept: application/ocsp-response\r\nContent-Length: {}\r\nUser-Agent: AngelOS-Browser/0.1\r\nConnection: close\r\n\r\n",
        target.path,
        host_header,
        request_der.len()
    );
    let mut out = Vec::with_capacity(head.len() + request_der.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(request_der);
    out
}

// ---------------------------------------------------------------------------
// CRL (RFC 5280) verification and HTTP fetch helpers.
// ---------------------------------------------------------------------------

fn crl_time(tlv: Tlv<'_>) -> Result<i64, CrlError> {
    if tlv.tag != 0x17 && tlv.tag != 0x18 {
        return Err(CrlError::MalformedCrl);
    }
    x509::parse_utc_time(tlv).map_err(|_| CrlError::MalformedCrl)
}

fn crl_entry_reason(extensions: Tlv<'_>) -> Result<Option<u8>, CrlError> {
    if extensions.tag != 0x30 {
        return Err(CrlError::MalformedCrl);
    }
    let mut list = extensions.value;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut reason = None;
    while !list.is_empty() {
        let extension = dr_expect(&mut list, 0x30)?;
        let mut fields = extension.value;
        let oid = x509::parse_oid(dr_tlv(&mut fields)?).map_err(|_| CrlError::MalformedCrl)?;
        if seen.iter().any(|existing| existing.as_slice() == oid) {
            return Err(CrlError::MalformedCrl);
        }
        seen.push(oid.to_vec());
        if fields.first() == Some(&0x01) {
            let critical = dr_expect(&mut fields, 0x01)?;
            if critical.value.len() != 1 || (critical.value[0] != 0 && critical.value[0] != 0xff) {
                return Err(CrlError::MalformedCrl);
            }
        }
        let value = dr_expect(&mut fields, 0x04)?;
        if !fields.is_empty() {
            return Err(CrlError::MalformedCrl);
        }
        if oid == OID_CRL_REASON {
            let mut inner = value.value;
            let enumerated = dr_expect(&mut inner, 0x0a)?;
            if !inner.is_empty() || enumerated.value.len() != 1 || enumerated.value[0] > 10 {
                return Err(CrlError::MalformedCrl);
            }
            reason = Some(enumerated.value[0]);
        }
    }
    Ok(reason)
}

fn crl_extensions(value: Tlv<'_>) -> Result<(), CrlError> {
    if value.tag != 0xa0 {
        return Err(CrlError::MalformedCrl);
    }
    let mut inner = value.value;
    let sequence = dr_expect(&mut inner, 0x30)?;
    if !inner.is_empty() {
        return Err(CrlError::MalformedCrl);
    }
    let mut list = sequence.value;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    while !list.is_empty() {
        let extension = dr_expect(&mut list, 0x30)?;
        let mut fields = extension.value;
        let oid = x509::parse_oid(dr_tlv(&mut fields)?).map_err(|_| CrlError::MalformedCrl)?;
        if seen.iter().any(|existing| existing.as_slice() == oid) {
            return Err(CrlError::MalformedCrl);
        }
        seen.push(oid.to_vec());
        let critical = if fields.first() == Some(&0x01) {
            let flag = dr_expect(&mut fields, 0x01)?;
            if flag.value.len() != 1 || (flag.value[0] != 0 && flag.value[0] != 0xff) {
                return Err(CrlError::MalformedCrl);
            }
            flag.value[0] == 0xff
        } else {
            false
        };
        let _content = dr_expect(&mut fields, 0x04)?;
        if !fields.is_empty() {
            return Err(CrlError::MalformedCrl);
        }
        if oid == OID_DELTA_CRL_INDICATOR {
            return Err(CrlError::UnsupportedCrl);
        }
        let known = oid == OID_CRL_NUMBER
            || oid == OID_AUTHORITY_KEY_ID
            || oid == OID_CRL_DISTRIBUTION
            || oid == OID_ISSUING_DISTRIBUTION_POINT;
        if !known && critical {
            return Err(CrlError::UnsupportedCrl);
        }
        if oid == OID_ISSUING_DISTRIBUTION_POINT && critical {
            return Err(CrlError::UnsupportedCrl);
        }
    }
    Ok(())
}

/// Parse and verify one DER CertificateList against a validated chain. Only a
/// signature by the validated issuer over the DER tbsCertList, a matching
/// issuer name, and fresh thisUpdate/nextUpdate timestamps yield `Good` or
/// `Revoked`. Any error means the CRL must not be trusted (soft-fail).
pub fn verify_crl_response(
    crl_der: &[u8],
    server: &VerifiedServer,
    now_unix: i64,
) -> Result<RevocationStatus, CrlError> {
    if !x509::clock_sane(now_unix) || crl_der.is_empty() || crl_der.len() > MAX_CRL_BYTES {
        return Err(CrlError::MalformedCrl);
    }
    let mut outer = crl_der;
    let outer_seq = dr_expect(&mut outer, 0x30)?;
    if !outer.is_empty() {
        return Err(CrlError::MalformedCrl);
    }
    let mut fields = outer_seq.value;
    let tbs = dr_expect(&mut fields, 0x30)?;
    let signature_algorithm_tlv = dr_expect(&mut fields, 0x30)?;
    let signature_bits = dr_expect(&mut fields, 0x03)?;
    if !fields.is_empty() || signature_bits.value.len() < 2 || signature_bits.value[0] != 0 {
        return Err(CrlError::MalformedCrl);
    }
    let signature = &signature_bits.value[1..];
    let outer_alg = match x509::parse_sig_alg(signature_algorithm_tlv) {
        Ok(alg) => alg,
        Err(VerifyError::UnsupportedAlgorithm) => return Err(CrlError::UnsupportedCrl),
        Err(_) => return Err(CrlError::MalformedCrl),
    };

    let mut tbs_fields = tbs.value;
    if tbs_fields.first() == Some(&0x02) {
        let version = dr_expect(&mut tbs_fields, 0x02)?;
        let bytes = x509::nonnegative_integer(version.value).map_err(|_| CrlError::MalformedCrl)?;
        if bytes != [1u8].as_slice() {
            return Err(CrlError::UnsupportedCrl);
        }
    }
    let tbs_alg_tlv = dr_expect(&mut tbs_fields, 0x30)?;
    let tbs_alg = match x509::parse_sig_alg(tbs_alg_tlv) {
        Ok(alg) => alg,
        Err(VerifyError::UnsupportedAlgorithm) => return Err(CrlError::UnsupportedCrl),
        Err(_) => return Err(CrlError::MalformedCrl),
    };
    if tbs_alg != outer_alg {
        return Err(CrlError::MalformedCrl);
    }
    let issuer_tlv = dr_expect(&mut tbs_fields, 0x30)?;
    match x509::crl_issuer_matches(&server.issuer_name_der, issuer_tlv) {
        Ok(true) => {}
        Ok(false) => return Err(CrlError::IssuerMismatch),
        Err(_) => return Err(CrlError::MalformedCrl),
    }
    let this_update = crl_time(dr_tlv(&mut tbs_fields)?)?;
    let next_update = if matches!(tbs_fields.first(), Some(0x17 | 0x18)) {
        Some(crl_time(dr_tlv(&mut tbs_fields)?)?)
    } else {
        None
    };
    let Some(next_update) = next_update else {
        return Err(CrlError::MalformedCrl);
    };
    if next_update < this_update {
        return Err(CrlError::MalformedCrl);
    }

    let mut revoked: Option<(i64, Option<u8>)> = None;
    if tbs_fields.first() == Some(&0x30) {
        let list = dr_expect(&mut tbs_fields, 0x30)?;
        let mut entries = list.value;
        while !entries.is_empty() {
            let entry = dr_expect(&mut entries, 0x30)?;
            let mut entry_fields = entry.value;
            let serial_tlv = dr_expect(&mut entry_fields, 0x02)?;
            let serial = x509::nonnegative_integer(serial_tlv.value)
                .map_err(|_| CrlError::MalformedCrl)?;
            let revoked_at = crl_time(dr_tlv(&mut entry_fields)?)?;
            let mut reason = None;
            if entry_fields.first() == Some(&0x30) {
                let extensions = dr_expect(&mut entry_fields, 0x30)?;
                reason = crl_entry_reason(extensions)?;
            }
            if !entry_fields.is_empty() {
                return Err(CrlError::MalformedCrl);
            }
            if serial == server.serial.as_slice() {
                if revoked.is_some() {
                    return Err(CrlError::MalformedCrl);
                }
                revoked = Some((revoked_at, reason));
            }
        }
    }
    if tbs_fields.first() == Some(&0xa0) {
        let extensions = dr_expect(&mut tbs_fields, 0xa0)?;
        crl_extensions(extensions)?;
    }
    if !tbs_fields.is_empty() {
        return Err(CrlError::MalformedCrl);
    }

    // Verify the signature before trusting the status or times.
    x509::verify_signature(outer_alg, &server.issuer_public_key, tbs.raw, signature)
        .map_err(|_| CrlError::BadSignature)?;

    if this_update > now_unix.saturating_add(CLOCK_SKEW_SECONDS)
        || now_unix > next_update.saturating_add(CLOCK_SKEW_SECONDS)
    {
        return Err(CrlError::Stale);
    }
    match revoked {
        Some((revocation_time, reason)) => {
            if revocation_time > now_unix.saturating_add(CLOCK_SKEW_SECONDS) {
                return Err(CrlError::Stale);
            }
            Ok(RevocationStatus::Revoked {
                revocation_time,
                reason,
            })
        }
        None => Ok(RevocationStatus::Good),
    }
}

/// Parse a CRL distribution point URL. Only plain `http://` is fetched; other
/// schemes return an error so the caller can log a soft-fail.
pub fn parse_crl_url(url: &str) -> Result<OcspHttpTarget, &'static str> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("CRL distribution point is not an http:// URL")?;
    let (authority, raw_path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("CRL distribution point URL has no usable host");
    }
    if authority.contains('?') || authority.contains('#') {
        return Err("CRL distribution point URL has an invalid authority");
    }
    let (host, port) = if let Some((host, port_text)) = authority.rsplit_once(':') {
        if host.is_empty() || port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err("CRL distribution point URL has an invalid port");
        }
        let port: u16 = port_text
            .parse()
            .map_err(|_| "CRL distribution point URL has an invalid port")?;
        if port == 0 {
            return Err("CRL distribution point URL has an invalid port");
        }
        (host, port)
    } else {
        (authority, 80)
    };
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return Err("CRL distribution point URL has an invalid host");
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Err("CRL distribution point URL has an invalid host");
    }
    let raw_path = match raw_path.find('#') {
        Some(index) => &raw_path[..index],
        None => raw_path,
    };
    let path = if raw_path.is_empty() { "/" } else { raw_path };
    if path.len() > 1024 || path.bytes().any(|b| b <= 0x20 || b >= 0x7f) {
        return Err("CRL distribution point URL has an invalid path");
    }
    Ok(OcspHttpTarget {
        host: String::from(host),
        port,
        path: String::from(path),
    })
}

/// Build the HTTP/1.0 GET request for one DER CRL distribution point.
pub fn crl_http_request(target: &OcspHttpTarget) -> Vec<u8> {
    let host_header = if target.port == 80 {
        target.host.clone()
    } else {
        alloc::format!("{}:{}", target.host, target.port)
    };
    alloc::format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nAccept: application/pkix-crl,application/x-pkcs7-crl,*/*\r\nUser-Agent: AngelOS-Browser/0.1\r\nConnection: close\r\n\r\n",
        target.path, host_header
    )
    .into_bytes()
}
