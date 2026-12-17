# Browser

The native browser has three stages. B0 is a local reader with tabs, history,
bookmarks, find, a text renderer and `about:` pages. B1 is the security gate for
public web: HTTPS is fetched only after real certificate chain, host name and
validity checks succeed against a compiled trust store and a trusted clock.
B2 adds certificate revocation with OCSP (stapling plus best-effort HTTP
fetching), ChaCha20-Poly1305, the P-256 key exchange group and RSA-PSS
SHA-384/512 `CertificateVerify` support. B3 part 1 adds a CSS parser/cascade,
a block/inline layout engine and BMP/PNG image decoding, still in `no_std` Rust
with no external crates. B3 part 2 adds a small from-scratch JavaScript engine,
a DOM bridge for scripts, inline and HTTPS `src` scripts, click/focus/Enter
events and re-layout after DOM/style changes, with hard script budgets. B3
part 3 adds P-384 ECDSA keys/signatures, ECDSA trust anchors and CRL revocation
fallback, plus JavaScript classes and prototypes, more built-ins, `switch` and
`try`/`catch`, attribute selectors, `classList` and viewport size. Failure
refuses the page; there is no accept-all path and no plain-HTTP fallback.
Ring-3 isolation of the network and renderer remains for the next B3 part.

`TASK_QUEUE.md` calls this M7e, task `WP-22-BROWSER-1`.

## What the browser does

| Step | Code | State |
| --- | --- | --- |
| Browser window, tabs, chrome, address bar | `kernel/src/browser/{mod,chrome,local,address,render}.rs` | implemented, host-tested |
| Local `about:` pages, history, bookmarks, find | `kernel/src/browser/local.rs`, `user/browser/` | implemented, host-tested |
| URL, search and scheme decision | `kernel/src/browser/address.rs`, `local.rs` | implemented, host-tested |
| Public-key and signature verification | `kernel/src/browser/pk.rs` | implemented, vector- and fixture-tested |
| X.509 parser and path validation | `kernel/src/browser/x509.rs` | implemented, host-tested |
| Trust store | `kernel/src/browser/trust_store.rs`, `assets/certs/` | 19 compiled DER roots (RSA, P-256 and P-384 ECDSA) |
| TLS 1.3 client and `CertificateVerify` | `kernel/src/browser/tls.rs` | both SHA-256 suites, X25519/P-256 groups and RSA/ECDSA/Ed25519 signatures, host-tested |
| OCSP and CRL revocation | `kernel/src/browser/revocation.rs` | OCSP request/response DER and CRL fetch/verification, signature/CertID/time checks, stapling and best-effort fetch, host- and local-server-tested |
| DNS A, ARP next hop, TCP, HTTP `GET` | `kernel/src/browser/{netwire,tcp,http}.rs` | implemented, host-tested; QEMU proofs below |
| HTML to text, entities, wrapping | `kernel/src/browser/text.rs`, `web.rs` | implemented, host-tested; text fallback kept |
| HTML DOM, CSS parser/cascade, inline styles | `kernel/src/browser/{html,css}.rs` | implemented with tag/class/id/attribute and descendant selectors, host-tested |
| Block/inline layout, lists, tables, images | `kernel/src/browser/layout.rs` | implemented, host-tested; QEMU proof below |
| BMP/PNG decoding and zlib inflate | `kernel/src/browser/image.rs` | implemented, host-tested |
| JavaScript subset and DOM bridge | `kernel/src/browser/js/` | implemented, host-tested; QEMU proof below |
| Inline and HTTPS `src` scripts | `kernel/src/browser/web.rs`, `local.rs`, `mod.rs` | implemented, host-tested; QEMU proof below |
| Trusted clock for certificate dates | `kernel/src/rtc.rs` (`clock`) | implemented, host-tested |
| Ring-3 isolation | — | not implemented (next B3 part) |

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
ECDSA P-256/SHA-256, ECDSA P-384/SHA-384, RSA-PSS SHA-256/384/512 and Ed25519.
The server picks one
suite and group; the client checks that both were offered and derives the
handshake keys for the selected suite. The certificate flight is validated
before any HTTP request is sent:

