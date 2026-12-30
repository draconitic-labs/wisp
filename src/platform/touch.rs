//! Fingers as a pointer. Widgets know a pointer and a wheel, so a backend
//! that hears touches turns them into those here:
//!
//! * a tap is a move, a press and a release;
//! * a finger that moves up or down scrolls what is under it, and flung,
//!   keeps scrolling for a moment;
//! * a finger that moves sideways, or rests before it moves, holds the
//!   button down: it drags a slider or selects text.
//!
//! Only the first finger counts.

use crate::event::{MouseButton, PointerKind};
use crate::geom::Point;
use std::time::{Duration, Instant};

/// Movement below this is a tap that trembled.
const SLOP: f32 = 8.0;
/// Resting this long presses.
const HOLD: Duration = Duration::from_millis(300);
/// How often a fling scrolls.
const STEP: Duration = Duration::from_millis(16);
/// A fling loses this share of its speed each second (as a decay rate).
const FRICTION: f32 = 3.2;
/// Logical pixels a second below which a fling is over (or never begins).
const SLOWEST: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    /// The system took the touch for itself.
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Doing {
    Waiting,
    Pressing,
    Scrolling,
}

struct Finger {
    id: i64,
    start: Point,
    last: Point,
    began: Instant,
    moved: Instant,
    /// Logical pixels a second, smoothed.
    speed: Point,
    doing: Doing,
}

struct Fling {
    at: Point,
    speed: Point,
    last: Instant,
}

/// Follows the fingers on one surface. What it writes to `out` are pointer
/// events in the same coordinates as the touches.
#[derive(Default)]
pub struct Touch {
    finger: Option<Finger>,
    fling: Option<Fling>,
}

impl Touch {
    pub fn event(&mut self, id: i64, phase: Phase, pos: Point, now: Instant, out: &mut Vec<(PointerKind, Point)>) {
        const LEFT: MouseButton = MouseButton::Left;
        if phase == Phase::Down {
            self.fling = None;
            if self.finger.is_none() {
                self.finger = Some(Finger { id, start: pos, last: pos, began: now, moved: now, speed: Point::ZERO, doing: Doing::Waiting });
            }
            return;
        }
        let Some(f) = self.finger.as_mut().filter(|f| f.id == id) else { return };
        match phase {
            Phase::Down => {}
            Phase::Move => {
                let (dx, dy) = (pos.x - f.last.x, pos.y - f.last.y);
                if f.doing == Doing::Waiting {
                    let (tx, ty) = (pos.x - f.start.x, pos.y - f.start.y);
                    if tx.hypot(ty) < SLOP {
                        return;
                    }
                    if ty.abs() >= tx.abs() {
                        f.doing = Doing::Scrolling;
                        out.push((PointerKind::Move, f.start));
                    } else {
                        f.doing = Doing::Pressing;
                        out.extend([(PointerKind::Move, f.start), (PointerKind::Down(LEFT), f.start)]);
                    }
                }
                match f.doing {
                    Doing::Scrolling => out.push((PointerKind::Wheel { dx: -dx, dy: -dy }, f.start)),
                    _ => out.push((PointerKind::Move, pos)),
                }
                let dt = now.duration_since(f.moved).as_secs_f32().max(0.001);
                f.speed = Point::new(f.speed.x * 0.4 + dx / dt * 0.6, f.speed.y * 0.4 + dy / dt * 0.6);
                (f.last, f.moved) = (pos, now);
            }
            Phase::Up => {
                match f.doing {
                    Doing::Waiting => out.extend([(PointerKind::Move, f.start), (PointerKind::Down(LEFT), f.start), (PointerKind::Up(LEFT), f.start)]),
                    Doing::Pressing => out.push((PointerKind::Up(LEFT), f.last)),
                    // A finger that stopped before it left does not fling.
                    Doing::Scrolling if now.duration_since(f.moved) < Duration::from_millis(60) => {
                        self.fling = Some(Fling { at: f.start, speed: f.speed, last: now });
                    }
                    Doing::Scrolling => {}
                }
                // Nothing stays highlighted under a finger that is gone.
                if self.fling.is_none() {
                    out.push((PointerKind::Leave, f.last));
                }
                self.finger = None;
            }
            Phase::Cancel => {
                if f.doing == Doing::Pressing {
                    // Released outside everything, so nothing is clicked.
                    out.push((PointerKind::Up(LEFT), Point::new(-1e6, -1e6)));
                }
                out.push((PointerKind::Leave, f.last));
                self.finger = None;
            }
        }
    }

    /// No finger is down.
    pub fn is_idle(&self) -> bool {
        self.finger.is_none()
    }

    /// The finger that counts.
    #[cfg(target_os = "linux")]
    pub fn id(&self) -> Option<i64> {
        self.finger.as_ref().map(|f| f.id)
    }

