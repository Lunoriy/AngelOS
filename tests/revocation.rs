//! Host tests for browser B2: OCSP requests/responses, stapling and TLS
//! cipher/curve coverage. Local server cases use the system `openssl s_server`
//! to exercise a revoked, expired, stale, unknown and good stapled certificate.

extern crate alloc;
#[path = "../kernel/src/pkg_sig.rs"]
mod pkg_sig;
#[path = "../kernel/src/browser/crypto.rs"]
mod crypto;
#[path = "../kernel/src/browser/pk.rs"]
mod pk;
#[path = "../kernel/src/browser/x509.rs"]
mod x509;
#[path = "../kernel/src/browser/revocation.rs"]
mod revocation;
#[path = "../kernel/src/browser/tls.rs"]
mod tls;

use revocation::{CertIdHash, RevocationError, RevocationStatus};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const ROOT: &[u8] = include_bytes!("certs/root_ocsp.der");
const INT: &[u8] = include_bytes!("certs/intermediate_ocsp.der");
const LEAF_GOOD: &[u8] = include_bytes!("certs/leaf_valid_ocsp.der");
const LEAF_REVOKED: &[u8] = include_bytes!("certs/leaf_revoked_ocsp.der");
const LEAF_EXPIRED: &[u8] = include_bytes!("certs/leaf_expired_ocsp.der");
const LEAF_UNKNOWN: &[u8] = include_bytes!("certs/leaf_unknown_ocsp.der");
const ROOT_CRL: &[u8] = include_bytes!("certs/root_crl.der");
const LEAF_CRL_GOOD: &[u8] = include_bytes!("certs/leaf_crl_good.der");
const LEAF_CRL_REVOKED: &[u8] = include_bytes!("certs/leaf_crl_revoked.der");
const CRL_GOOD: &[u8] = include_bytes!("certs/crl_good.der");
const CRL_STALE: &[u8] = include_bytes!("certs/crl_stale.der");
const ROOT_P384: &[u8] = include_bytes!("certs/root_p384.der");
const INT_P384: &[u8] = include_bytes!("certs/int_p384.der");
const LEAF_P384: &[u8] = include_bytes!("certs/leaf_p384.der");

// 2027-01-15 08:00:00 UTC, inside the generated fixture validity window.
const NOW: i64 = 1_800_000_000;

fn verified(leaf: &[u8]) -> x509::VerifiedServer {
    x509::verify_server_chain(&[leaf, INT], &[ROOT], "localhost", NOW).expect("fixture chain verifies")
}

fn verified_crl(leaf: &[u8]) -> x509::VerifiedServer {
    x509::verify_server_chain(&[leaf], &[ROOT_CRL], "localhost", NOW)
        .expect("CRL fixture chain verifies")
}

#[test]
fn ocsp_request_matches_openssl_for_sha1_and_sha256() {
    let server = verified(LEAF_GOOD);
    assert_eq!(server.ocsp_urls, vec!["http://127.0.0.1:8888/ocsp".to_string()]);
    let sha1 = revocation::build_ocsp_request(&server, CertIdHash::Sha1);
    assert_eq!(&sha1[..], &include_bytes!("certs/ocsp_req_sha1_plain.der")[..]);
    let sha256 = revocation::build_ocsp_request(&server, CertIdHash::Sha256);
    assert_eq!(&sha256[..], &include_bytes!("certs/ocsp_req_sha256_plain.der")[..]);
}

#[test]
fn ocsp_good_responses_verify_direct_delegated_sha256_and_bykey() {
    let server = verified(LEAF_GOOD);
    for file in [
        &include_bytes!("certs/ocsp_good.der")[..],
        &include_bytes!("certs/ocsp_good_delegated.der")[..],
        &include_bytes!("certs/ocsp_good_sha256.der")[..],
        &include_bytes!("certs/ocsp_good_bykey.der")[..],
    ] {
        assert_eq!(
            revocation::verify_ocsp_response(file, &server, NOW),
            Ok(RevocationStatus::Good)
        );
    }
    // A valid response for leaf_valid must not satisfy leaf_revoked's CertID.
    let revoked_server = verified(LEAF_REVOKED);
    assert_eq!(
        revocation::verify_ocsp_response(
            include_bytes!("certs/ocsp_good.der"),
            &revoked_server,
            NOW
        ),
        Err(RevocationError::CertIdMismatch)
    );
    // The delegated responder certificate is authorized only by its issuer.
    let responder = include_bytes!("certs/ocsp_responder.der");
    assert!(x509::verify_ocsp_responder(responder, INT, NOW).is_ok());
    assert_eq!(
        x509::verify_ocsp_responder(responder, ROOT, NOW).err(),
        Some(x509::VerifyError::OcspResponderUnauthorized)
    );
}

