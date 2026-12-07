//! A check of `wisp::desktop` on macOS for CI. The main thread runs the
//! backend's event loop, as an app's does, while another thread shows
//! notifications, open and save panels (answered with real key presses
//! through Core Graphics) and opens files and links. Each result is printed
//! for `ci/macos.sh` to look for; screenshots go to `WISP_PROBE_SHOTS`.

#[cfg(target_os = "macos")]
fn main() {
    desk::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("desk is for macOS");
}

#[cfg(target_os = "macos")]
mod desk {
    use std::path::Path;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;
    use wisp::desktop::{FileDialog, notify, open_uri};
    use wisp::platform::{PlatformEvent, Waker, WindowOptions, default_backend};

    const DIR: &str = "/tmp/wisp-desk";

    enum Cmd {
        /// A panel on the main thread itself: modal.
        ModalOpen,
        Quit,
    }

    pub fn main() {
        let mut b = default_backend().expect("backend");
        let w = b.create_window(&WindowOptions::new("wisp desktop").size(300.0, 200.0)).expect("window");
        let (tx, rx) = channel();
        let waker = b.waker();
        std::thread::spawn(move || driver(tx, waker));
        let mut out = Vec::new();
        loop {
            out.clear();
            b.wait(Some(Duration::from_secs(120)), &mut out).expect("wait");
            for e in &out {
                if let PlatformEvent::CloseRequested(_) = e {
                    b.destroy_window(w);
                    return;
                }
            }
            while let Ok(c) = rx.try_recv() {
                match c {
                    Cmd::ModalOpen => println!("modal open: {:?}", FileDialog::new().title("Modal").folder(DIR).open()),
                    Cmd::Quit => {
                        b.destroy_window(w);
                        return;
                    }
                }
            }
        }
    }

    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn shot(name: &str) {
        if let Ok(dir) = std::env::var("WISP_PROBE_SHOTS") {
            let path = format!("{dir}/{name}.png");
            let ok = std::process::Command::new("screencapture").args(["-x", &path]).status().is_ok_and(|s| s.success());
            println!("driver: screenshot {name} {}", if ok { "taken" } else { "failed" });
        }
    }

    /// Run `f` on a thread of its own, as an app's background task would,
    /// and press keys while it waits; its result, or a timeout. If 5 s pass
    /// without one, `again` is pressed, up to 3 times, and the result says
    /// so.
    fn with_keys<T: Send + 'static + std::fmt::Debug>(name: &str, f: impl FnOnce() -> T + Send + 'static, keys: impl FnOnce(), again: impl Fn()) -> String {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        pause(2500);
        shot(name);
        keys();
        for n in 0..=3 {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(r) if n == 0 => return format!("{r:?}"),
                Ok(r) => return format!("{r:?} (pressed again {n} times)"),
                Err(_) if n < 3 => {
                    shot(&format!("{name}-still-open-{}", n + 1));
                    again();
                }
                Err(_) => {}
            }
        }
        "timed out".into()
    }

    fn driver(tx: Sender<Cmd>, waker: Waker) {
        let send = |c: Cmd| {
            let _ = tx.send(c);
            waker();
        };
        let _ = std::fs::create_dir_all(DIR);
        let _ = std::fs::write(Path::new(DIR).join("pick.txt"), "picked");
        pause(1500);

        println!("notify: {:?}", notify("wisp probe", "Hello from wisp", "A notification from \"the\" probe", None));
        println!("notify, summary only: {:?}", notify("wisp probe", "Just a summary", "", Some(7)));
        pause(1500);
        shot("3-notification");

        let save = || FileDialog::new().title("Save the probe's file").folder(DIR).file_name("saved.txt").filter("Text", &["*.txt"]).save();
        let ret = || post::key(post::RETURN, 0);
        let esc = || post::key(post::ESCAPE, 0);
        println!("save: {}", with_keys("4-save-panel", save, ret, ret));
        println!("save cancelled: {}", with_keys("4-save-panel-again", save, esc, esc));

        let open = || FileDialog::new().title("Open the probe's file").folder(DIR).filter("Text", &["*.txt"]).open();
        let pick = || {
            // Go to the file, then open it.
            post::key(post::G, post::COMMAND | post::SHIFT);
            pause(1500);
            post::type_text(&format!("{DIR}/pick.txt"));
            pause(800);
            post::key(post::RETURN, 0);
            pause(1500);
            shot("5-open-panel-picked");
            post::key(post::RETURN, 0);
        };
        println!("open: {}", with_keys("5-open-panel", open, pick, ret));
        println!("open cancelled: {}", with_keys("5-open-panel-again", open, esc, esc));

        send(Cmd::ModalOpen);
        pause(2500);
        shot("6-modal-panel");
        esc();
        pause(1500);

        println!("open missing file: {:?}", open_uri(&format!("{DIR}/missing.txt")).map_err(|e| e.kind()));
        println!("open unknown scheme: {:?}", open_uri("wisp-no-such-scheme:x"));
        println!("open file: {:?}", open_uri(&format!("{DIR}/pick.txt")));
        pause(3000);
        shot("7-opened");
        send(Cmd::Quit);
    }

    /// Keys through Core Graphics (CGEvent.h, macOS 11.3 SDK), posted where
    /// hardware input enters.
    mod post {
        use std::ffi::c_void;
        use std::ptr::null;

        type Ref = *const c_void;

        pub const RETURN: u16 = 0x24;
        pub const ESCAPE: u16 = 0x35;
        pub const G: u16 = 0x05;
        pub const SHIFT: u64 = 0x0002_0000;
        pub const COMMAND: u64 = 0x0010_0000;

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
            fn CGEventSetFlags(event: Ref, flags: u64);
            fn CGEventKeyboardSetUnicodeString(event: Ref, len: usize, chars: *const u16);
            fn CGEventPost(tap: u32, event: Ref);
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFRelease(r: Ref);
        }

        /// Press and release a key with these modifiers, or type `text`.
        fn press(code: u16, flags: u64, text: Option<&[u16]>) {
            for down in [true, false] {
                // SAFETY: no source; the event is released after posting;
                // the text lives for the call.
                unsafe {
                    let e = CGEventCreateKeyboardEvent(null(), code, down);
                    if e.is_null() {
                        continue;
                    }
                    CGEventSetFlags(e, flags);
                    if let Some(t) = text {
                        CGEventKeyboardSetUnicodeString(e, t.len(), t.as_ptr());
                    }
                    CGEventPost(0, e);
                    CFRelease(e);
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }

        pub fn key(code: u16, flags: u64) {
            press(code, flags, None);
        }

        /// Type `s` a character at a time, whatever the keyboard layout.
        pub fn type_text(s: &str) {
            for c in s.chars() {
                let mut buf = [0u16; 2];
                press(0, 0, Some(&*c.encode_utf16(&mut buf)));
            }
        }
    }
}