- The chain is parsed strictly from DER and must end at one of the compiled
  roots in `trust_store::ROOTS`. Leaf, intermediates and roots are checked for
  the expected role: BasicConstraints CA and path length, KeyUsage,
  ExtendedKeyUsage `serverAuth`, and unknown critical extensions are refused.
  The chain is limited to 10 certificates. The leaf's AuthorityInfoAccess
  `id-ad-ocsp` responder URLs and CRL Distribution Points are parsed for
  revocation checks.
- Each signature in the path is verified with the issuer's public key. Supported
  algorithms are RSA PKCS#1 v1.5 and RSA-PSS with SHA-256/384/512, ECDSA P-256
  and P-384 with SHA-256/384/512, and Ed25519. SHA-1 and DSA are refused.
- The host name must match a SAN `dNSName` entry (or an IPv4 SAN for an IPv4
  literal): exact match, or a wildcard only as the whole leftmost label
  (`*.example.com` matches `www.example.com`, not `a.b.example.com` or
  `example.com`). CN alone is never accepted.
- `notBefore`/`notAfter` are checked against the trusted UTC clock. When
  `clock::trusted_now()` is `None`, the client returns `ClockUntrusted` before it
  sends a ClientHello.
- The server's `CertificateVerify` signature is verified with the validated
  leaf public key and one of the offered schemes (ECDSA P-256/SHA-256, ECDSA
  P-384/SHA-384, RSA-PSS SHA-256/384/512, Ed25519). Finished is checked against
  the handshake transcript.

The trust store is a fixed list built into the kernel, not a pin table: the 9
RSA anchors (DigiCert Global Root G2, Amazon Root CA 1, GlobalSign R3 and R6,
GTS Root R1, ISRG Root X1, Sectigo R46, SSL.com RSA 2022 and USERTrust RSA)
plus 10 ECDSA anchors added in B3 part 3: ISRG Root X2, DigiCert TLS ECC P384
Root G5, USERTrust ECC Certification Authority, GTS Root R4, SSL.com TLS ECC
Root CA 2022, Sectigo Public Server Authentication Root E46, Certum EC-384 CA,
Amazon Root CA 4, Microsoft ECC Root Certificate Authority 2017 and GlobalSign
ECC Root CA R4. A host outside this store, or a chain with an unsupported key
or signature, is refused.

## OCSP and CRL revocation policy

The browser uses OCSP and, when OCSP gives no good answer, CRLs from the leaf's
first `http://` CRL Distribution Point. The request builder creates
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
- **CRL fallback is best-effort soft-fail, with authentic revocation enforced.**
  When OCSP is not good (no staple and no OCSP URL, an OCSP soft-fail, or an
  `unknown` staple) and the leaf has an `http://` CDP, `web.rs` fetches the CRL
  once with a 2500 ms budget and 512 KiB limit. `verify_crl_response` checks the
  CRL issuer name and signature against the validated issuer key, requires a
  fresh `nextUpdate`, and looks up the leaf serial. A valid CRL that lists the
  leaf refuses the page with `TLS: the server certificate has been revoked
  (CRL)`; a valid CRL without the serial logs `[web ] CRL fetched good`. No CDP,
  an `https://` CDP, a timeout, an HTTP error, a malformed, stale, wrong-issuer
  or badly signed CRL logs `[web ] CRL SOFT-FAIL` and the page proceeds.

Not implemented: Certificates with P-521/DSA keys, IP-address CRL distribution
points, OCSP over HTTPS, Certificate Transparency, session resumption, 0-RTT,
client certificates, HelloRetryRequest or ECDSA chains rooted outside the 19
compiled anchors. TLS is a single-connection client; it is not a
general-purpose TLS library.