#[test]
fn ocsp_revoked_unknown_and_stale_responses_are_classified() {
    let revoked_server = verified(LEAF_REVOKED);
    match revocation::verify_ocsp_response(
        include_bytes!("certs/ocsp_revoked.der"),
        &revoked_server,
        NOW,
    ) {
        Ok(RevocationStatus::Revoked {
            revocation_time,
            reason,
        }) => {
            assert!(revocation_time > 1_700_000_000 && revocation_time <= NOW);
            let _ = reason;
        }
        other => panic!("revoked response was {:?}", other),
    }

    let unknown_server = verified(LEAF_UNKNOWN);
    assert_eq!(
        revocation::verify_ocsp_response(
            include_bytes!("certs/ocsp_unknown.der"),
            &unknown_server,
            NOW
        ),
        Ok(RevocationStatus::Unknown)
    );

    let good_server = verified(LEAF_GOOD);
    assert_eq!(
        revocation::verify_ocsp_response(
            include_bytes!("certs/ocsp_stale.der"),
            &good_server,
            NOW
        ),
        Err(RevocationError::Stale)
    );
    // Also stale once the long-lived response's nextUpdate has passed.
    assert_eq!(
        revocation::verify_ocsp_response(
            include_bytes!("certs/ocsp_good.der"),
            &good_server,
            2_300_000_000
        ),
        Err(RevocationError::Stale)
    );
    // No response is trusted without a sane trusted clock.
    assert_eq!(
        revocation::verify_ocsp_response(include_bytes!("certs/ocsp_good.der"), &good_server, 0),
        Err(RevocationError::MalformedResponse)
    );
}

#[test]
fn ocsp_response_refuses_tampering_unauthorized_signers_and_malformed_input() {
    let server = verified(LEAF_GOOD);
    let good = include_bytes!("certs/ocsp_good.der");
    let mut tampered = good.to_vec();
    // The RSA signature BIT STRING starts at byte 295 in this fixture (the
    // certificate list follows it, so the last byte is not the signature).
    tampered[300] ^= 1;
    assert_eq!(
        revocation::verify_ocsp_response(&tampered, &server, NOW),
        Err(RevocationError::BadSignature)
    );

    assert_eq!(
        revocation::verify_ocsp_response(
            include_bytes!("certs/ocsp_unauthorized.der"),
            &server,
            NOW
        ),
        Err(RevocationError::ResponderUnauthorized)
    );

    // OCSPResponse with status = internalError (2) / tryLater (3).
    assert_eq!(
        revocation::verify_ocsp_response(&[0x30, 0x03, 0x0a, 0x01, 0x03], &server, NOW),
        Err(RevocationError::NonSuccess(3))
    );
    assert_eq!(
        revocation::verify_ocsp_response(&good[..good.len() / 2], &server, NOW),
        Err(RevocationError::MalformedResponse)
    );
    assert_eq!(
        revocation::verify_ocsp_response(&[], &server, NOW),
        Err(RevocationError::MalformedResponse)
    );
}

#[test]
fn ocsp_url_parser_and_http_request_cover_policy_edges() {
    let target = revocation::parse_ocsp_url("http://127.0.0.1:8888/ocsp").expect("valid URL");
    assert_eq!(target.host, "127.0.0.1");
    assert_eq!(target.port, 8888);
    assert_eq!(target.path, "/ocsp");
    let default_port = revocation::parse_ocsp_url("http://ocsp.example.test").expect("valid URL");
    assert_eq!(default_port.port, 80);
    assert_eq!(default_port.path, "/");
    let query = revocation::parse_ocsp_url("http://ocsp.example.test/ocsp?x=1").expect("valid URL");
    assert_eq!(query.path, "/ocsp?x=1");

    for bad in [
        "",
        "https://ocsp.example.test/ocsp",
        "ftp://ocsp.example.test/ocsp",
        "http://user@ocsp.example.test/ocsp",
        "http://ocsp.example.test:0/ocsp",
        "http://ocsp.example.test:70000/ocsp",
        "http://ocsp.example.test:abc/ocsp",
        "http:///ocsp",
        "http://bad host/ocsp",
        "http://ocsp.example.test/bad path",
    ] {
        assert!(revocation::parse_ocsp_url(bad).is_err(), "{} must be refused", bad);
    }

    let request_der = include_bytes!("certs/ocsp_req_sha1_plain.der");
    let http = revocation::ocsp_http_request(&target, request_der);
    let head_end = http
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("header end");
    let head = String::from_utf8(http[..head_end].to_vec()).expect("ASCII header");
    assert!(head.starts_with("POST /ocsp HTTP/1.0\r\n"));
    assert!(head.contains("Host: 127.0.0.1:8888\r\n"));
    assert!(head.contains("Content-Type: application/ocsp-request\r\n"));
    assert!(head.contains("Accept: application/ocsp-response\r\n"));
    assert!(head.contains(&format!("Content-Length: {}\r\n", request_der.len())));
    assert_eq!(&http[head_end + 4..], request_der);
}

