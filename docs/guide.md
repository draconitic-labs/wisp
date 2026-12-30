# Guide

The questions that come up first, in the order they usually do.

- [How do I start?](#how-do-i-start)
- [How does an app fit together?](#how-does-an-app-fit-together)
- [How do I lay things out?](#how-do-i-lay-things-out)
- [How do I do something slow without freezing the window?](#how-do-i-do-something-slow-without-freezing-the-window)
- [How do I open a second window?](#how-do-i-open-a-second-window)
- [How do I change colours and fonts?](#how-do-i-change-colours-and-fonts)
- [How do I show pictures, or draw my own?](#how-do-i-show-pictures-or-draw-my-own)
- [How do I open files and links?](#how-do-i-open-files-and-links)
- [How do I test an app?](#how-do-i-test-an-app)
- [How do I give it to people?](#how-do-i-give-it-to-people)
- [How do I put it on a web page?](#how-do-i-put-it-on-a-web-page)
- [How do I run it on a device with no desktop?](#how-do-i-run-it-on-a-device-with-no-desktop)
- [What should I not use it for?](#what-should-i-not-use-it-for)

## How do I start?

```sh
cargo install --git https://github.com/draconitic-labs/wisp --tag v0.1.0
cargo wisp new hello
cd hello
cargo run
```

That makes a to-do list of about seventy lines with a test, and a GitHub
workflow that builds it for Linux, Windows, macOS and the web. To add wisp to
a package you already have:

```toml
[dependencies]
wisp = { package = "wisp-gui", git = "https://github.com/draconitic-labs/wisp", tag = "v0.1.0" }
```

## How does an app fit together?

Your app is one struct. `view` says what the window shows for the struct as it
is now, widgets send messages, and `update` changes the struct when one
arrives. Then `view` runs again, and wisp redraws the pixels that differ.

```rust
use wisp::prelude::*;

struct Light { on: bool }

#[derive(Clone)]
enum Msg { Switched(bool) }

impl App for Light {
    type Message = Msg;

    fn update(&mut self, msg: Msg, _cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Switched(on) => self.on = on,
        }
    }

    fn view(&self, _window: WindowId) -> Element<Msg> {
        col![
            switch(self.on, "Light").on_change(Msg::Switched),
            text(if self.on { "It is bright in here." } else { "It is dark in here." }),
        ]
        .gap(12.0)
        .padding(20.0)
        .into()
    }
}
```

`view` runs only after a message. Hovering, typing carets, scrolling and
spinners repaint on their own.

Key presses that no widget used come to `on_key`, which is where shortcuts go:

```rust
use wisp::prelude::*;

#[derive(Clone)]
enum Msg { Save }

fn shortcut(key: &KeyEvent) -> Option<Msg> {
    match key.key {
        Key::Char('s') if key.mods.ctrl => Some(Msg::Save),
        _ => None,
    }
}
```

## How do I lay things out?

With rows and columns. Anything can be told to fill the space that is left,
and `spacer()` pushes its neighbours apart.

```rust
use wisp::prelude::*;

fn mail<M: 'static>(subject: String, body: String) -> Element<M> {
    col![
        row![heading(subject), spacer(), text("Today").muted()].gap(8.0),
        hdivider(),
        scroll(text(body)).fill(),
    ]
    .gap(12.0)
    .padding(16.0)
    .fill()
}
```

| | |
|---|---|
| `col![…]`, `row![…]` | one below the other, side by side |
| `.gap(8.0)`, `.padding(16.0)` | space between, space around |
| `.fill()`, `.fill_width()` | take the space that is left |
| `.width(Length::Portion(2))` | share it, two parts to a neighbour's one |
| `.size_px(200.0, 80.0)` | exactly this size |
| `stack![…]` | on top of each other |
| `container(x).background(…).radius(8.0)` | a card |
| `virtual_list(len, height, build)` | very long lists: builds only the rows in view |

A list from data is a `Vec` of elements: `column(items.iter().map(row_for).collect())`.
If rows can be removed or reordered, give each one `.key(id)`, so a text
field's caret stays with its row.

To lay a narrow window out differently, as a phone needs, keep its width.
`on_resize` hears the size when a window opens and whenever it changes:

```rust
use wisp::prelude::*;

struct Notes { narrow: bool }

#[derive(Clone)]
enum Msg { Narrow(bool) }

impl App for Notes {
    type Message = Msg;

    fn on_resize(&mut self, _window: WindowId, size: Size) -> Option<Msg> {
        Some(Msg::Narrow(size.w < 600.0))
    }

    fn update(&mut self, Msg::Narrow(narrow): Msg, _cx: &mut Ctx<Msg>) {
        self.narrow = narrow;
    }

    fn view(&self, _window: WindowId) -> Element<Msg> {
        let (list, note) = (text("All notes"), text("This note"));
        if self.narrow { col![list, note].into() } else { row![list, note].into() }
    }
}
```

## How do I do something slow without freezing the window?

Hand it to `cx.spawn`. It runs on another thread, and what it returns arrives
in `update` as a message.

```rust
use std::time::Duration;
use wisp::prelude::*;

enum Msg { Load, Loaded(Result<String, String>), Tick }

fn update(msg: Msg, cx: &mut Ctx<Msg>) {
    match msg {
        Msg::Load => cx.spawn(|| Msg::Loaded(std::fs::read_to_string("big.txt").map_err(|e| e.to_string()))),
        Msg::Loaded(Ok(text)) => println!("{} bytes", text.len()),
        Msg::Loaded(Err(problem)) => eprintln!("{problem}"),
        // A timer: this message again in a second.
        Msg::Tick => cx.after(Duration::from_secs(1), Msg::Tick),
    }
}
```

For something that keeps reporting (a download, a socket, an async runtime of
your own), take `cx.proxy()` to its thread and call `proxy.send(msg)` as often
as you like.

## How do I open a second window?

`cx.open_window` returns the new window's id. `view` gets the id of the window
it is drawing.

```rust
use wisp::prelude::*;

#[derive(Default)]
struct Notes { about: Option<WindowId> }

#[derive(Clone)]
enum Msg { About }

impl App for Notes {
    type Message = Msg;

    fn update(&mut self, Msg::About: Msg, cx: &mut Ctx<Msg>) {
        if self.about.is_none() {
            self.about = Some(cx.open_window(WindowOptions::new("About").size(300.0, 160.0)));
        }
    }

    fn view(&self, window: WindowId) -> Element<Msg> {
        if Some(window) == self.about {
            return text("Notes 1.0").el().center();
        }
        button("About").on_press(Msg::About).into()
    }

    fn close_requested(&mut self, window: WindowId, _cx: &mut Ctx<Msg>) -> bool {
        if Some(window) == self.about {
            self.about = None;
        }
        true
    }
}
```

The program ends when its last window closes, or on `cx.quit()`.

## How do I change colours and fonts?

`App::theme` returns the colours. Start from `Theme::light()` or
`Theme::dark()` and change what you like. It is asked again after every
message, so a theme can depend on your state.

```rust
use wisp::prelude::*;

fn theme() -> Theme {
    Theme { primary: Color::hex(0x0f766e), focus: Color::hex(0x0f766e).with_alpha(0.4), radius: 10.0, ..Theme::light() }
}
```

wisp uses the system's fonts. To ship your own, so that the app looks the same
everywhere, put the files in the program:

```rust,ignore
fn fonts(&self, fonts: &mut Fonts) {
    fonts.embed(FamilyId::SANS, Weight::Regular, include_bytes!("Inter-Regular.ttf")).unwrap();
    fonts.embed(FamilyId::SANS, Weight::Bold, include_bytes!("Inter-Bold.ttf")).unwrap();
}
```

Arabic, Hebrew, Thai, the Indic scripts, emoji and right-to-left text work,
with fonts found for them on the system.

## How do I show pictures, or draw my own?

PNG is built in. Load an image once, keep it in your state, and show it with
`image(&self.photo)`.

```rust
use wisp::prelude::*;

fn load(bytes: &[u8]) -> Option<Image> {
    Image::from_png(bytes).ok()
}
```

`canvas` gives you the painter that the widgets use: shapes, lines, gradients,
shadows and text.

```rust
use std::rc::Rc;
use wisp::prelude::*;
use wisp::render::path::Path;

fn star<M: 'static>(color: Color) -> Element<M> {
    let mut p = Path::new();
    p.move_to(50.0, 0.0).line_to(80.0, 100.0).line_to(0.0, 38.0).line_to(100.0, 38.0).line_to(20.0, 100.0).close();
    let p = Rc::new(p);
    canvas(move |cx, _size| cx.painter.path(&p, None, color)).size_px(100.0, 100.0)
}
```

Most widgets of your own are functions like these, made from the ones that
exist. For one that handles its own input, implement `wisp::ui::Widget`: every
widget in `src/ui/widgets` is written against that same trait.

## How do I open files and links?

`wisp::desktop` has the system's dialogs, notifications, opening a link, and
showing a file in the file manager. These calls wait for an answer, so they
belong in `cx.spawn`.

```rust
use std::path::PathBuf;
use wisp::desktop::FileDialog;
use wisp::prelude::*;

enum Msg { Picked(Vec<PathBuf>) }

fn pick(cx: &mut Ctx<Msg>) {
    cx.spawn(|| Msg::Picked(FileDialog::new().title("Open picture").filter("Pictures", &["*.png"]).open().unwrap_or_default()));
}
```

To let people drop files on the window, wrap something in `drop_target(…)`.

## How do I test an app?

`Headless` runs the real app without a display. Click, type, and look at the
state, the pixels, or what a screen reader would be told.

```rust
use wisp::prelude::*;

struct Name(String);

impl App for Name {
    type Message = String;
    fn update(&mut self, name: String, _cx: &mut Ctx<String>) {
        self.0 = name;
    }
    fn view(&self, _window: WindowId) -> Element<String> {
        text_input(&self.0).on_input(|name| name).fill_width()
    }
}

let mut app = Headless::new(Name(String::new()), WindowOptions::new("").size(200.0, 40.0), 1.0);
app.click(WindowId::MAIN, Point::new(100.0, 15.0));
app.type_text(WindowId::MAIN, "Ada");
assert_eq!(app.app().0, "Ada");
```

`app.save_png(WindowId::MAIN, "window.png")` writes a screenshot, which also
makes pictures for a README.

## How do I give it to people?

`cargo build --release` makes one file with nothing beside it.

- **Linux**: it needs only the C library. Build on the oldest system you want
  to support, or add the target `x86_64-unknown-linux-musl` for a static
  binary that runs on any distribution.
- **Windows**: `#![windows_subsystem = "windows"]` at the top of `main.rs`
  keeps a console from opening. `cargo wisp new` puts it there.
- **macOS**: a bare binary runs. For an icon and a name in the Dock, put it in
  an `.app` folder with an `Info.plist`, and sign it.

wisp makes no installers. The usual tools for each system take the binary as
they would any other.

## How do I put it on a web page?

```sh
rustup target add wasm32-wasip1
cargo wisp web
```

The same program, compiled to WebAssembly, at <http://localhost:8080>. With
`--out folder` you get the files to upload anywhere. Phones work too: taps,
scrolling with a finger, the on-screen keyboard.

For a page of your own, take the files and start the program in any element:

```js
import { run } from './page.js';
run('app.wasm', { into: document.querySelector('#demo'), fonts: ['Inter-Regular.ttf'] });
```

There it leaves the wheel to the page until someone clicks it. The top of
[`page.js`](../web/page.js) lists the rest of the options.

A page has no threads, so `cx.spawn` runs its work between frames, and no file
dialogs: people drop files on the page, and the app reads them with `std::fs`.

## How do I run it on a device with no desktop?

Start it from a text console, a service or a boot script. When there is no
Wayland or X11 to talk to, wisp takes the screen itself, through the kernel,
and reads the keyboard, mouse and touchscreen. The first window fills the
screen.

The user needs to be in the groups `video` and `input`.

It can also be the only program on the machine. [`machine/`](../machine) puts a
wisp program and a Linux kernel into one file that a PC starts from its
firmware: no distribution, no init system, no shell.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
machine/build.sh linux-6.18 target/x86_64-unknown-linux-musl/release/hello fonts hello.efi
qemu-system-x86_64 -enable-kvm -m 256 -vga virtio -kernel hello.efi
```

`linux-6.18` is the kernel's source, unpacked from [kernel.org](https://kernel.org),
and `machine` and `fonts` are the folders of those names in this repository.
For a PC, copy `hello.efi` to a FAT-formatted USB stick as
`EFI/BOOT/BOOTX64.EFI`. Ctrl+Alt+Backspace closes the program, and the machine
switches off. This has run in QEMU, with 48 MB of memory and up, and not yet on
a real machine.

## What should I not use it for?

- **Full-screen video or 3D.** wisp draws on the CPU and only what changed.
  That suits forms, lists, editors and dashboards.
- **Web content.** There is no HTML in wisp. The add-on
  [wisp-webview](https://github.com/draconitic-labs/wisp-webview) puts the
  system's web view in a window.
- **Phones as native apps.** They work through the web page only.
- **An app that must look like the platform's own controls.** wisp draws its
  own, the same on every system.

[Status and limitations](../README.md#status-and-limitations) lists what is
missing in detail.
