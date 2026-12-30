//! The panel of a coffee roaster, with the roaster worked out by a small
//! heat model. It follows a recipe until you move the gas or the air; then
//! the roast is yours, and the dashed line is the one to stay on.
//!
//! cargo run --release --example roaster

use std::f32::consts::{PI, TAU};
use std::rc::Rc;
use std::time::Duration;
use wisp::geom::Insets;
use wisp::prelude::*;
use wisp::render::path::{LineCap, Path};

/// Roast seconds in one real second.
const SPEED: f32 = 10.0;
const TICK: Duration = Duration::from_millis(33);
/// Roast seconds the model goes at a time, and between points of the curve.
const DT: f32 = 0.1;
const STEP: f32 = 2.0;
/// The chart's edges: minutes across, degrees up.
const MINUTES: f32 = 14.0;
const COOL: f32 = 50.0;
const HOT: f32 = 240.0;
/// Where beans crack, and where the recipe lets them go.
const CRACK: f32 = 196.0;
const RECIPE_ENDS: f32 = 690.0;

const GROUND: Color = Color::hex(0x15110e);
const RAISED: Color = Color::hex(0x211b17);
const LINE: Color = Color::hex(0x3a312a);
const INK: Color = Color::hex(0xf5ede4);
const QUIET: Color = Color::hex(0xaa9c8f);
const BEAN: Color = Color::hex(0xffb14a);
const RATE: Color = Color::hex(0x86b9dd);

/// Beans, drum air and probe. Rates are per roast second.
#[derive(Clone, Copy)]
struct Roast {
    steps: u32,
    drum: f32,
    bean: f32,
    probe: f32,
    water: f32,
}

impl Roast {
    fn new() -> Roast {
        Roast { steps: 0, drum: 205.0, bean: 25.0, probe: 205.0, water: 11.0 }
    }

    fn time(&self) -> f32 {
        self.steps as f32 * DT
    }

    /// Goes one step, and says whether a point of the curve is due.
    fn step(&mut self, gas: f32, air: f32) -> bool {
        let dt = DT;
        let Roast { drum, bean, .. } = *self;
        let dried = self.water * (bean - 60.0).max(0.0) * 1.72e-5;
        // Cracking beans give a little heat back.
        let own = if (CRACK..CRACK + 10.0).contains(&bean) { 0.017 } else { 0.0 };
        self.drum += dt * (0.0274 * gas - (0.00343 + 0.00004 * air) * (drum - 25.0) - 0.00297 * (drum - bean));
        self.bean += dt * ((0.00277 + 0.00002 * air) * (drum - bean) - 34.0 * dried + own);
        // The probe sits in metal, so it reads late.
        self.probe += dt * (self.bean - self.probe) / 36.0;
        self.water -= dt * dried;
        self.steps += 1;
        self.steps % (STEP / DT) as u32 == 0
    }
}

fn recipe(t: f32) -> (f32, f32) {
    let gas = if t < 360.0 { 85.0 } else { (85.0 - (t - 360.0) * 0.052).max(40.0) };
    let air = if t < 450.0 { 30.0 } else if t < 600.0 { 45.0 } else { 60.0 };
    (gas.round(), air)
}

/// The recipe's own curve, one reading a step.
fn profile() -> Vec<f32> {
    let mut r = Roast::new();
    let mut out = vec![r.probe];
    while r.time() < RECIPE_ENDS {
        let (gas, air) = recipe(r.time());
        if r.step(gas, air) {
            out.push(r.probe);
        }
    }
    out
}

struct Panel {
    room: Size,
    roast: Roast,
    gas: f32,
    air: f32,
    by_hand: bool,
    done: bool,
    /// The probe's readings, one a step.
    curve: Vec<f32>,
    profile: Vec<f32>,
    cracked: Option<f32>,
}

#[derive(Clone)]
enum Msg {
    Room(Size),
    Tick,
    Gas(f32),
    Air(f32),
    Drop,
    Again,
}

impl Panel {
    fn new() -> Panel {
        let roast = Roast::new();
        let (gas, air) = recipe(0.0);
        Panel { room: Size::new(1000.0, 640.0), roast, gas, air, by_hand: false, done: false, curve: vec![roast.probe], profile: profile(), cracked: None }
    }