#[test]
fn crl_distribution_point_is_parsed_and_revocation_is_verified() {
    let good = verified_crl(LEAF_CRL_GOOD);
    assert!(good.ocsp_urls.is_empty());
    assert_eq!(good.crl_urls, vec!["http://127.0.0.1:8889/test.crl".to_string()]);
    assert_eq!(
        revocation::verify_crl_response(CRL_GOOD, &good, NOW),
        Ok(RevocationStatus::Good)
    );

    let revoked = verified_crl(LEAF_CRL_REVOKED);
    match revocation::verify_crl_response(CRL_GOOD, &revoked, NOW) {
        Ok(RevocationStatus::Revoked {
            revocation_time,
            reason,
        }) => {
            assert!(revocation_time > 1_700_000_000 && revocation_time <= NOW);
            assert_eq!(reason, Some(1));
        }
        other => panic!("CRL revoked response was {:?}", other),
    }
    assert_eq!(
        revocation::verify_crl_response(CRL_STALE, &good, NOW),
        Err(revocation::CrlError::Stale)
    );
    assert_eq!(
        revocation::verify_crl_response(CRL_GOOD, &good, 0),
        Err(revocation::CrlError::MalformedCrl)
    );

    // The CRL is issued by the CRL root, not by the P-384 chain issuer.
    let p384 = x509::verify_server_chain(&[LEAF_P384, INT_P384], &[ROOT_P384], "localhost", NOW)
        .expect("P-384 chain verifies");
    assert!(p384.crl_urls.is_empty());
    assert_eq!(
        revocation::verify_crl_response(CRL_GOOD, &p384, NOW),
        Err(revocation::CrlError::IssuerMismatch)
    );

    // Tampering with the signature byte must be BadSignature, never Good.
    let mut tampered = CRL_GOOD.to_vec();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    assert_eq!(
        revocation::verify_crl_response(&tampered, &good, NOW),
        Err(revocation::CrlError::BadSignature)
    );
    assert_eq!(
        revocation::verify_crl_response(&CRL_GOOD[..CRL_GOOD.len() / 2], &good, NOW),
        Err(revocation::CrlError::MalformedCrl)
    );
    assert_eq!(
        revocation::verify_crl_response(&[], &good, NOW),
        Err(revocation::CrlError::MalformedCrl)
    );
}

#[test]
fn crl_url_parser_and_http_request_cover_policy_edges() {
    let target = revocation::parse_crl_url("http://127.0.0.1:8889/test.crl").expect("valid CRL URL");
    assert_eq!(target.host, "127.0.0.1");
    assert_eq!(target.port, 8889);
    assert_eq!(target.path, "/test.crl");
    let request = revocation::crl_http_request(&target);
    let text = String::from_utf8(request).expect("ASCII CRL request");
    assert!(text.starts_with("GET /test.crl HTTP/1.0\r\n"));
    assert!(text.contains("Host: 127.0.0.1:8889\r\n"));
    assert!(text.contains("Connection: close\r\n"));
    for bad in [
        "",
        "https://crl.example.test/test.crl",
        "ldap://crl.example.test/test.crl",
        "http://user@crl.example.test/test.crl",
        "http://crl.example.test:0/test.crl",
        "http://crl.example.test:70000/test.crl",
        "http://bad host/test.crl",
    ] {
        assert!(revocation::parse_crl_url(bad).is_err(), "{} must be refused", bad);
    }
}

// ---------------------------------------------------------------------------
// Local OpenSSL s_server cases.
// ---------------------------------------------------------------------------

struct TcpTransport {
    stream: TcpStream,
}

impl TcpTransport {
    fn connect(port: u16) -> TcpTransport {
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to s_server");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        TcpTransport { stream }
    }
}

