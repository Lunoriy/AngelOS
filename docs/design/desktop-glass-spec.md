# AngelOS! desktop: glass, tiling and session specification

Status: **proposed; not implemented or measured**. Supersedes the desktop,
terminal and browser visual targets in [Visual direction](visual-direction.md).
The media-player proposal remains independent. This is a native AngelOS design,
not a Linux distribution or a dependency on Hyprland. All dimensions below are
logical pixels at 1x; all deadlines and resource figures are targets.

## 0. Integration boundaries

The kernel remains no_std Rust, no libc, no external kernel crates, own UEFI
loader, AngelFS and syscall ABI. Follow [ADR-0002](../adr/0002-no-std-no-crates.md)
and [ADR-0004](../adr/0004-framebuffer-console-first.md). Do not add a GPU, MP4,
font, HTML or JavaScript parser to the privileged kernel merely to meet this UI.

| Existing implementation | Required change |
| --- | --- |
| kernel/src/gfx/mod.rs: straight-alpha compositor, 16 surfaces, eight damage rectangles, CPU box blur up to 24 px | Preserve host-testable primitives; add damage-correct backdrop caching, surface budgets, one display owner |
| kernel/src/gfx/platform.rs: single compositor, demo panel/window, coloured constants | Replace demo with session-owned surface registry and monochrome tokens |
| kernel/src/terminal/mod.rs and platform.rs: 8x16 ASCII widget, 512-line scrollback, amber accent | Native app surface, resize, neutral selection, bounded scrollback, multiple sessions when PTY/IPC is ready |
| kernel/src/input.rs, keymap.rs, xhci_core.rs: polled byte input and USB pointer | Key down/up, physical modifier state, pointer capture, event routing; retain byte adapter for console |
| kernel/src/wallpaper/mod.rs and boot.rs: WALL.BMP loading and fit | Keep BMP as baseline; add asynchronous image/video provider |
| kernel/src/browser: text-first HTTP and experimental pinned TLS, direct framebuffer paint | Adapt trusted local text UI to surface; move untrusted networking/rendering into ring 3 before public web |
| kernel/src/files_ui.rs, editor/platform.rs: screen ownership | Replace direct-screen drawing with app surface and nonblocking events |
| kernel/src/login.rs, users.rs, main.rs: terminal login, 3 failures/30 s; Files starts before login in main | Gate all user files, app access and session creation on successful auth; only installer/recovery operations may precede login under separate policy |
| kernel/src/shell/ and user/ush.c: kernel angel shell and limited ring-3 ush | Shared bounded config grammar; unprivileged graphical shell by default once capabilities/PTY exist; kernel shell remains recovery |
| scripts/boot-orbital.py and docs/media/orbital.md | Preserve host export; implement native nonblocking overlay separately |

Current GOP handoff exposes one framebuffer, not independent display outputs.
Current process/IPC/VFS limits must be tested before expanding them. Multi-monitor,
video, public browsing and general-purpose ring-3 apps are dependency-gated,
not existing features. The initial trusted desktop loop may use existing kernel
widgets; no untrusted parser or JS execution in that loop. A display service
owns scanout, composition and input routing. Apps receive only their own
surface, input and scoped filesystem/network handles; validate all IPC sizes,
surface ownership, strides and arithmetic. Use single-writer event loop; do not
hold a graphics lock across I/O, allocation, scheduling or app callbacks.
Boot/panic console is a separate exclusive owner and serial is never blocked.
On failure return to a text console with the same authentication state.

## 1. Geometry and layout

Rectangles are half-open [x,x+w) x [y,y+h), top-left origin, signed positions
and checked dimensions. The compositor clips to output and damage. Internal
buffer stride is width; scanout uses firmware stride and pixel format.
No dock, bottom panel, desktop icons or gaps by default.

| Element | 1280x800 | 1024x768 |
| --- | --- | --- |
| Top bar | (0,0,1280,32) | (0,0,1024,32) |
| Work area | (0,32,1280,768) | (0,32,1024,736) |
| Single tile | entire work area | entire work area |
| Two left/right | (0,32,640,768); (640,32,640,768) | (0,32,512,736); (512,32,512,736) |
| Two top/bottom | (0,32,1280,384); (0,416,1280,384) | (0,32,1024,368); (0,400,1024,368) |
| Three, split right vertically | (0,32,640,768); (640,32,640,384); (640,416,640,384) | (0,32,512,736); (512,32,512,368); (512,400,512,368) |
| Login card | (440,240,400,320) | (336,224,352,320) |
| Default floating settings | (400,216,480,400) | (272,200,480,400) |
| Default dialog | (460,296,360,240) | (332,280,360,240) |
| Fullscreen | (0,0,1280,800) | (0,0,1024,768) |

All floating desktop rects centered in work area; login centered on whole screen.
Default tile gap 0, outer gap 0; optional inner and outer gaps independently
0..16 px (even values); gaps reduce the work area first, then split allocation.
Tile decoration is painted inside the rect, never changes geometry. Shared
boundary is one pixel at zero gap, drawn on focused tile edge if either is
focused, otherwise on right/bottom tile's left/top edge. Tiles radius 0.
Apps fill tile completely; padding belongs to the widget, not WM. Terminal
padding 8 on each edge yields 158x47 cells at 1280x800 and 126x45 at 1024x768
for a single tile (8x16 cells; border overlays outermost pixel).
At 1280 half tile: 78x47; at 1024 half tile: 62x45. Wrap at actual terminal
width, help text capped at min(80, width); serial remains 80-column maximum.

