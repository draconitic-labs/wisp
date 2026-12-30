//! Keyboards, mice and touchscreens read straight from the kernel
//! (`/dev/input/event*`), for the backend that runs without a display
//! server. Event numbers follow `linux/input-event-codes.h`.

use super::sys::{ioctl, watch_dir};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use crate::event::MouseButton;
use crate::platform::touch::Phase;

/// What a device did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// evdev key code; the kernel repeats held keys itself.
    Key { code: u32, down: bool, repeat: bool },
    /// A mouse moved by this many counts.
    Moved(f32, f32),
    /// A tablet or a virtual machine's pointer is here, as a share of the
    /// screen's width and height.
    At(f32, f32),
    Button(MouseButton, bool),
    /// Wheel notches; positive scrolls right and down.
    Wheel(f32, f32),
    /// A finger, at a share of the screen's width and height.
    Touch(i64, Phase, f32, f32),
}

#[repr(C)]
#[derive(Default)]
struct AbsInfo {
    value: i32,
    min: i32,
    max: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_DROPPED: u16 = 3;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const REL_WHEEL_HI_RES: u16 = 11;
const REL_HWHEEL_HI_RES: u16 = 12;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_X: u16 = 0x35;
const ABS_MT_Y: u16 = 0x36;
const ABS_MT_ID: u16 = 0x39;
const BTN_LEFT: u16 = 0x110;
const BTN_TOOL_FINGER: u16 = 0x145;
const BTN_TOUCH: u16 = 0x14a;
const INPUT_PROP_DIRECT: usize = 1;

/// `struct input_event` on 64-bit Linux: two longs of time, then these.
const EVENT: usize = 24;

/// `_IOC(dir, 'E', nr, size)`.
const fn request(dir: u32, nr: u32, size: usize) -> u64 {
    (dir << 30 | (size as u32) << 16 | (b'E' as u32) << 8 | nr) as u64
}

#[derive(Clone, Copy, Default)]
struct Slot {
    id: i64,
    x: i32,
    y: i32,
    was_down: bool,
    down: bool,
    moved: bool,
}

struct Device {
    file: File,
    path: PathBuf,
    /// Least and greatest value of the two axes, for a device with places.
    x: (i32, i32),
    y: (i32, i32),
    /// Fingers on the screen itself.
    direct: bool,
    /// A touchpad: places, but fingers move the pointer from where it is.
    pad: bool,
    multitouch: bool,
    slots: Vec<Slot>,
    slot: usize,
    rel: (f32, f32),
    wheel: (f32, f32),
    /// Sends the finer wheel events too, so the notches are ignored.
    hi_res: bool,
    /// The touchpad finger's last place.
    pad_last: Option<(i32, i32)>,
    /// Events were lost; ignore the rest of the batch.
    dropped: bool,
}

impl Device {
    fn open(path: PathBuf) -> io::Result<Option<Device>> {
        // O_NONBLOCK: read until nothing is left.
        let file = OpenOptions::new().read(true).custom_flags(0o4000).open(&path)?;
        let bits = |nr: u32| {
            let mut b = [0u8; 96];
            // SAFETY: the kernel writes at most the 96 bytes the request says.
            let ok = unsafe { ioctl(file.as_raw_fd(), request(2, nr, b.len()), b.as_mut_ptr().cast()) }.is_ok();
            move |i: usize| ok && b[i / 8] >> (i % 8) & 1 != 0
        };
        let (kinds, keys, rels, axes, props) = (bits(0x20), bits(0x21), bits(0x22), bits(0x23), bits(0x09));
        let has_axes = kinds(EV_ABS as usize);
        let multitouch = has_axes && axes(ABS_MT_X as usize) && axes(ABS_MT_SLOT as usize);
        let places = multitouch || has_axes && axes(ABS_X as usize) && axes(ABS_Y as usize) && (keys(BTN_LEFT as usize) || keys(BTN_TOUCH as usize));
        let moves = kinds(EV_REL as usize) && rels(REL_X as usize);
        // Keys of any kind count, a power button among them.
        if !places && !moves && !kinds(EV_KEY as usize) {
            return Ok(None);
        }
        let range = |axis: u16| {
            let mut a = AbsInfo::default();
            // SAFETY: EVIOCGABS writes one `input_absinfo`.
            let ok = unsafe { ioctl(file.as_raw_fd(), request(2, 0x40 + axis as u32, size_of::<AbsInfo>()), (&raw mut a).cast()) }.is_ok();
            if ok && a.max > a.min { (a.min, a.max) } else { (0, 1) }
        };
        let (x, y) = if multitouch { (range(ABS_MT_X), range(ABS_MT_Y)) } else { (range(ABS_X), range(ABS_Y)) };
        let pad = places && keys(BTN_TOOL_FINGER as usize) && !props(INPUT_PROP_DIRECT);
        // Keep the text console from typing along. EVIOCGRAB = _IOW('E', 0x90, int).
        // SAFETY: the argument is a number, not a pointer.
        let _ = unsafe { ioctl(file.as_raw_fd(), request(1, 0x90, 4), std::ptr::without_provenance_mut(1)) };
        Ok(Some(Device {
            hi_res: kinds(EV_REL as usize) && rels(REL_WHEEL_HI_RES as usize),
            // A virtual machine's tablet has a touch button too, next to a
            // mouse's.
            direct: places && !pad && (props(INPUT_PROP_DIRECT) || keys(BTN_TOUCH as usize) && !keys(BTN_LEFT as usize)),
            file,
            path,
            x,
            y,
            pad,
            multitouch,
            slots: vec![Slot::default(); if multitouch { 16 } else { 1 }],
            slot: 0,
            rel: (0.0, 0.0),
            wheel: (0.0, 0.0),
            pad_last: None,
            dropped: false,
        }))
    }