    fn tick(&mut self) {
        let until = self.roast.time() + SPEED * TICK.as_secs_f32();
        while self.roast.time() < until {
            if !self.by_hand {
                (self.gas, self.air) = recipe(self.roast.time());
            }
            if self.roast.step(self.gas, self.air) {
                self.curve.push(self.roast.probe);
            }
        }
        if self.cracked.is_none() && self.roast.probe > CRACK && self.roast.time() > 120.0 {
            self.cracked = Some(self.roast.time());
        }
        let finished = if self.by_hand { self.roast.time() > MINUTES * 60.0 } else { self.roast.time() > RECIPE_ENDS };
        self.done = finished || (self.roast.probe > HOT && self.roast.time() > 120.0);
    }

    /// Degrees a minute, over the last half minute.
    fn rate(&self, i: usize) -> f32 {
        let back = (30.0 / STEP) as usize;
        if i < back { 0.0 } else { (self.curve[i] - self.curve[i - back]) * 2.0 }
    }

    /// How far from the recipe the curve ran, on average.
    fn off(&self) -> f32 {
        let pairs = || self.curve.iter().zip(&self.profile).skip(40);
        pairs().map(|(a, b)| (a - b).abs()).sum::<f32>() / pairs().count().max(1) as f32
    }

    fn verdict(&self) -> (&'static str, String) {
        let Some(cracked) = self.cracked else {
            return ("Grassy", "They never cracked. Give them more gas.".into());
        };
        let after = 100.0 * (self.roast.time() - cracked) / self.roast.time();
        let name = match self.roast.probe {
            t if t > 234.0 => "Burnt",
            t if t > 224.0 => "Dark",
            t if t > 215.0 => "Medium dark",
            t if t > 206.0 => "Medium",
            _ => "Light",
        };
        (name, format!("{:.1}° off the recipe on average. {after:.0}% of the roast came after the crack.", self.off()))
    }
}

fn clock(t: f32) -> String {
    format!("{}:{:02}", t as i32 / 60, t as i32 % 60)
}

/// The colour of beans at a temperature.
fn roasted(t: f32) -> Color {
    const STOPS: [(f32, u32); 8] = [(25.0, 0x8d9b6c), (110.0, 0xa9a35f), (150.0, 0xcda457), (175.0, 0xb3763a), (196.0, 0x8b5430), (210.0, 0x633b25), (224.0, 0x40271c), (240.0, 0x231814)];
    let i = STOPS.iter().position(|s| s.0 > t).unwrap_or(STOPS.len() - 1).max(1);
    let ((a, from), (b, to)) = (STOPS[i - 1], STOPS[i]);
    Color::hex(from).lerp(Color::hex(to), ((t - a) / (b - a)).clamp(0.0, 1.0))
}

/// A bean of length 2, turned and scaled: its outline, and its crease.
fn bean(c: Point, turn: f32, r: f32) -> (Path, Path) {
    let (s, k) = turn.sin_cos();
    let at = |x: f32, y: f32| (c.x + r * (x * k - y * s), c.y + r * (x * s + y * k));
    let curve = |p: &mut Path, a: (f32, f32), b: (f32, f32), e: (f32, f32)| {
        let (a, b, e) = (at(a.0, a.1), at(b.0, b.1), at(e.0, e.1));
        p.cubic_to(a.0, a.1, b.0, b.1, e.0, e.1);
    };
    let (mut body, mut crease) = (Path::new(), Path::new());
    let p = at(-1.0, 0.0);
    body.move_to(p.0, p.1);
    curve(&mut body, (-1.0, -0.9), (1.0, -0.9), (1.0, 0.0));
    curve(&mut body, (1.0, 0.9), (-1.0, 0.9), (-1.0, 0.0));
    body.close();
    let p = at(-0.8, 0.0);
    crease.move_to(p.0, p.1);
    curve(&mut crease, (-0.2, 0.3), (0.2, -0.3), (0.8, 0.0));
    (body, crease)
}