Top bar: 32 high, black fill alpha 224, bottom 1 px rule. Left 8 px inset,
nine 28x28 workspace targets at x=8+28*(n-1), y=2; occupied dot 3x3 under
number; current workspace 2 px white underline, empty labels grey. Focused
title starts x=276, max ends 224 px from right; one line with trailing ellipsis.
Right status area 216 px: layout [US]/[DE], HH:MM (or --:--), optional
text status; hide optional status first when narrower. Bar workspace numbers
remain keyboard reachable. No per-tile title bar; apps may have their own
toolbar. Floating title strip 28 high, drag anywhere except controls; close
target 28x28, glyph 12x12, resize edges 6 px/corners 12 px. Minimum tile
320x240; float 240x160 (settings 320x240); app may request larger minimum.
Below 640x480: one visible tile at a time, bar 28 high, compact labels and
scrolling app chrome. If mode invalid or framebuffer absent, serial console.

Type: UI target geometric sans bitmap atlas (licensed, checked-in provenance;
host-generated 12/14/16/20 px, line heights 16/20/22/26). Existing 8x16
terminal and 13x15 boot glyphs stay. Until atlas exists, use 8x16 for UI.
Missing glyph -> replacement glyph, never silently invisible. Optional UI scale
1x, 1.5x, 2x only after scaled font/geometry tests; use 1x on fallback hardware.
Text spacing 4,8,12,16,24,32; 1 px icons on 16x16 canvas, 28x28 minimum hit
targets, 32x32 common. Keyboard focus always visible, disabled text labelled.
Reduced motion and opaque/high-contrast mode independent of hardware profile.

## 2. Material and motion

All system-owned pixels use R=G=B (including icons, error panels, cursor,
selection and boot art); wallpaper defaults to grayscale conversion. External
web content is exempt on its own solid page; optional grayscale filter applies
only to page content. No amber, blue, red, glow or coloured focus indicators.

| Token | Value |
| --- | --- |
| Base / wallpaper fallback | #000000 / #080808 |
| Glass tint | #101010, alpha 224/255 (87.84%) |
| Top bar | #080808, alpha 224 |
| Primary / secondary / disabled | #F2F2F2 / #B0B0B0 / #737373 |
| Rule / selection | #303030 / #383838 |
| Error | #FFFFFF text on #242424 plus ERROR label |
| Focus / inactive border | #FFFFFF 1 px (2 in high contrast) / #404040 1 px |
| Floating / popup / login radius | 12 / 8 / 16 px; tiled and fullscreen 0 |
| Backdrop | radius 24 px box blur (49 samples per pass); floating also 24 |
| Shadow (floating only) | black alpha 96, offset (0,8), blur radius 16, spread 0 |
| Etched highlight (floating only) | inner top edge white alpha 24, 1 px |
| Inactive | darken material 8% toward black; app-owned secondary text no darker than #B0B0B0; no whole-surface fade |

Use existing rounded coverage sampling and integer straight-alpha blending.
Render wallpaper -> tiles -> floats bottom-to-top -> modal scrim/dialog ->
bar (unless fullscreen) -> pointer; modal scrim may cover bar. Blur only the
already-composited backdrop; never blur app text, foreground, border or cursor.
Tint applied exactly once; glyph alpha 255 at solid interior; Surface opacity
remains 255 in steady state. Page transparency affects backgrounds, not text.
Window-level fades may multiply opacity only during transition; input focus
does not disappear. Opacity setting 80..100%, blur 0..24, radius 0..16; tiled
radius forced 0. 80% tint over white yields at most #404040 (rounded);
#B0B0B0 text then exceeds 4.5:1 contrast. Disabled text is nonessential.
High contrast: opaque #101010, primary white, secondary #D0D0D0, 2 px border.

Initial blur uses existing separable integer box filter. For each changed
backdrop rect expand by blur support, intersect output, then propagate damage
to any intersecting higher blurred surface; recompute from lower layers with
halo outside dirty region. Never sample stale or already tinted pixels. Cache
wallpaper blur by output, radius and frame generation; moving an overlapping
float invalidates old and new rects including shadow + halo. If eight-entry
damage list fills, widen safely. Pixel equality against full recomposition is
the test, including overlapping floats, edge clipping and cursor-only updates.
GPU backend optional later; no GPU assumption.

| Event | ms | Motion |
| --- | ---: | --- |
| Focus border | 120 | opacity/intensity only |
| Window open / close | 220 / 200 | fade, floating only translate 8 px vertically |
| Tile resize / swap | 220 | interpolate partition edges; no overlaps or holes even mid-frame |
| Workspace switch | 250 | 12 px directional shift of composited snapshot + fade, clip to work area |
| Popup / tooltip | 200 | fade, optional 4 px rise |
| Login appearance / unlock | 300 / 400 | specified below |

