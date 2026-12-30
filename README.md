# wisp

Apps for Linux, Windows, macOS, web pages and screens with no desktop at all,
from one Rust crate that depends on nothing.

```text
$ cargo tree
hello v0.1.0
└── wisp-gui v0.1.0
```

![The widget gallery](docs/gallery-light.png)

wisp has its own windowing for each system (the Wayland and X11 protocols
spoken directly, Win32, AppKit), its own renderer, text engine, layout,
widgets, image codecs and screen-reader support. There is no browser engine in
it, no C library beside the system's own, and nothing to fetch when you build.

```sh
cargo install --git https://github.com/draconitic-labs/wisp
cargo wisp new hello && cd hello
cargo run          # a window
cargo wisp web     # the same app in a browser
```

```rust,no_run
use wisp::prelude::*;

struct Counter(i64);

#[derive(Clone)]
enum Msg { Add(i64) }

impl App for Counter {
    type Message = Msg;

    fn update(&mut self, Msg::Add(n): Msg, _cx: &mut Ctx<Msg>) {
        self.0 += n;
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            text(self.0.to_string()).size(48.0).bold(),
            row![button("−").secondary().on_press(Msg::Add(-1)), button("+").on_press(Msg::Add(1))].gap(8.0),
        ]
        .gap(16.0)
        .align(Align::Center)
        .el()
        .center()
    }
}

fn main() -> std::io::Result<()> {
    wisp::run(Counter(0), WindowOptions::new("Counter").size(320.0, 240.0))
}
```

## Why

Electron and Tauri both put a web engine between your code and the screen.
Each cost of that choice shaped one of wisp's decisions:

| Downside | Electron | Tauri | wisp |
|---|---|---|---|
| Runtime shipped with every app | Chromium + Node.js | none, but needs the system WebView (WebKitGTK on Linux) | none: one binary. On Linux it links only the C library (libc, libm, libgcc_s); on Windows and macOS, only the system's own libraries and frameworks |
| Memory | a browser per app (several processes) | a WebView process plus the Rust host | one process; pixels go straight into shared memory buffers |
| Two languages, a bridge between them | JS ↔ Node IPC | JS ↔ Rust over serialized IPC | one language; UI events are plain Rust enums, with no serialization |
| Rendering differs across machines | consistent (bundled engine) | depends on each OS's WebView version | own renderer and text engine: same pixels everywhere |
| Dependency tree / build time | npm tree | hundreds of crates | empty `[dependencies]` |
| Idle cost | Chromium and Node event loops | WebView event loop | zero wakeups when nothing changes |
| Attack surface | full browser + Node APIs | WebView + IPC allowlist | no HTML/JS interpreter at all |

More detail on each decision is in [DESIGN.md](DESIGN.md).

## Measured

These numbers come from release builds on x86_64 Linux (Rust 1.96),
measured on 7 December 2026. The on-screen numbers come from a headless
sway session (medians of 11 starts). `WISP_STATS=1` prints per-frame
timings and the number of pixels redrawn, so you can check them yourself.

| | |
|---|---|
| Binary size, `examples/counter` | 1.28 MiB (`--release`), 1.13 MiB (`--profile tiny`) |
| Binary size, `examples/gallery` (every widget) | 1.39 MiB, 1.21 MiB tiny |
| Binary size, `examples/desktop` (with D-Bus) | 1.35 MiB, 1.19 MiB tiny |
| Process start to first frame presented | 2.8 ms counter, 9.6 ms gallery |
| Resident memory | 10.6 MiB counter (320×240), 15.4 MiB gallery (980×760) |
| Idle (counter, 5 s) | 0 CPU ticks, 0 context switches |
| Animated spinner in the gallery | redraws 320–380 px per frame (just its box), 0.03 ms per frame |
| Full repaint, gallery at 980×760 | about 4.3 ms on one core (`gallery --bench`) |

## Features

- **Platforms**: Linux through native Wayland (xdg-shell) and X11 backends,
  Windows through Win32, and macOS through AppKit, each written against the
  platform's own interfaces with no library in between. Includes multiple
  windows, HiDPI (integer and fractional scaling), server-side decorations
  where offered, a built-in client-side title bar and frame where not,
  interactive move and resize, minimize and maximize, and cursor shapes.
