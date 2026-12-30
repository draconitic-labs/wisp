//! The few libc calls std does not wrap: fd passing over Unix sockets,
//! shared memory, and poll. Declared here directly instead of through a
//! bindings crate. Struct layouts follow the Linux 64-bit ABI.

use std::ffi::c_void;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

#[repr(C)]
struct IoVec {
    base: *mut c_void,
    len: usize,
}

#[repr(C)]
struct MsgHdr {
    name: *mut c_void,
    namelen: u32,
    iov: *mut IoVec,
    iovlen: usize,
    control: *mut c_void,
    controllen: usize,
    flags: i32,
}

/// One entry of `poll(2)`'s array: the same layout as C's `struct pollfd`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

unsafe extern "C" {
    fn sendmsg(fd: i32, msg: *const MsgHdr, flags: i32) -> isize;
    fn recvmsg(fd: i32, msg: *mut MsgHdr, flags: i32) -> isize;
    fn poll(fds: *mut PollFd, nfds: u64, timeout: i32) -> i32;
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn memfd_create(name: *const u8, flags: u32) -> i32;
    fn pipe2(fds: *mut i32, flags: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn gethostname(name: *mut u8, len: usize) -> i32;
    fn lseek(fd: i32, off: i64, whence: i32) -> i64;
    fn fallocate(fd: i32, mode: i32, off: i64, len: i64) -> i32;
    fn getrusage(who: i32, usage: *mut core::ffi::c_long) -> i32;
    #[link_name = "ioctl"]
    fn libc_ioctl(fd: i32, request: IoctlRequest, ...) -> i32;
    fn mount(source: *const core::ffi::c_char, target: *const core::ffi::c_char, kind: *const core::ffi::c_char, flags: core::ffi::c_ulong, data: *const c_void) -> i32;
    fn sync();
    fn reboot(how: i32) -> i32;
    fn inotify_init1(flags: i32) -> i32;
    fn inotify_add_watch(fd: i32, path: *const core::ffi::c_char, mask: u32) -> i32;
}

/// The type of `ioctl`'s request in each C library.
#[cfg(target_env = "musl")]
type IoctlRequest = i32;
#[cfg(not(target_env = "musl"))]
type IoctlRequest = core::ffi::c_ulong;

pub const POLLIN: i16 = 0x1;
pub const POLLOUT: i16 = 0x4;
const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const MSG_DONTWAIT: i32 = 0x40;
const MSG_NOSIGNAL: i32 = 0x4000;
const MSG_CMSG_CLOEXEC: i32 = 0x4000_0000;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MAP_PRIVATE: i32 = 2;
const MFD_CLOEXEC: u32 = 1;
const O_NONBLOCK: i32 = 0o4000;
const O_CLOEXEC: i32 = 0o2000000;
/// Room for this many fds in one control message.
const MAX_FDS: usize = 28;
const HDR: usize = std::mem::size_of::<usize>() + 8; // cmsghdr: size_t len, int level, int type

/// What the calling thread has used since it began.
pub fn thread_usage() -> crate::platform::Usage {
    const RUSAGE_THREAD: i32 = 1;
    let mut r = [0; 18];
    // SAFETY: `struct rusage` is two `timeval`s of two longs, and 14 longs.
    unsafe { getrusage(RUSAGE_THREAD, r.as_mut_ptr()) };
    let time = |i: usize| std::time::Duration::new(r[i] as u64, r[i + 1] as u32 * 1000);
    crate::platform::Usage { cpu: time(0) + time(2), page_ins: r[9], waits: r[16], preempted: r[17] }
}

fn cmsg_space(n_fds: usize) -> usize {
    let align = std::mem::size_of::<usize>();
    HDR + (n_fds * 4).div_ceil(align) * align
}

/// Send `data` and attach `fds` (SCM_RIGHTS). Returns bytes written.
pub fn send_with_fds(sock: RawFd, data: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let mut iov = IoVec { base: data.as_ptr() as *mut c_void, len: data.len() };
    let mut control = [0usize; 32]; // usize-aligned buffer (256 bytes)
    let mut msg = MsgHdr { name: std::ptr::null_mut(), namelen: 0, iov: &mut iov, iovlen: 1, control: std::ptr::null_mut(), controllen: 0, flags: 0 };
    if !fds.is_empty() {
        let n = fds.len().min(MAX_FDS);
        let space = cmsg_space(n);
        let bytes = control.as_mut_ptr() as *mut u8;
        // SAFETY: `control` is 256 bytes, larger than cmsg_space(MAX_FDS) =
        // 16 + 112; the header and fd array are written within it with
        // unaligned-safe writes.
        unsafe {
            (bytes as *mut usize).write_unaligned(HDR + n * 4);
            (bytes.add(std::mem::size_of::<usize>()) as *mut i32).write_unaligned(SOL_SOCKET);
            (bytes.add(std::mem::size_of::<usize>() + 4) as *mut i32).write_unaligned(SCM_RIGHTS);
            for (i, fd) in fds.iter().take(n).enumerate() {
                (bytes.add(HDR + i * 4) as *mut i32).write_unaligned(*fd);
            }
        }
        msg.control = bytes as *mut c_void;
        msg.controllen = space;
    }
    // SAFETY: msg points at live stack data (iov, control) for the call.
    let r = unsafe { sendmsg(sock, &msg, MSG_NOSIGNAL | MSG_DONTWAIT) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r as usize) }
}