Ease-out cubic-bezier(0.16,1,0.3,1), monotonic-time sampling; use LUT or fixed
point, no blocking sleep. Retarget from current geometry on new input; input
routes to current visible geometry until commit; close cancels pending capture.
First meaningful keyboard response within 50 ms target; never queue animations
behind old ones. Reduced motion = 0 ms, no translation or wallpaper animation.
At idle no repaints except active video, cursor blink and clock.

## 3. Window manager

Use binary split tree per workspace. Leaf = WindowId; branch = axis, ratio
(Q16, initially 32768), two children. Unique stable IDs with generation to
prevent stale handles. Suggested new pure module kernel/src/gfx/wm.rs; host
tests in tests/wm.rs. Rect allocation subtracts configured gap; first child
gets floor(available * ratio), second remainder. Clamp ratio to 25..75% and
both recursive minima; if infeasible try other axis, then least-recent eligible
workspace, else return "No space" without changing existing tree. No silent
window overlap, hidden overflow or dropped app.

First window fills work area. Insert beside focused leaf, default along its
longer dimension (width >= height means left/right); existing window remains
left/top, new right/bottom and focused. Explicit split direction overrides.
Closing collapses parent into sibling and focuses most-recent visible leaf;
last close shows wallpaper and bar. Resize shared split with Super+right drag
near boundary or Super+Ctrl+arrows in 32 px increments; clamp recursive minima.
On resolution shrink, preserve current tree if feasible; otherwise migrate
least-recent leaves to free workspaces, or use one-at-a-time overflow stack
with visible count, restore tree when resolution permits. Snap halves in
tiling mode extracts focused leaf, collapses old parent and creates root split
at 50%; all other leaves in opposite subtree; reject if minimum impossible.
With a lone tile, snap is a no-op (no empty half). Floating snap assigns half
work-area rect, does not alter tile tree. Fullscreen stores mode/rect/tree
position, hides bar and all other windows on output, exits on Super+F or Esc
when app allows; system modal and lock can interrupt. Workspace switching
keeps fullscreen state per workspace. Newly opened app exits fullscreen on
that workspace first.

Nine lazily allocated workspaces per output, ID (output,1..9). Each stores
tree, floating z order, focused ID, MRU and split preference. Switch on
currently active output only, restore last valid focus, no app receives keys
while hidden. A window belongs to exactly one workspace; moving to another
workspace does not duplicate it. Initial one-output GOP path still uses same
model. When native multi-output exists: active output follows deliberate
pointer click or keyboard output change; on disconnect migrate its workspaces
to remaining output matching number, preserve order, clamp floats, no data
loss; hotplug restores output without stealing focus. Scale changes recalculate
rects.

Directional focus: visible candidate center must be in requested half-plane;
prefer overlapping orthogonal projection, then shortest edge distance,
then orthogonal center distance, then MRU and ID. No candidate -> no-op.
Alt+Tab cycles visible workspace MRU, including floats; show compact list if
held >150 ms, commit on Alt release, Esc cancels. Super+Shift+arrows swaps
tiled leaf IDs without changing topology; reject if app minimum fails.
Floats raise on click, drag only by strip or Super+left drag, resize via edge
or Super+right drag; minimum and work-area bounds enforced. Remember last
float size per app on successful close, clamp to current display; do not
persist sensitive dialog content or private windows. Toggle float detaches
leaf, stores insertion hint; toggle back reinserts using hint if valid,
otherwise normal split. On failure stays floating. Floats are intentional
overlap exception. Modal child blocks parent only, captures keyboard/pointer
inside modal, Escape cancels if safe; never dismiss destructive action by
outside click. Close politely, show "Not responding" after 2 s, offer Wait
or Force close; force terminates only target app, not kernel or session.
Trusted kernel prototype must not simulate force close of a kernel task.

| Binding | Action |
| --- | --- |
| Super+Return / Super+B / Super+E | Terminal / browser / Files |
| Super+Space | App command launcher; text search, Enter opens, Escape closes |
| Super+1..9 | Switch workspace |
| Super+Shift+1..9 | Move focused window; follow to target |
| Super+Left/Right/Up/Down | Focus |
| Super+Shift+arrows | Swap |
| Super+Ctrl+arrows | Resize partition |
| Super+Alt+arrows | Snap half |
| Super+S | Set next split axis, toggle vertical/horizontal |
| Super+Q / Super+F / Super+V | Close / fullscreen / toggle floating |
| Alt+Tab / Alt+Shift+Tab | Next / previous MRU |
| Super+L | Lock (once session locking exists) |
| Super+PageUp/PageDown | Previous/next workspace, no wrap |
| Super+Ctrl+Left/Right on configured alternate binding only | Previous/next output; default multi-output use Super+Shift+PageUp/PageDown |