- **Web pages**: the same program compiled for `wasm32-wasip1` draws each
  window on a canvas, with the keyboard, input methods, touch, the clipboard
  and dropped files. The JavaScript beside it (`web/`) is a few hundred lines
  written here, with no wasm-bindgen.
- **Bare screens**: on Linux with no display server, wisp shows its pixels
  through the kernel (KMS) and reads keyboards, mice, touchpads and
  touchscreens itself (evdev). The first window fills the screen, others float
  over it. It can be the only program running: `machine/` builds one file
  that holds a Linux kernel and a wisp program, and starts from a PC's
  firmware.
- **Touchscreens** under Wayland, in web pages and on bare screens: taps,
  scrolling that keeps its momentum, and dragging.
- **Desktop-shell surfaces** on Wayland, for panels, docks, wallpapers,
  notifications and lock screens: layer surfaces (`zwlr_layer_shell_v1`:
  layer, anchors, exclusive zone, margins, keyboard focus, output) and
  session lock surfaces (`ext_session_lock_v1`, one per output), with the
  outputs, a surface the compositor closed, and the lock's state reported
  to the app (`App::display`). Transparent windows, invisible ones that
  only take pointer input (one pixel of buffer, stretched), and
  click-through ones that take none (an on-screen display). The other
  backends refuse these roles rather than imitate them.
- **Rendering**: anti-aliased paths (fills and strokes; lines, quadratic and
  cubic curves, arcs), rounded rectangles with per-corner radii, borders,
  Gaussian box shadows, linear and radial gradients, and images with
  bilinear filtering. Every frame is diffed against the last one and only
  the changed pixels are drawn and sent to the compositor.
