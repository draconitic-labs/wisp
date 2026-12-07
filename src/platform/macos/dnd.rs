//! Drag and drop on macOS. Each view is a dragging destination for files
//! and text, and the dragging source of what the app drags out (AppKit's
//! `NSDraggingDestination` and `NSDraggingSource`, NSDragging.h).
//!
//! AppKit asks a destination for its answer at once, while the app answers
//! a `DragOver` later, so each answer is the app's word on the position
//! before; AppKit asks again while the pointer rests, which catches up.

use super::objc::*;
use super::{CFRelease, CGColorSpaceCreateWithName, CGColorSpaceRelease, CGDataProviderCreateWithCFData, CGDataProviderRelease, CGImageCreate, CGImageRelease, CFDataCreate, BYTE_ORDER_32_LITTLE, NSPasteboardTypeString, app, kCGColorSpaceSRGB, push, wake, with, with_win};
use crate::event::{DragData, DragKind};
use crate::geom::Point;
use crate::platform::{Handle, PlatformEvent};
use std::ffi::{CStr, CString, OsStr, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

const DRAG_NONE: usize = 0;
const DRAG_COPY: usize = 1;
/// `kCGImageAlphaPremultipliedFirst` (CGImage.h).
const ALPHA_PREMULTIPLIED_FIRST: u32 = 2;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSPasteboardTypeFileURL: Id;
    static NSPasteboardURLReadingFileURLsOnlyKey: Id;
}

/// A drag over a window, as its destination sees it.
#[derive(Default)]
pub(super) struct DropState {
    /// What the drag carries, when the app can take it.
    kind: Option<DragKind>,
    /// Where the window was last told the drag is.
    at: Option<Point>,
    /// The app's answer to the last `DragOver`.
    accept: bool,
}

impl DropState {
    pub(super) fn answer(&mut self, accept: bool) {
        self.accept = accept;
    }
}

/// Make `view` a destination for files and text.
///
/// # Safety
/// `view` is a live view, on the main thread.
pub(super) unsafe fn register(view: Id) {
    // SAFETY: as the caller vouches; the array is autoreleased.
    unsafe { call!(view, c"registerForDraggedTypes:", ns_array(&[NSPasteboardTypeFileURL, NSPasteboardTypeString])) };
}

/// The methods a view needs as destination and source, for `view_class`.
pub(super) fn methods(c: &mut ClassBuilder) {
    let b = BOOL_ENC;
    // SAFETY: each function takes the receiver, the selector and what
    // AppKit passes for its selector, and returns what it expects, as each
    // type encoding spells out (NSDragOperation is NSUInteger, and
    // NSDraggingContext NSInteger).
    unsafe {
        c.method(c"draggingEntered:", entered as *const std::ffi::c_void, "Q@:@");
        c.method(c"draggingUpdated:", updated as *const std::ffi::c_void, "Q@:@");
        c.method(c"draggingExited:", exited as *const std::ffi::c_void, "v@:@");
        c.method(c"draggingEnded:", exited as *const std::ffi::c_void, "v@:@");
        c.method(c"prepareForDragOperation:", prepare as *const std::ffi::c_void, &format!("{b}@:@"));
        c.method(c"performDragOperation:", perform as *const std::ffi::c_void, &format!("{b}@:@"));
        c.method(c"draggingSession:sourceOperationMaskForDraggingContext:", source_mask as *const std::ffi::c_void, "Q@:@q");
        c.method(c"draggingSession:endedAtPoint:operation:", session_ended as *const std::ffi::c_void, &format!("v@:@{POINT_ENC}Q"));
    }
    c.protocol(c"NSDraggingDestination");
    c.protocol(c"NSDraggingSource");
}

/// The pasteboard of a drag (an `NSDraggingInfo`).
fn pasteboard(info: Id) -> Id {
    // SAFETY: AppKit passes a live dragging info.
    unsafe { send!(info, c"draggingPasteboard") }
}

/// What the drag offers that the app takes: files before text.
fn offered_kind(info: Id) -> Option<DragKind> {
    let pb = pasteboard(info);
    let has = |t: Id| {
        // SAFETY: a live pasteboard; the array is autoreleased.
        let r: Id = unsafe { send!(pb, c"availableTypeFromArray:", ns_array(&[t])) };
        !r.is_null()
    };
    // SAFETY: AppKit's constants, read only.
    let (files, text) = unsafe { (NSPasteboardTypeFileURL, NSPasteboardTypeString) };
    if has(files) {
        Some(DragKind::Files)
    } else if has(text) {
        Some(DragKind::Text)
    } else {
        None
    }
}

