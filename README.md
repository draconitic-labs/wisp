# wisp

A native desktop app framework in pure Rust, built from scratch with **zero
dependencies**. It is an alternative to Electron and Tauri that ships no
browser engine and no WebView. Its pieces are a windowing layer that speaks
the Wayland and X11 wire protocols, a software renderer, a TrueType text
engine, PNG and zlib codecs, a flex layout engine, a widget set and a D-Bus
client for desktop integration.

![The widget gallery](docs/gallery-light.png)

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
| Runtime shipped with every app | Chromium + Node.js | none, but needs the system WebView (WebKitGTK on Linux) | none: one binary that links only the system C library (libc, libm, libgcc_s) |
| Memory | a browser per app (several processes) | a WebView process plus the Rust host | one process; pixels go straight into shared memory buffers |
| Two languages, a bridge between them | JS ↔ Node IPC | JS ↔ Rust over serialized IPC | one language; UI events are plain Rust enums, with no serialization |
| Rendering differs across machines | consistent (bundled engine) | depends on each OS's WebView version | own renderer and text engine: same pixels everywhere |
| Dependency tree / build time | npm tree | hundreds of crates | empty `[dependencies]` |
| Idle cost | Chromium and Node event loops | WebView event loop | zero wakeups when nothing changes |
| Attack surface | full browser + Node APIs | WebView + IPC allowlist | no HTML/JS interpreter at all |

More detail on each decision is in [DESIGN.md](DESIGN.md).

## Measured

These numbers come from release builds on x86_64 Linux (Rust 1.96). The
on-screen numbers come from a headless sway session. `WISP_STATS=1` prints
per-frame timings and the number of pixels redrawn, so you can check them
yourself.

| | |
|---|---|
| Binary size, `examples/counter` | 734 KiB (`--release`), 665 KiB (`--profile tiny`) |
| Binary size, `examples/gallery` (every widget) | 824 KiB, 736 KiB tiny |
| Binary size, `examples/desktop` (with D-Bus) | 844 KiB, 756 KiB tiny |
| Process start to first frame presented | 2.7 ms counter, 8 ms gallery |
| Resident memory | 9.9 MiB counter (320×240), 11.5 MiB gallery (980×760) |
| Idle (counter, 5 s) | 0 CPU ticks, 0 context switches |
| Animated spinner in the gallery | redraws 320–380 px per frame (just its box), 0.03 ms per frame |
| Full repaint, gallery at 980×760 | about 4.5 ms on one core (`gallery --bench`) |

## Features

- **Windows**: native Wayland (xdg-shell) and X11 backends. Includes
  multiple windows, HiDPI (integer and fractional scaling), server-side
  decorations where offered, a built-in client-side title bar and frame
  where not, interactive move and resize, minimize and maximize, and
  cursor shapes.
- **Rendering**: anti-aliased paths (fills and strokes; lines, quadratic and
  cubic curves, arcs), rounded rectangles with per-corner radii, borders,
  Gaussian box shadows, linear and radial gradients, and images with
  bilinear filtering. Every frame is diffed against the last one and only
  the changed pixels are drawn and sent to the compositor.
