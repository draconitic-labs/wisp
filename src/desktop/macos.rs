//! Desktop integration on macOS: AppKit's open and save panels, Launch
//! Services to open links, and notifications through AppleScript.

use super::FileDialog;
use crate::platform::macos::objc::*;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};

type CFTypeRef = *const c_void;

/// `NSModalResponseOK`.
const RESPONSE_OK: isize = 1;
const UTF8: u32 = 0x0800_0100;
/// Launch Services (LSInfo.h): no application opens the item.
const LS_APPLICATION_NOT_FOUND: i32 = -10814;
/// `fnfErr` (MacErrors.h): no such file.
const FILE_NOT_FOUND: i32 = -43;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateWithBytes(alloc: CFTypeRef, bytes: *const u8, len: isize, encoding: u32, base: CFTypeRef) -> CFTypeRef;
    fn CFURLCreateFromFileSystemRepresentation(alloc: CFTypeRef, path: *const u8, len: isize, directory: u8) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSOpenCFURLRef(url: CFTypeRef, launched: *mut CFTypeRef) -> i32;
}

// libdispatch (dispatch/queue.h) and the blocks runtime (Block.h), both in
// libSystem.
unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    static _NSConcreteStackBlock: [*const c_void; 32];
}

/// Open a URL (or local file) with the user's preferred application.
pub fn open_uri(uri: &str) -> io::Result<()> {
    let scheme = uri.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    let url = if scheme {
        // SAFETY: the bytes are UTF-8 and copied.
        unsafe { CFURLCreateWithBytes(null(), uri.as_ptr(), uri.len() as isize, UTF8, null()) }
    } else {
        let p = Path::new(uri);
        if !p.exists() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("no such file: {uri}")));
        }
        let b = p.as_os_str().as_bytes();
        // SAFETY: the path's bytes, copied.
        unsafe { CFURLCreateFromFileSystemRepresentation(null(), b.as_ptr(), b.len() as isize, p.is_dir() as u8) }
    };
    if url.is_null() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a URL: {uri}")));
    }
    // SAFETY: a URL we own, released after; no launched URL is asked for.
    let status = unsafe {
        let s = LSOpenCFURLRef(url, null_mut());
        CFRelease(url);
        s
    };
    match status {
        0 => Ok(()),
        FILE_NOT_FOUND => Err(io::Error::new(io::ErrorKind::NotFound, format!("no such file: {uri}"))),
        LS_APPLICATION_NOT_FOUND => Err(io::Error::other(format!("no application opens {uri}"))),
        s => Err(io::Error::other(format!("Launch Services could not open {uri} (error {s})"))),
    }
}

/// Show a notification, through AppleScript's `display notification`:
/// notifications of an app's own need it bundled and signed, so they come
/// from Script Editor, with `app_name` as their title. Returns an id; a
/// notification cannot be changed once shown, so `replaces` shows a new
/// one under the same id.
pub fn notify(app_name: &str, summary: &str, body: &str, replaces: Option<u32>) -> io::Result<u32> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    // AppleScript's string literals escape only these two.
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let script = if body.is_empty() {
        format!("display notification {} with title {}", quote(summary), quote(app_name))
    } else {
        format!("display notification {} with title {} subtitle {}", quote(body), quote(app_name), quote(summary))
    };
    let out = Command::new("/usr/bin/osascript").args(["-e", &script]).output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("osascript: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(replaces.unwrap_or_else(|| NEXT.fetch_add(1, Ordering::Relaxed)))
}

impl FileDialog {
    /// Ask for files (or folders) to open. An empty list means cancelled.
    pub fn open(&self) -> io::Result<Vec<PathBuf>> {
        show(self.clone(), false)
    }

    /// Ask where to save. `None` means cancelled.
    pub fn save(&self) -> io::Result<Option<PathBuf>> {
        Ok(show(self.clone(), true)?.into_iter().next())
    }
}

/// A dialog asked for on another thread, shown on the main thread.
struct Request {
    dialog: FileDialog,
    save: bool,
    reply: Sender<Vec<PathBuf>>,
}

