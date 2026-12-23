//! Buttons and value controls.

use super::icon::{IconKind, draw_icon};
use super::text::Text;
use crate::color::Color;
use crate::event::{Cursor, Event, Key, MouseButton, PointerKind};
use crate::geom::{Insets, Point, Radii, Rect, Size};
use crate::render::path::Path;
use crate::ui::access::{Access, AccessAction, Range, Role};
use crate::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Theme, Widget};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Variant {
    #[default]
    Primary,
    Secondary,
    Outline,
    Ghost,
    Danger,
}

fn variant_colors(t: &Theme, v: Variant) -> (Color, Color, Option<Color>) {
    match v {
        Variant::Primary => (t.primary, t.on_primary, None),
        Variant::Secondary => (t.muted, t.text, None),
        Variant::Outline => (t.surface, t.text, Some(t.border)),
        Variant::Ghost => (Color::TRANSPARENT, t.text, None),
        Variant::Danger => (t.danger, t.on_danger, None),
    }
}

/// Darken (light theme) or lighten (dark theme) for hover/press feedback.
fn interact(t: &Theme, c: Color, amount: f32) -> Color {
    if c.a == 0 {
        return t.muted.with_alpha(if amount > 0.1 { 1.0 } else { 0.8 });
    }
    if t.dark { c.shade(amount) } else { c.shade(-amount) }
}

/// Is `p` (widget-local) inside `size`?
fn inside(p: Point, size: Size) -> bool {
    p.x >= 0.0 && p.y >= 0.0 && p.x < size.w && p.y < size.h
}

/// A clickable button with any content (usually a label).
pub struct Button<M> {
    child: Vec<Element<M>>,
    on_press: Option<M>,
    variant: Variant,
    padding: Insets,
    radius: Option<f32>,
}

impl<M: Clone> Button<M> {
    pub fn new(content: Element<M>) -> Self {
        Button { child: vec![content], on_press: None, variant: Variant::Primary, padding: Insets::xy(14.0, 7.0), radius: None }
    }
    /// Message sent on click or Enter/Space. Without one the button is disabled.
    pub fn on_press(mut self, m: M) -> Self {
        self.on_press = Some(m);
        self
    }
    pub fn on_press_maybe(mut self, m: Option<M>) -> Self {
        self.on_press = m;
        self
    }
    pub fn variant(mut self, v: Variant) -> Self {
        self.variant = v;
        self
    }
    pub fn secondary(self) -> Self {
        self.variant(Variant::Secondary)
    }
    pub fn outline(self) -> Self {
        self.variant(Variant::Outline)
    }
    pub fn ghost(self) -> Self {
        self.variant(Variant::Ghost)
    }
    pub fn danger(self) -> Self {
        self.variant(Variant::Danger)
    }
    pub fn padding(mut self, p: impl Into<Insets>) -> Self {
        self.padding = p.into();
        self
    }
    pub fn radius(mut self, r: f32) -> Self {
        self.radius = Some(r);
        self
    }
}