/// Receive into `buf`, appending any passed fds to `fds`. Ok(0) means EOF.
pub fn recv_with_fds(sock: RawFd, buf: &mut [u8], fds: &mut Vec<OwnedFd>) -> io::Result<usize> {
    let mut iov = IoVec { base: buf.as_mut_ptr() as *mut c_void, len: buf.len() };
    let mut control = [0usize; 32];
    let mut msg = MsgHdr {
        name: std::ptr::null_mut(),
        namelen: 0,
        iov: &mut iov,
        iovlen: 1,
        control: control.as_mut_ptr() as *mut c_void,
        controllen: std::mem::size_of_val(&control),
        flags: 0,
    };
    // SAFETY: buffers referenced by msg live for the duration of the call.
    let r = unsafe { recvmsg(sock, &mut msg, MSG_DONTWAIT | MSG_CMSG_CLOEXEC) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    // Walk the control messages the kernel filled in.
    let bytes = control.as_ptr() as *const u8;
    let total = msg.controllen.min(std::mem::size_of_val(&control));
    let mut off = 0usize;
    while off + HDR <= total {
        // SAFETY: off + HDR <= total <= sizeof(control); reads are in bounds.
        let (len, level, kind) = unsafe {
            (
                (bytes.add(off) as *const usize).read_unaligned(),
                (bytes.add(off + std::mem::size_of::<usize>()) as *const i32).read_unaligned(),
                (bytes.add(off + std::mem::size_of::<usize>() + 4) as *const i32).read_unaligned(),
            )
        };
        if len < HDR || off + len > total {
            break;
        }
        if level == SOL_SOCKET && kind == SCM_RIGHTS {
            let n = (len - HDR) / 4;
            for i in 0..n {
                // SAFETY: within this cmsg's data, bounds checked above.
                let fd = unsafe { (bytes.add(off + HDR + i * 4) as *const i32).read_unaligned() };
                // SAFETY: the kernel just installed this fd in our table;
                // we are its only owner.
                fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
            }
        }
        let align = std::mem::size_of::<usize>();
        off += len.div_ceil(align) * align;
    }
    Ok(r as usize)
}

/// Wait for readiness. `timeout_ms < 0` blocks indefinitely.
/// A `poll` timeout for `d`, rounded up to whole milliseconds. Rounding
/// down (`as_millis`) wakes before the deadline, and the last partial
/// millisecond then becomes `poll(0)` in a loop: a busy wait.
pub fn timeout_ms(d: std::time::Duration) -> i32 {
    d.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
}

pub fn poll_fds(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<usize> {
    loop {
        // SAFETY: `fds` is a valid, exclusively borrowed slice of PollFd.
        let r = unsafe { poll(fds.as_mut_ptr(), fds.len() as u64, timeout_ms) };
        if r >= 0 {
            return Ok(r as usize);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// A shared-memory file (memfd) for compositor buffers.
pub fn memfd(name: &str) -> io::Result<std::fs::File> {
    let mut n = name.as_bytes().to_vec();
    n.push(0);
    // SAFETY: n is NUL-terminated and outlives the call.
    let fd = unsafe { memfd_create(n.as_ptr(), MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fresh fd owned by nobody else.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Calls `f` with each part of a shared-memory file of `len` bytes that has
/// memory behind it; the rest reads as zeros.
fn with_memory(file: &impl AsRawFd, len: usize, mut f: impl FnMut(std::ops::Range<usize>)) {
    const SEEK_DATA: i32 = 3;
    const SEEK_HOLE: i32 = 4;
    const ENXIO: i32 = 6; // no memory from here to the end
    // SAFETY: lseek touches no memory of ours; the file offset is unused.
    let seek = |at: usize, whence| unsafe { lseek(file.as_raw_fd(), at as i64, whence) };
    let mut at = 0;
    while at < len {
        let start = match seek(at, SEEK_DATA) {
            s if s >= 0 => s as usize,
            _ if io::Error::last_os_error().raw_os_error() == Some(ENXIO) => return,
            _ => at,
        };
        let end = usize::try_from(seek(start, SEEK_HOLE)).unwrap_or(len).min(len);
        if start < end {
            f(start..end);
        }
        at = end.max(at + 1);
    }
}

/// Copies one shared-memory file over a new one of the same length, by
/// their shared mappings, without giving memory to what reads as zeros.
pub fn copy_shared(from: (&impl AsRawFd, &mut Mmap), to: &mut Mmap) {
    let (file, from) = from;
    with_memory(file, from.len.min(to.len), |r| {
        let r = r.start / 4..r.end / 4;
        to.pixels_mut()[r.clone()].copy_from_slice(&from.pixels_mut()[r]);
    });
}

/// Gives back the memory of a shared-memory file's pages that hold only
/// zeros (a mostly transparent buffer); they still read as zeros.
pub fn free_zero_pages(file: &impl AsRawFd, map: &mut Mmap) {
    const PAGE: usize = 4096;
    const KEEP_SIZE: i32 = 1;
    const PUNCH_HOLE: i32 = 2;
    let mut zero: Vec<std::ops::Range<usize>> = Vec::new();
    with_memory(file, map.len, |r| {
        let pages = map.pixels_mut()[r.start / 4..r.end / 4].chunks(PAGE / 4);
        for (i, page) in pages.enumerate() {
            if page[0] == 0 && page.iter().fold(0, |a, p| a | p) == 0 {
                let at = r.start + i * PAGE;
                let end = at + page.len() * 4;
                match zero.last_mut() {
                    Some(z) if z.end == at => z.end = end,
                    _ => zero.push(at..end),
                }
            }
        }
    });
    for z in zero {
        // SAFETY: frees pages of our own file; the mappings stay valid and
        // read what they read before.
        unsafe { fallocate(file.as_raw_fd(), PUNCH_HOLE | KEEP_SIZE, z.start as i64, z.len() as i64) };
    }
}

/// A pipe with both ends close-on-exec and blocking.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0i32; 2];
    // SAFETY: fds has room for the two descriptors pipe2 writes.
    if unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both fds were just created and are owned only here.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// `ioctl(2)`, again when a signal cut it short.
///
/// # Safety
/// `arg` must be what `request` reads and writes on `fd`.
pub unsafe fn ioctl(fd: RawFd, request: u64, arg: *mut c_void) -> io::Result<()> {
    loop {
        // SAFETY: the caller's.
        if unsafe { libc_ioctl(fd, request as IoctlRequest, arg) } >= 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// A non-blocking inotify descriptor that becomes readable when an entry of
/// `dir` appears or changes its permissions (udev sets them after creating
/// a device).
pub fn watch_dir(dir: &std::ffi::CStr) -> io::Result<std::fs::File> {
    const IN_ATTRIB: u32 = 4;
    const IN_CREATE: u32 = 0x100;
    // SAFETY: a plain call.
    let fd = unsafe { inotify_init1(O_NONBLOCK | O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just created and owned only here.
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    // SAFETY: `dir` is a C string for the call.
    if unsafe { inotify_add_watch(fd, dir.as_ptr(), IN_CREATE | IN_ATTRIB) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

/// When this program is the machine's first (pid 1, the kernel's `init`),
/// nothing has set up `/dev`; do it.
pub fn mount_devices() {
    let _ = std::fs::create_dir("/dev");
    // SAFETY: C strings for the call. A failure (already mounted) is fine.
    unsafe { mount(c"dev".as_ptr(), c"/dev".as_ptr(), c"devtmpfs".as_ptr(), 0, std::ptr::null()) };
}

/// Switch the machine off. For pid 1, whose exit is a kernel panic.
pub fn power_off() {
    const POWER_OFF: i32 = 0x4321_fedc;
    // SAFETY: plain calls; `reboot` returns only when it is not allowed.
    unsafe {
        sync();
        reboot(POWER_OFF);
    }
}

/// Set or clear O_NONBLOCK on an fd we own.
pub fn set_nonblocking(fd: &impl AsRawFd, on: bool) -> io::Result<()> {
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    let fd = fd.as_raw_fd();
    // SAFETY: F_GETFL/F_SETFL on a valid fd; the variadic argument is an int.
    unsafe {
        let flags = fcntl(fd, F_GETFL);
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let nf = if on { flags | O_NONBLOCK } else { flags & !O_NONBLOCK };
        if nf != flags && fcntl(fd, F_SETFL, nf) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: buf is writable for its full length.
    if unsafe { gethostname(buf.as_mut_ptr(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// A memory mapping, unmapped on drop.
pub struct Mmap {
    ptr: *mut u8,
    len: usize,
}

impl Mmap {
    /// Map `len` bytes of `fd` shared and writable.
    pub fn shared(fd: &impl AsRawFd, len: usize) -> io::Result<Mmap> {
        Self::map(fd.as_raw_fd(), len, PROT_READ | PROT_WRITE, MAP_SHARED, 0)
    }
    /// Map `len` bytes of `fd` from `offset`, shared and writable.
    pub fn shared_at(fd: &impl AsRawFd, len: usize, offset: i64) -> io::Result<Mmap> {
        Self::map(fd.as_raw_fd(), len, PROT_READ | PROT_WRITE, MAP_SHARED, offset)
    }
    /// Map `len` bytes of `fd` private and read-only (keymaps).
    pub fn read_only(fd: &impl AsRawFd, len: usize) -> io::Result<Mmap> {
        Self::map(fd.as_raw_fd(), len, PROT_READ, MAP_PRIVATE, 0)
    }
    fn map(fd: RawFd, len: usize, prot: i32, flags: i32, offset: i64) -> io::Result<Mmap> {
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty mapping"));
        }
        // SAFETY: a fresh mapping chosen by the kernel; validity checked below.
        let p = unsafe { mmap(std::ptr::null_mut(), len, prot, flags, fd, offset) };
        if p as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Mmap { ptr: p as *mut u8, len })
    }
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: ptr/len describe a live mapping owned by self.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    /// The mapping as pixels. Only for writable mappings with 4-byte-multiple length.
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        // SAFETY: mmap returns page-aligned memory (so 4-byte aligned) and
        // the mapping is exclusively borrowed through &mut self. Another
        // process (the compositor) may read it concurrently, but it only
        // does so for buffers we have committed and not yet seen released,
        // which the backend never draws into.
        unsafe { std::slice::from_raw_parts_mut(self.ptr as *mut u32, self.len / 4) }
    }
}

impl Drop for Mmap {
    fn drop(&mut self) {
        // SAFETY: unmapping exactly the region mmap returned.
        unsafe {
            munmap(self.ptr as *mut c_void, self.len);
        }
    }
}

/// The contents of a system file (owned by root, writable by nobody else)
/// as a mapping shared with every process that reads it, for data kept as
/// long as the process: fonts. `None` for any other file, which its owner
/// could truncate under the mapping (reading past the end is fatal).
/// Package managers replace files rather than writing into them.
pub fn map_system_file(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Mutex, PoisonError};
    type Id = (u64, u64, u64, i64);
    static MAPPED: Mutex<Option<HashMap<Id, &'static [u8]>>> = Mutex::new(None);
    let file = std::fs::File::open(path).ok()?;
    let m = file.metadata().ok()?;
    if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 {
        return None;
    }
    let id = (m.dev(), m.ino(), m.size(), m.mtime());
    let mut mapped = MAPPED.lock().unwrap_or_else(PoisonError::into_inner);
    let mapped = mapped.get_or_insert_with(HashMap::new);
    if let Some(bytes) = mapped.get(&id) {
        return Some(bytes);
    }
    let map = Mmap::read_only(&file, usize::try_from(m.size()).ok()?).ok()?;
    // SAFETY: the mapping is never unmapped (`forget`), and nothing but
    // root can change the file.
    let bytes: &'static [u8] = unsafe { std::slice::from_raw_parts(map.ptr, map.len) };
    std::mem::forget(map);
    mapped.insert(id, bytes);
    Some(bytes)
}

/// Read everything from an fd into `out` until EOF, waiting up to `timeout`.
/// What came before an error stays in `out`, so a read that ran out of time
/// can go on.
pub fn read_all_timeout(fd: &OwnedFd, timeout: std::time::Duration, limit: usize, out: &mut Vec<u8>) -> io::Result<()> {
    use std::io::Read;
    let deadline = std::time::Instant::now() + timeout;
    set_nonblocking(fd, true)?;
    let mut file = std::fs::File::from(fd.try_clone()?);
    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > limit {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "clipboard transfer timed out"));
                }
                let mut p = [PollFd { fd: fd.as_raw_fd(), events: POLLIN, revents: 0 }];
                poll_fds(&mut p, timeout_ms(left))?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn transparent_pages_need_no_memory() {
        const LEN: usize = 64 * 4096;
        let new = || {
            let f = memfd("test").unwrap();
            f.set_len(LEN as u64).unwrap();
            let map = Mmap::shared(&f, LEN).unwrap();
            (f, map)
        };
        let kib = |f: &std::fs::File| f.metadata().unwrap().blocks() / 2;
        let (f, mut map) = new();
        map.pixels_mut().fill(0);
        assert_eq!(kib(&f), 256);
        map.pixels_mut()[10 * 1024 + 7] = 5;
        map.pixels_mut()[64 * 1024 - 1] = 6;
        free_zero_pages(&f, &mut map);
        assert_eq!(kib(&f), 8, "two pages hold something");
        let (g, mut copy) = new();
        copy_shared((&f, &mut map), &mut copy);
        assert_eq!((kib(&f), kib(&g)), (8, 8), "copying reads no hole");
        assert!(map.bytes() == copy.bytes());
        assert_eq!((copy.pixels_mut()[10 * 1024 + 7], copy.pixels_mut()[64 * 1024 - 1]), (5, 6));
    }
}