impl tls::Transport for TcpTransport {
    fn send(&mut self, bytes: &[u8]) -> bool {
        self.stream.write_all(bytes).is_ok()
    }

    fn receive(&mut self) -> Option<Vec<u8>> {
        let mut buffer = [0u8; 16384];
        match self.stream.read(&mut buffer) {
            Ok(0) | Err(_) => None,
            Ok(count) => Some(buffer[..count].to_vec()),
        }
    }
}

struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_server(
    cert: &str,
    status_file: Option<&str>,
    ciphersuite: &str,
    group: &str,
) -> Server {
    start_server_with(
        cert,
        "tests/certs/server_ocsp.key",
        "tests/certs/intermediate_ocsp.pem",
        status_file,
        ciphersuite,
        group,
    )
}

/// Start `openssl s_server` on a port chosen by the operating system. With
/// `-accept 127.0.0.1:0` OpenSSL binds the port itself and prints the actual
/// address as `ACCEPT 127.0.0.1:<port>` on stdout, so no other process can
/// claim the port between reserving it and the server binding it. The first
/// connection is a readiness probe; it is closed immediately and s_server
/// keeps accepting more connections.
fn start_server_with(
    cert: &str,
    key: &str,
    chain: &str,
    status_file: Option<&str>,
    ciphersuite: &str,
    group: &str,
) -> Server {
    let mut last_error = String::from("no attempt");
    for _attempt in 0..3 {
        let mut command = Command::new("openssl");
        command
            .arg("s_server")
            .arg("-accept")
            .arg("127.0.0.1:0")
            .arg("-cert")
            .arg(cert)
            .arg("-key")
            .arg(key)
            .arg("-cert_chain")
            .arg(chain)
            .arg("-www")
            .arg("-tls1_3")
            .arg("-ciphersuites")
            .arg(ciphersuite)
            .arg("-groups")
            .arg(group)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(file) = status_file {
            command.arg("-status_file").arg(file);
        }
        let mut child = command.spawn().expect("start openssl s_server");
        let stdout = child.stdout.take().expect("s_server stdout");
        let (port_tx, port_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let mut sent = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if !sent {
                            if let Some(address) = line.trim().strip_prefix("ACCEPT ") {
                                if let Some(port) = address
                                    .rsplit_once(':')
                                    .and_then(|(_, port)| port.parse::<u16>().ok())
                                {
                                    sent = port_tx.send(Some(port)).is_ok();
                                }
                            }
                        }
                        // Keep draining stdout so the server never blocks on a
                        // full pipe after the readiness line.
                    }
                }
            }
            if !sent {
                let _ = port_tx.send(None);
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let port = match port_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Some(port)) => port,
            other => {
                last_error = match other {
                    Ok(None) => "s_server exited before reporting its port".to_string(),
                    Err(_) => "s_server did not report its port in time".to_string(),
                    Ok(Some(_)) => unreachable!(),
                };
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
        };
        let address: SocketAddr = ([127, 0, 0, 1], port).into();
        let mut delay = Duration::from_millis(10);
        let ready = loop {
            if let Ok(Some(_)) = child.try_wait() {
                break Err("s_server exited while waiting for readiness".to_string());
            }
            match TcpStream::connect_timeout(&address, Duration::from_millis(100)) {
                Ok(_probe) => break Ok(()),
                Err(error) => {
                    if Instant::now() >= deadline {
                        break Err(format!("s_server did not accept on {}: {}", address, error));
                    }
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_millis(50));
                }
            }
        };
        if ready.is_ok() {
            // The probe succeeded; confirm the child is still alive before the
            // caller connects for real.
            if let Ok(None) = child.try_wait() {
                return Server { child, port };
            }
        }
        last_error = ready.err().unwrap_or_else(|| "s_server exited after readiness".to_string());
        let _ = child.kill();
        let _ = child.wait();
    }
    panic!("openssl s_server did not start: {}", last_error);
}

fn client_connect(port: u16) -> (tls::Client, Result<(), tls::TlsError>) {
    let mut client = tls::Client::new("localhost", [21u8; 32], [7u8; 32]);
    let mut transport = TcpTransport::connect(port);
    let result = client.connect(&mut transport, Some(NOW), &[ROOT]);
    (client, result)
}