    /// False when the device is gone.
    fn read(&mut self, out: &mut Vec<Input>) -> bool {
        let mut buf = [0u8; EVENT * 64];
        loop {
            match self.file.read(&mut buf) {
                Ok(n) => {
                    for e in buf[..n].chunks_exact(EVENT) {
                        let kind = u16::from_ne_bytes([e[16], e[17]]);
                        let code = u16::from_ne_bytes([e[18], e[19]]);
                        let value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
                        self.event(kind, code, value, out);
                    }
                    if n < buf.len() {
                        return n != 0;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }

    fn event(&mut self, kind: u16, code: u16, value: i32, out: &mut Vec<Input>) {
        match (kind, code) {
            (EV_SYN, SYN_DROPPED) => self.dropped = true,
            (EV_SYN, 0) if self.dropped => {
                self.dropped = false;
                (self.rel, self.wheel) = Default::default();
            }
            (EV_SYN, 0) => self.report(out),
            _ if self.dropped => {}
            (EV_REL, REL_X) => self.rel.0 += value as f32,
            (EV_REL, REL_Y) => self.rel.1 += value as f32,
            (EV_REL, REL_WHEEL) if !self.hi_res => self.wheel.1 -= value as f32,
            (EV_REL, REL_HWHEEL) if !self.hi_res => self.wheel.0 += value as f32,
            (EV_REL, REL_WHEEL_HI_RES) => self.wheel.1 -= value as f32 / 120.0,
            (EV_REL, REL_HWHEEL_HI_RES) => self.wheel.0 += value as f32 / 120.0,
            (EV_ABS, ABS_MT_SLOT) if self.multitouch => self.slot = (value.max(0) as usize).min(self.slots.len() - 1),
            (EV_ABS, ABS_MT_X | ABS_X) if (code == ABS_MT_X) == self.multitouch => {
                let s = &mut self.slots[self.slot];
                (s.x, s.moved) = (value, true);
            }
            (EV_ABS, ABS_MT_Y | ABS_Y) if (code == ABS_MT_Y) == self.multitouch => {
                let s = &mut self.slots[self.slot];
                (s.y, s.moved) = (value, true);
            }
            (EV_ABS, ABS_MT_ID) => {
                let s = &mut self.slots[self.slot];
                s.down = value >= 0;
                if s.down {
                    s.id = value as i64;
                }
            }
            (EV_KEY, BTN_TOUCH) if !self.multitouch => self.slots[0].down = value != 0,
            (EV_KEY, 0x110..=0x114) => {
                let b = [MouseButton::Left, MouseButton::Right, MouseButton::Middle, MouseButton::Back, MouseButton::Forward][code as usize - 0x110];
                // A press belongs where the pointer has just been moved to.
                self.report(out);
                out.push(Input::Button(b, value != 0));
            }
            (EV_KEY, 0..=0xff) => out.push(Input::Key { code: code as u32, down: value != 0, repeat: value == 2 }),
            _ => {}
        }
    }

    fn report(&mut self, out: &mut Vec<Input>) {
        let (rel, wheel) = (std::mem::take(&mut self.rel), std::mem::take(&mut self.wheel));
        if rel != (0.0, 0.0) {
            out.push(Input::Moved(rel.0, rel.1));
        }
        if wheel != (0.0, 0.0) {
            out.push(Input::Wheel(wheel.0, wheel.1));
        }
        let share = |v: i32, (lo, hi): (i32, i32)| ((v - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0);
        if self.pad {
            let s = &mut self.slots[0];
            let now = s.down.then_some((s.x, s.y));
            if let (Some(a), Some(b)) = (self.pad_last, now) {
                // The pad's width crosses about a thousand counts.
                let k = 1000.0 / (self.x.1 - self.x.0) as f32;
                if a != b {
                    out.push(Input::Moved((b.0 - a.0) as f32 * k, (b.1 - a.1) as f32 * k));
                }
            }
            self.pad_last = now;
            return;
        }
        for s in &mut self.slots {
            let (x, y) = (share(s.x, self.x), share(s.y, self.y));
            if self.direct {
                match (s.was_down, s.down) {
                    (false, true) => out.push(Input::Touch(s.id, Phase::Down, x, y)),
                    (true, true) if s.moved => out.push(Input::Touch(s.id, Phase::Move, x, y)),
                    (true, false) => out.push(Input::Touch(s.id, Phase::Up, x, y)),
                    _ => {}
                }
                s.was_down = s.down;
            } else if s.moved {
                out.push(Input::At(x, y));
            }
            s.moved = false;
        }
    }
}

/// Every input device, including ones plugged in later.
pub struct Inputs {
    devices: Vec<Device>,
    watch: Option<File>,
}

impl Inputs {
    pub fn open() -> Inputs {
        let mut i = Inputs { devices: Vec::new(), watch: None };
        i.scan();
        i
    }

    /// Take up new devices, and watch for more. `/dev/input` comes and goes
    /// with its devices, so without it the watch is on `/dev`.
    fn scan(&mut self) {
        let above = watch_dir(c"/dev").ok();
        self.watch = watch_dir(c"/dev/input").ok().or(above);
        let Ok(dir) = std::fs::read_dir("/dev/input") else { return };
        for e in dir.flatten() {
            let path = e.path();
            if e.file_name().to_string_lossy().starts_with("event") && self.devices.iter().all(|d| d.path != path) {
                if let Ok(Some(d)) = Device::open(path) {
                    self.devices.push(d);
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Descriptors that become readable when there is something to `read`.
    pub fn fds(&self) -> impl Iterator<Item = RawFd> + '_ {
        self.devices.iter().map(|d| &d.file).chain(&self.watch).map(|f| f.as_raw_fd())
    }

    pub fn read(&mut self, out: &mut Vec<Input>) {
        self.devices.retain_mut(|d| d.read(out));
        let mut buf = [0u8; 4096];
        if self.watch.as_mut().is_some_and(|w| w.read(&mut buf).is_ok_and(|n| n > 0)) {
            self.scan();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(direct: bool, multitouch: bool) -> Device {
        Device {
            file: File::open("/dev/null").unwrap(),
            path: PathBuf::new(),
            x: (0, 1000),
            y: (0, 500),
            direct,
            pad: false,
            multitouch,
            slots: vec![Slot::default(); if multitouch { 16 } else { 1 }],
            slot: 0,
            rel: (0.0, 0.0),
            wheel: (0.0, 0.0),
            hi_res: false,
            pad_last: None,
            dropped: false,
        }
    }

    fn feed(d: &mut Device, events: &[(u16, u16, i32)]) -> Vec<Input> {
        let mut out = Vec::new();
        for &(k, c, v) in events {
            d.event(k, c, v, &mut out);
        }
        out
    }

    #[test]
    fn a_mouse_moves_then_presses() {
        let out = feed(&mut device(false, false), &[(EV_REL, REL_X, 3), (EV_REL, REL_Y, -2), (EV_KEY, BTN_LEFT, 1), (EV_SYN, 0, 0), (EV_REL, REL_WHEEL, -1), (EV_SYN, 0, 0)]);
        assert_eq!(out, [Input::Moved(3.0, -2.0), Input::Button(MouseButton::Left, true), Input::Wheel(0.0, 1.0)]);
    }

    #[test]
    fn a_virtual_machines_tablet_has_places() {
        let out = feed(&mut device(false, false), &[(EV_ABS, ABS_X, 500), (EV_ABS, ABS_Y, 500), (EV_SYN, 0, 0)]);
        assert_eq!(out, [Input::At(0.5, 1.0)]);
    }

    #[test]
    fn two_fingers_on_a_touchscreen_are_told_apart() {
        let mut d = device(true, true);
        let out = feed(
            &mut d,
            &[
                (EV_ABS, ABS_MT_SLOT, 0), (EV_ABS, ABS_MT_ID, 7), (EV_ABS, ABS_MT_X, 100), (EV_ABS, ABS_MT_Y, 50),
                (EV_ABS, ABS_MT_SLOT, 1), (EV_ABS, ABS_MT_ID, 8), (EV_ABS, ABS_MT_X, 900), (EV_ABS, ABS_MT_Y, 50), (EV_SYN, 0, 0),
                (EV_ABS, ABS_MT_SLOT, 0), (EV_ABS, ABS_MT_X, 200), (EV_SYN, 0, 0),
                (EV_ABS, ABS_MT_ID, -1), (EV_SYN, 0, 0),
            ],
        );
        assert_eq!(
            out,
            [Input::Touch(7, Phase::Down, 0.1, 0.1), Input::Touch(8, Phase::Down, 0.9, 0.1), Input::Touch(7, Phase::Move, 0.2, 0.1), Input::Touch(7, Phase::Up, 0.2, 0.1)]
        );
    }

    #[test]
    fn a_batch_with_lost_events_is_skipped() {
        let mut d = device(false, false);
        assert_eq!(feed(&mut d, &[(EV_REL, REL_X, 3), (EV_SYN, SYN_DROPPED, 0), (EV_REL, REL_X, 9), (EV_SYN, 0, 0), (EV_REL, REL_X, 1), (EV_SYN, 0, 0)]), [Input::Moved(1.0, 0.0)]);
    }
}