/// Where the drag is, in the view.
fn drag_point(view: Id, info: Id) -> Point {
    // SAFETY: a live dragging info and view; nil converts from the window's
    // coordinates.
    let p: NSPoint = unsafe {
        let p: NSPoint = send!(info, c"draggingLocation");
        send!(view, c"convertPoint:fromView:", p, NIL)
    };
    Point::new(p.x as f32, p.y as f32)
}

/// Tell the app where the drag is, and answer with its last word.
fn answer(view: Id, info: Id) -> usize {
    let pos = drag_point(view, info);
    let (take, told) = with_win(view, |w, events| {
        let Some(kind) = w.drop.kind else { return (false, false) };
        // AppKit asks again while the pointer rests; the app hears of moves
        // only.
        let moved = w.drop.at != Some(pos);
        if moved {
            w.drop.at = Some(pos);
            events.push(PlatformEvent::DragOver(view as Handle, pos, kind));
        }
        (w.drop.accept, moved)
    })
    .unwrap_or_default();
    if told {
        wake(app());
    }
    // SAFETY: a live dragging info.
    let allowed: usize = unsafe { send!(info, c"draggingSourceOperationMask") };
    if take && allowed & DRAG_COPY != 0 { DRAG_COPY } else { DRAG_NONE }
}

/// The drag left: tell the app, if it heard of the drag.
fn leave(view: Id) {
    let told = with_win(view, |w, _| std::mem::take(&mut w.drop).at.is_some());
    if told == Some(true) {
        push(view, PlatformEvent::DragLeave(view as Handle));
        wake(app());
    }
}

extern "C" fn entered(this: Id, _sel: Sel, info: Id) -> usize {
    let kind = offered_kind(info);
    with_win(this, |w, _| w.drop = DropState { kind, at: None, accept: false });
    answer(this, info)
}

extern "C" fn updated(this: Id, _sel: Sel, info: Id) -> usize {
    answer(this, info)
}

/// Exited, and also ended (after a drop, or when a drag over the view is
/// cancelled), when there is nothing left to tell.
extern "C" fn exited(this: Id, _sel: Sel, _info: Id) {
    leave(this);
}

extern "C" fn prepare(this: Id, _sel: Sel, _info: Id) -> Bool {
    if with_win(this, |w, _| w.drop.accept && w.drop.kind.is_some()) == Some(true) {
        YES
    } else {
        leave(this);
        NO
    }
}

extern "C" fn perform(this: Id, _sel: Sel, info: Id) -> Bool {
    let state = with_win(this, |w, _| std::mem::take(&mut w.drop)).unwrap_or_default();
    let got = match state.kind {
        Some(kind) if state.accept => read(info, kind),
        _ => None,
    };
    let took = got.is_some();
    match got {
        Some(d) => push(this, PlatformEvent::Drop(this as Handle, drag_point(this, info), d)),
        None if state.at.is_some() => push(this, PlatformEvent::DragLeave(this as Handle)),
        None => return NO,
    }
    wake(app());
    if took { YES } else { NO }
}

/// The dropped data, as `kind`.
fn read(info: Id, kind: DragKind) -> Option<DragData> {
    let pb = pasteboard(info);
    // SAFETY: a live pasteboard. The strings, arrays and dictionary are
    // autoreleased; `fileSystemRepresentation` points into memory that
    // lives as long as the pool, and is copied at once.
    unsafe {
        match kind {
            DragKind::Text => {
                let s: Id = send!(pb, c"stringForType:", NSPasteboardTypeString);
                (!s.is_null()).then(|| DragData::Text(rust_string(s)))
            }
            DragKind::Files => {
                let only: Id = send!(class(c"NSNumber"), c"numberWithBool:", YES);
                let options: Id = send!(class(c"NSDictionary"), c"dictionaryWithObject:forKey:", only, NSPasteboardURLReadingFileURLsOnlyKey);
                let urls: Id = send!(pb, c"readObjectsForClasses:options:", ns_array(&[class(c"NSURL")]), options);
                let paths: Vec<PathBuf> = array_items(urls)
                    .into_iter()
                    .filter_map(|u| {
                        let p: *const c_char = send!(u, c"fileSystemRepresentation");
                        (!p.is_null()).then(|| PathBuf::from(OsStr::from_bytes(CStr::from_ptr(p).to_bytes())))
                    })
                    .collect();
                (!paths.is_empty()).then_some(DragData::Files(paths))
            }
        }
    }
}

