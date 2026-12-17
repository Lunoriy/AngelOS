# Browser

The native browser has three stages. B0 is a local reader with tabs, history,
bookmarks, find, a text renderer and `about:` pages. B1 is the security gate for
public web: HTTPS is fetched only after real certificate chain, host name and
validity checks succeed against a compiled trust store and a trusted clock.
B2 adds certificate revocation with OCSP (stapling plus best-effort HTTP
fetching), ChaCha20-Poly1305, the P-256 key exchange group and RSA-PSS
SHA-384/512 `CertificateVerify` support. Failure refuses the page; there is no
accept-all path and no plain-HTTP fallback. Ring-3 isolation of the network and
renderer, CSS and JavaScript stay in B3.

`TASK_QUEUE.md` calls this M7e, task `WP-22-BROWSER-1`.

## What the browser does

| Step | Code | State |
| --- | --- | --- |
| Browser window, tabs, chrome, address bar | `kernel/src/browser/{mod,chrome,local,address,render}.rs` | implemented, host-tested |
| Local `about:` pages, history, bookmarks, find | `kernel/src/browser/local.rs`, `user/browser/` | implemented, host-tested |
| URL, search and scheme decision | `kernel/src/browser/address.rs`, `local.rs` | implemented, host-tested |
| Public-key and signature verification | `kernel/src/browser/pk.rs` | implemented, vector- and fixture-tested |
| X.509 parser and path validation | `kernel/src/browser/x509.rs` | implemented, host-tested |
| Trust store | `kernel/src/browser/trust_store.rs`, `assets/certs/` | 9 compiled DER roots |
| TLS 1.3 client and `CertificateVerify` | `kernel/src/browser/tls.rs` | both SHA-256 suites and X25519/P-256 groups, host-tested |
| OCSP revocation | `kernel/src/browser/revocation.rs` | request/response DER, signature/CertID/time checks, stapling and best-effort fetch, host- and local-server-tested |
| DNS A, ARP next hop, TCP, HTTP `GET` | `kernel/src/browser/{netwire,tcp,http}.rs` | implemented, host-tested; QEMU proofs below |
| HTML to text, entities, wrapping | `kernel/src/browser/text.rs`, `web.rs` | implemented, host-tested |
| Trusted clock for certificate dates | `kernel/src/rtc.rs` (`clock`) | implemented, host-tested |
| CSS, layout engine, images, JavaScript | — | not implemented (B3) |

## Search and scheme policy

A line without a scheme that is not a host is a search query. The template is
HTTPS only:

```text
https://html.duckduckgo.com/html/?q=<percent-encoded query>
```

Plain `http://` URLs and every other non-HTTPS scheme are blocked immediately
with an error page before any packet is sent. A search that cannot be formed as
an HTTPS URL is refused in the same way. `about:` pages still resolve locally.

## HTTPS verification

`tls::Client::connect` sends a TLS 1.3 ClientHello with SHA-256 transcripts and
RDRAND for random bytes. It offers `TLS_AES_128_GCM_SHA256` and
`TLS_CHACHA20_POLY1305_SHA256`, the X25519 and P-256 key exchange groups (one
key share each), `status_request` for OCSP stapling, and the signature schemes
ECDSA P-256/SHA-256, RSA-PSS SHA-256/384/512 and Ed25519. The server picks one
suite and group; the client checks that both were offered and derives the
handshake keys for the selected suite. The certificate flight is validated
before any HTTP request is sent:

- The chain is parsed strictly from DER and must end at one of the compiled
  roots in `trust_store::ROOTS`. Leaf, intermediates and roots are checked for
  the expected role: BasicConstraints CA and path length, KeyUsage,
  ExtendedKeyUsage `serverAuth`, and unknown critical extensions are refused.
  The chain is limited to 10 certificates. The leaf's AuthorityInfoAccess
  `id-ad-ocsp` responder URLs are parsed for revocation checks.
- Each signature in the path is verified with the issuer's public key. Supported
  algorithms are RSA PKCS#1 v1.5 and RSA-PSS with SHA-256/384/512, ECDSA P-256
  with SHA-256/384/512, and Ed25519. SHA-1, P-384 and DSA are refused.
- The host name must match a SAN `dNSName` entry (or an IPv4 SAN for an IPv4
  literal): exact match, or a wildcard only as the whole leftmost label
  (`*.example.com` matches `www.example.com`, not `a.b.example.com` or
  `example.com`). CN alone is never accepted.