Global key chords handled before app translation; track left/right modifiers,
make/break, suppress repeats for discrete actions. Input queue 256 events,
coalesce pointer motion, never silently drop key/button releases; on overflow
reset capture and synthesize releases then resync HID state. Key repeat
400 ms delay, 33 ms interval. Pointer click focuses; hover does not. Wheel
over bar switches workspace; elsewhere scrolls app unless Super held.
Wheel accumulates 120 units per step, 150 ms debounce. Supported three-finger
horizontal touchpad swipe: commit at 80 px or 0.5 px/ms with at least 40 px
movement; cancel under threshold, one workspace per gesture, cooldown 200 ms;
no gesture promise before device reports multi-touch. On device unplug cancel
capture, drag, gesture and held keys. Serial uses existing byte/ANSI adapter,
no fake Super keys.

Resource cap initial: 16 compositor surfaces total (existing MAX_SURFACES);
reserve 4 for wallpaper, bar, modal/overlay and cursor (count only actual
surface allocations); max 12 ordinary visible app surfaces, and fewer when
memory/process limits require. Hidden apps release or evict cached surfaces,
retain logical state. Bound registry at 32 logical windows until process/IPC
budget is expanded. Reuse IDs only with a generation. Reject allocation
without partial state changes. One input focus per seat.

## 4. Configuration and wallpaper

Proposed settings paths are AngelFS/VFS paths after login, not host paths.
System defaults /etc/settings.conf (root writable), optional user overrides
~/.config/angel/settings.conf after per-user directories/permissions exist.
Until then support root-owned system defaults and transient UI overrides.
Use small INI parser, ASCII keys, UTF-8 paths, decimal integers and true/false,
double-quoted strings with \\ and \" escapes; # begins comment outside string.
Max 16 KiB, 256 lines, 512 bytes/line, 240-byte path; reject duplicate keys,
bad units, traversal or unauthorized paths, unknown schema versions and invalid
ranges. Unknown keys reported with line number; retain last valid config.
Apply built-ins -> system -> user -> validated session preview; atomic swap
at frame boundary. No code execution. Config persistence must verify VFS
replacement/crash recovery semantics; otherwise keep backup and report
nonpersistent preview. Never let a user override auth or resource caps.

Example /etc/settings.conf (proposed):

    version = 1
    [desktop]
    mode = "auto"
    opacity_pct = 88
    blur_px = 24
    floating_radius_px = 12
    inner_gap_px = 0
    outer_gap_px = 0
    animations = true
    reduced_motion = false
    high_contrast = false
    scale_pct = 100
    [wallpaper]
    type = "video"
    image = "/system/wallpapers/orbital.bmp"
    video = "/system/wallpapers/orbital.mp4"
    fit = "cover"
    grayscale = true
    fps_limit = 30
    pause_on_battery = true
    [app.terminal]
    opacity_pct = 88
    blur_px = 24
    floating_radius_px = 12
    [app.browser]
    opacity_pct = 90
    blur_px = 24
    floating_radius_px = 12
    page_surface = "dark"
    [app.files]
    opacity_pct = 88
    [app.settings]
    opacity_pct = 90
    [app.editor]
    opacity_pct = 88

Application material keys inherit desktop; radius applies only to floats.
mode auto/full/basic/text; full request cannot override capability limits.
Live slider previews at most 30 Hz, preserve old values; Apply saves, Cancel
or Escape reverts; 15 s confirmation for mode/scale changes, rollback on
timeout, crash or unpresentable frame. A missing file shows error and old
wallpaper; at boot use existing WALL.BMP or #080808 fallback. Validate paths
and decoding outside compositor. Fit cover = max(W/srcW,H/srcH), centered
crop; contain = min with #080808 bars. Grayscale integer (54R+183G+19B+128)/256.
Decode off UI loop into two/three bounded frames, submit only newest complete
frame at presentation time. No audio, no autoplay of downloaded files; user
selects local file explicitly. Loop by media timestamp, discard late frames,
never accumulate queue; last good frame until next available, fallback image
on decode error. Continue under apps including fullscreen while active unless
power/reduced-motion/budget policy pauses it. Pause while locked, display off
or suspended; resume from saved timestamp; no decoding before login.
MP4 target first: H.264 AVC baseline 8-bit 4:2:0, <=1280x800, <=30 fps,
<=50 MiB file and bounded demux/sample tables. Requires ring-3 decoder,
memory mapping/IPC and streaming VFS; no kernel MP4 parsing. Unsupported
codec/container -> still image and reason. Existing BMP decoder remains
bootstrap; untrusted user images should move to isolated decoder too.
On multi-output decode once, scale per output; grayscale all wallpaper frames.

## 5. Native browser

The existing text reader is not a modern browser. Keep local/controlled
fixture mode until public-web gate passes. Native chrome and page engine
are separate, no Firefox/Gecko dependency presumed.

Chrome: tab strip 32 high, navigation row 40, optional find row 32, transient
status overlay 24 at bottom of page. For single 1280 tile: tab y32..64,
navigation y64..104, page y104..800; fallback page y104..768. Tabs 96..200
wide, close hit 28, new tab button 32; when narrow horizontal scroll/overflow
list, active tab always in view. Navigation 32x32 hit targets, 8 px insets:
back, forward, reload/stop, address (remaining width, min 120), bookmarks,
downloads, menu; collapse secondary icons into menu at width <480.
Toolbar glass #101010 alpha 230, no colour or favicon colours (grayscale).
Tab title ellipsis; selected tab white underline; keyboard ring white.
Address has plain origin/URL text and security label, never a fake lock.
Start page local, no network on load: centered wordmark, search width min
(480, page width-32), height 44; Enter -> HTTPS DuckDuckGo search only after
trust gate; otherwise explicit "HTTPS search unavailable" with retry.