/// Start dragging `data` out of `view`, from the mouse-down that is still
/// held. False when AppKit started nothing.
pub(super) fn start(view: Id, at: Point, data: DragData) -> bool {
    let down = with(|s| s.last_down);
    if down == 0 {
        return false;
    }
    let (x, y) = (at.x as f64, at.y as f64);
    let _pool = Pool::new();
    // SAFETY: on the main thread (the backend's) with a pool; `down` is the
    // retained mouse-down. Every object made is autoreleased, and retained
    // by what takes it.
    unsafe {
        let item = |writer: Id, image: Id, frame: NSRect| -> Id {
            let it: Id = send!(class(c"NSDraggingItem"), c"alloc");
            let it: Id = send!(it, c"initWithPasteboardWriter:", writer);
            call!(it, c"setDraggingFrame:contents:", frame, image);
            send!(it, c"autorelease")
        };
        let items: Vec<Id> = match data {
            // Strings and URLs write themselves to the pasteboard.
            DragData::Text(s) => vec![item(ns_string(&s), text_image(), NSRect::new(x - 8.0, y - 11.0, 120.0, 22.0))],
            DragData::Files(paths) => {
                let ws: Id = send!(class(c"NSWorkspace"), c"sharedWorkspace");
                paths
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        let c = CString::new(p.as_os_str().as_bytes()).ok()?;
                        let dir: Bool = if p.is_dir() { YES } else { NO };
                        let url: Id = send!(class(c"NSURL"), c"fileURLWithFileSystemRepresentation:isDirectory:relativeToURL:", c.as_ptr(), dir, NIL);
                        let icon: Id = send!(ws, c"iconForFile:", ns_string(&p.to_string_lossy()));
                        let o = 4.0 * i.min(4) as f64;
                        (!url.is_null()).then(|| item(url, icon, NSRect::new(x - 16.0 + o, y - 16.0 + o, 32.0, 32.0)))
                    })
                    .collect()
            }
        };
        if items.is_empty() {
            return false;
        }
        let session: Id = send!(view, c"beginDraggingSessionWithItems:event:source:", ns_array(&items), down as Id, view);
        !session.is_null()
    }
}

/// What text looks like while dragged: a translucent grey box.
///
/// # Safety
/// On the main thread with a pool; the image is autoreleased.
unsafe fn text_image() -> Id {
    let px: [u32; 1] = [0x6030_3030];
    // SAFETY: the pixel is copied by CFDataCreate; the image describes one
    // premultiplied 32-bit pixel; each Core Foundation object is released
    // once the NSImage holds the image.
    unsafe {
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        let data = CFDataCreate(std::ptr::null(), px.as_ptr().cast(), 4);
        let provider = CGDataProviderCreateWithCFData(data);
        let cg = CGImageCreate(1, 1, 8, 32, 4, space, ALPHA_PREMULTIPLIED_FIRST | BYTE_ORDER_32_LITTLE, provider, std::ptr::null(), false, 0);
        let image: Id = send!(class(c"NSImage"), c"alloc");
        let image: Id = send!(image, c"initWithCGImage:size:", cg as Id, NSSize { width: 120.0, height: 22.0 });
        CGImageRelease(cg);
        CGDataProviderRelease(provider);
        CFRelease(data);
        CGColorSpaceRelease(space);
        send!(image, c"autorelease")
    }
}

/// Copying is all the app's drags offer.
extern "C" fn source_mask(_this: Id, _sel: Sel, _session: Id, _context: isize) -> usize {
    DRAG_COPY
}

extern "C" fn session_ended(this: Id, _sel: Sel, _session: Id, _at: NSPoint, operation: usize) {
    push(this, PlatformEvent::DragEnded(this as Handle, operation != DRAG_NONE));
    wake(app());
}
