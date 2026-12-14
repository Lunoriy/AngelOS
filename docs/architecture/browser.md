# Browser

Stage 1 of the OS's own browser: one window, one address bar, one `GET` and a
page of plain text. Stage 2 adds HTTPS on top of it: a small TLS 1.3 client that
accepts only a pinned leaf certificate. This page says what works, what does not,
and why. It is written from the code in `kernel/src/browser/` and from requests
that were made while the branch was open.

`TASK_QUEUE.md` calls this M7e, task `WP-22-BROWSER-1`.

## What stage 1 does

| Step | Code | State |
| --- | --- | --- |
| Window on the framebuffer | `kernel/src/browser/mod.rs` | implemented |
| Window geometry, font lookup | `kernel/src/browser/render.rs` | implemented, host-tested |
| Address bar state machine | `kernel/src/browser/address.rs`, `session.rs` | implemented, host-tested |
| URL versus search decision | `kernel/src/browser/address.rs` | implemented, host-tested |
| Plain-text `GET` over TCP | `kernel/src/browser/netwire.rs`, `tcp.rs` | implemented, not run on hardware |
| DNS A query over UDP | `kernel/src/browser/dns.rs`, `netwire.rs` | implemented, message format host-tested |
| HTTP response parsing | `kernel/src/browser/http.rs` | implemented, host-tested |
| HTML to text, entities, wrapping | `kernel/src/browser/text.rs` | implemented, host-tested |
| Scrolling | `kernel/src/browser/session.rs` | implemented, host-tested |
| SHA-256, HMAC, HKDF, AES-128-GCM, X25519 | `kernel/src/browser/crypto.rs` | implemented, vector-tested |
| TLS 1.3 client, pinned certificates | `kernel/src/browser/tls.rs` | implemented, replayed against a recorded session |
| CSS, layout engine, images, JavaScript | — | not implemented |

The window is a title row with the current URL, an address row, a status row and
a scrolling block of text lines. The font is the one the boot splash already
carries, `assets/font/angel-13x15.fnt`; there is no second font and no font
engine.

## The search URL

A line that is not a URL is a phrase and goes to DuckDuckGo. The template is
fixed:

```text
http://html.duckduckgo.com/html/?q=<percent-encoded query>
```

The encode rules are the ones a query string needs: `A-Z a-z 0-9 - _ . ~` pass
through, a space becomes `+`, and every other byte becomes `%XX` over UTF-8.
`address::SEARCH_TEMPLATE` holds the prefix, and `tests/browser.rs` asserts the
assembled URL exactly, so the template cannot drift away from this page without
a failing test.

## What DuckDuckGo answers over plain HTTP

It redirects. Measured on 2026-12-14 with a plain `GET` from a host that has no
TLS in the path:

| Request | Answer |
| --- | --- |
| `http://duckduckgo.com/` | `301`, `Location: https://duckduckgo.com/` |
| `http://html.duckduckgo.com/html/?q=angelos` | `301`, `Location: https://html.duckduckgo.com/html/?q=angelos&redirected=1` |
| `http://duckduckgo.com/html/?q=angelos` | `301`, `Location: https://duckduckgo.com/html/?q=angelos&redirected=1` |
| `http://api.duckduckgo.com/?q=angelos&format=json` | `301`, `Location: https://api.duckduckgo.com/?q=angelos&format=json&redirected=1` |

So a search typed into the address bar reaches DuckDuckGo today and the answer
is a redirect to `https`. The window shows the status line, the `Location`
header and the redirect body; it does not follow redirects, because it has no
history and no redirect rule. Typing the `https://` address by hand does not
help either yet: `html.duckduckgo.com` is not in the pin table, so the TLS client
refuses it. The search works up to the redirect and stops there. It does not fake
a result page.

When a plain-HTTP host answers `200`, the body is shown as text.

## HTTPS and the TLS client

`kernel/src/browser/tls.rs` is a TLS 1.3 client written for this kernel, limited
to what one page needs:

| Part | Detail |
| --- | --- |
| Key exchange | X25519 (`crypto.rs`), one key share; no HelloRetryRequest |
| Cipher suite | `TLS_AES_128_GCM_SHA256` (0x1301) only |
| Hashes | SHA-256 for the transcript, HKDF-SHA256 for the key schedule |
| Handshake messages | ClientHello, ServerHello, EncryptedExtensions, Certificate, CertificateVerify (parsed, not verified), Finished (verified), both ways |
| Records | AES-128-GCM, sequence numbers reset per epoch, alerts read, close_notify closes the page |
| Randomness | RDRAND; when it fails the connection is refused, never faked |
| Extensions | `server_name`, `supported_versions`, `supported_groups`, `key_share`, `signature_algorithms` |

The certificate check is pinning, and only pinning:

- `tls::PINS` holds one entry per host: the host name and the SHA-256 of the
  **whole leaf certificate** in DER, exactly as the server sends it.
- `verify_certificate` compares the leaf with the pin for the requested host. A
  host without a pin is `NoPin`; a different certificate is
  `CertificateRejected`. Both fail closed: no request is sent and no page is
  shown.
- The server's Finished MAC is checked against the transcript, so the pinned
  certificate belongs to the handshake that actually happened.
- The list is short and deliberately incomplete. It is not a trust store.

What is not checked, and what that costs:

| Missing | Consequence |
| --- | --- |
| Certificate chain, CA signatures | Only the exact pinned leaf is accepted; a renewed certificate needs a new pin |
| `CertificateVerify` signature | The handshake is authenticated by the pin and the Finished MAC. Checking the signature without a chain would prove only that the peer holds the key of the certificate it sent. |
| Validity dates | There is no reliable clock in the kernel, so `notAfter` is documentation, not a check |
| Revocation | No OCSP, no CRLs |
| SNI for several names on one host | One name per connection: the one in the address bar |
| Session resumption, 0-RTT, client certificates | Not implemented |

The pin table has one entry: `example.com`, taken from the certificate that the
server presented on 2026-12-14 (subject `CN=example.com`, `notAfter` 2027-02-22). The
fingerprint and the date are in `tls.rs`. To add a host, hash its leaf DER with
SHA-256 and add a `Pin::from_hex` line; `tests/tls13.rs` fails if the table is
empty, if an entry is not 32 bytes, or if the first entry stops being
`example.com`.

Because the table is incomplete, most `https://` addresses are refused with
`TLS: no pinned certificate for this host, so nothing is trusted`. That is the
intended result for a stage that cannot check a chain: refuse, do not accept.

## Missing pieces, and what each one is

- **No compositor.** `feat/compositor` owns surfaces, damage rectangles and
  window stacking; it is not merged into `main`. This stage paints one window
  straight into the GOP framebuffer with volatile stores, and repaints the whole
  window on every change. When the compositor lands, `paint()` becomes a surface
  fill and the damage path replaces the full repaint. Nothing above it changes.
- **No TCP in the kernel stack.** `kernel/src/net/` has Ethernet, ARP, IPv4 and
  ICMP only. `feat/net-tcp` has TCP, UDP, a socket layer and a file-descriptor
  path, but it is not merged, and its `net/mod.rs` differs from `main`'s. This
  stage carries a minimal client in `kernel/src/browser/tcp.rs` instead of
  copying that branch: the handshake, one request segment, in-order receive and
  FIN. It has no options, no retransmission queue, no SACK and no congestion
  control. When `feat/net-tcp` lands, `tcp.rs` and `netwire.rs` should be
  deleted and the browser should call the socket layer.
- **No resolver in the kernel.** `dns.rs` sends one A query over UDP to the QEMU
  user-mode resolver `10.0.2.3` and, failing that, to the configured gateway.
  `/etc/network.conf` has no resolver key yet, so a machine with a resolver on a
  different address needs this file edited.
- **Pinned certificates, not a trust store.** The HTTPS section above says what
  that costs: one pin per host, no renewal, no expiry check, no revocation, and
  a hand-written list that has to be maintained.
- **No layout, no CSS, no images, no JavaScript.** The body is stripped to text
  and wrapped at the window width. There are no fonts per element, no inline
  formatting, no tables and no cursor for links.
