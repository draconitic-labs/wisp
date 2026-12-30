# wisp

wisp is a Rust framework for native desktop apps on Linux, Windows and macOS. The same Rust program handles input, lays out widgets and draws the window on the CPU. It also runs in a web page, and on a Linux screen with no desktop. The crate has no dependencies and needs no browser or WebView: `cargo tree` prints your app and wisp, and ends there.

![A coffee roaster's panel, with a temperature curve, beans turning in a drum, and sliders for gas and air](docs/roaster.png)

[Try this panel in your browser](https://draconitic.com/wisp/), or run it here with `cargo run --release --example roaster`.

## Start an app

Use Rust 1.85 or newer. `cargo wisp new` writes a small to-do app with a test, and a GitHub workflow that builds it for Linux, Windows, macOS and the web.

```sh
cargo install --git https://github.com/draconitic-labs/wisp --tag v0.1.0
cargo wisp new hello
cd hello
cargo run          # opens a window
cargo wisp web     # serves the same app at http://127.0.0.1:8080
```

The web build needs the `wasm32-wasip1` target (`rustup target add wasm32-wasip1`). The [guide](docs/guide.md) answers the next questions: layout, background work, more windows, themes and fonts, drawing, dialogs, tests, shipping, the web, and devices with no desktop.

## Examples

![The widget gallery](docs/gallery-light.png)

From the repository root, run the counter for a small working app, or open the gallery to try the widgets. The last two commands write images without opening a window.

```sh
cargo run --release --example gallery     # every widget
cargo run --release --example todo        # timers, background I/O, 2 windows, shortcuts
cargo run --release --example desktop     # notifications, file dialogs, links
cargo run --release --example counter     # the smallest app
cargo run --release --example roaster     # a machine's panel: a live chart, sliders, a layout for phones
cargo run --release --example shell_surfaces # Wayland: a panel with a popup; `-- --lock` locks the session
cargo run --release --example raster_demo # the 2D renderer on its own, to a PNG
cargo run --release --example gallery -- --png out.png   # render offscreen
```

## Writing an app

An app stores its state in a type that implements [`App`](src/app.rs). The counter holds one number. Clicking a button sends a `Msg::Add` message with either `1` or `-1`. The `update` method adds that amount, and `view` describes the controls and the new value.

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

After the first layout, wisp calls `view` when the app receives a message. Hovering, moving focus, scrolling or blinking the caret can repaint a widget without rebuilding the view.

### Timers, tasks and windows

Use `Ctx` when an update needs to do more than change the application's state. A timer or background task can send back a message. A `Proxy` also lets a thread you created send messages to the app.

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

### Custom drawing

A `canvas` uses the same painter as the built-in widgets. This example closes a five-pointed star and fills it with gold.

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

### Tests without a display

`Headless` can send clicks and text, inspect the pixels that changed, read the accessibility tree and save a snapshot.

```rust,no_run
# use wisp::prelude::*;
# struct MyApp; #[derive(Clone)] enum Msg {}
# impl App for MyApp { type Message = Msg; fn update(&mut self, _: Msg, _: &mut Ctx<Msg>) {} fn view(&self, _: WindowId) -> Element<Msg> { text("").into() } }
let mut h = Headless::new(MyApp, WindowOptions::new("test").size(300.0, 200.0), 1.0);
h.click(WindowId::MAIN, Point::new(50.0, 30.0));
h.type_text(WindowId::MAIN, "hello");
h.save_png(WindowId::MAIN, "snapshot.png").unwrap();
```

## How wisp draws a window

The platform backend opens a native window. Your Rust code passes messages as ordinary enums within one process. wisp compares each frame with the last one and sends only the changed pixels to the compositor. When nothing changes, the app can sleep until an event arrives.

The executable uses system libraries. On Linux it links to `libc`, `libm` and `libgcc_s`. On Windows and macOS it calls the operating system's libraries and frameworks. In a web page it reaches the browser through 800 lines of JavaScript in [`web/`](web), without wasm-bindgen. An extension can share the event loop through `wisp::ext` and bring its own dependencies, for example to add a webview. [DESIGN.md](DESIGN.md) explains these choices.

## Features

### Windows, layout and widgets

The Linux backends speak Wayland (xdg-shell) and X11 directly. Windows uses Win32 and macOS uses AppKit through the Objective-C runtime. Each backend supports multiple windows, integer and fractional display scaling, cursor shapes, moving, resizing, minimizing and maximizing. wisp draws its own title bar and frame when the system does not provide them.

On Wayland, wisp can also draw the parts of a desktop: panels, docks, wallpapers, notifications and lock screens, as layer surfaces (`zwlr_layer_shell_v1`) and session lock surfaces (`ext_session_lock_v1`). The other backends refuse these roles.

Use rows, columns, stacks, containers and spacers to lay out a view. Flex layouts support gaps, padding, wrapping, alignment and justification. Size elements with `Shrink`, `Fill`, `Portion(n)` or `Px(n)`.

Text fields support selection, the clipboard and one or more lines. The other widgets include text, five button styles, icon buttons, checkboxes, switches, radio buttons, sliders, progress bars, spinners, scroll views, images, vector icons, dividers and a drawing canvas. The virtual list builds only the visible rows. The gallery uses it for 100,000 entries.

### Graphics and type

The renderer draws anti-aliased fills and strokes, including lines, quadratic and cubic curves and arcs. It supports rounded corners with separate radii, borders, Gaussian box shadows, linear and radial gradients and bilinear image filtering. The PNG codec handles all color types, bit depths, interlacing and transparency. It includes its own DEFLATE implementation for reading and writing PNG files.

wisp discovers system fonts and chooses fallback fonts by script. It reads TrueType, CFF and CFF2 outlines, including TrueType collections and variable CFF2 fonts. It caches glyphs at subpixel positions and supports synthetic bold, alignment, hit testing and color emoji in COLR v0 and v1, CBDT and sbix.

OpenType shaping uses GSUB and GPOS with support for Arabic, Syriac, Hebrew, Thai, Lao and nine Indic scripts. Unicode 18 data supplies bidirectional layout (UAX #9), line breaks (UAX #14) and grapheme boundaries (UAX #29). The caret, selection and arrow keys follow bidirectional text.

### Input and accessibility

Touchscreens work under Wayland, in web pages and on bare screens: taps, scrolling that keeps its momentum, and dragging.

Widgets handle clicks, click counts, the mouse wheel, key repeat, keyboard focus, Tab order and clipboard operations. On Linux, wisp reads the compositor's XKB keymap. Input methods display the text being composed inside the field. Windows and macOS handle dead keys in the backend. Linux delegates them to the input method.

Each widget describes its role, name, value, state, text, selection and actions in the accessibility tree. Widgets can also choose which files and text they accept or offer in a drag.

| Platform | Input method | Drag and drop | Screen readers |
| --- | --- | --- | --- |
| Wayland | text-input-v3 | Wayland data device | AT-SPI2 |
| X11 | IBus | XDND | AT-SPI2 |
| Windows | IMM | OLE | UI Automation |
| macOS | `NSTextInputClient` | AppKit | NSAccessibility |
| Web page | the browser's | files and text dropped in | not yet |
| Bare screen | none | within the app | none |

### Web pages

Compiled for `wasm32-wasip1`, a program draws each of its windows on a canvas. The first fills its place in the page and others float over it. The keyboard, input methods, touch, the clipboard and dropped files reach the app as they do on a desktop, and `std::fs` reads and writes files the page keeps in memory.

### Screens with no desktop

On a Linux machine with no display server, wisp shows its pixels through the kernel (KMS) and reads keyboards, mice, touchpads and touchscreens itself (evdev). It can be the only program running. [`machine/`](machine) builds one file holding a Linux kernel and your program, which starts from a PC's firmware.

### Desktop services

`wisp::desktop` lets you show notifications, open native file dialogs, open URLs and reveal files in the file manager. On Linux, it talks to the XDG desktop portal and notification server over D-Bus. The portal also works in Flatpak. Use `wisp::dbus` for other services. Windows uses the shell, and macOS uses AppKit panels, Launch Services and AppleScript.

The runtime supports light and dark themes.

## Measured

The figures below come from release builds on x86_64 Linux with Rust 1.96: the sizes on 30 December 2026, the rest on 7 December. The on-screen measurements are medians of 11 starts in a headless sway session. Set `WISP_STATS=1` to print frame timings and the number of pixels redrawn.

| Measurement | Result |
|---|---|
| Binary size, `examples/counter` | 1.54 MiB (`--release`), 1.33 MiB (`--profile tiny`) |
| Binary size, `examples/gallery` (every widget) | 1.65 MiB, 1.42 MiB tiny |
| Binary size, `examples/desktop` (with D-Bus) | 1.57 MiB, 1.36 MiB tiny |
| Process start to first frame presented | 2.8 ms counter, 9.6 ms gallery |
| Resident memory | 10.6 MiB counter (320×240), 15.4 MiB gallery (980×760) |
| Idle (counter, 5 s) | 0 CPU ticks, 0 context switches |
| Animated spinner in the gallery | redraws 320–380 px per frame (just its box), 0.03 ms per frame |
| Full repaint, gallery at 980×760 | about 4.3 ms on one core (`gallery --bench`) |

### The same app in other toolkits

A small to-do list, written once with each and built from nothing on GitHub's four-core Linux runners on 30 December 2026. Build times are the median of at least three runs. [The programs and the script](https://github.com/draconitic-labs/wisp/tree/compare/compare) are on the `compare` branch, with what to know when reading the numbers.

| | Crates compiled | First release build | Program |
|---|---|---|---|
| wisp | 1 | 32 s | 1.7 MB |
| iced 0.14 | 243 | 2 min 56 s | 11.1 MB |
| Tauri 2 | 253 | 2 min 05 s | 4.7 MB, and the system's WebKitGTK |
| egui 0.38 | 281 | 3 min 47 s | 15.3 MB |
| Slint 1.19 | 348 | 3 min 40 s | 17.6 MB |

The others do things wisp doesn't. egui, iced and Slint draw on the GPU, and Tauri has a whole web engine.

## Environment variables

| Variable | Effect |
|---|---|
| `WISP_BACKEND=wayland\|x11\|kms` | Choose the Linux backend. By default wisp tries Wayland first, then X11, then the bare screen. |
| `WISP_CSD=1` | On Linux, draw wisp's own title bar even where the compositor offers decorations |
| `WISP_SCALE=1.5` | Set the scale factor on X11 and bare screens. The default comes from `Xft.dpi` or the monitor's size. |
| `WISP_OUTPUT=HDMI-A-1` | Bare screen: which monitor to use. The default is the first one connected. |
| `WISP_KEYMAP=/path/us.xkb` | Bare screen: keyboard layout, as `xkbcomp` writes it. The default is US. |
| `WISP_FONT=/path/font.ttf` | Main UI font |
| `WISP_FONT_FAMILY="Noto Sans"` | UI font family, found by file name (`NotoSans-Regular.ttf`, `-Medium`, `-SemiBold`, `-Bold`, or `NotoSans[wght].ttf`) |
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
compat/             this crate under its first package name, `wisp`
ci/                 the checks GitHub's Windows and macOS runners run against the real backends
tools/              gen_unicode.py, which writes text/unicode_data.rs from the Unicode data files
```

About 2,000 of the roughly 43,000 lines are generated tables. Unsafe Rust is concentrated in operating system calls, including Linux system calls in `platform/linux/sys.rs`, a file descriptor in `wayland.rs` and the Windows and macOS system interfaces. Each unsafe block has a `SAFETY:` comment. The crate denies `unsafe_op_in_unsafe_fn`.

## Status and limitations

### Platform testing

- **Linux.** The automated tests run on x86-64 and ARM. Manual tests, on x86-64, covered sway and X11 under Xvfb, Orca and pyatspi, IBus, a Wayland test input method and drag and drop with a GTK app. The counter also ran on KWin.
- **Windows.** Testing included Wine 11 and GitHub's Windows Server 2025 runner. A [.NET UI Automation client](ci/uia.cs) reads and controls a running app.
- **macOS.** The [CI test](ci/macos.sh) runs on Apple silicon with macOS 26. It posts input through Core Graphics and exercises windows, keys, dead keys, the clipboard, drag and drop in both directions, accessibility and the open and save panels.
- **Web pages.** Tests covered Chrome with a mouse, a keyboard and emulated touch, and Firefox and WebKitGTK with a mouse.
- **Bare screens.** Tests covered QEMU with a mouse, a keyboard, a multi-touch screen, and a program that was the whole machine. [One check](ci/machine.py) starts that machine from a USB stick under UEFI, with its mouse and keyboard on a USB hub, and with as little as 48 MB of memory.

Testing has yet to cover Safari on a Mac or an iPhone, a bare screen on real hardware, Narrator, NVDA, VoiceOver, real input methods on Windows and macOS, Intel Macs or Windows on Arm.

### Text and accessibility limits

Khmer, Myanmar, Sinhala and Tibetan use the default shaper because wisp lacks the Universal Shaping Engine. Mongolian, N'Ko and Adlam use the Arabic shaper. Hangul jamo composition is unavailable. Thai, Lao, Khmer and Myanmar break lines only at spaces and punctuation. The first strong character sets the paragraph direction, with no override.

Variable TrueType fonts use the default instance. wisp ignores variation sequences and uses the first color palette. It cannot draw SVG glyphs or JPEG and TIFF images in `sbix`.

X11 supports IBus only, with no XIM support. The input method displays its own candidate window. Screen readers do not receive text while it is being composed. On Wayland, Orca needs a compositor with an accessibility keyboard monitor to hear typing because wisp does not forward keys to the AT-SPI registry.

The accessibility tree lacks heading, link, table, menu and tab roles. Assistive technology cannot replace a field's text. A text range reports the bounds of the whole field because the tree stores no glyph positions.

### Window and desktop limits

- Drag and drop copies text and files. Linux and Windows show no drag image.
- On macOS, Script Editor appears as the sender of AppleScript notifications. Once displayed, a notification cannot be replaced. Sending notifications under an app's own name requires a signed app bundle. Windows uses notification-area balloons. Linux tests covered the KDE portal and a freedesktop notification server.
- CPU rendering targets application interfaces. Full-screen 4K animation is outside its intended use.
- X11 paces frames at 60 Hz and uses the core cursor font. It lacks MIT-SHM and the INCR protocol for clipboard and drag transfers over roughly 256 KB.
- Wayland draws overlays inside the window and has no popups or subsurfaces. Layer surfaces cannot be moved or resized after they open.
- In a web page, screen readers get one image for each window. There are no file dialogs or notifications, and `Ctx::spawn` runs between frames because the page has no threads.
- Bare screens use one monitor on 64-bit Linux, with no input methods or screen reader. wisp does not switch virtual terminals.
- Windows requires a 64-bit system. During a resize through the system frame, the window redraws when you release the mouse button.

## License

wisp uses the [MIT License](LICENSE).