Page is opaque #FFFFFF/#101010 text in light, #101010/#F2F2F2 in dark default
for local/reader pages; external CSS can choose its own colours, user mode
respects supported prefers-color-scheme, no blanket inversion. Optional
glass page setting is per-origin opt-in; composite only eligible transparent
root background over glass, retain opaque images/controls and contrast
scrim; if author background opaque, leave it unchanged. No opacity on whole
DOM. Fullscreen content still respects lock and permission prompts.

| Feature | Behavior and initial limit |
| --- | --- |
| Tabs/windows | 16 normal tabs, 8 private tabs per session, memory-budget dependent; background tabs suspend; Ctrl+Tab / Ctrl+Shift+Tab |
| Navigation | Ctrl+L, Alt+Left/Right, Ctrl+R/F5, Esc stop; 64 history entries/tab; reload does not duplicate history |
| Tab actions | Ctrl+T, Ctrl+W, Ctrl+Shift+T (last 16 closed normal tabs), Ctrl+N, Ctrl+Shift+N/P private |
| Bookmarks/history | Ctrl+D, Ctrl+H; 256 bookmarks, 1000 visits, clear confirmation; separate user files |
| Find / reader | Ctrl+F, Enter / Shift+Enter, Esc; count matches, 2 px neutral outline; reader extracts article, max line length 72 characters |
| Downloads | Ctrl+J; user-selected destination, explicit overwrite consent, .part then verified atomic replacement where supported; cancel, retry, no autorun |
| Session | Restore URL/tab order only with opt-in; no credential storage/autofill; no mandatory browser account; private mode memory-only cookies/history/cache, no automatic restore |
| Loading/error | Loading -> DNS -> connecting -> TLS -> receiving -> render -> ready/error/cancelled; show text state, spinner optional monochrome; first UI feedback <100 ms |
| Network limits | retain 6 s existing fixture budget; future DNS 2 s, connect/TLS 10 s, no-progress 15 s, navigation 60 s; <=10 redirects, <=8 MiB decoded document; streaming caps for media/downloads |
| Permissions | Camera/mic/location/notifications denied by default until isolated permission broker exists; popup/new window needs user gesture |

Private mode must not write history, cookies, cache, crash URLs or form values
to disk; explicit downloads may persist and UI says so. Close last private
window clears private session memory; no promise of anonymity. Error pages
local with error code, origin, retry, back, copy details; never ignore bad
certificate, silently fall back to HTTP, or retry forever. Navigation generation
cancels stale replies and renderer output. Stop interrupts active requests
without blocking chrome. Download cap initial 64 MiB if free space and VFS
support allow; report limit before transfer when known.

Milestones: B0 local text fixtures in native surface, history/tabs/chrome;
B1 ring-3 network/renderer isolation, trusted TLS, HTTP framing/redirects,
bounded HTML DOM/CSS cascade, block/inline layout, links, forms, images;
B2 CSS flex/grid, fonts, UTF-8 shaping, cookies/cache and origin policies;
B3 sandboxed JS engine, DOM events, promises/timers, fetch, storage, CSP,
CORS, same-origin, resource quotas, process termination and recovery.
No public browsing release until cryptographic handshake signature
(CertificateVerify) is actually verified, chain/hostname/expiry trust store
and reliable time/entropy exist, malformed input is fuzz-tested and
network/HTML/CSS/JS are isolated in ring 3. Existing TLS implementation's
pin/Finished handling is not a substitute for proof of private-key possession;
do not trust its security comments as a completed audit. No passwords,
banking or sensitive browsing on prototype. DuckDuckGo and everyday sites
require real interoperability tests; do not promise Firefox compatibility
from a text renderer or partial JS. No JavaScript engine in kernel.
Browser UI remains responsive when render process stalls; watchdog kills
renderer after user confirmation or hard resource breach, not desktop.

## 6. Login and shell timeline

Login owns entire output, black background, centered glass card (geometry
above) with opaque material over black, 1 px #404040 border, radius 16.
Padding 24, wordmark monochrome 120x40 centered at y+24, username label/input
at y+88/108, password label/input at y+156/176 (36 high), error line at
y+220 (20 high), submit 36 high at y+252. Card fields width cardW-48.
Tab / Shift+Tab traverse username, password, unlock; Enter submits;
Esc clears password, does not bypass login; no mouse required. Existing
account bounds 16-byte username and 64-byte password; honor actual backend
encoding, reject excess with message. Dots 6 px, 6 px gap, max 20 shown
then ellipsis; default visual masking only, serial stays completely silent.
Do not log plaintext, mask length, credentials or clipboard. Zero temporary
password buffers after use, paste disabled initially. Error is generic
"Invalid username or password"; same flow for unknown user. Use backend
MAX_FAILURES=3, LOCKOUT_SECS=30; disable submit and password during lockout,
display monotonic countdown, no UI reset of failure counter. Existing
per-boot lockout, known demo account, weak salt/KDF and physical access risks
remain security blockers; see [Login](../LOGIN.md). Remove/lock demo account,
add secure randomness and strengthened password storage before production.
First boot password setup is separate, never auto-unlock by failed setup.