- `notBefore`/`notAfter` are checked against the trusted UTC clock. When
  `clock::trusted_now()` is `None`, the client returns `ClockUntrusted` before it
  sends a ClientHello.
- The server's `CertificateVerify` signature is verified with the validated
  leaf public key and one of the offered schemes (ECDSA P-256/SHA-256, RSA-PSS
  SHA-256/384/512, Ed25519). Finished is checked against the handshake
  transcript.

The trust store is a fixed list built into the kernel, not a pin table: DigiCert
Global Root G2, Amazon Root CA 1, GlobalSign R3 and R6, GTS Root R1, ISRG Root
X1, Sectigo R46, SSL.com RSA 2022 and USERTrust RSA. B2 keeps the same 9 root
anchors and adds none. A host outside this store, or a chain with an unsupported
key or signature, is refused.

## OCSP revocation policy

The browser uses OCSP only; it does not fetch CRLs. The request builder creates
a DER `OCSPRequest` with the issuer name hash, issuer public-key hash and leaf
serial, for SHA-1 or SHA-256 CertID. Verification checks a `BasicOCSPResponse`
signature over the DER `tbsResponseData` first against the validated issuer
public key, then against a delegated responder certificate embedded in the
response when that certificate is issued directly by the issuer, is currently
valid, has ExtendedKeyUsage `id-kp-OCSPSigning`, and permits `digitalSignature`
in KeyUsage. The CertID must match the leaf and issuer; `producedAt`,
`thisUpdate` and `nextUpdate` must be within 300 s of the trusted clock. A
response without `nextUpdate` is accepted for at most 24 hours.

- **Stapled OCSP (`status_request`) is enforced.** A valid stapled `good`
  response is accepted, `unknown` is a soft-fail and logged, `revoked` refuses
  the page, and a malformed, stale, badly signed or CertID-mismatched staple
  refuses the page.
- **Fetching the leaf's OCSP URL is best-effort soft-fail.** Without a staple,
  `web.rs` tries the first `http://` OCSP URL once (HTTPS OCSP URLs are not
  fetched in B2). An authentic `revoked` answer refuses the page; `good` is
  logged; no URL, an `https://` URL, a timeout, a connection or HTTP error and an
  unverifiable response are logged as `[web ] OCSP SOFT-FAIL` and the page
  proceeds. Normal public HTTPS therefore stays usable when revocation data is
  unavailable.

Not implemented: CRL fetching, Certificate Transparency, session resumption,
0-RTT, client certificates, HelloRetryRequest, P-384/DSA keys and ECDSA chains
rooted outside the 9 anchors. Several public ECDSA sites whose chains use
P-384 intermediates or ECDSA-only roots (for example GTS Root R4, USERTrust
ECC, ISRG Root X2 and SSL.com ECC) are refused with `UnsupportedAlgorithm`;
chains rooted in the compiled anchors work. TLS is a single-connection client;
it is not a general-purpose TLS library.

## Fetch path

`web::fetch` runs one bounded request over the kernel network stack:

1. Checks the URL is `https://` and the clock is trusted.
2. Resolves the host with the kernel DNS cache (`netwire::resolve`).
3. Resolves the next hop (peer on the local subnet, otherwise the gateway) over
   ARP and opens TCP to the peer.
4. Runs the TLS handshake with the trust store and trusted time, including
   stapled OCSP validation.
5. Logs the revocation result: a staple logs `OCSP stapled good` or
   `OCSP SOFT-FAIL`; without a staple it runs the bounded best-effort OCSP fetch
   described above (2500 ms; 750 ms for the OCSP next-hop ARP) before deciding
   whether to continue.
6. Sends `GET <path> HTTP/1.0` with `Host`, `Connection: close`, reads the
   response up to 576 KiB, and accepts only a 2xx textual response.
7. Extracts the HTML title and converts HTML to plain text, bounded to 16 KiB
   and wrapped at 72 characters.

Budgets are 1500 ms for ARP, 750 ms for OCSP next-hop ARP, 2500 ms for an OCSP
fetch and 10 s for the whole TCP + TLS + HTTP transfer; SYN is retried every
500 ms. A failure returns a sentence shown on the error page and logged on
serial as `[web ] HTTPS REFUSED <url> | <detail>`. A success logs
`[web ] HTTPS OK <url> | <status> | <content-type> | <bytes>`.

The fetch still runs synchronously in the browser session on the kernel side.
Moving untrusted network and rendering into ring-3 processes is B3.

