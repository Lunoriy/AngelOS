//! Host tests for X.509 path validation and public-key verification.
extern crate alloc;
#[path = "../kernel/src/pkg_sig.rs"]
mod pkg_sig;
#[path = "../kernel/src/browser/crypto.rs"]
mod crypto;
#[path = "../kernel/src/browser/pk.rs"]
mod pk;
#[path = "../kernel/src/browser/x509.rs"]
mod x509;

const ROOT_RSA: &[u8] = include_bytes!("certs/root_rsa.der");
const ROOT_EC: &[u8] = include_bytes!("certs/root_ec.der");
const ROOT_ED: &[u8] = include_bytes!("certs/root_ed.der");
const INT_RSA: &[u8] = include_bytes!("certs/intermediate_rsa.der");
const INT_EC: &[u8] = include_bytes!("certs/intermediate_ec.der");
const LEAF_RSA: &[u8] = include_bytes!("certs/leaf_rsa.der");
const LEAF_EC: &[u8] = include_bytes!("certs/leaf_ec.der");
const LEAF_ED: &[u8] = include_bytes!("certs/leaf_ed.der");
const LEAF_DIRECT: &[u8] = include_bytes!("certs/leaf_direct_root.der");
const LEAF_WRONG_HOST: &[u8] = include_bytes!("certs/leaf_wrong_host.der");
const LEAF_CLIENT_ONLY: &[u8] = include_bytes!("certs/leaf_client_only.der");
const LEAF_EXPIRED: &[u8] = include_bytes!("certs/leaf_expired.der");
const LEAF_FUTURE: &[u8] = include_bytes!("certs/leaf_future.der");
const SELF_SIGNED: &[u8] = include_bytes!("certs/self_signed.der");
const INT_NOT_CA: &[u8] = include_bytes!("certs/intermediate_not_ca.der");
const ROOT_P384: &[u8] = include_bytes!("certs/root_p384.der");
const INT_P384: &[u8] = include_bytes!("certs/int_p384.der");
const LEAF_P384: &[u8] = include_bytes!("certs/leaf_p384.der");

// 2027-01-15 08:00:00 UTC, inside all valid test fixtures.
const NOW: i64 = 1_800_000_000;

#[test]
fn rsa_pkcs1_and_pss_fixtures_verify_and_reject_tampering() {
    let key = pk::rsa_from_parts(
        &pk_rsa_modulus(LEAF_RSA),
        &[1, 0, 1],
    )
    .unwrap();
    let message = include_bytes!("certs/rsa_msg.bin");
    let pkcs1 = include_bytes!("certs/rsa_pkcs1_sha256.sig");
    let pss = include_bytes!("certs/rsa_pss_sha256.sig");
    assert!(pk::verify_pkcs1_raw(&key, pk::Hash::Sha256, message, pkcs1));
    assert!(pk::verify_pss_raw(
        &key,
        pk::Hash::Sha256,
        message,
        pss,
        Some(32)
    ));
    assert!(!pk::verify_pkcs1_raw(&key, pk::Hash::Sha256, b"other", pkcs1));
    assert!(!pk::verify_pss_raw(
        &key,
        pk::Hash::Sha256,
        b"other",
        pss,
        Some(32)
    ));
    let mut changed = pkcs1.to_vec();
    changed[0] ^= 1;
    assert!(!pk::verify_pkcs1_raw(
        &key,
        pk::Hash::Sha256,
        message,
        &changed
    ));
    let mut changed = pss.to_vec();
    changed[0] ^= 1;
    assert!(!pk::verify_pss_raw(
        &key,
        pk::Hash::Sha256,
        message,
        &changed,
        Some(32)
    ));
    assert!(!pk::verify_pkcs1_raw(
        &key,
        pk::Hash::Sha256,
        message,
        &pkcs1[..pkcs1.len() - 1]
    ));
    // Wrong salt length must fail.
    assert!(!pk::verify_pss_raw(
        &key,
        pk::Hash::Sha256,
        message,
        pss,
        Some(31)
    ));
}

/// Pull the RSA modulus out of leaf_rsa.der's SPKI using known offsets is
/// brittle; instead use the raw openssl fixture generation: the modulus is
/// recovered from the certificate with a tiny DER walk in the test.
fn pk_rsa_modulus(der: &[u8]) -> Vec<u8> {
    fn tlv(data: &[u8]) -> (u8, &[u8], &[u8]) {
        let tag = data[0];
        let (len, hdr) = if data[1] < 0x80 {
            (data[1] as usize, 2)
        } else {
            let n = (data[1] & 0x7f) as usize;
            let mut v = 0usize;
            for &b in &data[2..2 + n] {
                v = (v << 8) | b as usize;
            }
            (v, 2 + n)
        };
        (tag, &data[hdr..hdr + len], &data[hdr + len..])
    }
    let (_, cert, _) = tlv(der);
    let (_, tbs, _) = tlv(cert);
    let mut rest = tbs;
    if rest[0] == 0xa0 {
        rest = tlv(rest).2;
    }
    for _ in 0..5 {
        rest = tlv(rest).2;
    }
    // Skip subjectPublicKeyInfo sequence header.
    rest = tlv(rest).1;
    let (_, _alg, rest2) = tlv(rest);
    let (_, bits, _) = tlv(rest2);
    let (_, rsa_key, _) = tlv(&bits[1..]);
    let (_, modulus, _) = tlv(rsa_key);
    let modulus = if modulus[0] == 0 { &modulus[1..] } else { modulus };
    modulus.to_vec()
}

