//! The Objective-C runtime, called directly: classes and selectors by name,
//! messages through `objc_msgSend` cast to the method's C signature, classes
//! of our own built at run time, and the Foundation types the backend
//! passes around. Signatures and layouts follow the macOS 11.3 SDK's
//! headers (`objc/message.h`, `objc/runtime.h`, Foundation).

#![allow(non_upper_case_globals)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;

/// An Objective-C object (or class) pointer.
pub type Id = *mut c_void;
pub type Sel = *const c_void;
pub const NIL: Id = null_mut();

/// `BOOL`: `bool` on arm64 and `signed char` on x86_64, one byte holding 0
/// or 1 on both, so carried as `i8`.
pub type Bool = i8;
pub const YES: Bool = 1;
pub const NO: Bool = 0;
/// `BOOL`'s letter in a method's type encoding.
#[cfg(target_arch = "aarch64")]
pub const BOOL_ENC: &str = "B";
#[cfg(not(target_arch = "aarch64"))]
pub const BOOL_ENC: &str = "c";

/// `NSNotFound`, `NSIntegerMax`.
pub const NOT_FOUND: usize = isize::MAX as usize;
pub const UTF8_ENCODING: usize = 4;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NSRect {
    pub origin: NSPoint,
    pub size: NSSize,
}

impl NSRect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect { origin: NSPoint { x, y }, size: NSSize { width: w, height: h } }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NSRange {
    pub location: usize,
    pub length: usize,
}

impl NSRange {
    pub const NONE: NSRange = NSRange { location: NOT_FOUND, length: 0 };
}

// Type encodings of the structures, for methods of our own classes.
pub const POINT_ENC: &str = "{CGPoint=dd}";
pub const RECT_ENC: &str = "{CGRect={CGPoint=dd}{CGSize=dd}}";
pub const RANGE_ENC: &str = "{_NSRange=QQ}";

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_getProtocol(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(cls: Id);
    fn class_addMethod(cls: Id, name: Sel, imp: *const c_void, types: *const c_char) -> Bool;
    fn class_addProtocol(cls: Id, protocol: Id) -> Bool;
}

// The frameworks the backend uses; linking them here loads them.
#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    pub static NSDefaultRunLoopMode: Id;
}
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// A class by name (nil if there is none).
pub fn class(name: &CStr) -> Id {
    // SAFETY: `name` is NUL-terminated; the runtime only reads it.
    unsafe { objc_getClass(name.as_ptr()) }
}