## CSS, layout and images (B3 part 1)

HTML pages are parsed into a small DOM arena (`html.rs`). `<style>` blocks and
inline `style="..."` attributes feed the CSS parser (`css.rs`). The supported
selectors are tag, `.class`, `#id`, `[attr]`/`[attr=value]`/`[attr~=value]`/
`[attr^=value]`/`[attr$=value]`/`[attr*=value]` and descendant chains
(including compound selectors such as `p.note` and `section[data-role] .item`);
specificity, source order and inline styles are
applied in that order. Inherited properties pass from parent to child; unknown
properties and malformed rules are ignored. Supported properties include
`color`, `background-color`/`background`, `font-size`, `font-weight`,
`font-style`, `text-align`, `margin*`, `padding*`, `border*`, `list-style*`,
`line-height`, `width`, `height`, `max-width`, `display` (`block`, `inline`,
`none`, `inline-block`), `white-space` and `text-decoration`.

The layout engine (`layout.rs`) produces positioned boxes for block flow with
margins, padding and borders; inline word wrapping; headings, paragraphs,
`<ul>`/`<ol>` markers, `<pre>`, `<a>` link markers (`[link]` plus underline),
simple tables as rows of cells, `<hr>` and `<img>` boxes. The existing 8x16
bitmap font is used with integer scaling for larger font sizes; bold and
italic are drawn by a one-pixel double strike and a small skew. Pages paint
into the existing framebuffer surface; `j`/`k` scroll by 24 pixels per step.
Text-only results still use the old text renderer.

Images are fetched over HTTPS with the same DNS, TCP, TLS, certificate and
OCSP/CRL checks as the page, up to four images per page and 5 s per image. BMP decoding
covers 1/4/8-bit palettes, 16-bit 5-5-5, 24-bit BGR and 32-bit BGRA, bottom-up
and top-down. PNG decoding covers non-interlaced 1/2/4/8/16-bit grayscale,
8/16-bit RGB and RGBA, 8-bit palette with `tRNS`, all five PNG filters, CRC and
Adler-32 checks, and a zlib inflater for stored, fixed and dynamic DEFLATE
blocks. Decoded images are scaled and centre-cropped into their `<img>` box; a
missing or undecodable image is shown as its `alt` text.

The QEMU proof uses a local HTTPS fixture served by `openssl s_server` on
`10.0.2.2:8443`. To trust that local certificate without weakening the shipped
trust store, the kernel has a `local-fixture-root` Cargo feature that includes
`build/local_fixture_root.der` only when `ANGEL_LOCAL_FIXTURE=1` is set for the
proof build. The default build and every CI gate keep the 19 public anchors and
never enable the feature.

## JavaScript subset (B3 parts 2 and 3, B4 part 1)

`js/` contains a lexer, recursive-descent parser and tree-walking interpreter in
`no_std` Rust with no external crates. Supported syntax: `var`/`let`/`const`,
numbers, strings, booleans, template literals with `${}` substitution,
`null`/`undefined`, arrays and plain objects, regex literals, spread in arrays
and calls (`...`), arithmetic/comparison/logical and `typeof`/`instanceof`
operators, optional chaining (`?.`) and nullish coalescing (`??`), `if`/`else`,
`while`, C-style `for`, `for...of` over arrays and strings, `switch` with
fallthrough/default, `try`/`catch`/`finally` and `throw`, `break`/`continue`,
function declarations and expressions, arrow functions (`=>`) with default and
rest parameters, `return`, `await`, calls, `new`, `super()`/`super.method()`,
member access (`a.b`, `a[i]`) and assignment (including `+=`, `-=`, `*=`, `/=`, `%=`
and `++`/`--`). `let`/`const` are block scoped and `var` is function scoped.
Functions are closures over their definition environment; arrow functions keep
the defining `this`. Classes support constructors, methods, instance fields,
`static` methods/fields, `extends` and `super`; `new` allocates an instance and
method lookup walks the prototype chain. Object literals accept shorthand
properties and methods. There are still no modules, generators, destructuring,
spread objects, getters/setters or `eval`; the parser rejects nesting past 64
levels with a syntax error instead of recursing without bound.

