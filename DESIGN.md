# Design

This document explains why wisp is built the way it is, and how its parts
fit together.

## Starting point: what Electron and Tauri cost

Electron bundles Chromium and Node.js into every app. Tauri drops the
bundle and uses the operating system's WebView instead (WebKitGTK on Linux,
WebView2 on Windows, WKWebView on macOS), with a Rust process behind it.
Both make it easy to build a UI with web tools. Both also put a web engine,
and a process boundary, between the app's logic and the pixels. Each cost of
that choice led to a decision in wisp:

| Cost | Where it comes from | What wisp does instead |
|---|---|---|
| Large downloads and memory use | Electron ships a browser engine and a JavaScript runtime with every app and runs several processes. Tauri's binaries are small, but the WebView is still a browser engine in memory. | No engine. One process draws its own pixels. The counter example is a 734 KiB binary and uses about 10 MiB of memory, mostly window buffers. |
| Two languages and a bridge | UI code runs in JavaScript. Native work runs in Node (Electron) or Rust (Tauri), and every call between the two sides is serialized IPC. | One language and one address space. The UI is a Rust function of app state, and events are values of the app's own `enum`. Nothing is serialized. |
| Rendering differs between machines | Tauri renders with whichever WebView version each user has, so CSS support and bugs vary by OS and update level. | wisp brings its own rasterizer, font parser and layout. Given the same fonts, the pixels are the same everywhere, which is also why the tests can compare pixels. |
| Big dependency trees | An Electron app pulls in an npm tree. A Tauri app compiles hundreds of crates. | `[dependencies]` is empty. Every line that runs is in this repository. |
| Idle work | A browser engine has its own timers, garbage collector and compositor. | wisp sleeps in `poll()` until input, a timer or a message arrives. When nothing changes, nothing runs. |
| Attack surface | HTML and JS interpreters, plus an IPC permission system to keep untrusted content away from native APIs. | There is no interpreter and no remote content, so there is nothing to sandbox. |

What a web UI gives you that wisp gives up: HTML/CSS skills and the npm
ecosystem, complex text shaping for every script, accessibility trees that
come for free, and existing web code you can reuse. Those are real costs.
"Status and limitations" in the README lists the gaps.

## Principles

1. **No dependencies, including system libraries beyond libc.** wisp does
   not use libwayland, Xlib or xcb, libxkbcommon, FreeType, HarfBuzz,
   libpng, zlib or libdbus. Each protocol and format is implemented
   directly, and only the parts an app framework needs. The binary links
   libc, libm and libgcc_s. This keeps builds fast, keeps binaries small
   and portable across distributions, and leaves nothing to version-match
   at runtime.
2. **Do no work that cannot be seen.** Rebuild only after a message, lay out
   only after a rebuild or resize, rasterize only changed pixels, send only
   damaged rectangles to the compositor, and sleep otherwise.
3. **Simple to extend.** Widgets are a small trait, apps are plain Rust
   types, and platform code sits behind one trait.

## Architecture

```text
 App (your type)           update(msg) / view(window) -> Element tree
   │
 Core  (app.rs)            windows, messages, timers, tasks, commands
   │
 UiTree (ui/)              layout → events/focus → paint into a DisplayList
   │
 DisplayList (render/)     diff against last frame → damage rectangles
   │
 Rasterizer (render/)      draw only inside damage, into the window's buffer
   │
 Backend (platform/)       Wayland │ X11 │ Headless: present buffer + damage
```

### App model

An app implements `App`. `update` changes state when a message arrives, and
`view` returns an element tree for a window. Effects go through `Ctx`:
quitting, opening and closing windows, timers (`after`), background tasks
(`spawn` runs a closure on a thread and delivers its result as a message),
the clipboard, and a `Proxy` that any thread can use to send messages. The
loop wakes when one arrives.

`view` is not called for hover, focus, caret blinking, scrolling or
animation. Those live in per-widget state that persists across rebuilds,
keyed by the widget's position in the tree. An explicit `key` keeps that
state attached to a reordered list row. State whose widget disappears is
dropped.

### Layout

Constraints go down and sizes come up. A parent passes min and max sizes,
and each child returns its size. Flex rows and columns give space to
`Fill`/`Portion(n)` children after fixed and shrink-to-content children are
measured, and they can wrap onto several lines. Stacks overlay their
children. Scroll views measure their child with unbounded height. The
virtual list lays out only the rows in view, so 100 000 rows cost the same
as 20.

### Painting and damage

Widgets paint into a `Painter` that records a display list. It does not
draw pixels. Each item carries its device-pixel bounds and a hash of
everything that affects its pixels, bounds included.

