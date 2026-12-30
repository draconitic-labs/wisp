//! A client of the macOS accessibility API, as a screen reader is: it reads
//! the window of the `form` app whose process id it is given, presses,
//! sets and focuses its controls, types into it, and prints `ok` or `FAIL`
//! for each check. It exits with 1 when a check fails.

#[cfg(target_os = "macos")]
fn main() {
    let pid = std::env::args().nth(1).and_then(|a| a.parse().ok()).expect("usage: ax <pid>");
    std::process::exit(if client::run(pid) { 0 } else { 1 });
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("ax is for macOS");
}

#[cfg(target_os = "macos")]
mod client {
    use std::ffi::c_void;
    use std::ptr::null;
    use std::time::Duration;

    type Ref = *const c_void;

    // HIServices (AXUIElement.h, AXValue.h) and Core Foundation, as the
    // macOS 11.3 SDK declares them.
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXUIElementCreateApplication(pid: i32) -> Ref;
        fn AXUIElementCopyAttributeValue(el: Ref, attr: Ref, out: *mut Ref) -> i32;
        fn AXUIElementCopyParameterizedAttributeValue(el: Ref, attr: Ref, param: Ref, out: *mut Ref) -> i32;
        fn AXUIElementSetAttributeValue(el: Ref, attr: Ref, value: Ref) -> i32;
        fn AXUIElementPerformAction(el: Ref, action: Ref) -> i32;
        fn AXUIElementCopyActionNames(el: Ref, out: *mut Ref) -> i32;
        fn AXUIElementCopyElementAtPosition(app: Ref, x: f32, y: f32, out: *mut Ref) -> i32;
        fn AXValueCreate(ty: u32, value: *const c_void) -> Ref;
        fn AXValueGetValue(v: Ref, ty: u32, out: *mut c_void) -> u8;
        fn AXValueGetTypeID() -> usize;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, len: isize, encoding: u32, external: u8) -> Ref;
        fn CFStringGetLength(s: Ref) -> isize;
        fn CFStringGetMaximumSizeForEncoding(len: isize, encoding: u32) -> isize;
        fn CFStringGetCString(s: Ref, buf: *mut u8, size: isize, encoding: u32) -> u8;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberCreate(alloc: Ref, ty: isize, value: *const c_void) -> Ref;
        fn CFNumberGetValue(n: Ref, ty: isize, out: *mut c_void) -> u8;
        fn CFNumberGetTypeID() -> usize;
        fn CFBooleanGetValue(b: Ref) -> u8;
        fn CFBooleanGetTypeID() -> usize;
        fn CFArrayGetCount(a: Ref) -> isize;
        fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
        fn CFArrayGetTypeID() -> usize;
        fn CFGetTypeID(r: Ref) -> usize;
        fn CFRetain(r: Ref) -> Ref;
        fn CFRelease(r: Ref);
        fn CFEqual(a: Ref, b: Ref) -> u8;
        static kCFBooleanTrue: Ref;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
        fn CGEventSetFlags(event: Ref, flags: u64);
        fn CGEventPost(tap: u32, event: Ref);
    }

    const UTF8: u32 = 0x0800_0100;
    const NUMBER_DOUBLE: isize = 13;
    const VALUE_POINT: u32 = 1;
    const VALUE_SIZE: u32 = 2;
    const VALUE_RANGE: u32 = 4;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    struct Pair<T> {
        a: T,
        b: T,
    }

    /// A Core Foundation object of ours, released when dropped.
    struct Cf(Ref);

    impl Drop for Cf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: an object we own one reference to.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cfstr(s: &str) -> Cf {
        // SAFETY: the bytes are UTF-8 and copied.
        Cf(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
    }

    fn cfnum(v: f64) -> Cf {
        // SAFETY: a double, copied.
        Cf(unsafe { CFNumberCreate(null(), NUMBER_DOUBLE, (&v as *const f64).cast()) })
    }

    fn cfrange(location: isize, length: isize) -> Cf {
        let r = Pair { a: location, b: length };
        // SAFETY: a CFRange, copied.
        Cf(unsafe { AXValueCreate(VALUE_RANGE, (&r as *const Pair<isize>).cast()) })
    }

    fn type_is(r: Ref, id: usize) -> bool {
        // SAFETY: a live object.
        !r.is_null() && unsafe { CFGetTypeID(r) } == id
    }

    fn string(r: Ref) -> Option<String> {
        // SAFETY: the type is checked; the buffer is large enough for the
        // string's longest UTF-8 form.
        unsafe {
            if !type_is(r, CFStringGetTypeID()) {
                return None;
            }
            let size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(r), UTF8) + 1;
            let mut buf = vec![0u8; size as usize];
            if CFStringGetCString(r, buf.as_mut_ptr(), size, UTF8) == 0 {
                return None;
            }
            let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            buf.truncate(n);
            String::from_utf8(buf).ok()
        }
    }

    fn number(r: Ref) -> Option<f64> {
        let mut v = 0.0f64;
        // SAFETY: the type is checked; the value is read as a double.
        (type_is(r, unsafe { CFNumberGetTypeID() }) && unsafe { CFNumberGetValue(r, NUMBER_DOUBLE, (&mut v as *mut f64).cast()) } != 0).then_some(v)
    }

    fn boolean(r: Ref) -> Option<bool> {
        // SAFETY: the type is checked.
        type_is(r, unsafe { CFBooleanGetTypeID() }).then(|| unsafe { CFBooleanGetValue(r) } != 0)
    }

    fn ax_value<T: Default>(r: Ref, ty: u32) -> Option<T> {
        let mut v = T::default();
        // SAFETY: the type is checked; AXValueGetValue writes a `ty`, which
        // is what T is for each caller.
        (type_is(r, unsafe { AXValueGetTypeID() }) && unsafe { AXValueGetValue(r, ty, (&mut v as *mut T).cast()) } != 0).then_some(v)
    }

    /// The objects of an array, each retained.
    fn items(a: Ref) -> Vec<Cf> {
        // SAFETY: the type is checked; each item is retained before use.
        unsafe {
            if !type_is(a, CFArrayGetTypeID()) {
                return Vec::new();
            }
            (0..CFArrayGetCount(a)).map(|i| Cf(CFRetain(CFArrayGetValueAtIndex(a, i)))).collect()
        }
    }

    fn attr(el: &Cf, name: &str) -> Option<Cf> {
        let mut out: Ref = null();
        // SAFETY: a live element and attribute name; we own the result.
        let err = unsafe { AXUIElementCopyAttributeValue(el.0, cfstr(name).0, &mut out) };
        (err == 0 && !out.is_null()).then_some(Cf(out))
    }

    fn param_attr(el: &Cf, name: &str, param: &Cf) -> Option<Cf> {
        let mut out: Ref = null();
        // SAFETY: as in `attr`.
        let err = unsafe { AXUIElementCopyParameterizedAttributeValue(el.0, cfstr(name).0, param.0, &mut out) };
        (err == 0 && !out.is_null()).then_some(Cf(out))
    }

    fn set_attr(el: &Cf, name: &str, value: &Cf) -> i32 {
        // SAFETY: a live element, name and value.
        unsafe { AXUIElementSetAttributeValue(el.0, cfstr(name).0, value.0) }
    }

    fn perform(el: &Cf, action: &str) -> i32 {
        // SAFETY: a live element and action name.
        unsafe { AXUIElementPerformAction(el.0, cfstr(action).0) }
    }

    fn text_attr(el: &Cf, name: &str) -> String {
        attr(el, name).and_then(|v| string(v.0)).unwrap_or_default()
    }

    fn num_attr(el: &Cf, name: &str) -> Option<f64> {
        attr(el, name).and_then(|v| number(v.0))
    }

    fn actions(el: &Cf) -> Vec<String> {
        let mut out: Ref = null();
        // SAFETY: a live element; we own the array.
        if unsafe { AXUIElementCopyActionNames(el.0, &mut out) } != 0 || out.is_null() {
            return Vec::new();
        }
        let a = Cf(out);
        items(a.0).iter().filter_map(|s| string(s.0)).collect()
    }

    fn same(a: &Cf, b: &Cf) -> bool {
        // SAFETY: two live objects.
        unsafe { CFEqual(a.0, b.0) != 0 }
    }

    /// An element as a line: role, subrole and what a reader would say.
    fn describe(el: &Cf) -> String {
        let mut s = text_attr(el, "AXRole");
        let sub = text_attr(el, "AXSubrole");
        if !sub.is_empty() {
            s += &format!("/{sub}");
        }
        for name in ["AXTitle", "AXDescription", "AXPlaceholderValue", "AXHelp"] {
            let v = text_attr(el, name);
            if !v.is_empty() {
                s += &format!(" {name}={v:?}");
            }
        }
        if let Some(v) = attr(el, "AXValue") {
            match (string(v.0), number(v.0)) {
                (Some(t), _) => s += &format!(" AXValue={t:?}"),
                (_, Some(n)) => s += &format!(" AXValue={n}"),
                _ => {}
            }
        }
        if attr(el, "AXEnabled").and_then(|v| boolean(v.0)) == Some(false) {
            s += " disabled";
        }
        let a = actions(el);
        if !a.is_empty() {
            s += &format!(" actions={a:?}");
        }
        s
    }

    /// Every element under `el`, depth first, with its depth.
    fn all(el: &Cf, depth: usize, out: &mut Vec<(usize, Cf)>) {
        if let Some(ch) = attr(el, "AXChildren") {
            for c in items(ch.0) {
                let next = out.len();
                out.push((depth, Cf(std::ptr::null())));
                all(&c, depth + 1, out);
                out[next].1 = c;
            }
        }
    }

    fn window(app: &Cf) -> Option<Cf> {
        attr(app, "AXWindows").and_then(|w| items(w.0).into_iter().next())
    }

    fn elements(app: &Cf) -> Vec<(usize, Cf)> {
        let mut v = Vec::new();
        if let Some(w) = window(app) {
            all(&w, 0, &mut v);
        }
        v
    }

    fn find<'a>(els: &'a [Cf], role: &str, pick: impl Fn(&Cf) -> bool) -> Option<&'a Cf> {
        els.iter().find(|e| text_attr(e, "AXRole") == role && pick(e))
    }

    fn pause(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn key(code: u16) {
        for down in [true, false] {
            // SAFETY: no source; the event is released after posting.
            unsafe {
                let e = CGEventCreateKeyboardEvent(null(), code, down);
                if !e.is_null() {
                    CGEventSetFlags(e, 0);
                    CGEventPost(0, e);
                    CFRelease(e);
                }
            }
            pause(40);
        }
    }

    struct Checks {
        ok: bool,
    }

    impl Checks {
        fn check(&mut self, what: &str, pass: bool, detail: impl std::fmt::Display) {
            if pass {
                println!("ok   {what}");
            } else {
                println!("FAIL {what} ({detail})");
                self.ok = false;
            }
        }
    }

    pub fn run(pid: i32) -> bool {
        let mut c = Checks { ok: true };
        // SAFETY: takes nothing.
        let trusted = unsafe { AXIsProcessTrusted() } != 0;
        c.check("this process may use accessibility", trusted, "not trusted");
        // SAFETY: a process id; we own the element.
        let app = Cf(unsafe { AXUIElementCreateApplication(pid) });
        // The first request turns the app's bridge on; its tree follows.
        // The window's own buttons are there before it.
        let mut tree = Vec::new();
        for _ in 0..60 {
            tree = elements(&app);
            if tree.iter().any(|(_, e)| text_attr(e, "AXDescription") == "Add (0)") {
                break;
            }
            pause(300);
        }
        let Some(win) = window(&app) else {
            c.check("the app has a window", false, "none");
            return false;
        };
        c.check("window title", text_attr(&win, "AXTitle") == "Form", text_attr(&win, "AXTitle"));
        for (depth, e) in &tree {
            println!("node {}{}", "  ".repeat(*depth), describe(e));
        }
        let els: Vec<Cf> = tree.into_iter().map(|(_, e)| e).collect();

        // What a reader finds.
        let label = |v: &str| {
            let v = v.to_string();
            move |e: &Cf| text_attr(e, "AXDescription") == v
        };
        let value_is = |v: &str| {
            let v = v.to_string();
            move |e: &Cf| text_attr(e, "AXValue") == v
        };
        let heading = find(&els, "AXStaticText", value_is("Settings"));
        c.check("heading is static text", heading.is_some(), "missing");
        if let Some(h) = heading {
            c.check("static text cannot be pressed", !actions(h).iter().any(|a| a == "AXPress"), format!("{:?}", actions(h)));
        }
        let add = find(&els, "AXButton", label("Add (0)"));
        c.check("button named by its text", add.is_some(), "missing");
        let check = find(&els, "AXCheckBox", label("Notify me"));
        c.check("check box", check.is_some_and(|e| num_attr(e, "AXValue") == Some(0.0)), "missing or checked");
        let slider = find(&els, "AXSlider", |_| true);
        c.check("slider with its range", slider.is_some_and(|e| num_attr(e, "AXMinValue") == Some(0.0) && num_attr(e, "AXMaxValue") == Some(10.0)), "missing or no range");
        let name = find(&els, "AXTextField", |e| text_attr(e, "AXPlaceholderValue") == "Your name");
        c.check("text field with its placeholder", name.is_some(), "missing");
        let secret = find(&els, "AXTextField", |e| text_attr(e, "AXSubrole") == "AXSecureTextField");
        c.check("password field is a secure text field", secret.is_some(), "missing");
        c.check("icon button named by its label", find(&els, "AXButton", label("Delete item")).is_some(), "missing");
        c.check("icon-only button named by its icon", find(&els, "AXButton", label("Close")).is_some(), "missing");
        c.check("progress", find(&els, "AXProgressIndicator", |e| num_attr(e, "AXValue") == Some(0.25)).is_some(), "missing");
        let (Some(add), Some(check), Some(slider), Some(name), Some(secret)) = (add, check, slider, name, secret) else {
            return false;
        };
        let parent = attr(add, "AXParent");
        c.check("a top-level node's parent is the window", parent.as_ref().is_some_and(|p| text_attr(p, "AXRole") == "AXWindow"), "other");

        // What a reader does.
        c.check("press the button", perform(add, "AXPress") == 0, "refused");
        pause(500);
        c.check("the press reached the app", text_attr(add, "AXDescription") == "Add (1)", text_attr(add, "AXDescription"));
        c.check("press the check box", perform(check, "AXPress") == 0, "refused");
        pause(500);
        c.check("the check box is checked", num_attr(check, "AXValue") == Some(1.0), format!("{:?}", num_attr(check, "AXValue")));
        c.check("set the slider", set_attr(slider, "AXValue", &cfnum(6.6)) == 0, "refused");
        pause(500);
        c.check("the slider snapped to its step", num_attr(slider, "AXValue") == Some(7.0), format!("{:?}", num_attr(slider, "AXValue")));
        c.check("step the slider up", perform(slider, "AXIncrement") == 0, "refused");
        pause(500);
        c.check("the slider stepped", num_attr(slider, "AXValue") == Some(8.0), format!("{:?}", num_attr(slider, "AXValue")));

        // SAFETY: a constant of Core Foundation's, retained for our wrapper.
        let yes = Cf(unsafe { CFRetain(kCFBooleanTrue) });
        c.check("focus the text field", set_attr(name, "AXFocused", &yes) == 0, "refused");
        pause(500);
        let focused = attr(&app, "AXFocusedUIElement");
        c.check("the text field has the focus", focused.as_ref().is_some_and(|f| same(f, name)), focused.as_ref().map(describe).unwrap_or_default());
        // h e l l o
        for k in [0x04, 0x0E, 0x25, 0x25, 0x1F] {
            key(k);
        }
        pause(500);
        c.check("typed text is the field's value", text_attr(name, "AXValue") == "hello", text_attr(name, "AXValue"));
        c.check("number of characters", num_attr(name, "AXNumberOfCharacters") == Some(5.0), format!("{:?}", num_attr(name, "AXNumberOfCharacters")));
        c.check("select characters 1 to 3", set_attr(name, "AXSelectedTextRange", &cfrange(1, 2)) == 0, "refused");
        pause(500);
        let range = attr(name, "AXSelectedTextRange").and_then(|r| ax_value::<Pair<isize>>(r.0, VALUE_RANGE));
        c.check("the selection moved", range == Some(Pair { a: 1, b: 2 }), format!("{range:?}"));
        c.check("selected text", text_attr(name, "AXSelectedText") == "el", text_attr(name, "AXSelectedText"));
        let part = param_attr(name, "AXStringForRange", &cfrange(0, 3)).and_then(|s| string(s.0));
        c.check("string for a range", part.as_deref() == Some("hel"), format!("{part:?}"));

        c.check("focus the password field", set_attr(secret, "AXFocused", &yes) == 0, "refused");
        pause(500);
        // p w
        for k in [0x23, 0x0D] {
            key(k);
        }
        pause(500);
        c.check("a password reads as bullets", text_attr(secret, "AXValue") == "••", text_attr(secret, "AXValue"));

        // What is under a point: the check box's middle.
        let at = attr(check, "AXPosition").and_then(|p| ax_value::<Pair<f64>>(p.0, VALUE_POINT));
        let size = attr(check, "AXSize").and_then(|p| ax_value::<Pair<f64>>(p.0, VALUE_SIZE));
        if let (Some(p), Some(s)) = (at, size) {
            let mut out: Ref = null();
            // SAFETY: the application element; we own the result.
            let err = unsafe { AXUIElementCopyElementAtPosition(app.0, (p.a + s.a / 2.0) as f32, (p.b + s.b / 2.0) as f32, &mut out) };
            let hit = (err == 0 && !out.is_null()).then_some(Cf(out));
            c.check("the element at a point", hit.as_ref().is_some_and(|h| same(h, check)), hit.as_ref().map(describe).unwrap_or_else(|| format!("error {err}")));
        } else {
            c.check("the check box has a frame", false, "none");
        }
        c.ok
    }
}