impl<M: Clone> Widget<M> for Button<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let p = self.padding;
        let mut inner = bc.deflate(p.horizontal(), p.vertical()).loosen();
        // Labels stay on one line; a button never wraps its text.
        inner.max.w = f32::INFINITY;
        let c = &mut self.child[0];
        let s = c.layout(cx, inner);
        let size = bc.constrain(Size::new(s.w + p.horizontal(), s.h + p.vertical()));
        let cs = c.size();
        c.set_pos(Point::new(((size.w - cs.w) * 0.5).max(p.left.min(size.w)), ((size.h - cs.h) * 0.5).max(0.0)));
        size
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme;
        let (mut bg, mut fg, border) = variant_colors(t, self.variant);
        let enabled = self.on_press.is_some();
        if enabled && cx.is_active() {
            bg = interact(t, bg, 0.16);
        } else if enabled && cx.is_hovered() {
            bg = interact(t, bg, 0.08);
        }
        if !enabled {
            bg = bg.with_alpha(0.5);
            fg = fg.with_alpha(0.5);
        }
        let r = Rect::from_origin_size(Point::ZERO, size);
        let radius = Radii::all(self.radius.unwrap_or(t.radius));
        if cx.is_focused() {
            cx.painter.border(r.inflate(3.0), Radii::all(radius.tl + 3.0), 2.0, t.focus);
        }
        cx.painter.fill(r, radius, bg);
        if let Some(b) = border {
            cx.painter.border(r, radius, 1.0, b);
        }
        cx.fg = Some(fg);
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        let Some(msg) = self.on_press.clone() else { return false };
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    cx.request_paint();
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if inside(p.pos, size) {
                        cx.emit(msg);
                    }
                    cx.request_paint();
                    true
                }
                _ => false,
            },
            Event::Key(k) if k.key == Key::Enter || k.key == Key::Space => {
                cx.emit(msg);
                true
            }
            Event::Access(AccessAction::Click) => {
                cx.emit(msg);
                true
            }
            _ => false,
        }
    }
    fn access(&self, _cx: &AccessCx) -> Access {
        Access { disabled: self.on_press.is_none(), ..Access::new(Role::Button) }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
    fn focusable(&self) -> bool {
        self.on_press.is_some()
    }
    fn cursor(&self) -> Option<Cursor> {
        self.on_press.is_some().then_some(Cursor::Pointer)
    }
}

/// Which kind of two-state control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToggleKind {
    Checkbox,
    Switch,
    Radio,
}

/// Checkbox, switch or radio button with an optional label.
pub struct Toggle<M> {
    kind: ToggleKind,
    on: bool,
    label: Option<Text>,
    on_change: Option<Box<dyn Fn(bool) -> M>>,
}

impl<M> Toggle<M> {
    fn new(kind: ToggleKind, on: bool, label: Option<String>) -> Self {
        Toggle { kind, on, label: label.map(Text::new), on_change: None }
    }
    pub fn checkbox(checked: bool, label: impl Into<String>) -> Self {
        let l: String = label.into();
        Toggle::new(ToggleKind::Checkbox, checked, (!l.is_empty()).then_some(l))
    }
    pub fn switch(on: bool, label: impl Into<String>) -> Self {
        let l: String = label.into();
        Toggle::new(ToggleKind::Switch, on, (!l.is_empty()).then_some(l))
    }
    pub fn radio(selected: bool, label: impl Into<String>) -> Self {
        let l: String = label.into();
        Toggle::new(ToggleKind::Radio, selected, (!l.is_empty()).then_some(l))
    }
    /// Called with the new state. Radios report `true` when picked.
    pub fn on_change(mut self, f: impl Fn(bool) -> M + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }

    fn indicator(&self) -> Size {
        match self.kind {
            ToggleKind::Switch => Size::new(34.0, 20.0),
            _ => Size::new(18.0, 18.0),
        }
    }
    fn toggle(&mut self, cx: &mut EventCx<M>) {
        if let Some(f) = &self.on_change {
            let next = if self.kind == ToggleKind::Radio { true } else { !self.on };
            cx.emit(f(next));
        }
    }
}