/// A selector by name, such as `c"setTitle:"`.
pub fn sel(name: &CStr) -> Sel {
    // SAFETY: `name` is NUL-terminated; the runtime copies it.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// Arguments of a message, as a tuple.
pub trait Args {
    /// Send `sel` to `recv` with these arguments through `imp` (one of the
    /// `objc_msgSend` functions).
    ///
    /// # Safety
    /// The method's real parameter and return types are these and `R`.
    unsafe fn send<R>(self, imp: *const c_void, recv: Id, sel: Sel) -> R;
}

macro_rules! args {
    ($($t:ident $v:ident),*) => {
        impl<$($t),*> Args for ($($t,)*) {
            unsafe fn send<R>(self, imp: *const c_void, recv: Id, sel: Sel) -> R {
                let ($($v,)*) = self;
                // SAFETY: as the caller vouches, the method takes these
                // arguments and returns `R`; `objc_msgSend` jumps to it with
                // the registers and stack as this signature leaves them.
                unsafe {
                    let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> R = std::mem::transmute_copy(&imp);
                    f(recv, sel $(, $v)*)
                }
            }
        }
    };
}
args!();
args!(A a);
args!(A a, B b);
args!(A a, B b, C c);
args!(A a, B b, C c, D d);
args!(A a, B b, C c, D d, E e);
args!(A a, B b, C c, D d, E e, F f);
args!(A a, B b, C c, D d, E e, F f, G g);
args!(A a, B b, C c, D d, E e, F f, G g, H h, I i);

/// Send a message: `msg::<R>(obj, c"selector:", (args,))`.
///
/// # Safety
/// `recv` is nil or a live object that answers `name` with exactly these
/// argument types and return type `R`.
pub unsafe fn msg<A: Args, R>(recv: Id, name: &CStr, args: A) -> R {
    let s = sel(name);
    // Structures over 16 bytes (rectangles) come back through memory the
    // caller passes, which x86_64 does with a function of its own.
    #[cfg(target_arch = "x86_64")]
    let imp = if size_of::<R>() > 16 { objc_msgSend_stret as *const c_void } else { objc_msgSend as *const c_void };
    #[cfg(not(target_arch = "x86_64"))]
    let imp = objc_msgSend as *const c_void;
    // SAFETY: as the caller vouches.
    unsafe { args.send(imp, recv, s) }
}

/// `msg` with the arguments listed after the selector.
macro_rules! send {
    ($obj:expr, $sel:literal $(, $arg:expr)* $(,)?) => {
        $crate::platform::macos::objc::msg($obj, $sel, ($($arg,)*))
    };
}
pub(crate) use send;

/// `send!` for a method that returns nothing.
macro_rules! call {
    ($obj:expr, $sel:literal $(, $arg:expr)* $(,)?) => {{
        let () = $crate::platform::macos::objc::msg($obj, $sel, ($($arg,)*));
    }};
}
pub(crate) use call;

/// A class of our own, made once per process.
pub struct ClassBuilder(Id);

impl ClassBuilder {
    /// Start a class `name` under `superclass`; `None` when the process has
    /// it already (made by an earlier backend).
    pub fn new(name: &CStr, superclass: &CStr) -> Option<ClassBuilder> {
        // SAFETY: both names are NUL-terminated; no extra bytes.
        let c = unsafe { objc_allocateClassPair(class(superclass), name.as_ptr(), 0) };
        (!c.is_null()).then_some(ClassBuilder(c))
    }

    /// Add a method: `imp` is an `extern "C" fn(Id, Sel, ...)` whose
    /// signature `types` describes.
    ///
    /// # Safety
    /// `imp` has the signature AppKit calls `name` with.
    pub unsafe fn method(&mut self, name: &CStr, imp: *const c_void, types: &str) {
        // The runtime may keep the pointer, so the string lives forever.
        let t: &'static CStr = Box::leak(CString::new(types).expect("type encodings have no NUL").into_boxed_c_str());
        // SAFETY: the class is being built; as the caller vouches for `imp`.
        unsafe { class_addMethod(self.0, sel(name), imp, t.as_ptr()) };
    }

    pub fn protocol(&mut self, name: &CStr) {
        // SAFETY: the class is being built; a protocol the system lacks is
        // nil, which the runtime refuses.
        unsafe {
            let p = objc_getProtocol(name.as_ptr());
            if !p.is_null() {
                class_addProtocol(self.0, p);
            }
        }
    }

    pub fn register(self) -> Id {
        // SAFETY: the class was allocated and not yet registered.
        unsafe { objc_registerClassPair(self.0) };
        self.0
    }
}

/// An autorelease pool for the time it lives.
pub struct Pool(Id);

impl Pool {
    pub fn new() -> Pool {
        // SAFETY: NSAutoreleasePool's alloc and init take nothing.
        Pool(unsafe { send!(send!(class(c"NSAutoreleasePool"), c"alloc"), c"init") })
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: the pool made in `new`, drained once on its thread.
        unsafe { send!(self.0, c"drain") }
    }
}

/// An `NSString` for `s`, autoreleased.
pub fn ns_string(s: &str) -> Id {
    // SAFETY: the bytes are valid UTF-8 and live for the call, which copies
    // them; autorelease balances alloc.
    unsafe {
        let o: Id = send!(class(c"NSString"), c"alloc");
        let o: Id = send!(o, c"initWithBytes:length:encoding:", s.as_ptr() as *const c_void, s.len(), UTF8_ENCODING);
        send!(o, c"autorelease")
    }
}

/// The text of an `NSString` (or of an `NSAttributedString`); empty for nil.
pub fn rust_string(o: Id) -> String {
    if o.is_null() {
        return String::new();
    }
    // SAFETY: `o` is a live string object; `UTF8String` points into memory
    // that lives at least as long as the current autorelease pool, and it
    // is copied at once.
    unsafe {
        let o: Id = if is_kind(o, c"NSAttributedString") { send!(o, c"string") } else { o };
        let p: *const c_char = send!(o, c"UTF8String");
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}

/// Whether `o` is an instance of the class `name` or of a subclass.
pub fn is_kind(o: Id, name: &CStr) -> bool {
    // SAFETY: every object answers isKindOfClass:.
    !o.is_null() && unsafe { msg::<_, Bool>(o, c"isKindOfClass:", (class(name),)) } != NO
}

/// An `NSArray` of `items`, autoreleased.
pub fn ns_array(items: &[Id]) -> Id {
    // SAFETY: the pointer and count describe live objects, which the array
    // retains.
    unsafe { send!(class(c"NSArray"), c"arrayWithObjects:count:", items.as_ptr(), items.len()) }
}

/// The objects of an `NSArray`; none for nil.
pub fn array_items(a: Id) -> Vec<Id> {
    if a.is_null() {
        return Vec::new();
    }
    // SAFETY: `a` is a live array, read at indexes below its count.
    unsafe {
        let n: usize = send!(a, c"count");
        (0..n).map(|i| send!(a, c"objectAtIndex:", i)).collect()
    }
}

/// Length in UTF-16 code units, the unit of `NSString` ranges.
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Byte offset in `s` of the character `units` UTF-16 code units in.
pub fn byte_at_unit(s: &str, units: usize) -> usize {
    let mut u = 0;
    for (i, c) in s.char_indices() {
        if u >= units {
            return i;
        }
        u += c.len_utf16();
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets() {
        assert_eq!(utf16_len("한a😀b"), 5);
        assert_eq!(byte_at_unit("한a😀b", 2), 4);
        assert_eq!(byte_at_unit("한a😀b", 4), 8);
        assert_eq!(byte_at_unit("한a😀b", 99), 9);
    }
}