Built-ins include `Math` (`abs`, `floor`, `ceil`, `round`, `trunc`, `max`, `min`,
`pow`, `sqrt`, `random`, `PI`, `E`), String `length`, `indexOf`, `lastIndexOf`,
`slice`, `substring`, `charAt`, `toUpperCase`, `toLowerCase`, `trim`, `split`,
`startsWith`, `endsWith`, `includes`, `concat`, `replace`/`replaceAll`,
`match`, `search`, Array `length`, `push`, `pop`, `shift`, `join`, `indexOf`,
`includes`, `slice`, `forEach`, `map`, `filter`, `concat`, `splice`,
`Array.isArray`, `Object.keys`/`values`/`entries`/`assign`, `Error`, `RegExp`,
`JSON.stringify`/`JSON.parse`, `parseInt`, `parseFloat`, `String`, `Number`,
`Boolean`, `isNaN`, `console.log` (collected to serial as `[js ] ...`),
`setTimeout`/`clearTimeout` (a simple deferred FIFO queue), `Promise`
(`new Promise`, `then`, `catch`, `Promise.resolve`/`reject`/`all`) with a
microtask queue, and `fetch`.

`js/regex.rs` is a small backtracking engine in `no_std` Rust. It supports
literal characters, `.`, `*`, `+`, `?`, `{m,n}`, character classes and ranges,
negated classes, `^`/`$` (with multiline flag), `\d`, `\w`, `\s` and their
negations, capturing and non-capturing groups, alternation and flags `g`, `i`,
`m`, `s`. `RegExp.test`/`exec` and String `match`/`replace`/`replaceAll`/
`search`/`split` use it; replacements expand `$&`, `$$` and `$1..$9`.

`fetch(url)` returns a Promise of a Response with `ok`, `status`, `statusText`,
`json()` and `text()`. Data URLs are decoded locally (`data:` and base64), and
relative/HTTPS URLs are served from resources prefetched by `web::fetch` from
literal `fetch('...')` calls in page scripts (up to eight, 64 KiB each).
Promises settle synchronously where possible and reactions run from the
microtask queue after scripts, timers and events; `async` functions return a
Promise and `await` unwraps fulfilled promises or rejects with the reason. This
is enough for fetch-JSON-and-update-DOM pages, not a complete network fetch
API (no request options, POST addresses, CORS, streaming or Request/Headers).

Every script, event dispatch and timer callback starts with a fresh budget:
100000 instruction ticks and a call depth of 32. DOM scans, large string
operations and HTML fragments add extra instruction charges so one native call
cannot hide a lot of work. Exceeding either limit returns a clear `step limit
reached` or `call depth limit reached` error; the browser logs it, keeps the
page alive, and paints a red `JS error:` banner at the bottom of the page.