/// The window into the drum, with the beans carried up one side and falling.
fn drum(time: f32, temperature: f32, turning: bool) -> impl Fn(&mut wisp::ui::PaintCx, Size) {
    move |cx, size| {
        let c = Point::new(size.w / 2.0, size.h / 2.0);
        let r = size.w.min(size.h) / 2.0;
        let glass = |r: f32| Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r);
        cx.painter.fill(glass(r), Radii::all(r), Color::hex(0x4a4039));
        cx.painter.fill(glass(r * 0.93), Radii::all(r), Color::hex(0x0c0908));
        let turn = if turning { time / SPEED * 1.1 } else { 0.0 };
        for vane in 0..4 {
            let a = turn * 1.6 + vane as f32 * PI / 2.0;
            let mut p = Path::new();
            p.move_to(c.x + a.cos() * r * 0.9, c.y - a.sin() * r * 0.9).line_to(c.x + a.cos() * r * 0.74, c.y - a.sin() * r * 0.74);
            cx.painter.path(&Rc::new(p), Some((r * 0.035, LineCap::Round)), Color::hex(0x2b2420));
        }
        let color = roasted(temperature);
        for i in 0..46 {
            // A spread that looks like chance and never changes.
            let chance = |k: f32| (i as f32 * k).fract();
            let depth = r * (0.36 + 0.46 * chance(0.618));
            let (from, to) = (1.36 * PI, 2.16 * PI);
            let (at, spin) = if turning {
                let phase = (turn * (0.42 + 0.1 * chance(0.37)) + chance(0.754)).fract();
                if phase < 0.68 {
                    let a = from + (to - from) * phase / 0.68;
                    (Point::new(a.cos() * depth, -a.sin() * depth), a * 2.0 + i as f32)
                } else {
                    // Off the wall: across and down, as anything thrown.
                    let f = (phase - 0.68) / 0.32;
                    let (x0, y0) = (to.cos() * depth, -to.sin() * depth);
                    let (x1, y1) = (from.cos() * depth, -from.sin() * depth);
                    let y = y0 + (y1 - y0) * f - r * 0.55 * f * (1.0 - f);
                    (Point::new(x0 + (x1 - x0) * f, y), i as f32 + f * 7.0)
                }
            } else {
                // Lying at the bottom, in rows.
                let (row, col) = (i / 10, i % 10);
                let y = r * (0.78 - 0.13 * row as f32);
                let half = (0.8f32 * 0.8 * r * r - y * y).max(0.0).sqrt();
                (Point::new(half * (col as f32 - 4.5) / 4.5, y), chance(0.31) * TAU)
            };
            let (body, crease) = bean(Point::new(c.x + at.x, c.y + at.y), spin, r * 0.105);
            cx.painter.path(&Rc::new(body), None, color.shade(0.16 * chance(0.47) - 0.08));
            cx.painter.path(&Rc::new(crease), Some((r * 0.018, LineCap::Round)), color.shade(-0.35));
        }
    }
}

/// Puts `e` at a place in a stack.
fn at(x: f32, y: f32, e: impl Into<Element<Msg>>) -> Element<Msg> {
    container(e).padding(Insets { left: x.max(0.0), top: y.max(0.0), right: 0.0, bottom: 0.0 }).into()
}

