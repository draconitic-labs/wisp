//! A check of wisp's macOS backend for CI. It opens a window, posts real
//! input through Core Graphics from another thread (as a person's mouse and
//! keyboard would arrive), and prints each event the backend reports, one
//! per line, for `ci/macos.sh` to look for. Screenshots go to the folder
//! named by `WISP_PROBE_SHOTS`.

#[cfg(target_os = "macos")]
fn main() {
    probe::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("the probe is for macOS");
}

#[cfg(target_os = "macos")]
mod probe {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;
    use wisp::event::{DragData, ImeState};
    use wisp::geom::Rect;
    use wisp::platform::{Backend, PlatformEvent, Waker, WindowOptions, default_backend};
    use wisp::ui::WindowRequest;

    enum Cmd {
        ClipboardSet(&'static str),
        ClipboardGet,
        TextField,
        /// Whether drags over the window would be taken.
        Accept(bool),
        /// Start dragging this out, from the button held down.
        Drag(DragData),
        Maximize,
        Quit,
    }

    /// Dark blue, with a green square at the top-left corner and a red one
    /// at the bottom-right, to show the pixels' orientation.
    fn draw(b: &mut dyn Backend, w: u64) {
        if !b.can_present(w) {
            return;
        }
        b.present(w, None, &mut |t, _| {
            let (tw, th) = (t.width as usize, t.height as usize);
            for y in 0..th {
                for x in 0..tw {
                    let c = if x < 80 && y < 80 {
                        0xFF20C040
                    } else if x + 80 >= tw && y + 80 >= th {
                        0xFFE03030
                    } else {
                        0xFF203060
                    };
                    t.data[y * t.stride + x] = c;
                }
            }
        });
    }

    pub fn main() {
        let mut b = default_backend().expect("backend");
        let w = b.create_window(&WindowOptions::new("wisp probe").size(400.0, 300.0)).expect("window");
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel();
        let waker = b.waker();
        std::thread::spawn(move || driver(tx, waker, ready_rx));
        let mut ready = Some(ready_tx);
        let mut out = Vec::new();
        let mut accept = false;
        loop {
            out.clear();
            b.wait(Some(Duration::from_secs(90)), &mut out).expect("wait");
            if out.is_empty() {
                println!("woke with no event");
            }
            for e in &out {
                println!("event {e:?}");
                match e {
                    PlatformEvent::Configure { .. } | PlatformEvent::Expose(_) => {
                        draw(&mut *b, w);
                        if let Some(r) = ready.take() {
                            let _ = r.send(());
                        }
                    }
                    PlatformEvent::DragOver(..) => b.drag_status(w, accept),
                    PlatformEvent::DragEnded(_, taken) => println!("drag ended: taken={taken}"),
                    PlatformEvent::CloseRequested(_) => {
                        println!("close requested");
                        b.destroy_window(w);
                        return;
                    }
                    _ => {}
                }
            }
            while let Ok(c) = rx.try_recv() {
                match c {
                    Cmd::ClipboardSet(s) => {
                        b.clipboard_set(s.to_string());
                        println!("clipboard set to {s:?}");
                    }
                    Cmd::ClipboardGet => println!("clipboard holds {:?}", b.clipboard_get()),
                    Cmd::TextField => {
                        b.set_ime(w, Some(ImeState { caret: Rect::new(20.0, 20.0, 2.0, 16.0), ..Default::default() }));
                        println!("text field focused");
                    }
                    Cmd::Accept(a) => accept = a,
                    Cmd::Drag(d) => b.start_drag(w, d),
                    Cmd::Maximize => b.window_request(w, WindowRequest::ToggleMaximize),
                    Cmd::Quit => {
                        println!("quitting");
                        b.destroy_window(w);
                        return;
                    }
                }
            }
        }
    }