impl<M> Widget<M> for Toggle<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let ind = self.indicator();
        let mut w = ind.w;
        let mut h = ind.h;
        if let Some(l) = &mut self.label {
            let gap = 8.0;
            let lb = Constraints::loose(Size::new((bc.max.w - ind.w - gap).max(0.0), bc.max.h));
            let s = <Text as Widget<M>>::layout(l, cx, lb);
            w += gap + s.w;
            h = h.max(s.h);
        }
        bc.constrain(Size::new(w, h))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme.clone();
        let ind = self.indicator();
        let y = ((size.h - ind.h) * 0.5).max(0.0);
        let r = Rect::new(0.0, y, ind.w, ind.h);
        let enabled = self.on_change.is_some();
        let hover = enabled && cx.is_hovered();
        let alpha = if enabled { 1.0 } else { 0.5 };
        if cx.is_focused() {
            let rad = match self.kind {
                ToggleKind::Checkbox => 7.0,
                _ => ind.h * 0.5 + 3.0,
            };
            cx.painter.border(r.inflate(3.0), Radii::all(rad), 2.0, t.focus);
        }
        match self.kind {
            ToggleKind::Checkbox => {
                if self.on {
                    let c = if hover { interact(&t, t.primary, 0.08) } else { t.primary };
                    cx.painter.fill(r, Radii::all(4.0), c.with_alpha(alpha));
                    draw_icon(cx, IconKind::Check, Point::new(r.x + 1.0, r.y + 1.0), 16.0, 2.2, t.on_primary.with_alpha(alpha));
                } else {
                    cx.painter.fill(r, Radii::all(4.0), t.surface);
                    let b = if hover { t.primary } else { t.border };
                    cx.painter.border(r, Radii::all(4.0), 1.5, b.with_alpha(alpha));
                }
            }
            ToggleKind::Radio => {
                cx.painter.fill(r, Radii::all(9.0), t.surface);
                let b = if self.on || hover { t.primary } else { t.border };
                cx.painter.border(r, Radii::all(9.0), if self.on { 5.0 } else { 1.5 }, b.with_alpha(alpha));
            }
            ToggleKind::Switch => {
                let track = if self.on { t.primary } else { t.border };
                let track = if hover { interact(&t, track, 0.08) } else { track };
                cx.painter.fill(r, Radii::all(r.h * 0.5), track.with_alpha(alpha));
                let d = r.h - 4.0;
                let x = if self.on { r.right() - d - 2.0 } else { r.x + 2.0 };
                let knob = Rect::new(x, r.y + 2.0, d, d);
                cx.painter.shadow(knob, d * 0.5, Point::new(0.0, 1.0), 2.0, Color::rgba(0, 0, 0, 60));
                cx.painter.fill(knob, Radii::all(d * 0.5), Color::WHITE.with_alpha(alpha));
            }
        }
        if let Some(l) = &self.label {
            let ls = l.laid_size();
            let origin = cx.painter.origin();
            cx.painter.set_origin(origin + Point::new(ind.w + 8.0, ((size.h - ls.h) * 0.5).max(0.0)));
            <Text as Widget<M>>::paint(l, cx, ls);
            cx.painter.set_origin(origin);
        }
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        if self.on_change.is_none() {
            return false;
        }
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    cx.request_paint();
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if inside(p.pos, size) {
                        self.toggle(cx);
                    }
                    true
                }
                _ => false,
            },
            Event::Key(k) if k.key == Key::Space || k.key == Key::Enter => {
                self.toggle(cx);
                true
            }
            Event::Access(AccessAction::Click) => {
                self.toggle(cx);
                true
            }
            _ => false,
        }
    }
    fn access(&self, _cx: &AccessCx) -> Access {
        let role = match self.kind {
            ToggleKind::Checkbox => Role::CheckBox,
            ToggleKind::Switch => Role::Switch,
            ToggleKind::Radio => Role::RadioButton,
        };
        let name = self.label.as_ref().map(|l| l.content().to_string()).unwrap_or_default();
        Access { name, checked: Some(self.on), disabled: self.on_change.is_none(), ..Access::new(role) }
    }
    fn focusable(&self) -> bool {
        self.on_change.is_some()
    }
    fn cursor(&self) -> Option<Cursor> {
        self.on_change.is_some().then_some(Cursor::Pointer)
    }
}

/// A horizontal slider over `min..=max`.
pub struct Slider<M> {
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    on_change: Option<Box<dyn Fn(f32) -> M>>,
    on_release: Option<Box<dyn Fn(f32) -> M>>,
}

