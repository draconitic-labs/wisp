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
| Large downloads and memory use | Electron ships a browser engine and a JavaScript runtime with every app and runs several processes. Tauri's binaries are small, but the WebView is still a browser engine in memory. | No engine. One process draws its own pixels. The counter example is a 1.3 MiB binary and uses about 11 MiB of memory, mostly window buffers. |
| Two languages and a bridge | UI code runs in JavaScript. Native work runs in Node (Electron) or Rust (Tauri), and every call between the two sides is serialized IPC. | One language and one address space. The UI is a Rust function of app state, and events are values of the app's own `enum`. Nothing is serialized. |
| Rendering differs between machines | Tauri renders with whichever WebView version each user has, so CSS support and bugs vary by OS and update level. | wisp brings its own rasterizer, font parser and layout. Given the same fonts, the pixels are the same everywhere, which is also why the tests can compare pixels. |
| Big dependency trees | An Electron app pulls in an npm tree. A Tauri app compiles hundreds of crates. | `[dependencies]` is empty. Every line that runs is in this repository. |
| Idle work | A browser engine has its own timers, garbage collector and compositor. | wisp sleeps in `poll()` until input, a timer or a message arrives. When nothing changes, nothing runs. |
| Attack surface | HTML and JS interpreters, plus an IPC permission system to keep untrusted content away from native APIs. | There is no interpreter and no remote content, so there is nothing to sandbox. |

What a web UI gives you that wisp gives up: HTML/CSS skills and the npm
ecosystem, text shaping for every script in the world (wisp covers the
widely used ones itself), accessibility that comes with the markup (in
wisp every widget has to describe itself), and existing web code you can
reuse. Those are real costs. "Status and limitations" in the README lists
the gaps.

## Principles

1. **No dependencies, and no libraries but the operating system's.**
   wisp does not use libwayland, Xlib or xcb, libxkbcommon, FreeType,
   HarfBuzz, fontconfig, ICU, libpng, zlib, libdbus, libatspi or IBus's
   library. Each protocol and format is implemented directly, and only the
   parts an app framework needs. On Linux the binary links libc, libm and
   libgcc_s. Windows and macOS offer their window systems only through
   their own libraries, so there wisp calls those and nothing else:
   `kernel32`, `user32`, `gdi32`, `imm32`, `ole32`, `oleaut32`, `shell32`
   and `uiautomationcore` on Windows; the Objective-C runtime, AppKit,
   Foundation, Core Foundation, Core Graphics, Quartz Core and Core
   Services on macOS. This keeps builds fast, keeps binaries small and
   portable, and leaves nothing to version-match at runtime.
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
 Backend (platform/)       Wayland │ X11 │ Win32 │ AppKit │ Headless: present buffer + damage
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

Font files: `text/ttf.rs` parses TrueType and TrueType Collections
(`cmap` formats 4 and 12, simple and composite `glyf` outlines, `hmtx`,
`kern`), `cff.rs` CFF and CFF2 outlines (Type 2 charstrings, CID-keyed
fonts), `var.rs` the variation tables a CFF2 font needs at the default or
`wght` instance, `colr.rs` colour glyphs (COLR v0 and v1 with CPAL), and
`bitmap.rs` PNG glyphs from CBDT and sbix. Outlines go through the same
path rasterizer as everything else and are cached as coverage masks per
size and per quarter-pixel horizontal offset.

Text runs through the pipeline a browser uses, written for wisp:

1. **Unicode properties** come from tables `tools/gen_unicode.py` generates
   from the Unicode 18 data files (`text/unicode_data.rs`).
2. **Bidi** (`bidi.rs`) resolves embedding levels with UAX #9. It passes
   every case of the Unicode Consortium's BidiTest and BidiCharacterTest.
