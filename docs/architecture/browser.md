# Browser

Stage 1 of the OS's own browser: one window, one address bar, one `GET` and a
page of plain text. This page says what works, what does not, and why. It is
written from the code in `kernel/src/browser/` and from a request that was made
to DuckDuckGo while the branch was open.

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
| CSS, layout engine, images, JavaScript, TLS | — | not implemented |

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
is a redirect to `https`. Stage 1 has no TLS, so the window shows the status
line, the `Location` header and the redirect body, and says that it cannot
follow it. That is the honest result: the search works up to the redirect and
stops there. It does not fake a result page.

When a plain-HTTP host answers `200`, the body is shown as text.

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
- **No TLS.** Not a stub and not planned for stage 1: a TLS client needs a
  random source, a certificate store, X.509 parsing and a cipher suite. That is
  its own stage, and it is what `https://` will need.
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
| 3xx to https | the status line, the `Location` and why it cannot be followed |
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