`document` exposes `getElementById`, `querySelector`/`querySelectorAll` for tag,
class, id, attribute and descendant selectors plus comma-separated selector
lists, `createElement`, `createTextNode`, `write`/`writeln`, `body`, `head`,
`documentElement`, `title`, `URL` and `location`. Elements expose `id`,
`className`, `tagName`, `textContent`, `innerHTML` (text-level serialization
plus fragment parsing), `style` properties with camelCase mapping, attributes,
`classList` (`add`/`remove`/`toggle`/`contains`/`replace`/`item`/`length`),
`children`/`parentNode`, `appendChild`, `removeChild`, `setAttribute`/
`getAttribute`/`removeAttribute`, `onclick`/`oninput`/`onchange`/`onsubmit`/
`onkeydown`, `addEventListener`/`removeEventListener` for `click`, `input`,
`change`, `submit` and `keydown` (multiple listeners, bubble to ancestors and
`document`/`window` root listeners), `click()`, `focus()` and `remove()`.
Event objects expose `type`, `target`, `currentTarget`, `key`, `value`,
`checked`, `preventDefault()` and `stopPropagation()` (the latter two are
no-ops). Clicking a checkbox toggles `checked` and fires `input`/`change`;
clicking or pressing Enter on a submit button dispatches `submit` on the form;
Enter in a focused input fires `change` and `submit`. `window.innerWidth`/`innerHeight` report the
page viewport (the local browser passes its page width and a 600 px height).
Element references are stable DOM node ids; appends reject cycles and the
20000-node limit, and removed nodes stay detached without invalidating other
references. Shrinking or growing arrays and changing styles/text re-runs CSS,
layout and paint from the mutated `Document` (`Layout::build_document`).

Events use the existing input path: clicking a page hit-tests the layout box
tree to a DOM node, focuses the nearest clickable ancestor (element with a click
handler/attribute, `button`, `a`, `input`, `select`, `textarea` or `tabindex`),
and dispatches click handlers up the ancestor chain. Enter on a focused button
or link activates it; Enter in a focused input/textarea dispatches keydown,
change and form submit. Printable keys and Backspace edit a focused input
`value` (or textarea text), dispatch `keydown` and `input` each time, and the
page re-lays out immediately. The focused box gets a blue outline. `window.location`
and `location` are read-only (`href`, `protocol`, `host`, `hostname`, `pathname`,
`search`, `hash`, `origin`); attempts to assign them are ignored. `setTimeout`
callbacks are drained after scripts and after each event, bounded to 32 callbacks
per drain and 64 queued timers.

`web::fetch` collects `<script>` nodes in document order. Inline scripts run as
written; a script with `src` is resolved relative to the page and fetched over
the same HTTPS DNS/ARP/TCP/TLS/certificate/OCSP/CRL path as pages and images (up to
six scripts, 5 s per script, 64 KiB per script). Failed or oversized external
scripts are logged as `[web ] script ...` and skipped. Literal `fetch('...')`
URLs in the collected scripts are prefetched the same way (up to eight, 64 KiB
each) and passed to the runtime before scripts run, logging
`[web ] fetch <url> HTTP <status> <bytes>`. Scripts run after the DOM is parsed
and before the first layout; `finish_page_with_scripts` then runs timers,
microtasks and `DOMContentLoaded`/`load` root listeners, and lays out the
resulting DOM. Existing HTML/CSS/image pages keep working with an empty script
list.

Not implemented in B4 part 1: full network `fetch` request/response semantics
(options, POST, CORS), Promise combinators beyond `resolve`/`reject`/`all` and
`finally`, `stopPropagation`/`preventDefault` semantics, getters/setters,
modules, full DOM APIs, and Ring-3 isolation of the network/renderer.

## Fetch path

`web::fetch` runs one bounded request over the kernel network stack:

1. Checks the URL is `https://` and the clock is trusted.
2. Resolves the host with the kernel DNS cache (`netwire::resolve`).
3. Resolves the next hop (peer on the local subnet, otherwise the gateway) over
   ARP and opens TCP to the peer.
4. Runs the TLS handshake with the trust store and trusted time, logs the leaf
   key type (`[web ] TLS leaf key ...`) and validates stapled OCSP.
5. Logs the revocation result: a staple logs `OCSP stapled good` or
   `OCSP SOFT-FAIL`; without a staple it runs the bounded best-effort OCSP fetch
   described above (2500 ms; 750 ms for the OCSP next-hop ARP). If OCSP is not
   good, it tries the leaf's CRL distribution point with the same soft-fail
   policy (2500 ms; 750 ms ARP) before deciding whether to continue.