- **Text**: TrueType, CFF and CFF2 outlines (including TrueType
  collections and variable CFF2 fonts), OpenType layout (GSUB and GPOS)
  with shapers for Arabic and Syriac, Hebrew, Thai and Lao, and the nine
  Indic scripts, the Unicode bidirectional algorithm (UAX #9), line
  breaking (UAX #14) and grapheme clusters (UAX #29) from Unicode 18 data,
  and colour emoji (COLR v0 and v1, CBDT, sbix). Carets, selection and
  arrow keys follow bidirectional text. Subpixel-positioned glyph cache,
  synthetic bold, alignment, hit testing, and system font discovery with
  fallback fonts chosen by script.
- **Images**: PNG decoding (all color types, bit depths, interlacing,
  transparency) and encoding, with its own DEFLATE implementation.
- **Layout**: flex rows and columns (gap, padding, alignment, justification,
  wrapping), stacks, containers and spacers. Sizes are `Shrink`, `Fill`,
  `Portion(n)` or `Px(n)`.
- **Widgets**: text, buttons (5 variants), icon buttons, checkboxes,
  switches, radio buttons, sliders, progress bars, spinners, single- and
  multi-line text inputs with selection and clipboard, scroll views, a
  virtual list that only builds visible rows (100 000 rows in the gallery),
  images, vector icons, a free-form `canvas`, and dividers.
- **Input**: pointer with click counting, wheel, keyboard focus and Tab
  order, layout-aware keyboard (parses the compositor's XKB keymap on
  Linux), key repeat, the clipboard on every backend, and input methods
  with their composition shown in the text field: text-input-v3 on
  Wayland, IBus on X11, IMM on Windows and `NSTextInputClient` on macOS.
  The Windows and macOS backends handle dead keys themselves; on Linux the
  input method does.
- **Drag and drop** of text and files, into and out of the app: the
  Wayland data device, XDND on X11, OLE on Windows and AppKit's dragging on
  macOS. Widgets choose what they take and what they drag out.
- **Accessibility**: every widget describes itself in an accessibility
  tree (role, name, value, states, text and selection, actions), which a
  bridge serves to screen readers: AT-SPI2 on Linux (checked with Orca),
  UI Automation on Windows and NSAccessibility on macOS.
- **App runtime**: Elm-style `update`/`view`, `Ctx::after` timers,
  `Ctx::spawn` background tasks, `Proxy` for sending messages from any
  thread, light and dark themes.
- **Desktop integration** (`wisp::desktop`): notifications, native
  open/save dialogs, opening URLs and showing a file in the file manager. On Linux these go over D-Bus to the
  XDG desktop portal (which works in Flatpak) and the notification server,
  and `wisp::dbus` gives low-level access to any other service; on Windows
  through the shell; on macOS through AppKit's panels, Launch Services and
  AppleScript.
- **Add-ons**: crates outside wisp can add what it leaves out, such as a
  webview, and share its event loop through `wisp::ext`. wisp itself keeps
  no dependencies; an add-on brings its own.
- **Testing**: `Headless` runs any app without a display. You can inject
  clicks and typing, read pixels and damage, read the accessibility tree,
  and save PNGs. The repository's tests use it. CI also drives the real
  backends on GitHub's Windows and macOS runners (see `ci/`).

## Examples

```sh
cargo run --release --example gallery     # every widget
cargo run --release --example todo        # timers, background I/O, 2 windows, shortcuts
cargo run --release --example desktop     # notifications, file dialogs, links
cargo run --release --example counter     # the smallest app
cargo run --release --example shell_surfaces # Wayland: a panel with a popup; `-- --lock` locks the session
cargo run --release --example raster_demo # the 2D renderer on its own, to a PNG
cargo run --release --example gallery -- --png out.png   # render offscreen
```

## Writing an app

An app is a state type that implements [`App`](src/app.rs): `update` handles a
message and `view` describes the UI for the current state. `view` runs only
after a message. Hover, focus, caret blinking and scrolling repaint without
calling it.

The [guide](docs/guide.md) goes on from here: layout, background work, more
windows, themes and fonts, drawing, dialogs, tests, shipping, the web, and
devices with no desktop.

## Environment variables

| Variable | Effect |
|---|---|
| `WISP_BACKEND=wayland\|x11\|kms` | Linux: force a backend (default: Wayland if available, then X11, then the bare screen) |
| `WISP_CSD=1` | Linux: draw wisp's own title bar even where the compositor offers decorations |
| `WISP_SCALE=1.5` | X11 and bare screen: scale factor (default: from `Xft.dpi`, or the monitor's size) |
| `WISP_OUTPUT=HDMI-A-1` | Bare screen: which monitor (default: the first one connected) |
| `WISP_KEYMAP=/path/us.xkb` | Bare screen: keyboard layout, as `xkbcomp` writes it (default: US) |
| `WISP_FONT=/path/font.ttf` | Main UI font |
| `WISP_FONT_FAMILY="Noto Sans"` | UI font family, found by file name (`NotoSans-Regular.ttf`, `-Medium`, `-SemiBold`, `-Bold`) |
| `WISP_MONO_FAMILY=Hack` | Monospace family, found the same way |
| `WISP_FONT_DIR=/path` | Extra directory to search for fonts |
| `WISP_STATS=1` | Print per-frame timings |

## Layout of the code

```text
src/
  app.rs            App trait, Ctx, event loop, Headless driver
  ui/               element tree, layout protocol, events, focus, access.rs (accessibility tree), widgets/
  render/           display list + damage diff, rasterizer, paths
  text/             font files (ttf.rs, cff.rs, var.rs, colr.rs, bitmap.rs), OpenType layout and shaping
                    (ot.rs, shape.rs, indic.rs), Unicode (unicode*.rs, bidi.rs, segment.rs), layout.rs
  image/            DEFLATE/zlib, PNG
  platform/         Backend trait, headless backend, touch.rs (fingers as a pointer)
    linux/          wayland.rs, x11.rs, dbus.rs, atspi.rs, ibus.rs, dnd.rs, keys.rs (XKB), cursor.rs, sys.rs;
                    kms.rs, drm.rs and evdev.rs (the bare screen)
    web/            mod.rs (a page)
    windows/        mod.rs (Win32, IMM), dnd.rs (OLE), uia.rs (UI Automation), com.rs, sys.rs
    macos/          mod.rs (AppKit), dnd.rs, access.rs (NSAccessibility), objc.rs (the runtime)
  desktop.rs        notifications, file dialogs, URIs; desktop/{linux,windows,macos,web}.rs
  bin/              cargo-wisp.rs (`cargo wisp`)
web/                the JavaScript around a program in a page
machine/            a kernel configuration and a script: one bootable file from one program
template/           what `cargo wisp new` writes
fonts/              the fonts `cargo wisp web` puts beside a program
compat/             this crate under the package name `wisp`, for apps that use it by git URL
ci/                 the checks GitHub's Windows and macOS runners run against the real backends
tools/              gen_unicode.py, which writes text/unicode_data.rs from the Unicode data files
```

About 34 000 lines, 2 000 of them generated tables. `unsafe` is used where
wisp calls the operating system: `platform/linux/sys.rs` (the syscalls
that std does not wrap), the Windows and macOS backends and their
`desktop` modules (system libraries, COM and the Objective-C runtime), and
one file descriptor in `wayland.rs`. Each block has a `SAFETY:` comment,
and the crate denies `unsafe_op_in_unsafe_fn`.

## Status and limitations

wisp is young. How far each platform has been checked:

- **Linux** by hand on sway and X11 (Xvfb), with Orca and pyatspi for
  screen readers, IBus and a test Wayland input method, and a GTK app for
  drag and drop; the counter has also run on KWin.
- **Windows** by hand under Wine 11, and on GitHub's Windows Server 2025
  runner in CI: the tests, and a .NET UI Automation client reading and
  driving a running app (`ci/uia.cs`).
- **macOS** only on GitHub's macOS 26 runner (Apple silicon) in CI, with
  input posted through Core Graphics: windows, keys and dead keys, the
  clipboard, drags in and out, a screen-reader client through the
  accessibility API, and the open and save panels (`ci/macos.sh`).
- **Web pages** in Chrome, with a mouse, a keyboard and emulated touch.
  Firefox and Safari have not been tried.
- **Bare screens** in QEMU: a mouse, a keyboard, a multi-touch screen, and a
  program that is the whole machine. Not yet on real hardware.
- Nobody has used wisp yet with Narrator, NVDA or VoiceOver, or with a
  real input method on Windows or macOS. Intel Macs and Windows on Arm
  have not been tried.

The following are not done yet:

- **Text**: no Universal Shaping Engine, so Khmer, Myanmar, Sinhala,
  Tibetan and similar scripts get only the default shaper, and Mongolian,
  N'Ko and Adlam the Arabic one; no Hangul jamo composition. Thai, Lao,
  Khmer and Myanmar break lines only at spaces and punctuation (no
  dictionary). A paragraph takes its direction from its first strong
  character, with no override. Variable TrueType fonts are drawn at their
  default instance, and variation sequences are ignored. Colour fonts use
  their first palette, without SVG glyphs or JPEG and TIFF in `sbix`.
- **Input methods**: on X11 only IBus (no XIM). The candidate list is the
  input method's own window. Screen readers are not told about text being
  composed.
- **Accessibility**: no heading, link, table, menu or tab roles; assistive
  technology cannot replace a field's text, and a range of text reports
  its whole field's bounds (the tree has no glyph positions). wisp does not
  forward keys to the AT-SPI registry, so on Wayland compositors without
  an accessibility keyboard monitor Orca does not hear what is typed.
- **Drag and drop**: text and files only, copy only. No drag image on
  Linux and Windows.
- **Desktop integration**: on macOS notifications come through AppleScript,
  so they show Script Editor as their sender, and a shown one cannot be
  replaced (an app's own notifications need it bundled and signed). On
  Windows they are notification-area balloons. On Linux only the KDE
  portal backend and a freedesktop notification server have been tried.
- **Rendering** is on the CPU. That is quick for application UIs, but it is
  not meant for full-screen 4K animation.
- **Web pages**: screen readers see nothing of a page's app yet, one image
  a window. No file dialogs or notifications, and `Ctx::spawn` runs between
  frames, since a page has no threads.
- **Bare screens**: one monitor, 64-bit Linux, no input methods, no screen
  reader, and no lock on the display when another program wants it (virtual
  terminals are not switched).
- **X11**: core cursor font, no MIT-SHM, and clipboard and drag transfers
  over ~256 KB (INCR) are not supported. Frames are paced by a 60 Hz timer.
- **Wayland**: no `xdg_popup` or subsurfaces (overlays draw inside the
  window; a shell's popups can be overlay layer surfaces). Layer surfaces
  cannot be moved or resized after they open; open a new one.
- **Windows**: while a window is resized through the system frame, its
  content is redrawn only when the button is released. 64-bit only.

## License

MIT, see [LICENSE](LICENSE).