impl Panel {
    fn chart(&self, w: f32, h: f32) -> Element<Msg> {
        let (left, foot) = (38.0, 24.0);
        let x = move |t: f32| left + (w - left) * t / (MINUTES * 60.0);
        let y = move |d: f32| (h - foot) * (1.0 - (d - COOL) / (HOT - COOL));
        // Degrees a minute have the lower half to themselves.
        let y_rate = move |r: f32| y(COOL) - (h - foot) * 0.5 * (r / 25.0).clamp(0.0, 1.0);

        let mut dashes = Path::new();
        for (i, d) in self.profile.windows(2).enumerate().filter(|(i, _)| i % 4 < 2) {
            let t = i as f32 * STEP;
            dashes.move_to(x(t), y(d[0])).line_to(x(t + STEP), y(d[1]));
        }
        // In pieces, so that only the piece still growing is drawn again.
        let pieces = |points: Vec<(f32, f32)>| -> Vec<Rc<Path>> {
            let mut out = Vec::new();
            for from in (0..points.len().saturating_sub(1)).step_by(24) {
                let mut p = Path::new();
                p.move_to(points[from].0, points[from].1);
                for q in &points[from + 1..points.len().min(from + 25)] {
                    p.line_to(q.0, q.1);
                }
                out.push(Rc::new(p));
            }
            out
        };
        let mut temperature: Vec<_> = self.curve.iter().enumerate().map(|(i, d)| (x(i as f32 * STEP), y(*d))).collect();
        temperature.push((x(self.roast.time()), y(self.roast.probe)));
        let head = *temperature.last().unwrap();
        let temperature = pieces(temperature);
        // The first minutes are the probe cooling down, not the beans.
        let rate = pieces((55..self.curve.len()).map(|i| (x(i as f32 * STEP), y_rate(self.rate(i)))).collect());
        let (dashes, cracked) = (Rc::new(dashes), self.cracked.map(x));

        let plot = canvas(move |cx, _| {
            let p = &mut cx.painter;
            for d in [100.0, 150.0, 200.0] {
                p.fill(Rect::new(left, y(d).round(), w - left, 1.0), Radii::all(0.0), LINE);
            }
            p.fill(Rect::new(left, y(COOL).round(), w - left, 1.0), Radii::all(0.0), LINE);
            if let Some(x) = cracked {
                p.fill(Rect::new(x.round(), 0.0, 1.0, h - foot), Radii::all(0.0), Color::hex(0x6f5a45));
            }
            p.path(&dashes, Some((2.0, LineCap::Butt)), Color::hex(0x8a7b6d));
            for piece in &rate {
                p.path(piece, Some((1.75, LineCap::Round)), RATE);
            }
            for piece in &temperature {
                p.path(piece, Some((3.0, LineCap::Round)), BEAN);
            }
            p.fill(Rect::new(head.0 - 5.0, head.1 - 5.0, 10.0, 10.0), Radii::all(5.0), INK);
        })
        .size_px(w, h)
        .access_label(format!("Bean temperature over time, now {:.0} degrees", self.roast.probe));

        let small = |s: String| text(s).size(12.0).color(QUIET);
        let mut layers = stack(vec![plot]);
        for d in [100.0, 150.0, 200.0] {
            layers = layers.push(at(0.0, y(d) - 9.0, small(format!("{d:.0}°"))));
        }
        for m in [2.0, 4.0, 6.0, 8.0, 10.0, 12.0] {
            layers = layers.push(at(x(m * 60.0) - 4.0, h - 18.0, small(format!("{m:.0}"))));
        }
        if let Some(x) = cracked {
            let label = format!("First crack {}", clock(self.cracked.unwrap_or_default()));
            layers = layers.push(at((x - 94.0).max(left), 2.0, text(label).size(12.0).color(INK)));
        }
        if self.curve.len() > 80 {
            layers = layers.push(at(x(150.0), y(COOL) - 24.0, text("degrees a minute").size(12.0).color(RATE)));
        }
        layers.into()
    }

    fn readings(&self, big: f32) -> Element<Msg> {
        let rate = if self.roast.time() > 110.0 { format!("{:+.1}° a minute", self.rate(self.curve.len() - 1)) } else { "Beans in".into() };
        col![
            text(format!("{:.0} °C", self.roast.probe)).size(big).bold().color(BEAN).no_wrap(),
            text(rate).size(16.0).color(RATE).no_wrap(),
            text(clock(self.roast.time())).size(16.0).color(INK).no_wrap(),
        ]
        .gap(4.0)
        .into()
    }

    fn controls(&self) -> Element<Msg> {
        if self.done {
            let (name, why) = self.verdict();
            return col![text(name).size(30.0).bold(), text(why).color(QUIET), button("Roast again").padding((20.0, 14.0)).on_press(Msg::Again).el().fill_width()].gap(12.0).into();
        }
        let dial = |name: &'static str, value: f32, on: fn(f32) -> Msg| {
            col![
                row![text(name).semibold(), spacer(), text(format!("{value:.0}%"))],
                slider(0.0, 100.0, value).step(1.0).on_change(on).el().height(36.0).fill_width().access_label(name),
            ]
            .gap(2.0)
            .el()
            .fill_width()
        };
        let hint = if self.by_hand { "Yours now. Stay on the dashed line." } else { "Move the gas to take over." };
        col![
            dial("Gas", self.gas, Msg::Gas),
            dial("Air", self.air, Msg::Air),
            text(hint).size(13.0).color(QUIET),
            button("Drop the beans").padding((20.0, 14.0)).on_press(Msg::Drop).el().fill_width(),
        ]
        .gap(10.0)
        .into()
    }
}