6. Sends `GET <path> HTTP/1.0` with `Host`, `Connection: close`, reads the
   response up to 576 KiB, and accepts only a 2xx textual response.
7. For HTML, parses the DOM, collects inline scripts, fetches up to six HTTPS
   `src` scripts (5 s and 64 KiB each), up to four HTTPS images (5 s each) and
   up to eight literal `fetch('...')` resources (5 s and 64 KiB each), decodes
   BMP/PNG, runs scripts with the JavaScript budgets above and lays the
   resulting DOM out. The HTML-to-text conversion is still kept as a
   bounded 16 KiB fallback for non-HTML responses and old text-only callers.

Budgets are 1500 ms for ARP, 750 ms for OCSP/CRL next-hop ARP, 2500 ms for an
OCSP fetch or CRL fetch, 10 s for the page TCP + TLS + HTTP transfer and 5 s
per image; SYN is retried every 500 ms. A failure returns a sentence shown on the error page and
logged on serial as `[web ] HTTPS REFUSED <url> | <detail>`. A success logs
`[web ] HTTPS OK <url> | <status> | <content-type> | <bytes>`; decoded images
log `[web ] image <src> <width>x<height>`.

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
| Revoked certificate (fetched CRL) | `Secure connection failed`: `TLS: the server certificate has been revoked (CRL)` |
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
| Page | click element / Enter | focus clickable element and run its `onclick`; Enter activates the focused element |
| Page | `b`, `f` | back, forward |
| Page | Ctrl+W | close the last tab and leave the browser |

## Tests and QEMU proof

`scripts/test-browser.sh` compiles the host suites with `rustc --edition 2021
--test`:

- `tests/browser.rs` — address, session, render, HTTP, TCP and checksum tests.
- `tests/browser_local.rs` — local pages, chrome, remote pending/ready/failed
  flows, blocked schemes, certificate refusal display, stale replies and an
  HTML/CSS/image layout paint and scroll case.
- `tests/browser_b3.rs` — CSS selectors/specificity/cascade/inheritance,
  layout box positions and word wrapping, lists/tables/pre/links/images, PNG
  inflate and decoders (RGBA, RGB, grayscale, palette, filters, CRC errors),
  BMP decoders (24-bit, 8-bit palette, top-down, truncation) and painting.
- `tests/browser_b3_js.rs` — lexer/parser edge cases (strings, escapes, comments,
  deep nesting), value/closure/built-in semantics, script order and external
  sources, step and call-depth limits, DOM reads/writes/styles/innerHTML,
  `document.write`, events, timers, read-only `window.location`, DOM error
  handling, layout re-render, the local fixtures in `tests/assets/`, classes,
  `new`/`this`/prototypes, Object/Array/String additions, `switch`,
  `try`/`catch`/`throw`, attribute/descendant/comma selectors, `classList`,
  viewport size, browser click/focus/Enter plus in-page script error state, and
  the B4 fixture with classes, template literals, fetch, regex and input events.
- `tests/browser_b4_js.rs` — template literals, arrows, defaults/rest/spread,
  `for...of`, block scope, optional chaining/`??`, `finally`, `instanceof`,
  `class extends`/`super`/`static`, the backtracking regex engine and String
  `match`/`replace`/`search`/`split`/RegExp `test`, Promise/`async`/`await`,
  fetch JSON updating the DOM, form/list DOM events, inline handlers, and local
  browser typing/backspace/Enter into an input with layout re-render.
- `tests/tls13.rs` — recorded TLS 1.3 session, key schedule, CertificateVerify,
  clock refusal, trust-store parsing, certificate rejection cases, offered
  `0x0503`, SHA-1 and ChaCha20-Poly1305 published vectors, and an OpenSSL P-256
  ECDH vector.