impl<M> Slider<M> {
    pub fn new(min: f32, max: f32, value: f32) -> Self {
        Slider { value, min, max: if max > min { max } else { min + 1.0 }, step: 0.0, on_change: None, on_release: None }
    }
    /// Snap to multiples of `step` (0 = continuous).
    pub fn step(mut self, s: f32) -> Self {
        self.step = s.max(0.0);
        self
    }
    pub fn on_change(mut self, f: impl Fn(f32) -> M + 'static) -> Self {
        self.on_change = Some(Box::new(f));
        self
    }
    /// Where a value is final: the left button is released after a press on the slider, or a key
    /// stepped it (Qt's `pressed` going false and Plasma's key steps). Needs `on_change`.
    pub fn on_release(mut self, f: impl Fn(f32) -> M + 'static) -> Self {
        self.on_release = Some(Box::new(f));
        self
    }
    fn released(&self, cx: &mut EventCx<M>) {
        if let Some(f) = &self.on_release {
            cx.emit(f(self.value));
        }
    }
    fn snap(&self, v: f32) -> f32 {
        let v = v.clamp(self.min, self.max);
        if self.step > 0.0 { (self.min + ((v - self.min) / self.step).round() * self.step).clamp(self.min, self.max) } else { v }
    }
    fn set_from_x(&mut self, cx: &mut EventCx<M>, x: f32, w: f32) {
        let r = 9.0;
        let t = ((x - r) / (w - 2.0 * r).max(1.0)).clamp(0.0, 1.0);
        let v = self.snap(self.min + t * (self.max - self.min));
        if (v - self.value).abs() > f32::EPSILON {
            self.value = v;
            if let Some(f) = &self.on_change {
                cx.emit(f(v));
            }
            cx.request_paint();
        }
    }
}

impl<M> Widget<M> for Slider<M> {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        let w = if bc.max.w.is_finite() { bc.max.w } else { 200.0 };
        bc.constrain(Size::new(w.min(10_000.0), 22.0))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme;
        let r = 9.0;
        let frac = ((self.value - self.min) / (self.max - self.min)).clamp(0.0, 1.0);
        let track = Rect::new(r, size.h * 0.5 - 2.0, (size.w - 2.0 * r).max(0.0), 4.0);
        cx.painter.fill(track, Radii::all(2.0), t.muted.shade(if t.dark { 0.05 } else { -0.05 }));
        let filled = Rect::new(track.x, track.y, track.w * frac, track.h);
        cx.painter.fill(filled, Radii::all(2.0), t.primary);
        let cxp = track.x + track.w * frac;
        let knob = Rect::new(cxp - r, size.h * 0.5 - r, 2.0 * r, 2.0 * r);
        if cx.is_focused() {
            cx.painter.fill(knob.inflate(4.0), Radii::all(r + 4.0), t.focus);
        }
        cx.painter.shadow(knob, r, Point::new(0.0, 1.0), 3.0, Color::rgba(0, 0, 0, 70));
        let border = if cx.is_hovered() || cx.is_active() { t.primary } else { t.border };
        cx.painter.fill(knob, Radii::all(r), Color::WHITE);
        cx.painter.border(knob, Radii::all(r), 1.5, border);
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        if self.on_change.is_none() {
            return false;
        }
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    self.set_from_x(cx, p.pos.x, size.w);
                    cx.request_paint();
                    true
                }
                PointerKind::Move if cx.has_capture() => {
                    self.set_from_x(cx, p.pos.x, size.w);
                    true
                }
                PointerKind::Up(MouseButton::Left) => {
                    if cx.has_capture() {
                        self.released(cx);
                    }
                    true
                }
                _ => false,
            },
            Event::Key(k) => {
                let step = if self.step > 0.0 { self.step } else { (self.max - self.min) / 100.0 };
                let v = match k.key {
                    Key::Left | Key::Down => self.value - step,
                    Key::Right | Key::Up => self.value + step,
                    Key::Home => self.min,
                    Key::End => self.max,
                    _ => return false,
                };
                let v = self.snap(v);
                self.value = v;
                if let Some(f) = &self.on_change {
                    cx.emit(f(v));
                }
                self.released(cx);
                cx.request_paint();
                true
            }
            Event::Access(AccessAction::SetValue(v)) => {
                let v = self.snap(*v as f32);
                self.value = v;
                if let Some(f) = &self.on_change {
                    cx.emit(f(v));
                }
                cx.request_paint();
                true
            }
            _ => false,
        }
    }
    fn access(&self, _cx: &AccessCx) -> Access {
        let value = Range { value: self.value as f64, min: self.min as f64, max: self.max as f64, step: self.step as f64 };
        Access { value: Some(value), disabled: self.on_change.is_none(), ..Access::new(Role::Slider) }
    }
    fn focusable(&self) -> bool {
        self.on_change.is_some()
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}