| Time relative to greeter ready | Action |
| --- | --- |
| 0 ms | acquire display; black, input accepted immediately |
| 0..300 | card alpha 0->255, y+12->target, ease-out |
| 120..300 | labels and controls fade together; focus ring 120 ms |
| each keystroke | dot fade 100 ms, no delayed input |
| submit t=0 | disable duplicate submit; clear visible secret, verify asynchronously or yield cooperatively |
| rejected +0..160 | error fades in; focus password; lockout if third failure |
| accepted +0 | create authenticated session, begin loading static wallpaper; no pre-auth user surfaces |
| accepted +0..400 | crossfade greeter to ready desktop; wallpaper fades in, bar and terminal visible by end |
| accepted +200..400 | if terminal ready, append welcome text as one block; no typewriter |
| accepted +400 | prompt ready if shell is initialized; otherwise explicit "Starting session" until ready |

Times after acceptance are relative to real verifier result, not fixed KDF
latency. If first desktop frame not ready, keep black/starting screen; do not
show unauthenticated content or blank white. Desktop failure launches
authenticated serial/text shell with error, not a bypass. No mandatory
waiting for video. On lock, immediately revoke app input/capture, hide all
desktop surfaces, pause video; display greeter, reauth with same verifier.
Logout terminates user session, clears sensitive caches, restores greeter.
Session-lock implementation requires trustworthy process/session ownership;
until then don't advertise working lock or fake security. Serial boot/login
path remains available and animation-free, including password changes.

Banner after successful shell startup, max 3 lines plus blank line:

    AngelOS!
    v0.1.0 | x86_64
    Type help for commands.

Version and architecture come from actual build constants, not hardcoded
example. banner off/on writes user preference when persistent config exists,
otherwise affects current session and reports that. Banner is never repeated
on each redraw. Keep serial test markers and kernel boot logs separate.
Prompt two-tone: bright #FFFFFF user@host, #B0B0B0 path, bright # or $ from
effective identity, [US]/[DE] from keymap. Never infer root from username.
Long paths truncate from left at component boundary, e.g. .../src/gfx;
if one component too long keep rightmost cells with ASCII ... . Reserve
input space min(16, columns/4); shorten host then user if needed, drop
optional time/exit fields before role/layout marker. Limit visible prompt to
min(80, terminal columns) minus reserve. On narrow terminal wrap input as
usual. Shell help group order System, Files, Network, Apps, Session; 2-space
indent, command column up to 18, description wraps at min(80,width); if
width <36 use separate command/description lines. Serial output ASCII,
no mandatory ANSI escape sequences. Cursor 2 px bar or block setting, 1 Hz
blink (500 ms on/off), pause blink on typing, visible when focused; selection
#383838/white. Default scrollback 512 existing -> 2000 if within 1 MiB per
terminal, reduce on large grid or basic mode; no unbounded output buffers.

## 7. Shell customisation

Proposed ~/.angelrc and /etc/shell.conf, parsed as data; not a zsh interpreter.
System defaults root-owned; user file applied only after authentication with
user permissions. The kernel recovery shell uses safe subset and never runs
user startup commands as root; ring-3 ush owns full config once env/exec
support exists. Grammar: one statement per line, # comments outside quotes,
case-sensitive ASCII identifier [A-Za-z_][A-Za-z0-9_]*, quoted strings with
backslash/quote escapes, no command substitution, no arbitrary expressions.
Max 8 KiB/128 lines/512 bytes per line; 64 aliases, 64 env, 8 startup lines,
alias depth 8, max expansion 1024 bytes. Unknown command/invalid syntax
reports file and line and retains previous parsed config. Reload is
transactional; startup commands run only once at session start, never on
reload unless user explicitly requests it. No privilege elevation via
aliases/startup; aliases expand only first token, built-in recovery/exit
commands cannot be shadowed. Env applies to child process when supported;
unsupported features reported rather than silently simulated.

Example:

    version = 1
    theme = "classic"
    banner = true
    greeting = "Welcome to AngelOS."
    alias ll = "ls"
    alias c = "clear"
    env EDITOR = "edit"
    env TERM = "angel"
    startup = "help"
    prompt = "{layout} {user}@{host}:{path}{priv} "