- `tests/revocation.rs` — OCSP request DER against OpenSSL, direct/delegated/
  SHA-256/byKey responses, good/revoked/unknown/stale status, tampered
  signatures and unauthorized responders, URL/HTTP request policy, CRL URL and
  HTTP request tests, CRL good/revoked/stale/issuer-mismatch/bad-signature/
  malformed verification, and local `openssl s_server` cases: ChaCha20-Poly1305
  + P-256 and AES-128-GCM + X25519 with a good staple, revoked, expired, stale
  and unknown staples, plus a P-384 chain server handshake.
- `tests/x509.rs` — RSA, ECDSA P-256/P-384 and Ed25519 chains; wrong host,
  wildcard rules, expired and not-yet-valid, self-signed and untrusted roots,
  broken chains, tampered signatures, EKU and BasicConstraints, compiled roots
  including at least 10 ECDSA anchors.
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

The B3 part 1 QEMU proof booted the release image with `ANGEL_LOCAL_FIXTURE=1`
and loaded `https://10.0.2.2:8443/index.html` from a local `openssl s_server`
fixture with CSS and `/pixel.png`. The serial log showed
`[web ] image /pixel.png 64x64` and
`[web ] HTTPS OK https://10.0.2.2:8443/index.html | 200 ok | text/html | 2161 B`.
Real framebuffer frames from that run:

![Local CSS and PNG fixture rendered](../images/browser-b3-page.png)

![Scrolled local fixture with lists, table and pre](../images/browser-b3-scrolled.png)

The B3 part 2 QEMU proof loaded
`https://10.0.2.2:8443/js.html` from the same local HTTPS fixture. The page has
an inline script and `<script src="app.js">`; the serial log showed
`[web ] script app.js 245 B`,
`[web ] HTTPS OK https://10.0.2.2:8443/js.html | 200 ok | text/html | 1662 B`,
`[js ] inline ready`, `[js ] external script loaded`, then a PS/2 mouse click on
the focused button logged `[js ] increment 1` and Enter logged
`[js ] increment 2`. The click and Enter also re-laid out the DOM: the counter
changed and the card toggled between blue/white and red/`#ffe9c7` with a blue
focus outline. Real framebuffer frames from that run:

![JS fixture after inline and external scripts ran](../images/browser-b3-js-initial.png)

![Counter after mouse click with focus ring and changed color](../images/browser-b3-js-clicked.png)

![Counter after Enter on the focused button](../images/browser-b3-js-enter.png)

The B3 part 3 QEMU proof loaded
`https://10.0.2.2:8443/b3_p3_fixture.html` from a local HTTPS server whose leaf,
intermediate and root keys are P-384 ECDSA (the leaf has an IP SAN for
`10.0.2.2`, signed by the test intermediate under the local P-384 fixture
root). The page uses a `class` counter with `new`/`this`, attribute and
comma selectors, `classList.toggle`/`add`, `Object.keys`, `switch`,
`try`/`catch`/`throw`, `setAttribute` and `window.innerWidth`/`innerHeight`.
The serial log showed `[web ] TLS leaf key ECDSA P-384`,
`[web ] script b3_p3_app.js 340 B`,
`[web ] HTTPS OK https://10.0.2.2:8443/b3_p3_fixture.html | 200 ok | text/html | 2318 B`,
`[js ] b3p3 inline ready`, `[js ] b3p3 external ready`, then mouse click and
Enter logged `[js ] b3p3 count 1` and `[js ] b3p3 count 2`. Real framebuffer
frames from that run:

![P-384 local HTTPS fixture with class counter and selectors](../images/browser-b3-p3-initial.png)

![Fixture after mouse click: hot card and count 1](../images/browser-b3-p3-clicked.png)

![Fixture after Enter: count 2 and restored card](../images/browser-b3-p3-enter.png)