    const OPTION: u64 = 0x0008_0000;
    const COMMAND: u64 = 0x0010_0000;

    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn shot(name: &str) {
        if let Ok(dir) = std::env::var("WISP_PROBE_SHOTS") {
            let path = format!("{dir}/{name}.png");
            let ok = std::process::Command::new("screencapture").args(["-x", &path]).status().is_ok_and(|s| s.success());
            println!("driver: screenshot {path} {}", if ok { "taken" } else { "failed" });
        }
    }

    fn driver(tx: Sender<Cmd>, waker: Waker, ready: Receiver<()>) {
        let send = |c: Cmd| {
            let _ = tx.send(c);
            waker();
        };
        if ready.recv_timeout(Duration::from_secs(20)).is_err() {
            println!("driver: the window never drew");
            send(Cmd::Quit);
            return;
        }
        pause(1500);
        println!("driver: may post events: {}", post::allowed());
        shot("1-window");
        let c = post::screen_center();
        println!("driver: click at {:.0},{:.0} on the screen", c.x, c.y);
        post::mouse(post::MOUSE_MOVED, c);
        pause(300);
        post::mouse(post::LEFT_DOWN, c);
        pause(100);
        post::mouse(post::LEFT_UP, c);
        pause(500);
        println!("driver: scroll 3 lines");
        post::scroll(-3);
        pause(500);
        println!("driver: key a");
        post::key(0x00, 0);
        pause(500);
        send(Cmd::TextField);
        pause(500);
        println!("driver: key b");
        post::key(0x0B, 0);
        pause(500);
        println!("driver: option-e then e");
        post::key(0x0E, OPTION);
        pause(300);
        post::key(0x0E, 0);
        pause(500);
        println!("driver: option-e then left arrow");
        post::key(0x0E, OPTION);
        pause(300);
        post::key(0x7B, 0);
        pause(500);
        send(Cmd::ClipboardSet("wisp-out"));
        pause(500);
        let pasted = std::process::Command::new("pbpaste").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        println!("driver: pbpaste gives {pasted:?}");
        let copied = std::process::Command::new("sh").args(["-c", "printf from-pbcopy | pbcopy"]).status().is_ok_and(|s| s.success());
        println!("driver: pbcopy ran: {copied}");
        pause(300);
        send(Cmd::ClipboardGet);
        pause(500);
        // Drags within the window, which is both their source and their
        // destination: text taken, a file taken, then text refused.
        let file = std::env::temp_dir().join("wisp-probe-drop.txt");
        let _ = std::fs::write(&file, "dropped");
        let drags = [("text", DragData::Text("dragged text".into()), true), ("a file", DragData::Files(vec![file]), true), ("text, refused", DragData::Text("refused text".into()), false)];
        for (what, data, accept) in drags {
            println!("driver: drag {what}");
            send(Cmd::Accept(accept));
            let from = post::CGPoint { x: c.x - 100.0, y: c.y };
            post::mouse(post::MOUSE_MOVED, from);
            pause(200);
            post::mouse(post::LEFT_DOWN, from);
            pause(300);
            send(Cmd::Drag(data));
            pause(300);
            for i in 1..=20 {
                post::mouse(post::LEFT_DRAGGED, post::CGPoint { x: from.x + 10.0 * i as f64, y: from.y });
                pause(30);
            }
            pause(500);
            post::mouse(post::LEFT_UP, post::CGPoint { x: from.x + 200.0, y: from.y });
            pause(1000);
        }
        // Out of the window, where AppKit's dragging session takes it, and
        // back in to drop. The window spans 200 points either side of the
        // centre.
        println!("driver: drag text out and back");
        send(Cmd::Accept(true));
        let from = post::CGPoint { x: c.x - 100.0, y: c.y };
        post::mouse(post::MOUSE_MOVED, from);
        pause(200);
        post::mouse(post::LEFT_DOWN, from);
        pause(300);
        send(Cmd::Drag(DragData::Text("round trip".into())));
        pause(300);
        let path = (1..=20).map(|i| from.x + 18.0 * i as f64).chain((1..=12).map(|i| from.x + 360.0 - 20.0 * i as f64));
        for x in path {
            post::mouse(post::LEFT_DRAGGED, post::CGPoint { x, y: from.y });
            pause(40);
        }
        // AppKit asks again while the pointer rests.
        pause(1000);
        post::mouse(post::LEFT_UP, post::CGPoint { x: from.x + 120.0, y: from.y });
        pause(1000);
        println!("driver: wake");
        waker();
        pause(500);
        println!("driver: maximize");
        send(Cmd::Maximize);
        pause(1500);
        shot("2-maximized");
        println!("driver: command-q");
        post::key(0x0C, COMMAND);
        pause(3000);
        println!("driver: still running after command-q");
        send(Cmd::Quit);
    }