/// Determinate (0..=1) or indeterminate progress bar.
pub struct Progress {
    value: Option<f32>,
    height: f32,
}

impl Progress {
    pub fn new(value: f32) -> Self {
        Progress { value: Some(value), height: 6.0 }
    }
    /// An animated bar for work of unknown length. Animates only while visible.
    pub fn indeterminate() -> Self {
        Progress { value: None, height: 6.0 }
    }
    pub fn height(mut self, h: f32) -> Self {
        self.height = h;
        self
    }
}

impl<M> Widget<M> for Progress {
    fn access(&self, _cx: &AccessCx) -> Access {
        let value = self.value.map(|v| Range { value: v.clamp(0.0, 1.0) as f64, min: 0.0, max: 1.0, step: 0.0 });
        Access { value, ..Access::new(Role::ProgressBar) }
    }
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        let w = if bc.max.w.is_finite() { bc.max.w } else { 200.0 };
        bc.constrain(Size::new(w, self.height))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme;
        let r = Rect::from_origin_size(Point::ZERO, size);
        let rad = Radii::all(size.h * 0.5);
        cx.painter.fill(r, rad, t.muted.shade(if t.dark { 0.05 } else { -0.05 }));
        match self.value {
            Some(v) => {
                let w = size.w * v.clamp(0.0, 1.0);
                if w > 0.0 {
                    cx.painter.fill(Rect::new(0.0, 0.0, w.max(size.h), size.h), rad, t.primary);
                }
            }
            None => {
                let secs = cx.now.duration_since(*START.get_or_init(std::time::Instant::now)).as_secs_f32();
                let phase = (secs * 0.8).fract();
                let bw = size.w * 0.3;
                let x = -bw + phase * (size.w + bw);
                cx.painter.push_clip(r);
                cx.painter.fill(Rect::new(x, 0.0, bw, size.h), rad, t.primary);
                cx.painter.pop_clip();
                cx.request_anim_frame();
            }
        }
    }
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// A spinning arc for "busy" states.
pub struct Spinner {
    size: f32,
}

impl Spinner {
    pub fn new(size: f32) -> Self {
        Spinner { size }
    }
}

impl<M> Widget<M> for Spinner {
    /// A busy indicator: an indeterminate progress bar.
    fn access(&self, _cx: &AccessCx) -> Access {
        Access::new(Role::ProgressBar)
    }
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(Size::new(self.size, self.size))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let s = size.w.min(size.h);
        let c = Point::new(size.w * 0.5, size.h * 0.5);
        let secs = cx.now.duration_since(*START.get_or_init(std::time::Instant::now)).as_secs_f32();
        let a0 = secs * 5.0;
        let mut p = Path::new();
        p.arc(c, s * 0.38, a0, a0 + 4.2, true);
        let color = cx.fg.unwrap_or(cx.theme.primary);
        cx.painter.path(&Rc::new(p), Some((s * 0.11, crate::render::path::LineCap::Round)), color);
        cx.request_anim_frame();
    }
}