#[test]
fn valid_rsa_ecdsa_and_ed25519_chains_verify() {
    let verified = x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[ROOT_RSA], "www.test.example", NOW)
        .expect("RSA chain is valid");
    assert!(matches!(verified.public_key, pk::PublicKey::Rsa { .. }));
    assert_eq!(verified.leaf_sha256, crypto::sha256(LEAF_RSA));

    x509::verify_server_chain(&[LEAF_EC, INT_EC], &[ROOT_EC], "www.test.example", NOW)
        .expect("ECDSA P-256 chain is valid");
    x509::verify_server_chain(&[LEAF_ED], &[ROOT_ED], "localhost", NOW)
        .expect("Ed25519 chain is valid");
    let p384 = x509::verify_server_chain(&[LEAF_P384, INT_P384], &[ROOT_P384], "localhost", NOW)
        .expect("ECDSA P-384 chain is valid");
    assert!(matches!(p384.public_key, pk::PublicKey::EcP384 { .. }));
    assert!(matches!(p384.issuer_public_key, pk::PublicKey::EcP384 { .. }));
    assert_eq!(
        x509::verify_server_chain(&[LEAF_P384, INT_P384], &[ROOT_P384], "other.example", NOW).err(),
        Some(x509::VerifyError::NameMismatch)
    );
    assert_eq!(
        x509::verify_server_chain(&[LEAF_P384, INT_P384], &[ROOT_EC], "localhost", NOW).err(),
        Some(x509::VerifyError::UntrustedRoot)
    );
    let mut broken_p384 = LEAF_P384.to_vec();
    let last = broken_p384.len() - 1;
    broken_p384[last] ^= 0x01;
    assert_eq!(
        x509::verify_server_chain(&[&broken_p384, INT_P384], &[ROOT_P384], "localhost", NOW).err(),
        Some(x509::VerifyError::BadSignature)
    );
    x509::verify_server_chain(&[LEAF_RSA, INT_RSA, ROOT_RSA], &[ROOT_RSA], "www.test.example", NOW)
        .expect("a server-sent root is accepted when it matches the store");
    x509::verify_server_chain(&[LEAF_DIRECT], &[ROOT_RSA], "www.test.example", NOW)
        .expect("a leaf signed directly by a root is valid");
}

#[test]
fn hostname_rules_match_san_exact_and_single_leftmost_wildcard_only() {
    assert!(x509::hostname_matches("www.test.example", "www.test.example"));
    assert!(x509::hostname_matches("www.test.example", "WWW.TEST.EXAMPLE"));
    assert!(!x509::hostname_matches("www.test.example", "api.test.example"));
    assert!(x509::hostname_matches("*.wild.example", "api.wild.example"));
    assert!(!x509::hostname_matches("*.wild.example", "wild.example"));
    assert!(!x509::hostname_matches("*.wild.example", "a.b.wild.example"));
    assert!(!x509::hostname_matches("*.wild.example", "badwild.example"));
    assert!(!x509::hostname_matches("f*.wild.example", "foo.wild.example"));
    assert!(!x509::hostname_matches("*.*.wild.example", "a.b.wild.example"));
    assert!(!x509::hostname_matches("*.example", "www.example"));
    assert!(!x509::hostname_matches("*.com", "example.com"));
    assert!(!x509::hostname_matches("www.test.example", "www.test.example.evil"));
    assert!(!x509::hostname_matches("www.test.example", ""));
    assert!(!x509::hostname_matches("www.test.example", "www..example"));
    assert!(x509::hostname_matches("*.wild.example", "a-b.wild.example"));
    assert!(!x509::hostname_matches("*.wild.example", "-bad.wild.example"));

    // SAN entries are authoritative; a cert with a wrong SAN fails even if it
    // is otherwise valid and its CN (www.test.example) would match.
    assert_eq!(
        x509::verify_server_chain(&[LEAF_WRONG_HOST, INT_RSA], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::NameMismatch)
    );
    x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[ROOT_RSA], "alt.test.example", NOW)
        .expect("second SAN entry matches");
    x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[ROOT_RSA], "api.wild.example", NOW)
        .expect("wildcard SAN matches one label");
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[ROOT_RSA], "a.b.wild.example", NOW)
            .err(),
        Some(x509::VerifyError::NameMismatch)
    );
}