    /// Input through Core Graphics (CGEvent.h, CGEventTypes.h, macOS 11.3
    /// SDK), posted where hardware input enters.
    mod post {
        use std::ffi::c_void;
        use std::ptr::null;

        type Ref = *const c_void;

        #[repr(C)]
        #[derive(Clone, Copy, Debug)]
        pub struct CGPoint {
            pub x: f64,
            pub y: f64,
        }

        #[repr(C)]
        #[derive(Clone, Copy)]
        struct CGRect {
            origin: CGPoint,
            size: CGPoint,
        }

        pub const LEFT_DOWN: u32 = 1;
        pub const LEFT_UP: u32 = 2;
        pub const MOUSE_MOVED: u32 = 5;
        pub const LEFT_DRAGGED: u32 = 6;
        const HID_TAP: u32 = 0;
        const UNIT_LINE: u32 = 1;

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventCreateMouseEvent(source: Ref, ty: u32, at: CGPoint, button: u32) -> Ref;
            fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
            fn CGEventCreateScrollWheelEvent2(source: Ref, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> Ref;
            fn CGEventSetFlags(event: Ref, flags: u64);
            fn CGEventPost(tap: u32, event: Ref);
            fn CGPreflightPostEventAccess() -> bool;
            fn CGMainDisplayID() -> u32;
            fn CGDisplayBounds(display: u32) -> CGRect;
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFRelease(r: Ref);
        }

        fn post(e: Ref) {
            if !e.is_null() {
                // SAFETY: an event just made, released once after posting.
                unsafe {
                    CGEventPost(HID_TAP, e);
                    CFRelease(e);
                }
            }
        }

        pub fn allowed() -> bool {
            // SAFETY: takes nothing.
            unsafe { CGPreflightPostEventAccess() }
        }

        /// The middle of the main display, in global coordinates (from its
        /// top-left corner); the window is centred there.
        pub fn screen_center() -> CGPoint {
            // SAFETY: takes a display id and returns a rectangle.
            let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
            CGPoint { x: b.origin.x + b.size.x / 2.0, y: b.origin.y + b.size.y / 2.0 }
        }

        pub fn mouse(ty: u32, at: CGPoint) {
            // SAFETY: no source; the left button.
            post(unsafe { CGEventCreateMouseEvent(null(), ty, at, 0) });
        }

        /// Press and release a key with the modifier flags held.
        pub fn key(code: u16, flags: u64) {
            for down in [true, false] {
                // SAFETY: no source; the event is live until posted.
                let e = unsafe { CGEventCreateKeyboardEvent(null(), code, down) };
                // Always set: a new event otherwise carries the modifiers
                // of the events posted before it.
                if !e.is_null() {
                    // SAFETY: as above.
                    unsafe { CGEventSetFlags(e, flags) };
                }
                post(e);
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
        }

        pub fn scroll(lines: i32) {
            // SAFETY: no source; one wheel, in lines.
            post(unsafe { CGEventCreateScrollWheelEvent2(null(), UNIT_LINE, 1, lines, 0, 0) });
        }
    }
}
