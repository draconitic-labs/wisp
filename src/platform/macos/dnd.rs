//! Drag and drop on macOS. Each view is a dragging destination for files
//! and text, and the dragging source of what the app drags out (AppKit's
//! `NSDraggingDestination` and `NSDraggingSource`, NSDragging.h).
//!
//! AppKit asks a destination for its answer at once, while the app answers
//! a `DragOver` later, so each answer is the app's word on the position
//! before; AppKit asks again while the pointer rests, which catches up.
//!
//! A drag the app starts is followed by the backend itself while the
//! pointer stays in the window, so the app answers as the drag goes. When
//! the pointer leaves, AppKit's dragging session takes the drag, and runs it
//! in a loop of its own inside the backend's wait: the app hears of it only
//! after the drop. Over the app's own windows that session's drag is then
//! taken provisionally, and the drop goes to the widget that took the last
//! position, or to none; the source is told the drop was taken either way.

use super::objc::*;
use super::{CFRelease, CGColorSpaceCreateWithName, CGColorSpaceRelease, CGDataProviderCreateWithCFData, CGDataProviderRelease, CGImageCreate, CGImageRelease, CFDataCreate, BYTE_ORDER_32_LITTLE, LEFT_MOUSE_DRAGGED, LEFT_MOUSE_UP, NSPasteboardTypeString, app, kCGColorSpaceSRGB, location, push, show_cursor, wake, with, with_win};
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

/// A drag the app started (one at a time).
pub(super) struct OwnDrag {
    view: usize,
    data: DragData,
    /// AppKit's dragging session has it.
    handed: bool,
}

/// Whether AppKit's dragging session carries a drag of the app's own.
fn own_session() -> bool {
    with(|s| s.drag.as_ref().is_some_and(|d| d.handed))
}

/// Start dragging `data` out of `view`, from the button still held. False
/// when a drag is already going.
pub(super) fn begin(view: Id, data: DragData) -> bool {
    if with(|s| s.drag.is_some()) {
        return false;
    }
    let kind = data.kind();
    let started = with_win(view, |w, events| {
        w.drop = DropState { kind: Some(kind), at: Some(w.pointer), accept: false };
        events.push(PlatformEvent::DragOver(view as Handle, w.pointer, kind));
    });
    if started.is_none() {
        return false;
    }
    with(|s| s.drag = Some(OwnDrag { view: view as usize, data, handed: false }));
    true
}

/// The app's answer while the backend follows its drag: the cursor shows it.
pub(super) fn answered(view: Id, accept: bool) {
    if with(|s| s.drag.as_ref().is_some_and(|d| d.view == view as usize && !d.handed)) {
        let _pool = Pool::new();
        // SAFETY: both are NSCursor class methods returning shared cursors.
        unsafe {
            let c: Id = if accept { send!(class(c"NSCursor"), c"dragCopyCursor") } else { send!(class(c"NSCursor"), c"arrowCursor") };
            call!(c, c"set");
        }
    }
}

/// A mouse event of `view` while the backend follows the app's drag from
/// it: true when the drag took it.
pub(super) fn own_mouse(view: Id, ty: usize, e: Id) -> bool {
    if !with(|s| s.drag.as_ref().is_some_and(|d| d.view == view as usize && !d.handed)) {
        return false;
    }
    let pos = location(view, e);
    match ty {
        LEFT_MOUSE_UP => finish(view, pos, true),
        LEFT_MOUSE_DRAGGED => {
            let inside = with_win(view, |w, _| pos.x >= 0.0 && pos.y >= 0.0 && (pos.x as f64) < w.size.0 && (pos.y as f64) < w.size.1);
            if inside == Some(true) {
                with_win(view, |w, events| {
                    if let Some(kind) = w.drop.kind {
                        if w.drop.at != Some(pos) {
                            w.drop.at = Some(pos);
                            events.push(PlatformEvent::DragOver(view as Handle, pos, kind));
                        }
                    }
                });
            } else {
                hand_over(view, pos, e);
            }
        }
        // Other buttons and the pointer's entering and leaving.
        _ => {}
    }
    true
}

/// Escape while the backend follows the app's drag: true when it was one.
pub(super) fn own_escape(view: Id) -> bool {
    if !with(|s| s.drag.as_ref().is_some_and(|d| d.view == view as usize && !d.handed)) {
        return false;
    }
    let at = with_win(view, |w, _| w.pointer).unwrap_or(Point::ZERO);
    finish(view, at, false);
    true
}

/// The drag the backend follows ends at `pos`: dropped there when `drop`
/// and the app took the last position, otherwise not.
fn finish(view: Id, pos: Point, drop: bool) {
    let data = with(|s| s.drag.take()).map(|d| d.data);
    let (state, cursor) = with_win(view, |w, _| (std::mem::take(&mut w.drop), w.cursor)).unwrap_or_default();
    let took = drop && state.accept && state.kind.is_some();
    match data {
        Some(d) if took => push(view, PlatformEvent::Drop(view as Handle, pos, d)),
        _ if state.at.is_some() => push(view, PlatformEvent::DragLeave(view as Handle)),
        _ => {}
    }
    push(view, PlatformEvent::DragEnded(view as Handle, took));
    let _pool = Pool::new();
    show_cursor(cursor);
}

/// The pointer left the window during the app's drag: AppKit's dragging
/// session takes it from `e`, the mouse event that left.
fn hand_over(view: Id, pos: Point, e: Id) {
    leave(view);
    let data = with(|s| {
        s.drag.as_mut().map(|d| {
            d.handed = true;
            d.data.clone()
        })
    });
    if let Some(data) = data {
        if !start(view, pos, data, e) {
            with(|s| s.drag = None);
            push(view, PlatformEvent::DragEnded(view as Handle, false));
        }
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
    let take = take || (own_session() && with_win(view, |w, _| w.drop.kind.is_some()) == Some(true));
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
    let own = own_session();
    if with_win(this, |w, _| (own || w.drop.accept) && w.drop.kind.is_some()) == Some(true) {
        YES
    } else {
        leave(this);
        NO
    }
}

extern "C" fn perform(this: Id, _sel: Sel, info: Id) -> Bool {
    let state = with_win(this, |w, _| std::mem::take(&mut w.drop)).unwrap_or_default();
    let own = own_session();
    let got = match state.kind {
        Some(kind) if state.accept || own => read(info, kind),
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

/// Start AppKit's dragging session for `data`, from the mouse event `e`,
/// with its images about `at`. False when AppKit started nothing.
fn start(view: Id, at: Point, data: DragData, e: Id) -> bool {
    let (x, y) = (at.x as f64, at.y as f64);
    let _pool = Pool::new();
    // SAFETY: on the main thread (the backend's) with a pool; `e` is the
    // live mouse event being handled. Every object made is autoreleased, and
    // retained by what takes it.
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
        let session: Id = send!(view, c"beginDraggingSessionWithItems:event:source:", ns_array(&items), e, view);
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
    with(|s| s.drag = None);
    push(this, PlatformEvent::DragEnded(this as Handle, operation != DRAG_NONE));
    wake(app());
}