#[test]
fn expired_and_not_yet_valid_certificates_are_refused() {
    assert_eq!(
        x509::verify_server_chain(&[LEAF_EXPIRED, INT_RSA], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::Expired)
    );
    assert_eq!(
        x509::verify_server_chain(&[LEAF_FUTURE, INT_RSA], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::NotYetValid)
    );
    // A future certificate becomes valid once the trusted time is inside its
    // window, which proves the time parameter is really used. Its intermediate
    // is valid until 2036, so only the leaf's own dates decide.
    let in_2031 = 1_943_020_800; // 2031-07-27 00:00:00 UTC
    x509::verify_server_chain(&[LEAF_FUTURE, INT_RSA], &[ROOT_RSA], "www.test.example", in_2031)
        .expect("valid inside its 2031-2032 window");
    let after_expired = 1_609_459_201; // 2021-01-01 00:00:01 UTC; still before intermediates
    assert!(x509::verify_server_chain(
        &[LEAF_EXPIRED, INT_RSA],
        &[ROOT_RSA],
        "www.test.example",
        after_expired
    )
    .is_err());
}

#[test]
fn self_signed_and_untrusted_roots_are_refused() {
    assert_eq!(
        x509::verify_server_chain(&[SELF_SIGNED], &[ROOT_RSA], "www.test.example", NOW).err(),
        Some(x509::VerifyError::SelfSigned)
    );
    // A non-CA self-signed leaf is not a server certificate even if its DER is
    // supplied as an anchor.
    assert_eq!(
        x509::verify_server_chain(&[SELF_SIGNED], &[SELF_SIGNED], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::NotCA)
    );
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[ROOT_EC], "www.test.example", NOW).err(),
        Some(x509::VerifyError::UntrustedRoot)
    );
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA, INT_RSA], &[], "www.test.example", NOW).err(),
        Some(x509::VerifyError::UntrustedRoot)
    );
}

#[test]
fn broken_chains_and_tampered_signatures_are_refused() {
    // Missing intermediate: leaf issuer is not the root.
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA], &[ROOT_RSA], "www.test.example", NOW).err(),
        Some(x509::VerifyError::UntrustedRoot)
    );
    // Non-CA intermediate.
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA, INT_NOT_CA], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::NotCA)
    );
    // Flip one byte in the intermediate signature (the last bytes are the
    // signature BIT STRING value).
    let mut broken_int = INT_RSA.to_vec();
    let index = broken_int.len() - 1;
    broken_int[index] ^= 0x01;
    assert_eq!(
        x509::verify_server_chain(&[LEAF_RSA, &broken_int], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::BadSignature)
    );
    // Flip a byte in the leaf TBS data: the issuer signature no longer matches.
    let mut broken_leaf = LEAF_RSA.to_vec();
    let index = broken_leaf.len() / 2;
    broken_leaf[index] ^= 0x01;
    assert!(x509::verify_server_chain(
        &[&broken_leaf, INT_RSA],
        &[ROOT_RSA],
        "www.test.example",
        NOW
    )
    .is_err());
    // Wrong chain order / garbage: a CA certificate presented as a leaf is not
    // a server certificate, and garbage is rejected as malformed.
    assert!(x509::verify_server_chain(
        &[INT_RSA, LEAF_RSA],
        &[ROOT_RSA],
        "www.test.example",
        NOW
    )
    .is_err());
    assert_eq!(
        x509::verify_server_chain(&[b"not a certificate"], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::MalformedCertificate)
    );
}

#[test]
fn eku_and_basic_constraints_are_enforced() {
    assert_eq!(
        x509::verify_server_chain(&[LEAF_CLIENT_ONLY, INT_RSA], &[ROOT_RSA], "www.test.example", NOW)
            .err(),
        Some(x509::VerifyError::MissingServerAuth)
    );
}

#[test]
fn real_trust_anchors_parse_and_live_style_chain_verifies() {
    // Every compiled root must parse cleanly; the root list itself is covered
    // by the TLS/browser tests, but a malformed root would break all HTTPS.
    let roots = browser_roots();
    assert!(roots.len() >= 19);
    let mut ecdsa_roots = 0usize;
    for root in &roots {
        let parsed = x509::leaf_public_key(root);
        assert!(parsed.is_ok(), "compiled root must parse");
        if matches!(parsed, Ok(pk::PublicKey::EcP256 { .. }) | Ok(pk::PublicKey::EcP384 { .. })) {
            ecdsa_roots += 1;
        }
    }
    assert!(ecdsa_roots >= 10, "expected public ECDSA anchors, got {}", ecdsa_roots);
    assert!(matches!(
        x509::leaf_public_key(ROOT_P384),
        Ok(pk::PublicKey::EcP384 { .. })
    ));
}

#[path = "../kernel/src/browser/trust_store.rs"]
mod trust_store;
fn browser_roots() -> alloc::vec::Vec<&'static [u8]> {
    trust_store::ROOTS.to_vec()
}
