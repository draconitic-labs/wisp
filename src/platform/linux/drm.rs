//! The kernel's display interface (DRM and KMS), as far as showing a CPU
//! buffer needs it: find a connected monitor, set its preferred mode, map
//! two "dumb" buffers and flip between them. Request numbers and layouts
//! follow `include/uapi/drm/drm.h` and `drm_mode.h`.

use super::sys::{Mmap, ioctl};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mode {
    clock: u32,
    pub width: u16,
    hsync: [u16; 3],
    hskew: u16,
    pub height: u16,
    vsync: [u16; 3],
    vscan: u16,
    pub refresh: u32,
    flags: u32,
    kind: u32,
    name: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
struct Resources {
    fbs: u64,
    crtcs: u64,
    connectors: u64,
    encoders: u64,
    n_fbs: u32,
    n_crtcs: u32,
    n_connectors: u32,
    n_encoders: u32,
    limits: [u32; 4],
}

#[repr(C)]
#[derive(Default)]
struct ConnectorInfo {
    encoders: u64,
    modes: u64,
    props: u64,
    prop_values: u64,
    n_modes: u32,
    n_props: u32,
    n_encoders: u32,
    encoder: u32,
    id: u32,
    kind: u32,
    kind_index: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct Encoder {
    id: u32,
    kind: u32,
    crtc: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
struct Crtc {
    connectors: u64,
    n_connectors: u32,
    id: u32,
    fb: u32,
    x: u32,
    y: u32,
    gamma: u32,
    mode_valid: u32,
    mode: Mode,
}

#[repr(C)]
#[derive(Default)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct MapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[repr(C)]
#[derive(Default)]
struct AddFb {
    fb: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}

#[repr(C)]
struct PageFlip {
    crtc: u32,
    fb: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

#[repr(C)]
#[derive(Default)]
struct DirtyFb {
    fb: u32,
    flags: u32,
    color: u32,
    n_clips: u32,
    clips: u64,
}

/// `_IOWR('d', nr, T)`.
const fn iowr<T>(nr: u32) -> u64 {
    (3 << 30 | (size_of::<T>() as u32) << 16 | (b'd' as u32) << 8 | nr) as u64
}

const GET_RESOURCES: u64 = iowr::<Resources>(0xA0);
const SET_CRTC: u64 = iowr::<Crtc>(0xA2);
const GET_ENCODER: u64 = iowr::<Encoder>(0xA6);
const GET_CONNECTOR: u64 = iowr::<ConnectorInfo>(0xA7);
const ADD_FB: u64 = iowr::<AddFb>(0xAE);
const PAGE_FLIP: u64 = iowr::<PageFlip>(0xB0);
const DIRTY_FB: u64 = iowr::<DirtyFb>(0xB1);
const CREATE_DUMB: u64 = iowr::<CreateDumb>(0xB2);
const MAP_DUMB: u64 = iowr::<MapDumb>(0xB3);

const CONNECTED: u32 = 1;
const PREFERRED: u32 = 1 << 3;
const FLIP_EVENT: u32 = 1;

/// Connector names as the rest of Linux writes them, by the kernel's type.
const KINDS: [&str; 21] = [
    "Unknown", "VGA", "DVI-I", "DVI-D", "DVI-A", "Composite", "SVIDEO", "LVDS", "Component", "DIN", "DP", "HDMI-A", "HDMI-B", "TV", "eDP", "Virtual", "DSI", "DPI", "Writeback", "SPI", "USB",
];

/// A buffer the kernel can show, mapped here. Writing is quick; reading it
/// back is not, so nothing here reads it.
pub struct Buffer {
    fb: u32,
    /// Pixels from one row to the next.
    pub stride: usize,
    pub map: Mmap,
}

/// One monitor, taken over.
pub struct Screen {
    card: File,
    crtc: u32,
    connector: u32,
    pub name: String,
    pub mode: Mode,
    pub mm_width: u32,
}

fn call<T>(card: &File, request: u64, arg: &mut T) -> io::Result<()> {
    // SAFETY: every request here is `_IOWR` over exactly `T`, whose layout
    // is the kernel's; pointers inside it are set to live arrays of the
    // lengths beside them.
    unsafe { ioctl(card.as_raw_fd(), request, arg as *mut T as *mut _) }
}

impl Screen {
    /// The first connected monitor of any graphics device, or the one named
    /// (`HDMI-A-1`).
    pub fn open(wanted: Option<&str>) -> io::Result<Screen> {
        let mut last = io::Error::new(io::ErrorKind::NotFound, "wisp: no graphics device in /dev/dri");
        for n in 0..16 {
            let path = format!("/dev/dri/card{n}");
            // O_CLOEXEC is std's; O_NONBLOCK lets events be read until none is left.
            let card = match OpenOptions::new().read(true).write(true).custom_flags(0o4000).open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    last = io::Error::new(e.kind(), format!("wisp: {path}: {e}"));
                    continue;
                }
            };
            match Screen::on(card, wanted) {
                Ok(Some(s)) => return Ok(s),
                Ok(None) => last = io::Error::new(io::ErrorKind::NotFound, format!("wisp: {path}: no {} is connected", wanted.unwrap_or("monitor"))),
                Err(e) => last = io::Error::new(e.kind(), format!("wisp: {path}: {e}")),
            }
        }
        Err(last)
    }

    fn on(card: File, wanted: Option<&str>) -> io::Result<Option<Screen>> {
        let mut res = Resources::default();
        call(&card, GET_RESOURCES, &mut res)?;
        let mut crtcs = vec![0u32; res.n_crtcs as usize];
        let mut connectors = vec![0u32; res.n_connectors as usize];
        let mut res = Resources { crtcs: crtcs.as_mut_ptr() as u64, connectors: connectors.as_mut_ptr() as u64, n_crtcs: res.n_crtcs, n_connectors: res.n_connectors, ..Default::default() };
        call(&card, GET_RESOURCES, &mut res)?;
        for id in connectors {
            let mut c = ConnectorInfo { id, ..Default::default() };
            // The first call counts; it also makes the kernel probe the port.
            call(&card, GET_CONNECTOR, &mut c)?;
            if c.connection != CONNECTED || c.n_modes == 0 {
                continue;
            }
            let name = format!("{}-{}", KINDS.get(c.kind as usize).unwrap_or(&"Unknown"), c.kind_index);
            if wanted.is_some_and(|w| w != name) {
                continue;
            }
            // SAFETY: a mode is plain numbers, for which zero is valid.
            let mut modes = vec![unsafe { std::mem::zeroed::<Mode>() }; c.n_modes as usize];
            let mut encoders = vec![0u32; c.n_encoders as usize];
            let mut full = ConnectorInfo { id, modes: modes.as_mut_ptr() as u64, encoders: encoders.as_mut_ptr() as u64, n_modes: c.n_modes, n_encoders: c.n_encoders, ..Default::default() };
            call(&card, GET_CONNECTOR, &mut full)?;
            modes.truncate(full.n_modes as usize);
            let Some(mode) = modes.iter().find(|m| m.kind & PREFERRED != 0).or(modes.first()).copied() else { continue };
            // The CRTC (scan-out engine) it already uses, else one it could.
            let mut crtc = 0;
            for id in std::iter::once(full.encoder).filter(|e| *e != 0).chain(encoders) {
                let mut e = Encoder { id, ..Default::default() };
                if call(&card, GET_ENCODER, &mut e).is_err() {
                    continue;
                }
                crtc = if e.crtc != 0 { e.crtc } else { crtcs.iter().enumerate().find(|(i, _)| e.possible_crtcs >> i & 1 != 0).map_or(0, |(_, c)| *c) };
                if crtc != 0 {
                    break;
                }
            }
            if crtc != 0 {
                return Ok(Some(Screen { card, crtc, connector: id, name, mode, mm_width: full.mm_width }));
            }
        }
        Ok(None)
    }

    pub fn fd(&self) -> RawFd {
        self.card.as_raw_fd()
    }

    pub fn buffer(&self) -> io::Result<Buffer> {
        let (width, height) = (self.mode.width as u32, self.mode.height as u32);
        let mut c = CreateDumb { width, height, bpp: 32, ..Default::default() };
        call(&self.card, CREATE_DUMB, &mut c)?;
        let mut fb = AddFb { width, height, pitch: c.pitch, bpp: 32, depth: 24, handle: c.handle, ..Default::default() };
        call(&self.card, ADD_FB, &mut fb)?;
        let mut m = MapDumb { handle: c.handle, ..Default::default() };
        call(&self.card, MAP_DUMB, &mut m)?;
        // The kernel frees both with the device file.
        Ok(Buffer { fb: fb.fb, stride: c.pitch as usize / 4, map: Mmap::shared_at(&self.card, c.size as usize, m.offset as i64)? })
    }

    /// Set the mode and show `b`. Fails with `PermissionDenied` while
    /// another program (a desktop) has the display.
    pub fn show(&self, b: &Buffer) -> io::Result<()> {
        let mut connector = self.connector;
        call(
            &self.card,
            SET_CRTC,
            &mut Crtc { connectors: &mut connector as *mut u32 as u64, n_connectors: 1, id: self.crtc, fb: b.fb, x: 0, y: 0, gamma: 0, mode_valid: 1, mode: self.mode },
        )
    }

    /// Show `b` from the next refresh; `flipped` tells when.
    pub fn flip(&self, b: &Buffer) -> io::Result<()> {
        call(&self.card, PAGE_FLIP, &mut PageFlip { crtc: self.crtc, fb: b.fb, flags: FLIP_EVENT, reserved: 0, user_data: 0 })
    }

    /// Tell a device that keeps its own copy (a virtual or USB display) that
    /// the buffer it shows changed. Others say they do not need it.
    pub fn dirty(&self, b: &Buffer) {
        let _ = call(&self.card, DIRTY_FB, &mut DirtyFb { fb: b.fb, ..Default::default() });
    }

    /// Whether a flip finished since the last call.
    pub fn flipped(&mut self) -> bool {
        const FLIP_COMPLETE: u32 = 2;
        let mut buf = [0u8; 1024];
        let mut done = false;
        while let Ok(n) = self.card.read(&mut buf) {
            // Each event: its type, its length, then what it carries.
            let mut at = 0;
            while at + 8 <= n {
                let u = |o: usize| u32::from_ne_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]]);
                done |= u(at) == FLIP_COMPLETE;
                at += (u(at + 4) as usize).max(8);
            }
            if n == 0 {
                break;
            }
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_the_kernels() {
        // From `drm_mode.h` on 64-bit Linux.
        assert_eq!(size_of::<Mode>(), 68);
        assert_eq!(size_of::<Resources>(), 64);
        assert_eq!(size_of::<ConnectorInfo>(), 80);
        assert_eq!(size_of::<Encoder>(), 20);
        assert_eq!(size_of::<Crtc>(), 104);
        assert_eq!(size_of::<CreateDumb>(), 32);
        assert_eq!(size_of::<MapDumb>(), 16);
        assert_eq!(size_of::<AddFb>(), 28);
        assert_eq!(size_of::<PageFlip>(), 24);
        assert_eq!(size_of::<DirtyFb>(), 24);
        assert_eq!(GET_RESOURCES, 0xC04064A0);
        assert_eq!(CREATE_DUMB, 0xC02064B2);
    }
}