The B4 part 1 QEMU proof loaded `https://10.0.2.2:8443/b4_fixture.html`
from the local P-384 HTTPS fixture. The page uses a `class extends` store/view
with `super` and `static`, template literals, a `fetch('/b4_data.json')`
Promise chain that fills a list, a `RegExp` filter driven by an input `input`
event, and CSS percentages/padding/borders. The serial log showed
`[web ] TLS leaf key ECDSA P-384`, `[web ] script b4_app.js 1936 B`,
`[web ] fetch /b4_data.json HTTP 200 123 B`,
`[web ] HTTPS OK https://10.0.2.2:8443/b4_fixture.html | 200 ok | text/html | 1252 B`,
`[js ] b4 fetch ready 5`, then a mouse click in the input followed by typing
logged `[js ] b4 key r`/`[js ] b4 input r`, `b4 input re`, `b4 input reg` and
`b4 input regx`. Real framebuffer frames from that run:

![B4 fixture after classes, template literals, fetch JSON and regex render](../images/latest/browser-b4.png)

![B4 fixture after clicking the input and typing reg: one regex match](../images/latest/browser-b4-filtered.png)

![B4 fixture after typing regx: zero matches and updated status](../images/browser-b4-empty.png)

B2 frames are kept as `browser-b2-https-ok.png` and `browser-b2-refused.png`;
B1 frames are kept as `browser-https-ok.png` and `browser-https-refused.png`.

The B4 part 2 QEMU proof first loaded
`https://10.0.2.2:8443/start` from a local Python TLS 1.3 fixture server.
The server answered `/start` with `302 Location: /page.html` and
`Set-Cookie: sid=angel; Path=/; Max-Age=3600`, then required that cookie on
`/page.html`, `/pic.jpg`, `/cookie.gif`, `/bg.jpg` and `/api/data`. The page
used chunked transfer encoding with extensions/trailers, gzip
`Content-Encoding`, an external stylesheet, a JPEG image, a GIF image, a CSS
background image, a float/clear layout and a POST `fetch()` body. The serial
log showed the redirect, `decompressed gzip 1089 B -> 2176 B`, stylesheet and
image fetches, `fetch POST /api/data HTTP 200 34 B`, the POST JSON result
`b4web fetch POST q=angel`, remote back/forward reloads of both pages, and
`HTTPS OK https://10.0.2.2:8443/page.html | 200 OK | text/html | chunked`.
The full log is kept at `browser-b4-web-serial.log`. Real framebuffer frames:

![Local HTTPS B4 web fixture with layout, images, float and POST fetch](../images/latest/browser-https-page.png)

![Second page after forward history reload](../images/browser-b4-web-history.png)

The second QEMU proof confirmed outbound user networking reaches a real public
site: the browser loaded `https://example.com/` with verified TLS (ECDSA P-256
leaf, stapled OCSP good), gzip decompression, script fetch `/s.js` and
`HTTPS OK https://example.com/ | 200 OK | text/html | chunked`; the page title
and readable text were shown. Its small script calls `insertAdjacentHTML`,
which the JavaScript DOM subset did not implement at that stage. The DOM2
work below adds adjacent HTML insertion so this call is supported. The serial
log is `browser-b4-web-real-serial.log`.

![Real https://example.com/ rendered over QEMU user networking](../images/latest/browser-public.png)

The DOM2 host fixture exercises `insertAdjacentHTML`, document fragments,
`preventDefault`, dataset, in-memory `localStorage`, JSON round-tripping,
delayed timers and flex/grid placement. A rerun of the public proof loaded
`example.com` with its `/s.js` DOM updates and no JS error banner. `example.org`
also loaded cleanly (same example-domain content). The IANA reserved-domains
page rendered headings, paragraphs, links and a table, but its larger script
ended with a line-1 syntax error; the page remained readable. Frames and logs
are `browser-b4-dom-example.png/.log`, `browser-b4-dom-example-org.png/.log`
and `browser-b4-dom-iana.png/.log`. Progressive JPEG remains a clean
unsupported-image fallback.

## See also

- [Documentation index](../README.md)
- [The wall clock](time.md)
- [Network](net.md)
- [Graphics](graphics.md)