Allowed placeholders: layout, user, host, path, time (HH:MM or --:--),
exit (last actual status or ?), priv (# or $). A custom prompt must contain
layout and priv once; unknown placeholders invalid; literal braces escaped
by doubling. Strip control characters in greeting/path/variables before
display; no format-string execution. Themes (examples, non-root):

| Theme | Example | Roles |
| --- | --- | --- |
| classic | [US] luna@angelos:/home/luna$ | identity bright, path grey, marker bright |
| compact | [DE] .../src $ | layout/marker bright, path grey |
| diagnostic | [US] 22:05 [0] luna@angelos:/src$ | time/exit grey; nonzero exit bright plus ! |

All themes serial ASCII, no colour requirement. Commands proposed:
banner on/off, theme classic/compact/diagnostic, source ~/.angelrc,
config reload, alias, unalias, env. Unknown/unsupported commands retain
normal shell errors. Source accepts only authorized config paths, no arbitrary
script execution in kernel. Preserve current shell syntax and help commands;
names above are proposed additions, not claims about existing parser.

## 8. Old hardware and resource policy

UEFI-only per [ADR-0001](../adr/0001-uefi-only.md); legacy BIOS machines
not supported merely by this design. Target basic desktop: x86-64 UEFI/GOP,
one CPU, 256 MiB RAM minimum goal (not verified); serial text recovery must
work on any supported boot configuration. Target full: >=512 MiB and
measured graphics/decoder headroom, not a promise based on RAM alone.

| Capability | Full | Basic CPU/GOP | Text/headless |
| --- | --- | --- | --- |
| Display | 60 fps target, 16.67 ms frame | 30 fps target, 33.3 ms | existing serial/framebuffer console |
| Material | blur 24, alpha 224 | blur 0, opaque #101010, no shadow | black |
| Wallpaper | 30 fps bounded video or still | solid #080808; optional cached BMP | none |
| Motion | 200..300 ms | 0 ms by default; optional <=120 ms opacity | none |
| Windows | tiles/floats/workspaces | same controls and geometry; rect floats if needed | shell only |
| Font | generated atlas + bitmap terminal | existing bitmap | ASCII |
| Browser | only after security gate | same security gate; fewer tabs, reader mode | controlled text reader if supported |
| Budget | display 64 MiB, video 24 MiB separate | display 24 MiB, video 0 | no desktop allocation |

RGBA frame memory: 1280x800 = 4,096,000 bytes (3.91 MiB); 1024x768 =
3,145,728 bytes (3.00 MiB). Budget includes backbuffer, visible app surfaces,
blur scratch, snapshots, wallpaper buffers and cursor; decoder budget
includes compressed input and working frames (stream file, don't load whole).
Browser process allocations separate and bounded. Use fallible allocation and
checked size/stride; no panic on OOM. Drop caches, snapshots, shadows, blur,
video, then evict hidden surfaces before refusing new window. Do not steal
kernel emergency memory. Enforce budget against actual free heap and reserve
at least 32 MiB for non-desktop use or a stricter kernel policy. Avoid
allocation per frame. Basic mode can run without GPU or decoder and must
preserve input, focus, password gate, file operations and text contrast.

At startup benchmark 8 representative full frames after allocator setup;
if unsupported, allocation fails or frame p95 >16.67 ms, use basic mode.
CPU blur may qualify for full if budget permits, but absence of supported GPU
or video decode defaults to basic/no video as requested; full CPU blur is
explicit opt-in only after benchmark. Runtime: 30 consecutive over-budget
frames -> stop wallpaper video, then reduce blur to 8, then 0, then disable
motion/shadows; if still over budget basic mode. Recover only after 10 s below
70% budget and user opts in; no oscillation. Use monotonic real clock when
calibrated; otherwise basic mode. Input remains higher priority than video;
idle no busy-loop. Log downgrade reason once and show settings status.
Full-screen opaque page need not recompute covered wallpaper blur but decoder
may continue when policy allows. Present damaged rects only.

## 9. ORBITAL native boot

[ORBITAL](../media/orbital.md) remains the host reference: 1280x800, 30 fps,
270 frames, 9 s loop, silent. The approved brand is **AngelOS!**, including
the exclamation mark. Preserve the existing approved logo and wordmark
geometry; no mascot, new symbol, substituted typeface or coloured pixels.
Native Rust rendering is the primary boot experience, not video playback.
Use procedural geometry and bounded, build-time rasterized masks of the
approved artwork. No MP4 decoder, filesystem dependency or external crate
in the early boot renderer.

### Motion direction

Use layered, restrained technical motion rather than a static logo hold.
At 1280x800 the log occupies x=0..425; the animation is clipped to
x=426..1279. Its optical centre is (853,400); artwork fits within a
480x120 box preserving its original aspect ratio. At 1024x768 scale
the artwork by 0.8 and centre it in the right region. Coordinates below
are reference pixels. All pixels have R=G=B.

| Elapsed ms | Native animation |
| --- | --- |
| 0..300 | Black; log remains live |
| 300..1800 | Crisp 1 px horizontal trace sweeps across a 560 px span centred on the artwork; two short parallel registration strokes fade in behind it |
| 1800..3800 | Trace reveals the original AngelOS! artwork through a moving clip mask; edge softening limited to 2 px; registration strokes recede |
| 3800..6800 | Artwork remains crisp; a narrow low-opacity highlight traverses its mask once; up to 12 tiny dust particles drift at <=8 px/s, alpha <=40 |
| 6800..8700 | Artwork, strokes and particles fade together to black |
| 8700..9000 | Black; next loop begins without a visible seam |

Use monotonic elapsed time modulo 9000, fixed-point subpixel positions and
continuous easing with zero velocity at fade endpoints. Sample at 30 fps
best effort; do not advance motion by frame count. A missed frame skips
directly to the correct elapsed state. No bounce, flicker, colour, lens
flare or full-screen flash. Registration strokes and highlight are proposed
motion details, not changes to the logo. Reduced-motion mode uses a still
approved mark or black.

### Boot log and ownership

Left third 426 px at 1280 and 341 px at 1024 (floor W/3); reserve dark
#000000 alpha >=230 with 12 px inset, 13x15 existing boot font. Keep the
log backdrop stable; animation must never cross the boundary. A subtle
neutral overlay may rise to #080808 near the end, but must not reduce log
contrast or flash at the loop boundary. Log glyphs remain opaque white.
Log lines never discarded from real serial/boot ring; visual wraps to
available columns, scrolls oldest, retains errors. If log requires whole
display or critical error appears, remove animation immediately and give
console full screen. Panic stops animator without acquiring a compositor
lock, restores exclusive emergency writer; must never be overwritten by
later frame. No generated diagnostic text.

Start at first safe display availability (elapsed clock from boot start if
available). Render opportunistically alongside boot work; never delay kernel
for an asset or a full loop. No synchronous I/O, allocation per frame or
unbounded buffer. Exit immediately when login/text shell ready; no minimum
duration, optional <=100 ms fade only if it does not delay input or obscure
diagnostics. Unsupported framebuffer -> plain serial; basic mode -> still
logo or black. Keep real QEMU boot recording scripts/workflow unchanged.
Native visual may differ from host animation until matched by screenshot
tests. Verify loop boundary, grayscale pixels, exact approved artwork,
log-region clipping, skipped-frame timing, panic takeover and early exit
at both target resolutions before marking implemented.

## 10. Implementation sequence and acceptance

Each numbered phase is a separate reviewable implementation PR with tests
and changelog. This document does not modify runtime behavior.

| Phase | Scope | Gate |
| --- | --- | --- |
| P0 | Fix pre-auth Files/browser access, exclusive framebuffer ownership, preserve serial/panic | unauthenticated access test; QEMU login and panic tests |
| P1 | monochrome tokens, compositor material, terminal style, static wallpaper and damage correctness | existing gfx/terminal host tests plus neutral RGB, opaque text, full-vs-damage oracle |
| P2 | pure split tree, focus/workspace/input model, single output UI | tests/wm.rs deterministic layouts at both resolutions, fuzz split/close/resize/minima, focus and ID invariants |
| P3 | trusted app surface adapters (terminal, files, editor, settings), config preview, auth greeter and shell config safe subset | no direct framebuffer app writers, cancel/rollback, serial parity, no pre-auth surface |
| P4 | native ORBITAL + performance/basic mode | QEMU early/late boot, fault injection, no delay from minimum animation duration |
| P5 | ring-3 surface/event/PTY/network IPC, full shell and isolated decode | process isolation, memory quotas, malformed IPC and app crash recovery |
| P6 | wallpaper video and richer hardware backends | decoder sandbox, frame drops, unsupported codec, low memory, pause/resume |
| P7 | browser B0..B3 and public-web security gate | local fixtures, network failures, origin isolation, TLS invalid signature tests, fuzzing, real sites |
| P8 | native independent output drivers and multi-touch | hardware and QEMU hotplug/capture tests; no promise on GOP-only |

Host tests use current rustc harness style; integrate new tests with
scripts/test.sh and relevant CI gate. Run make build, cargo check with project
targets, make smoke, full tests and docs checker. QEMU at both resolutions,
no-GPU/no-video config, 256/512 MiB targets, serial/headless, keyboard-only,
USB pointer, unsupported GOP stride/format; test actual UEFI hardware before
marking supported. Capture screenshots on authenticated desktop, not
fabricated ones. Timing metrics p50/p95 input-to-present and frame cost,
peak heap, idle damage, dropped frames, boot time against same machine with
animation off. Target boot overhead <=50 ms or 2% baseline (larger allowance),
never intentional delay; report measurements, not inferred pass.

Acceptance: pixel-neutral system chrome; no tile overlap/gap at zero gaps
(except intended float overlay); exact work-area coverage for all feasible
partitions; input routed to visible focused owner; 3 failed logins -> 30 s
lockout; no app data before auth; all background opacity separate from glyphs;
config reload failure leaves prior state intact; invalid media/network data
does not panic kernel; low-memory fallback leaves usable shell; panic log
uncovered; no browser security claim until tests/audit pass.

## Limits

All numeric choices are proposals, not measured hardware performance.
Current direct framebuffer apps, limited process table/syscalls, incomplete
TLS, account/storage security and missing multi-output/decoder/font/JS
infrastructure remain blockers. No new runtime code is included here.
The spec deliberately separates native kernel bootstrap from untrusted
application work; meeting modern browser compatibility is a substantial
independent project. UEFI-only and no third-party kernel crates remain policy.
External web page colours are the one scoped exception to system monochrome.

## See also

- [Graphics](../architecture/graphics.md)
- [Browser](../architecture/browser.md)
- [Login](../LOGIN.md)
- [ORBITAL](../media/orbital.md)
- [Testing](../architecture/testing.md)
- [Documentation index](../README.md)