After painting, the new list is compared with the previous frame's. Items
are matched by hash in order. Every unmatched item, new or old, adds its
bounds to the damage. The rectangles are merged, and the rasterizer replays
only the items that intersect them, clipped to them. A blinking caret
redraws only the caret, and a spinner only its own box. Changing the theme
changes every item, so everything is redrawn.

The backend sends the same rectangles to the compositor (`wl_surface.damage_buffer`
on Wayland, partial `PutImage` on X11). Wayland buffers are reused, and
each one remembers the damage it has missed (buffer age), so a frame never
copies a whole window.

### Rasterizer

Pixels are premultiplied ARGB in a `u32`. That is the native format of both
Wayland's `ARGB8888` and X11's 32-bit visuals, so presenting needs no
conversion. Paths (lines, quadratic and cubic Béziers, arcs) are flattened
into line segments. A signed-area accumulation rasterizer (the approach of
font-rs) then computes their coverage, working only over the path's clipped
bounding box. Rectangles and rounded rectangles, which make up most of a UI,
use exact per-row coverage with solid interior spans. Shadows skip the area
under the box that casts them, since it is never visible.

### Text

`text/ttf.rs` parses TrueType and TrueType Collections: `cmap` formats 4
and 12, simple and composite `glyf` outlines, `hmtx` and `kern`. Glyph
outlines go through the same path rasterizer as everything else and are
cached as coverage masks per size and per quarter-pixel horizontal offset.
Fonts are found by scanning the standard font directories for a preference
list of families (no fontconfig). Fallback fonts cover characters the main
font lacks.

### Platform backends

`platform::Backend` is the porting surface: create and destroy windows,
present a buffer with damage, wait for events, request a frame callback,
the clipboard and cursors. There are three implementations:

- **Wayland** (`linux/wayland.rs`) speaks the wire protocol over the Unix
  socket and passes file descriptors with `SCM_RIGHTS`. Buffers are `memfd`
  shared memory. It supports `xdg-shell`, `xdg-decoration` (with built-in
  client-side decorations when the compositor does not draw them),
  `fractional-scale` and `viewporter`, `cursor-shape` (falling back to
  loading the Xcursor theme), and `wl_data_device` for the clipboard. The
  keyboard keymap the compositor sends is parsed by `linux/keys.rs`, a small
  XKB reader. Key repeat runs on the client side.
- **X11** (`linux/x11.rs`) speaks the core protocol: authentication from
  `~/.Xauthority`, window-manager hints and protocols (EWMH and ICCCM),
  selections for the clipboard, keyboard mapping from the server, and
  `PutImage` in strips sized to the server's request limit.
- **Headless** (`platform/headless.rs`) keeps windows in memory. The
  `Headless` driver uses it for tests and offscreen rendering.

When `WAYLAND_DISPLAY` is set, wisp uses Wayland and falls back to X11 if
that fails.

### Desktop services

`linux/dbus.rs` is a D-Bus client: SASL `EXTERNAL` authentication, the
binary marshalling format (every basic and container type), method calls,
errors and signals. `desktop.rs` builds on it to provide notifications,
file dialogs through the XDG desktop portal (which also works inside
Flatpak) and opening URIs. The calls block, so apps run them with
`Ctx::spawn`. `wisp::dbus` is public, so apps can reach other services
directly.

## Unsafe code

Calls that std does not wrap (`sendmsg`/`recvmsg` with file descriptors,
`mmap`, `memfd_create`, `poll`, `pipe2`) are declared and used in
`linux/sys.rs` behind safe wrappers. Each `unsafe` block states its
invariant in a `SAFETY:` comment, and the crate denies
`unsafe_op_in_unsafe_fn`. Wire-protocol parsers treat every length and
offset from the other side as untrusted. They return errors on truncated or
inconsistent input instead of panicking, and the D-Bus reader caps nesting
depth and array sizes.

## Extending wisp

- **New widgets** implement `Widget<M>`: `layout` (required), plus
  `paint`, `event`, `children`, `focusable` and `cursor` as needed. They
  keep their own state in the `StateStore` via the contexts. See
  `ui/widgets/controls.rs` for small examples.
- **One-off drawing** uses `canvas(|cx, size| ...)` with the full painter:
  paths, gradients, images, text, shadows and clips.
- **Other desktop services** go through `wisp::dbus::Connection`.
- **New platforms** implement `Backend`. Windows (Win32 with a DIB section)
  and macOS (an `NSView` backed by a `CGImage`) both fit this shape, since
  both can present a CPU buffer with damage.

## Non-goals

wisp is not a browser and does not render HTML. It does not aim to be a
game engine or to animate 4K content at 120 Hz on the CPU. It does not try
to wrap native toolkit widgets: its widgets are its own, so they look and
behave the same on every platform.