    /// What time alone does: a finger that rests, and a fling.
    pub fn tick(&mut self, now: Instant, out: &mut Vec<(PointerKind, Point)>) {
        if let Some(f) = self.finger.as_mut().filter(|f| f.doing == Doing::Waiting && now.duration_since(f.began) >= HOLD) {
            f.doing = Doing::Pressing;
            out.extend([(PointerKind::Move, f.start), (PointerKind::Down(MouseButton::Left), f.start)]);
        }
        let Some(f) = &mut self.fling else { return };
        let dt = now.duration_since(f.last);
        if dt < STEP {
            return;
        }
        let dt = dt.as_secs_f32().min(0.1);
        f.last = now;
        out.push((PointerKind::Wheel { dx: -f.speed.x * dt, dy: -f.speed.y * dt }, f.at));
        let keep = (-FRICTION * dt).exp();
        f.speed = Point::new(f.speed.x * keep, f.speed.y * keep);
        if f.speed.x.hypot(f.speed.y) < SLOWEST {
            out.push((PointerKind::Leave, f.at));
            self.fling = None;
        }
    }

    /// When [`tick`](Self::tick) next has something to do.
    pub fn deadline(&self) -> Option<Instant> {
        if let Some(f) = &self.fling {
            return Some(f.last + STEP);
        }
        self.finger.as_ref().filter(|f| f.doing == Doing::Waiting).map(|f| f.began + HOLD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: PointerKind = PointerKind::Down(MouseButton::Left);
    const UP: PointerKind = PointerKind::Up(MouseButton::Left);

    fn run(steps: &[(u64, Phase, f32, f32)]) -> (Touch, Vec<(PointerKind, Point)>, Instant) {
        let (mut t, mut out, t0) = (Touch::default(), Vec::new(), Instant::now());
        let mut end = t0;
        for &(ms, phase, x, y) in steps {
            end = t0 + Duration::from_millis(ms);
            t.tick(end, &mut out);
            t.event(1, phase, Point::new(x, y), end, &mut out);
        }
        (t, out, end)
    }

    #[test]
    fn a_tap_clicks_where_it_began() {
        let (t, out, _) = run(&[(0, Phase::Down, 10.0, 20.0), (40, Phase::Move, 12.0, 21.0), (80, Phase::Up, 12.0, 21.0)]);
        let p = Point::new(10.0, 20.0);
        assert_eq!(out[..3], [(PointerKind::Move, p), (DOWN, p), (UP, p)]);
        assert_eq!(out[3].0, PointerKind::Leave);
        assert!(t.deadline().is_none());
    }

    #[test]
    fn up_and_down_scrolls_and_flings_and_never_presses() {
        let (mut t, mut out, end) = run(&[(0, Phase::Down, 50.0, 200.0), (16, Phase::Move, 51.0, 180.0), (32, Phase::Move, 52.0, 160.0), (40, Phase::Up, 52.0, 160.0)]);
        assert!(out.iter().all(|e| e.0 != DOWN));
        let scrolled: f32 = out.iter().map(|e| if let PointerKind::Wheel { dy, .. } = e.0 { dy } else { 0.0 }).sum();
        assert_eq!(scrolled, 40.0);
        out.clear();
        let mut now = end;
        while let Some(d) = t.deadline() {
            now = d;
            t.tick(now, &mut out);
        }
        assert!(matches!(out[0].0, PointerKind::Wheel { dy, .. } if dy > 0.0), "it keeps going the same way");
        assert_eq!(out.last().unwrap().0, PointerKind::Leave);
        assert!(now.duration_since(end) < Duration::from_secs(4), "and stops");
    }

    #[test]
    fn sideways_or_after_a_rest_it_drags() {
        let (_, out, _) = run(&[(0, Phase::Down, 50.0, 50.0), (16, Phase::Move, 70.0, 52.0), (32, Phase::Up, 70.0, 52.0)]);
        assert_eq!(out[1], (DOWN, Point::new(50.0, 50.0)));
        assert_eq!(out[2], (PointerKind::Move, Point::new(70.0, 52.0)));
        assert_eq!(out[3].0, UP);
        let (_, out, _) = run(&[(0, Phase::Down, 50.0, 50.0), (400, Phase::Move, 50.0, 90.0), (450, Phase::Up, 50.0, 90.0)]);
        assert_eq!(out[1].0, DOWN, "held first, so moving down drags");
        assert!(out.iter().all(|e| !matches!(e.0, PointerKind::Wheel { .. })));
    }

    #[test]
    fn a_second_finger_and_a_cancel_do_nothing() {
        let (mut t, mut out, t0) = (Touch::default(), Vec::new(), Instant::now());
        t.event(1, Phase::Down, Point::new(5.0, 5.0), t0, &mut out);
        t.event(2, Phase::Down, Point::new(50.0, 50.0), t0, &mut out);
        t.event(2, Phase::Up, Point::new(50.0, 50.0), t0, &mut out);
        assert!(out.is_empty());
        t.event(1, Phase::Cancel, Point::new(5.0, 5.0), t0, &mut out);
        assert!(out.iter().all(|e| e.0 == PointerKind::Leave));
    }
}