- **Text**: TrueType/TTC parser (cmap 4/12, composite glyphs, `kern`),
  subpixel-positioned glyph cache, synthetic bold, word wrapping, alignment,
  hit testing, system font discovery with fallback fonts.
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
  order, layout-aware keyboard (parses the compositor's XKB keymap), key
  repeat, clipboard on both backends.
- **App runtime**: Elm-style `update`/`view`, `Ctx::after` timers,
  `Ctx::spawn` background tasks, `Proxy` for sending messages from any
  thread, light and dark themes.
- **Desktop integration** (`wisp::desktop`, over D-Bus): notifications,
  native open/save dialogs (XDG portal, which works in Flatpak) and opening
  URLs. `wisp::dbus` gives low-level access to any other service.
- **Testing**: `Headless` runs any app without a display. You can inject
  clicks and typing, read pixels and damage, and save PNGs. The repository's
  tests use it.

## Examples

```sh
cargo run --release --example gallery     # every widget
cargo run --release --example todo        # timers, background I/O, 2 windows, shortcuts
cargo run --release --example desktop     # notifications, file dialogs, links
cargo run --release --example counter     # the smallest app
cargo run --release --example raster_demo # the 2D renderer on its own, to a PNG
cargo run --release --example gallery -- --png out.png   # render offscreen
```

## Writing an app

An app is a state type that implements [`App`](src/app.rs): `update` handles a
message and `view` describes the UI for the current state. `view` runs only
after a message. Hover, focus, caret blinking and scrolling repaint without
calling it.

Effects go through `Ctx`:

```rust,no_run
# use wisp::prelude::*;
# use std::time::Duration;
# #[derive(Clone)] enum Msg { Tick, Loaded(String) }
# fn effects(cx: &mut Ctx<Msg>) {
cx.after(Duration::from_secs(1), Msg::Tick);                       // timer
cx.spawn(|| Msg::Loaded(std::fs::read_to_string("notes.txt").unwrap_or_default())); // background task
let proxy = cx.proxy();                                            // send from any thread
std::thread::spawn(move || proxy.send(Msg::Tick));
let about = cx.open_window(WindowOptions::new("About").size(300.0, 200.0));
cx.set_clipboard("copied");
# let _ = about;
# }
```

Custom drawing uses the same painter as the widgets:

```rust,no_run
# use wisp::prelude::*;
# use std::rc::Rc;
use wisp::render::path::Path;
# fn f<M: 'static>() -> Element<M> {
let mut star = Path::new();
star.move_to(50.0, 0.0).line_to(80.0, 100.0).line_to(0.0, 38.0).line_to(100.0, 38.0).line_to(20.0, 100.0).close();
let star = Rc::new(star);
canvas(move |cx, _size| cx.painter.path(&star, None, Color::hex(0xf5b400))).size_px(100.0, 100.0)
# }
```

Apps are testable without a display:

```rust,no_run
# use wisp::prelude::*;
# struct MyApp; #[derive(Clone)] enum Msg {}
# impl App for MyApp { type Message = Msg; fn update(&mut self, _: Msg, _: &mut Ctx<Msg>) {} fn view(&self, _: WindowId) -> Element<Msg> { text("").into() } }
let mut h = Headless::new(MyApp, WindowOptions::new("test").size(300.0, 200.0), 1.0);
h.click(WindowId::MAIN, Point::new(50.0, 30.0));
h.type_text(WindowId::MAIN, "hello");
h.save_png(WindowId::MAIN, "snapshot.png").unwrap();
```

## Environment variables

| Variable | Effect |
|---|---|
| `WISP_BACKEND=wayland\|x11` | Force a backend (default: Wayland if available, then X11) |
| `WISP_CSD=1` | Draw wisp's own title bar even where the compositor offers decorations |
| `WISP_SCALE=1.5` | Scale factor on X11 (default: from `Xft.dpi`) |
| `WISP_FONT=/path/font.ttf` | Main UI font |
| `WISP_FONT_DIR=/path` | Extra directory to search for fonts |
| `WISP_STATS=1` | Print per-frame timings |

## Layout of the code

```text
src/
  app.rs            App trait, Ctx, event loop, Headless driver
  ui/               element tree, layout protocol, events, focus, widgets/
  render/           display list + damage diff, rasterizer, paths
  text/             TrueType parser, font discovery, layout, glyph cache
  image/            DEFLATE/zlib, PNG
  platform/         Backend trait, headless backend
    linux/          wayland.rs, x11.rs, dbus.rs, keys.rs (XKB), cursor.rs (Xcursor), sys.rs (syscalls)
  desktop.rs        notifications, file dialogs, URIs
```

About 13 000 lines. `unsafe` is limited to `platform/linux/sys.rs` (the
syscalls that std does not wrap) and a few marked spots, each with a
`SAFETY:` comment.

## Status and limitations

wisp is young. The following are not done yet:

- **Platforms**: Linux only (Wayland and X11). Windows and macOS need a
  backend each; the `Backend` trait in `src/platform/mod.rs` is the porting
  surface.
- **Text**: no complex shaping (ligatures, GPOS kerning, Indic or Arabic
  scripts), no right-to-left text, and no color emoji. Only TrueType
  (`glyf`) outlines are read, so CFF-based `.otf` fonts are skipped.
- **Input**: no input methods (IME), compose key or dead keys.
- **Accessibility**: no screen-reader support (AT-SPI) yet.
- **Rendering** is on the CPU. That is quick for application UIs, but it is
  not meant for full-screen 4K animation.
- **X11**: core cursor font, no MIT-SHM, and clipboard transfers over
  ~256 KB (INCR) are not supported. Frames are paced by a 60 Hz timer.
- **Wayland**: no popups or subsurfaces (overlays draw inside the window)
  and no drag and drop.
- **Desktop integration** has been tested with the KDE portal backend
  (open, save and cancel) and a freedesktop notification server. GNOME and
  wlroots portal backends have not been tried.

## License

MIT, see [LICENSE](LICENSE).