#[test]
fn local_tls_p384_server_chain_loads_a_page() {
    let server = start_server_with(
        "tests/certs/leaf_p384.pem",
        "tests/certs/server_p384.key",
        "tests/certs/intermediate_p384.pem",
        None,
        "TLS_CHACHA20_POLY1305_SHA256",
        "X25519",
    );
    let mut client = tls::Client::new("localhost", [21u8; 32], [7u8; 32]);
    let mut transport = TcpTransport::connect(server.port);
    client
        .connect(&mut transport, Some(NOW), &[ROOT_P384])
        .expect("P-384 chain and CertificateVerify handshake");
    let response = client
        .get(
            &mut transport,
            "/",
            &|bytes| bytes.windows(4).any(|window| window == b"\r\n\r\n"),
            16384,
        )
        .expect("HTTP response over P-384 server connection");
    assert!(response.starts_with(b"HTTP/1.0 200"));
}

#[test]
fn local_tls_cha_cha_p256_with_good_stapled_ocsp_loads_a_page() {
    let server = start_server(
        "tests/certs/leaf_valid_ocsp.pem",
        Some("tests/certs/ocsp_good.der"),
        "TLS_CHACHA20_POLY1305_SHA256",
        "P-256",
    );
    let mut client = tls::Client::new("localhost", [21u8; 32], [7u8; 32]);
    let mut transport = TcpTransport::connect(server.port);
    client
        .connect(&mut transport, Some(NOW), &[ROOT])
        .expect("ChaCha20-Poly1305 + P-256 handshake with good staple");
    assert_eq!(client.revocation_outcome(), tls::RevocationOutcome::StapleGood);
    let response = client
        .get(
            &mut transport,
            "/",
            &|bytes| bytes.windows(4).any(|window| window == b"\r\n\r\n"),
            16384,
        )
        .expect("HTTP response over ChaCha20-Poly1305");
    assert!(response.starts_with(b"HTTP/1.0 200"), "response: {:?}", String::from_utf8_lossy(&response[..response.len().min(80)]));
}

#[test]
fn local_tls_aes_gcm_x25519_with_good_stapled_ocsp_loads_a_page() {
    let server = start_server(
        "tests/certs/leaf_valid_ocsp.pem",
        Some("tests/certs/ocsp_good.der"),
        "TLS_AES_128_GCM_SHA256",
        "X25519",
    );
    let mut client = tls::Client::new("localhost", [21u8; 32], [7u8; 32]);
    let mut transport = TcpTransport::connect(server.port);
    client
        .connect(&mut transport, Some(NOW), &[ROOT])
        .expect("TLS_AES_128_GCM_SHA256 + X25519 handshake with good staple");
    assert_eq!(client.revocation_outcome(), tls::RevocationOutcome::StapleGood);
    let response = client
        .get(
            &mut transport,
            "/",
            &|bytes| bytes.windows(4).any(|window| window == b"\r\n\r\n"),
            16384,
        )
        .expect("HTTP response over AES-128-GCM");
    assert!(response.starts_with(b"HTTP/1.0 200"));
}

#[test]
fn local_tls_refuses_a_revoked_certificate_staple() {
    let server = start_server(
        "tests/certs/leaf_revoked_ocsp.pem",
        Some("tests/certs/ocsp_revoked.der"),
        "TLS_AES_128_GCM_SHA256",
        "X25519",
    );
    let (_, result) = client_connect(server.port);
    assert_eq!(result.err(), Some(tls::TlsError::CertificateRevoked));
}

#[test]
fn local_tls_refuses_an_expired_certificate() {
    let server = start_server(
        "tests/certs/leaf_expired_ocsp.pem",
        None,
        "TLS_AES_128_GCM_SHA256",
        "X25519",
    );
    let (_, result) = client_connect(server.port);
    assert_eq!(
        result.err(),
        Some(tls::TlsError::Certificate(x509::VerifyError::Expired))
    );
}

#[test]
fn local_tls_refuses_a_stale_staple_but_soft_fails_unknown() {
    let stale = start_server(
        "tests/certs/leaf_valid_ocsp.pem",
        Some("tests/certs/ocsp_stale.der"),
        "TLS_AES_128_GCM_SHA256",
        "X25519",
    );
    let (_, result) = client_connect(stale.port);
    assert_eq!(
        result.err(),
        Some(tls::TlsError::Revocation(RevocationError::Stale))
    );
    drop(stale);

    let unknown = start_server(
        "tests/certs/leaf_unknown_ocsp.pem",
        Some("tests/certs/ocsp_unknown.der"),
        "TLS_AES_128_GCM_SHA256",
        "X25519",
    );
    let (client, result) = client_connect(unknown.port);
    assert_eq!(result, Ok(()));
    assert_eq!(client.revocation_outcome(), tls::RevocationOutcome::StapleUnknown);
}
