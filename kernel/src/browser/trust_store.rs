//! Compiled-in TLS trust anchors for the public web.
//!
//! The anchors are DER-encoded root certificates from the Mozilla CA bundle
//! (as shipped by Debian's `ca-certificates`). A certificate chain is trusted
//! only when it reaches one of these exact names and public keys. This is a
//! curated list, not the complete Mozilla set; a host whose chain ends in a root
//! outside this list is refused with a clear error. The list includes RSA and
//! ECDSA (P-256/P-384) anchors. Revocation policy (OCSP stapling enforced,
//! OCSP/CRL fetch soft-fail) lives in `revocation.rs`.

pub const ROOTS: &[&[u8]] = &[
    include_bytes!("../../../assets/certs/amazon_root_ca_1.der"),
    include_bytes!("../../../assets/certs/digicert_global_root_g2.der"),
    include_bytes!("../../../assets/certs/globalsign_root_r3.der"),
    include_bytes!("../../../assets/certs/globalsign_root_r6.der"),
    include_bytes!("../../../assets/certs/gts_root_r1.der"),
    include_bytes!("../../../assets/certs/isrg_root_x1.der"),
    include_bytes!("../../../assets/certs/sectigo_public_server_auth_root_r46.der"),
    include_bytes!("../../../assets/certs/ssl_com_tls_rsa_root_2022.der"),
    include_bytes!("../../../assets/certs/usertrust_rsa_ca.der"),
    include_bytes!("../../../assets/certs/isrg_root_x2.der"),
    include_bytes!("../../../assets/certs/digicert_tls_ecc_p384_root_g5.der"),
    include_bytes!("../../../assets/certs/usertrust_ecc_certification_authority.der"),
    include_bytes!("../../../assets/certs/gts_root_r4.der"),
    include_bytes!("../../../assets/certs/ssl_com_tls_ecc_root_ca_2022.der"),
    include_bytes!("../../../assets/certs/sectigo_public_server_authentication_root_e46.der"),
    include_bytes!("../../../assets/certs/certum_ec_384_ca.der"),
    include_bytes!("../../../assets/certs/amazon_root_ca_4.der"),
    include_bytes!("../../../assets/certs/microsoft_ecc_root_certificate_authority_2017.der"),
    include_bytes!("../../../assets/certs/globalsign_ecc_root_ca_r4.der"),
    // Only the local-fixture QEMU proof build enables this feature; the
    // default kernel and every CI gate keep the 19 public anchors above.
    #[cfg(feature = "local-fixture-root")]
    include_bytes!("../../../build/local_fixture_root.der"),
];