## Failure pages

| Condition | Error shown |
| --- | --- |
| Plain HTTP or other scheme | `HTTPS required` / `Unsupported address` |
| Clock untrusted | `TLS: refusing HTTPS because the system clock is not trusted ...` |
| No NIC, DNS or ARP failure | `Fetch failed`, with the DNS/ARP detail |
| TCP failure | `Fetch failed`: `TCP: no answer to the TCP handshake` / reset / timeout |
| Certificate chain, host, EKU or date | `Secure connection failed`: `TLS: ...` from the verifier |
| Revoked certificate (stapled or fetched OCSP) | `Secure connection failed`: `TLS: the server certificate has been revoked (OCSP)` |
| Malformed, stale or badly signed stapled OCSP | `Secure connection failed`: TLS/OCSP error |
| `CertificateVerify` or Finished failure | `Secure connection failed`: TLS error |
| Non-2xx, non-text or malformed HTTP | `Fetch failed`, with status or media type |

Every error page is local, names the URL and the detail, and offers Retry, Back
and Details. Retry keeps an immediately blocked address on its error page; it
never falls back to HTTP. `tests/browser_local.rs` also checks that a stale fetch
generation cannot overwrite a newer navigation.

## Keys

| Context | Key | Effect |
| --- | --- | --- |
| Browser | Ctrl+L | focus the address bar |
| Browser | Ctrl+T / Ctrl+W / Ctrl+Shift+T | new, close, reopen tab |
| Browser | Ctrl+N / Ctrl+Shift+N | new normal / private window |
| Browser | Ctrl+R / F5 | reload; on a remote page re-fetch with the same checks |
| Browser | Ctrl+H / Ctrl+D / Ctrl+J | history, bookmark, downloads |
| Browser | Tab / Shift+Tab | cycle tabs |
| Address | printable ASCII, Backspace, Enter | edit and submit |
| Page | `j`, `k`, Space, `g`, `G` | scroll |
| Page | `b`, `f` | back, forward |
| Page | Ctrl+W | close the last tab and leave the browser |

## Tests and QEMU proof

`scripts/test-browser.sh` compiles the host suites with `rustc --edition 2021
--test`:

- `tests/browser.rs` — address, session, render, HTTP, TCP and checksum tests.
- `tests/browser_local.rs` — local pages, chrome, remote pending/ready/failed
  flows, blocked schemes, certificate refusal display and stale replies.
- `tests/tls13.rs` — recorded TLS 1.3 session, key schedule, CertificateVerify,
  clock refusal, trust-store parsing, certificate rejection cases, SHA-1 and
  ChaCha20-Poly1305 published vectors, and an OpenSSL P-256 ECDH vector.
- `tests/revocation.rs` — OCSP request DER against OpenSSL, direct/delegated/
  SHA-256/byKey responses, good/revoked/unknown/stale status, tampered
  signatures and unauthorized responders, URL/HTTP request policy, and local
  `openssl s_server` cases: ChaCha20-Poly1305 + P-256 and AES-128-GCM + X25519
  with a good staple, revoked, expired, stale and unknown staples.
- `tests/x509.rs` — RSA, ECDSA P-256 and Ed25519 chains; wrong host, wildcard
  rules, expired and not-yet-valid, self-signed and untrusted roots, broken
  chains, tampered signatures, EKU and BasicConstraints, compiled roots.
- `tests/rtc.rs` — clock conversion, leap rules, trusted range and tick layer.

The B2 QEMU proof booted the release image with an Intel e1000 and QEMU
user-mode networking, logged in, ran `browser`, and loaded
`https://html.duckduckgo.com/html/?q=angelos`: the handshake verified the chain
and stapled OCSP, logging `[web ] OCSP stapled good`, then
`[web ] HTTPS OK ... | 202 Accepted | text/html | 15020 B`. A second navigation
to a controlled local TLS 1.3 server with a self-signed leaf certificate for
`10.0.2.2` was refused with `TLS: the certificate is self-signed and not
trusted`. Real framebuffer frames from that run:

![Verified HTTPS page with stapled OCSP](../images/browser-b2-https-ok.png)

![Self-signed certificate refused](../images/browser-b2-refused.png)

B1 frames are kept as `browser-https-ok.png` and `browser-https-refused.png`.

## See also

- [Documentation index](../README.md)
- [The wall clock](time.md)
- [Network](net.md)
- [Graphics](graphics.md)