3. **Segmentation** (`segment.rs`) finds grapheme clusters (UAX #29) and
   line-break opportunities (UAX #14), and passes their test files too.
4. **Itemizing and shaping** (`layout.rs`, `shape.rs`, `indic.rs`, `ot.rs`)
   split a paragraph into runs of one level, script and font, then shape
   each with the font's OpenType tables: GDEF, GSUB lookups 1–8 and GPOS
   1–9, through shapers for Arabic and Syriac (joining), Hebrew, Thai and
   Lao, and the nine Indic scripts (reordering, conjuncts, matras), or the
   default shaper. They follow HarfBuzz's behaviour: a test compares 239
   words in 13 scripts with `hb-shape` glyph for glyph when it is
   installed.
5. **Lines** are broken at the opportunities that fit, and each line's runs
   are put in visual order. Carets, hit testing, selection rectangles and
   arrow keys work on the result, so they follow mixed-direction text.

Fonts are found by scanning the standard font directories on each
platform for a preference list of families (no fontconfig). Fallback fonts
are chosen by script: a font file named for the script, then known
per-platform names, then a general chain. Emoji clusters go to the colour
emoji font.

### Platform backends

`platform::Backend` is the porting surface: create and destroy windows,
present a buffer with damage, wait for events, request a frame callback,
the clipboard and cursors, the input method's state, drags, and the
accessibility tree. There are seven implementations:

- **Wayland** (`linux/wayland.rs`) speaks the wire protocol over the Unix
  socket and passes file descriptors with `SCM_RIGHTS`. Buffers are `memfd`
  shared memory. It supports `xdg-shell`, `xdg-decoration` (with built-in
  client-side decorations when the compositor does not draw them),
  `fractional-scale` and `viewporter`, `cursor-shape` (falling back to
  loading the Xcursor theme), and `wl_data_device` for the clipboard. The
  keyboard keymap the compositor sends is parsed by `linux/keys.rs`, a small
  XKB reader. Key repeat runs on the client side. Input methods come
  through `zwp_text_input_v3`, and drags through `wl_data_device`. For
  desktop shells, a window's `SurfaceRole` can make it a layer surface
  (`zwlr_layer_shell_v1`) or a session lock surface (`ext_session_lock_v1`)
  instead of a toplevel; outputs are named through `wl_output` version 4 so
  apps can choose one, and an invisible window gets a single transparent
  pixel stretched by `wp_viewporter` rather than a full-size buffer.
- **X11** (`linux/x11.rs`) speaks the core protocol: authentication from
  `~/.Xauthority`, window-manager hints and protocols (EWMH and ICCCM),
  selections for the clipboard, XDND for drags, keyboard mapping from the
  server, and `PutImage` in strips sized to the server's request limit.
  Input methods are IBus's, reached over its own D-Bus (`linux/ibus.rs`).
- **Windows** (`windows/`) is Win32 with the calls declared by hand in
  `windows/sys.rs`: per-monitor DPI, a 32-bit DIB section per window, IMM
  for input methods, OLE drag and drop (`dnd.rs`, with the small COM
  layer in `com.rs`), and the `CF_UNICODETEXT` clipboard.
- **macOS** (`macos/`) is AppKit through the Objective-C runtime: messages
  go through `objc_msgSend` (`macos/objc.rs`), and wisp registers its own
  view class at run time. The view's layer shows the rendered pixels as a
  Core Graphics image. Input methods and dead keys arrive through
  `NSTextInputClient`, drags through the view's dragging methods
  (`dnd.rs`), and the clipboard is the general pasteboard.
- **Web pages** (`web/mod.rs`) are built for `wasm32-wasip1`, so the program
  is an ordinary one: WASI gives it a clock, an environment and files, and
  a dozen imported functions give it windows. A page cannot wait inside a
  call, so the loop is turned inside out: `run` sets the app up and returns,
  and the page calls `wisp_turn` when something happened or the time it last
  returned has passed. A window is a canvas, and only changed rectangles are
  converted and handed over. `web/wasi.js`, `wisp.js` and `page.js` are the
  page's half.
- **Bare screens** (`linux/kms.rs`) use the kernel's display interface
  directly: `linux/drm.rs` finds the monitor and its mode and flips between
  two dumb buffers, and `linux/evdev.rs` reads the input devices, including
  multi-touch. The first window fills the screen, and others are composed
  over it with wisp's own frame. When the program is process 1 it mounts
  `/dev` for itself, and quitting switches the machine off.
- **Headless** (`platform/headless.rs`) keeps windows in memory. The
  `Headless` driver uses it for tests and offscreen rendering.

When `WAYLAND_DISPLAY` is set, wisp uses Wayland and falls back to X11 if
that fails. With neither, it takes the bare screen.

Wayland, web pages and bare screens report raw fingers. `platform/touch.rs`
turns them into the pointer the widgets know: a tap is a click, a finger
moving up or down scrolls and lets go with its speed, and one that moves
sideways, or rests before it moves, holds the button down.

### Accessibility

Each widget describes itself (`Widget::access`): a role, a name, a value
or range, states, and for text its content, caret and selection. After a
paint the app builds the window's tree from these (`ui/access.rs`) and
hands it to the backend, but only when assistive technology is listening.
Each platform's bridge serves the latest tree in its own terms and turns
the differences between trees into the platform's events. What a client
asks for (press, set a value, focus, move the selection) comes back to the
app as an event on the main thread.

- **Linux**: AT-SPI2 on the accessibility bus (`linux/atspi.rs`, on a
  thread of its own): the Accessible, Application, Component, Action,
  Value and Text interfaces.
- **Windows**: UI Automation providers (`windows/uia.rs`) answering
  `WM_GETOBJECT`, with the Invoke, Toggle, SelectionItem, RangeValue,
  Value and Text patterns.
- **macOS**: NSAccessibility (`macos/access.rs`): an element class of
  wisp's own for each node, served through the view.

### Desktop services

`desktop.rs` offers notifications, file dialogs, opening URIs and showing a
file in the file manager (`reveal`). The calls block, so apps run them with
`Ctx::spawn`.

- **Linux** (`desktop/linux.rs`): `linux/dbus.rs` is a D-Bus client (SASL
  `EXTERNAL` authentication, the binary marshalling format with every
  basic and container type, method calls, errors and signals). File
  dialogs and opening URIs go through the XDG desktop portal, which also
  works inside Flatpak, and notifications to the notification server.
  `wisp::dbus` is public, so apps can reach other services directly.
  `reveal` asks the file manager's `org.freedesktop.FileManager1` service,
  and opens the containing folder when no file manager offers it.
- **Windows** (`desktop/windows.rs`): the Common Item Dialog on a thread of
  its own, `ShellExecuteW`, `SHOpenFolderAndSelectItems`, and a balloon
  from a notification-area icon.
- **macOS** (`desktop/macos.rs`): AppKit's open and save panels, shown on
  the main thread (modal there, and modeless when asked for from another
  thread, whose caller waits for the panel's completion handler), Launch
  Services, `NSWorkspace` for `reveal`, and AppleScript's `display
  notification`, since notifications of an app's own need it bundled and
  signed.

## Unsafe code

On Linux, calls that std does not wrap (`sendmsg`/`recvmsg` with file
descriptors, `mmap`, `memfd_create`, `poll`, `pipe2`) are declared and used
in `linux/sys.rs` behind safe wrappers. The display and input `ioctl`s are in
`linux/drm.rs` and `linux/evdev.rs`, and the page's functions in
`web/mod.rs`. On Windows and macOS every call into
the system is foreign, so `unsafe` is spread through those backends: the
Win32 declarations sit in `windows/sys.rs` behind safe wrappers where they
can be, COM interfaces are vtables of functions wisp implements, and every
Objective-C message is an `objc_msgSend` with the signature the SDK's
headers give. Each `unsafe` block states its invariant in a `SAFETY:`
comment, and the crate denies `unsafe_op_in_unsafe_fn`. Wire-protocol parsers treat every length and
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
- **Other desktop services** on Linux go through `wisp::dbus::Connection`.
- **Add-ons** are crates outside wisp that bring what wisp leaves out, such
  as a webview, with whatever dependencies they need; wisp itself stays at
  none. `wisp::ext` gives them what they need from the runtime:
  `run_until_quit` runs an app that starts without a wisp window and ends
  only when it quits, since its windows may all be an add-on's; on Linux,
  `add_loop_source` puts the add-on's file descriptors (another library's
  main loop) into wisp's `poll`, and the backends poll on every turn, even
  with events waiting, so a source is never starved; and `Proxy` carries
  the add-on's events into `update` as the app's own messages. On Windows
  and macOS no loop hook is needed, because wisp's loop already serves
  every message and run-loop source of its thread.
- **New platforms** implement `Backend`. Any system that can show a CPU
  buffer in a window fits this shape; the Windows and macOS backends show
  how a port looks when the window system is reachable only through its
  libraries.

## Non-goals

wisp is not a browser and does not render HTML. It does not aim to be a
game engine or to animate 4K content at 120 Hz on the CPU. It does not try
to wrap native toolkit widgets: its widgets are its own, so they look and
behave the same on every platform.