- **No cache, no cookies, no history, no redirect following.** One request, one
  answer.
- **ASCII in the address bar.** The keyboard driver produces ASCII bytes, and
  the bar accepts `0x20..=0x7E`. Non-ASCII text can arrive in a page body but
  cannot be typed into the bar.

## Keys

| Mode | Key | Effect |
| --- | --- | --- |
| Address | printable ASCII | append to the line |
| Address | Backspace, Delete | delete the last character |
| Address | Enter | resolve and fetch |
| Address | Escape | clear the line |
| Page | `j`, `k` | scroll one line |
| Page | Space | scroll one page |
| Page | `g`, `G` | first and last screenful |
| Page | Enter, `/` | back to the address bar |
| Page | `q`, Escape | leave the browser |

The bytes come from `input::try_read()`, the same driver the shell uses. There
is no second key table in this module.

## Failures the window shows

Every failure is a sentence in the status row and a short explanation in the
body. None of them hangs, and none of them shows an empty page:

| Condition | Line |
| --- | --- |
| NIC not up | `no network` |
| No A record | `DNS: 'host' has no A record`, `refused (rcode N)` |
| No ARP answer | `no answer on the link` |
| No SYN-ACK | `fetch failed`: no SYN-ACK within 6000 ms |
| RST | `fetch failed`: the peer closed with RST |
| Not HTTP | `not an HTTP answer`, with the first line of what did arrive |
| 3xx to https | the status line, the `Location`, and that redirects are not followed |
| `https` host not pinned | `fetch failed`: `TLS: no pinned certificate for this host` |
| Certificate does not match | `fetch failed`: `TLS: the certificate does not match the pin` |
| Handshake or record failure | `fetch failed`, with the TLS sentence for that error |
| No RDRAND | `fetch failed`: the CPU refused random bytes, so nothing was sent |
| Non-200 | the status line and the body, as text |
| Non-text body | `not text`, with the Content-Type and the byte count |

## Budgets

One page transfer is bounded at 6000 ms, DNS at 2000 ms and ARP at 1500 ms. A
SYN that earns no answer is sent again every 500 ms inside that budget. The
response buffer stops at 576 KiB and the text shown at 512 KiB, so a hostile
peer cannot drain the heap.

## Tests

`tests/browser.rs` compiles the same sources into a host binary and runs them
with `rustc --edition 2021 --test`. `scripts/test.sh` runs that binary before
the boot test. The scripted peer in the test file answers a real handshake with
real segments and real checksums, so the client is exercised without a network.

`tests/tls13.rs` runs the TLS client against bytes, not against a network:

- a TLS 1.3 session recorded from OpenSSL 3.0.13 over loopback, replayed
  byte-for-byte (`tests/tls13_vectors.rs`). The client parses the ServerHello,
  derives the handshake keys, verifies the server's Finished, decrypts the
  certificate, accepts the pinned leaf, sends its own Finished and decrypts the
  response. Every byte of that exchange came from a real server. No test claims
  a network run that did not happen.
- the RFC 8448 key schedule, `expand_label` vectors and encrypted server flight.
- certificate rejection: no pin, wrong pin, truncated chain, oversized
  certificate.
- parser and record refusals: wrong version, unoffered suite, missing key share,
  HelloRetryRequest, bad tag, truncated record, out-of-order handshake, alert.

The kernel build and the boot path are not covered by these tests: the host
tests compile `crypto.rs`, `tls.rs`, `address.rs` and `tcp.rs` with `rustc`, and
nothing in this branch was run on a machine with a NIC.

In the kernel, `browser::self_test()` runs on every boot and prints
`[web ] self-test  N checks, 0 failures: PASS`, in the same style as the other
subsystems.

## How to run it

```sh
cargo build -p angelos-kernel --features browser-autostart
```

The session starts after the network bring-up and before the shell, and `q` on a
page returns to the boot path. Without the feature the browser compiles, runs
its self-test and is not opened: the shell keeps the console.

## See also

- [Documentation index](../README.md)
- [Network](net.md)
- [Graphics](graphics.md)
- [Design direction](../design/visual-direction.md)