/// A panel being shown, until its completion handler runs.
struct Pending {
    id: u64,
    panel: usize,
    save: bool,
    reply: Sender<Vec<PathBuf>>,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

/// AppKit's panels live on the main thread. On it, the panel is modal and
/// this returns when it closes. From any other thread, the panel is shown
/// on the main thread's queue without stopping the app there (the app's
/// event loop runs that queue), and this thread waits for the answer.
fn show(dialog: FileDialog, save: bool) -> io::Result<Vec<PathBuf>> {
    let _pool = Pool::new();
    // SAFETY: a class method returning BOOL.
    let main: Bool = unsafe { send!(class(c"NSThread"), c"isMainThread") };
    if main != NO {
        // SAFETY: on the main thread, with a pool; the panel is autoreleased.
        return Ok(unsafe {
            let p = panel(&dialog, save);
            activate();
            let r: isize = send!(p, c"runModal");
            if r == RESPONSE_OK { paths(p, save) } else { Vec::new() }
        });
    }
    let (tx, rx) = channel();
    let req = Box::into_raw(Box::new(Request { dialog, save, reply: tx }));
    // SAFETY: the main queue is a static of libdispatch's; `begin` takes the
    // request back once, on the main thread.
    unsafe { dispatch_async_f((&raw const _dispatch_main_q).cast(), req.cast(), begin) };
    rx.recv().map_err(|_| io::Error::other("the file dialog was not shown"))
}

/// On the main thread: show the panel of a request, modeless.
extern "C" fn begin(ctx: *mut c_void) {
    // SAFETY: the request `show` gave up, taken back once.
    let req = unsafe { Box::from_raw(ctx.cast::<Request>()) };
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let _pool = Pool::new();
    // SAFETY: on the main thread (the main queue's), with a pool. The panel
    // is retained until its handler runs; the block is copied by AppKit
    // before `beginWithCompletionHandler:` returns, as the blocks runtime
    // copies a stack block that is kept.
    unsafe {
        let p = panel(&req.dialog, req.save);
        let _: Id = send!(p, c"retain");
        PENDING.lock().unwrap_or_else(PoisonError::into_inner).push(Pending { id, panel: p as usize, save: req.save, reply: req.reply });
        activate();
        let block = Block::new(id);
        call!(p, c"beginWithCompletionHandler:", (&raw const block) as Id);
    }
}

/// A block (Clang's Block ABI, "Block_literal_1") of type
/// `void (^)(NSModalResponse)` that carries a request's id. It starts as a
/// stack block, which the runtime copies (bytes and all) when kept.
#[repr(C)]
struct Block {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: extern "C" fn(*const Block, isize),
    descriptor: *const Descriptor,
    id: u64,
}

#[repr(C)]
struct Descriptor {
    reserved: usize,
    size: usize,
    signature: *const c_char,
}

// SAFETY: the descriptor is never changed; its pointer is to a static string.
unsafe impl Sync for Descriptor {}

const BLOCK_HAS_SIGNATURE: i32 = 1 << 30;
static DESCRIPTOR: Descriptor = Descriptor { reserved: 0, size: size_of::<Block>(), signature: c"v16@?0q8".as_ptr() };

impl Block {
    fn new(id: u64) -> Block {
        Block { isa: (&raw const _NSConcreteStackBlock).cast(), flags: BLOCK_HAS_SIGNATURE, reserved: 0, invoke: done, descriptor: &DESCRIPTOR, id }
    }
}

/// The panel's completion handler, on the main thread.
extern "C" fn done(block: *const Block, response: isize) {
    // SAFETY: AppKit calls the block it kept, a copy of ours.
    let id = unsafe { (*block).id };
    let p = {
        let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(k) = pending.iter().position(|p| p.id == id) else { return };
        pending.remove(k)
    };
    let _pool = Pool::new();
    // SAFETY: the panel retained in `begin`, released once.
    let paths = unsafe {
        let v = if response == RESPONSE_OK { paths(p.panel as Id, p.save) } else { Vec::new() };
        call!(p.panel as Id, c"release");
        v
    };
    let _ = p.reply.send(paths);
}

/// An open or save panel set up as `d` asks, autoreleased.
///
/// # Safety
/// On the main thread, with a pool.
unsafe fn panel(d: &FileDialog, save: bool) -> Id {
    let yes_no = |b: bool| if b { YES } else { NO };
    // SAFETY: as the caller vouches; the strings, URLs and arrays are
    // autoreleased.
    unsafe {
        let p: Id = if save { send!(class(c"NSSavePanel"), c"savePanel") } else { send!(class(c"NSOpenPanel"), c"openPanel") };
        // A save panel shows its title; an open panel shows only its
        // message (macOS 26), so it gets the title as that too.
        call!(p, c"setTitle:", ns_string(&d.title));
        if !save {
            call!(p, c"setMessage:", ns_string(&d.title));
        }
        if let Some(l) = &d.accept_label {
            call!(p, c"setPrompt:", ns_string(l));
        }
        if let Some(f) = &d.folder {
            if let Some(url) = file_url(f, true) {
                call!(p, c"setDirectoryURL:", url);
            }
        }
        if save {
            call!(p, c"setCanCreateDirectories:", YES);
            if let Some(n) = &d.name {
                call!(p, c"setNameFieldStringValue:", ns_string(n));
            }
        } else {
            call!(p, c"setAllowsMultipleSelection:", yes_no(d.multiple));
            call!(p, c"setCanChooseDirectories:", yes_no(d.directory));
            call!(p, c"setCanChooseFiles:", yes_no(!d.directory));
        }
        if let Some(exts) = extensions(&d.filters).filter(|_| !d.directory) {
            allow(p, &exts);
        }
        p
    }
}

/// The file name extensions the filters allow; `None` for any file. A
/// panel has no menu of filters, so a file any of them matches can be
/// chosen, and a pattern a panel cannot express (other than `*.ext`)
/// allows every file.
fn extensions(filters: &[(String, Vec<String>)]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for g in filters.iter().flat_map(|f| &f.1) {
        match g.strip_prefix("*.") {
            Some(e) if !e.is_empty() && !e.contains(['*', '?', '[']) => out.push(e.rsplit('.').next().unwrap_or(e).to_string()),
            _ => return None,
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Let the panel choose only files with these extensions: as content
/// types (UniformTypeIdentifiers, macOS 11), or as extensions before.
///
/// # Safety
/// `p` is a live panel, on the main thread with a pool.
unsafe fn allow(p: Id, exts: &[String]) {
    // SAFETY: as the caller vouches; the arrays and types are autoreleased.
    unsafe {
        let ut = class(c"UTType");
        let modern: Bool = send!(p, c"respondsToSelector:", sel(c"setAllowedContentTypes:"));
        if !ut.is_null() && modern != NO {
            let types: Vec<Id> = exts.iter().map(|e| send!(ut, c"typeWithFilenameExtension:", ns_string(e))).filter(|t: &Id| !t.is_null()).collect();
            call!(p, c"setAllowedContentTypes:", ns_array(&types));
        } else {
            let names: Vec<Id> = exts.iter().map(|e| ns_string(e)).collect();
            call!(p, c"setAllowedFileTypes:", ns_array(&names));
        }
    }
}

/// Show `path` in the Finder, selected in its folder.
pub fn reveal(path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    if !path.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no such file: {}", path.display())));
    }
    let _pool = Pool::new();
    let url = file_url(&path, path.is_dir()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a usable path"))?;
    // SAFETY: the shared workspace is a singleton; the URL and the array are
    // autoreleased into the pool above, which outlives the call.
    unsafe {
        let workspace: Id = send!(class(c"NSWorkspace"), c"sharedWorkspace");
        call!(workspace, c"activateFileViewerSelectingURLs:", ns_array(&[url]));
    }
    Ok(())
}

/// A file URL for a path, autoreleased.
fn file_url(p: &Path, directory: bool) -> Option<Id> {
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    // SAFETY: a NUL-terminated path, copied; the URL is autoreleased.
    let url: Id = unsafe { send!(class(c"NSURL"), c"fileURLWithFileSystemRepresentation:isDirectory:relativeToURL:", c.as_ptr(), if directory { YES } else { NO }, NIL) };
    (!url.is_null()).then_some(url)
}

/// The paths a panel was closed with.
///
/// # Safety
/// `p` is a live panel, on the main thread with a pool.
unsafe fn paths(p: Id, save: bool) -> Vec<PathBuf> {
    // SAFETY: as the caller vouches; each URL is a file URL, whose path
    // lives as long as the pool and is copied at once.
    unsafe {
        let urls: Vec<Id> = if save { vec![send!(p, c"URL")] } else { array_items(send!(p, c"URLs")) };
        urls.into_iter()
            .filter(|u| !u.is_null())
            .filter_map(|u| {
                let c: *const c_char = send!(u, c"fileSystemRepresentation");
                (!c.is_null()).then(|| PathBuf::from(OsStr::from_bytes(CStr::from_ptr(c).to_bytes())))
            })
            .collect()
    }
}

/// Bring the app forward, so its panel is.
fn activate() {
    // SAFETY: the shared application, which takes a BOOL.
    unsafe {
        let app: Id = send!(class(c"NSApplication"), c"sharedApplication");
        call!(app, c"activateIgnoringOtherApps:", YES);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_become_extensions() {
        let f = |v: &[(&str, &[&str])]| v.iter().map(|(n, g)| (n.to_string(), g.iter().map(|s| s.to_string()).collect())).collect::<Vec<_>>();
        assert_eq!(extensions(&f(&[("Images", &["*.png", "*.jpg"]), ("Archives", &["*.tar.gz"])])), Some(vec!["png".into(), "jpg".into(), "gz".into()]));
        assert_eq!(extensions(&f(&[("Images", &["*.png"]), ("All files", &["*"])])), None);
        assert_eq!(extensions(&f(&[("Makefiles", &["Makefile"])])), None);
        assert_eq!(extensions(&[]), None);
    }

    #[test]
    fn block_matches_its_abi() {
        // isa, flags and reserved, invoke, descriptor, then the capture.
        assert_eq!(std::mem::offset_of!(Block, invoke), 16);
        assert_eq!(std::mem::offset_of!(Block, descriptor), 24);
        assert_eq!(size_of::<Block>(), 40);
    }
}
