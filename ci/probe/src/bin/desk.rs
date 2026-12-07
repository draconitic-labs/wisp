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
            // Return does not reach the panel's Open button after Go to
            // Folder (seen on macOS 15), so press it as VoiceOver would.
            println!("driver: press Open: {}", ax::press_button("Open"));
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

    /// A button of this app's focused window, pressed through the
    /// accessibility API (AXUIElement.h, macOS 11.3 SDK).
    mod ax {
        use std::ffi::c_void;
        use std::ptr::null;

        type Ref = *const c_void;

        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn AXUIElementCreateApplication(pid: i32) -> Ref;
            fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
            fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
        }

        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Ref;
            fn CFArrayGetCount(a: Ref) -> isize;
            fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
            fn CFEqual(a: Ref, b: Ref) -> u8;
            fn CFStringGetCString(s: Ref, buf: *mut u8, size: isize, encoding: u32) -> u8;
            fn CFRelease(r: Ref);
        }

        /// A Core Foundation object this module owns, released when dropped.
        struct Cf(Ref);

        impl Drop for Cf {
            fn drop(&mut self) {
                // SAFETY: an object this module created or copied.
                unsafe { CFRelease(self.0) }
            }
        }

        fn string(s: &str) -> Cf {
            // SAFETY: UTF-8 bytes, copied.
            Cf(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, 0x0800_0100, 0) })
        }

        fn attr(el: &Cf, name: &str) -> Result<Cf, i32> {
            let mut out = null();
            // SAFETY: a live element and attribute name; the copy is ours.
            match unsafe { AXUIElementCopyAttributeValue(el.0, string(name).0, &mut out) } {
                0 if !out.is_null() => Ok(Cf(out)),
                e => Err(e),
            }
        }

        fn is(v: &Cf, s: &str) -> bool {
            // SAFETY: two live objects.
            unsafe { CFEqual(v.0, string(s).0) != 0 }
        }

        /// The first button titled `title` under `el`, depth first.
        fn find(el: &Cf, title: &str, depth: u32) -> Option<Cf> {
            let kids = attr(el, "AXChildren").ok()?;
            // SAFETY: AXChildren is an array of elements, each retained
            // here for the `Cf` that releases it.
            let kids: Vec<Cf> = (0..unsafe { CFArrayGetCount(kids.0) }).map(|i| Cf(unsafe { super::post::retain(CFArrayGetValueAtIndex(kids.0, i)) })).collect();
            for k in kids {
                let button = attr(&k, "AXRole").is_ok_and(|r| is(&r, "AXButton")) && attr(&k, "AXTitle").is_ok_and(|t| is(&t, title));
                if button {
                    return Some(k);
                }
                if depth > 0
                    && let Some(b) = find(&k, title, depth - 1)
                {
                    return Some(b);
                }
            }
            None
        }

        /// A string attribute, for the log.
        fn text(el: &Cf, name: &str) -> String {
            let Ok(v) = attr(el, name) else { return "-".into() };
            let mut buf = [0u8; 256];
            // SAFETY: a live string, if it is one, into a buffer of its size.
            if unsafe { CFStringGetCString(v.0, buf.as_mut_ptr(), buf.len() as isize, 0x0800_0100) } == 0 {
                return "?".into();
            }
            String::from_utf8_lossy(&buf[..buf.iter().position(|&b| b == 0).unwrap_or(0)]).into_owned()
        }

        /// Press a button titled `title` in any of this app's windows; what
        /// happened.
        pub fn press_button(title: &str) -> String {
            // SAFETY: creates an element for this process.
            let app = Cf(unsafe { AXUIElementCreateApplication(std::process::id() as i32) });
            let wins = match attr(&app, "AXWindows") {
                Ok(w) => w,
                Err(e) => return format!("no windows (error {e})"),
            };
            // SAFETY: AXWindows is an array of elements, each retained here
            // for the `Cf` that releases it.
            let wins: Vec<Cf> = (0..unsafe { CFArrayGetCount(wins.0) }).map(|i| Cf(unsafe { super::post::retain(CFArrayGetValueAtIndex(wins.0, i)) })).collect();
            let Some(b) = wins.iter().find_map(|w| find(w, title, 12)) else {
                let seen: Vec<String> = wins.iter().map(|w| format!("{} {:?}", text(w, "AXRole"), text(w, "AXTitle"))).collect();
                return format!("no button titled {title} in {seen:?}");
            };
            // SAFETY: a live element and action name.
            match unsafe { AXUIElementPerformAction(b.0, string("AXPress").0) } {
                0 => "pressed".into(),
                e => format!("error {e}"),
            }
        }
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
            fn CFRetain(r: Ref) -> Ref;
        }

        /// Retain a Core Foundation object.
        ///
        /// # Safety
        /// `r` is a live object.
        pub unsafe fn retain(r: Ref) -> Ref {
            // SAFETY: as the caller vouches.
            unsafe { CFRetain(r) }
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