impl App for Panel {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        cx.after(TICK, Msg::Tick);
    }

    fn on_resize(&mut self, _: WindowId, size: Size) -> Option<Msg> {
        Some(Msg::Room(size))
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Room(size) => self.room = size,
            Msg::Tick => {
                if !self.done {
                    self.tick();
                    cx.after(TICK, Msg::Tick);
                }
            }
            Msg::Gas(v) => (self.gas, self.by_hand) = (v, true),
            Msg::Air(v) => (self.air, self.by_hand) = (v, true),
            Msg::Drop => self.done = true,
            Msg::Again => {
                *self = Panel { room: self.room, ..Panel::new() };
                cx.after(TICK, Msg::Tick);
            }
        }
    }

    fn theme(&self) -> Theme {
        Theme { background: GROUND, surface: RAISED, muted: LINE, border: LINE, text: INK, text_muted: QUIET, primary: BEAN, on_primary: GROUND, focus: BEAN.with_alpha(0.35), radius: 10.0, ..Theme::dark() }
    }

    fn view(&self, _: WindowId) -> Element<Msg> {
        let Size { w, h } = self.room;
        let glass = |size: f32| canvas(drum(self.roast.time(), self.roast.bean, !self.done)).size_px(size, size).access_label("Beans turning in the drum");
        if w < 720.0 {
            let pad = 16.0;
            let glass_size = (h * 0.2).clamp(72.0, 132.0);
            let chart = (h - glass_size - 2.0 * pad - 2.0 * 14.0 - 236.0).max(120.0);
            let top = row![glass(glass_size), self.readings(36.0)].gap(18.0);
            return scroll(col![top, self.chart(w - 2.0 * pad, chart), self.controls()].gap(14.0).padding(pad)).fill();
        }
        let (pad, side) = (24.0, 264.0);
        let glass_size = (h - 2.0 * pad - 436.0).clamp(96.0, 220.0);
        let panel = col![glass(glass_size), self.readings(44.0), spacer(), self.controls()].gap(16.0).el().width(side).height(h - 2.0 * pad);
        row![self.chart(w - 2.0 * pad - side - 32.0, h - 2.0 * pad), panel].gap(32.0).align(Align::Start).padding(pad).el().fill()
    }
}

pub fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--png") {
        // roaster --png FILE [ROAST_SECONDS] [WIDTH HEIGHT]
        let path = args.next().unwrap_or_else(|| "roaster.png".into());
        let mut number = |or: f32| args.next().and_then(|a| a.parse().ok()).unwrap_or(or);
        let (seconds, w, h) = (number(640.0), number(1000.0), number(640.0));
        let mut panel = Headless::new(Panel::new(), WindowOptions::new("Roaster").size(w, h), 2.0);
        while panel.app().roast.time() < seconds && !panel.app().done {
            panel.send(Msg::Tick);
        }
        return panel.save_png(WindowId::MAIN, path);
    }
    wisp::run(Panel::new(), WindowOptions::new("Drum roaster").size(1000.0, 640.0).app_id("wisp-roaster"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recipe_roasts_coffee() {
        let mut p = Panel::new();
        while !p.done {
            p.tick();
        }
        let turned = p.curve.iter().copied().fold(f32::MAX, f32::min);
        assert!((60.0..110.0).contains(&turned), "turning point {turned}");
        assert!((480.0..620.0).contains(&p.cracked.unwrap()), "crack at {:?}", p.cracked);
        assert_eq!(p.verdict().0, "Medium");
        assert!(p.off() < 0.1, "{}", p.off());
    }

    #[test]
    fn a_hand_on_the_gas_takes_over() {
        let mut p = Headless::new(Panel::new(), WindowOptions::new("").size(390.0, 760.0), 1.0);
        p.send(Msg::Gas(0.0));
        while !p.app().done {
            p.send(Msg::Tick);
        }
        assert_eq!(p.app().verdict().0, "Grassy");
        p.send(Msg::Again);
        assert!(!p.app().by_hand);
    }
}
