//! Tooltips: a title and text shown beside an element the pointer rests on,
//! as Plasma's `ToolTipArea` shows them (libplasma 6.8,
//! `declarativeimports/core/tooltiparea.cpp`):
//!
//! - one shows after the pointer has rested on its element for the delay
//!   (700 ms, `[PlasmaToolTips] Delay` in plasmarc);
//! - while one is shown, moving to another element with a tooltip shows
//!   that one at once;
//! - leaving hides it after 200 ms (so the pointer may cross a gap);
//! - a press hides it, and it stays hidden until the pointer moves to
//!   another element.
//!
//! An app shows the tooltip itself (in a surface of its own, as a panel
//! must) by answering [`crate::App::tooltip`]; otherwise wisp draws it
//! inside the window, below the element.

use crate::color::Color;
use crate::geom::{Point, Radii, Rect, Size};
use crate::ui::widgets::{Text, TextTone};
use crate::ui::{Constraints, Element, LayoutCx, PaintCx, Widget, WidgetId};
use std::time::Duration;

/// What a tooltip says: a title (Plasma's `mainText`) and text under it
/// (`subText`). Either may be empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tooltip {
    pub title: String,
    pub body: String,
}

impl Tooltip {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Tooltip { title: title.into(), body: body.into() }
    }
    /// Nothing to show (Plasma's tooltip is then not valid).
    pub fn is_empty(&self) -> bool {
        self.title.is_empty() && self.body.is_empty()
    }
}

impl From<&str> for Tooltip {
    fn from(s: &str) -> Self {
        Tooltip::new(s, "")
    }
}

impl From<String> for Tooltip {
    fn from(s: String) -> Self {
        Tooltip::new(s, "")
    }
}

/// A tooltip being shown, for [`crate::App::tooltip`].
#[derive(Clone, Debug, PartialEq)]
pub struct TooltipInfo {
    pub tooltip: Tooltip,
    /// The element it belongs to, in window coordinates.
    pub anchor: Rect,
}

/// Plasma's default delay before a tooltip shows.
pub const DEFAULT_DELAY: Duration = Duration::from_millis(700);
/// How long a tooltip stays after the pointer leaves its element.
pub const DISMISS_DELAY: Duration = Duration::from_millis(200);
/// The widget id tooltip timers are addressed to (no widget has it).
pub(crate) const TIMER: WidgetId = u64::MAX;

/// Which tooltip a window shows and which one it waits to show.
#[derive(Debug)]
pub(crate) struct TipState {
    /// `None`: tooltips are off.
    pub delay: Option<Duration>,
    /// The element under the pointer that has a tooltip.
    target: Option<WidgetId>,
    /// The element whose tooltip is shown.
    shown: Option<WidgetId>,
    /// Pressed: no tooltip until the pointer reaches another element.
    suppressed: Option<WidgetId>,
    /// Timers carry this; a newer change makes older timers void.
    generation: u64,
}

impl Default for TipState {
    fn default() -> Self {
        TipState { delay: Some(DEFAULT_DELAY), target: None, shown: None, suppressed: None, generation: 0 }
    }
}

impl TipState {
    /// The pointer is now over `found` (the deepest hovered element with a
    /// tooltip). Returns a timer to arm: `(delay, generation)`.
    pub fn hover(&mut self, found: Option<WidgetId>) -> Option<(Duration, u64)> {
        if self.suppressed.is_some() && self.suppressed != found {
            self.suppressed = None;
        }
        let target = found.filter(|f| Some(*f) != self.suppressed);
        if target == self.target {
            return None;
        }
        self.target = target;
        self.generation += 1;
        match (self.shown.is_some(), target) {
            // Plasma's keep-alive: the next tooltip replaces this one at once.
            (true, Some(id)) => {
                self.shown = Some(id);
                None
            }
            (true, None) => Some((DISMISS_DELAY, self.generation)),
            (false, Some(_)) => self.delay.map(|d| (d, self.generation)),
            (false, None) => None,
        }
    }

    /// A button went down: hide, and stay hidden over this element.
    pub fn press(&mut self) {
        if self.target.is_some() || self.shown.is_some() {
            self.suppressed = self.target.or(self.shown);
            self.target = None;
            self.shown = None;
            self.generation += 1;
        }
    }

    /// A tooltip timer fired.
    pub fn timer(&mut self, generation: u64) {
        if generation != self.generation {
            return;
        }
        match self.target {
            Some(t) if self.shown.is_none() => self.shown = Some(t),
            None => self.shown = None,
            Some(_) => {}
        }
    }

    pub fn shown(&self) -> Option<WidgetId> {
        self.shown
    }
}

/// The box wisp draws a tooltip in (on the theme's surface colour), as Plasma's `DefaultToolTip`: 8 px
/// padding, the title a level-3 heading (1.15 × the font), the text under it
/// muted and at most 8 lines, at most about 20 grid units wide. An app that
/// shows tooltips in its own surface can use it for the same look.
pub fn tooltip_box<M: 'static>(tip: &Tooltip) -> Element<M> {
    let mut children = Vec::new();
    if !tip.title.is_empty() {
        children.push(Element::new(TitleText(Text::new(tip.title.clone()).max_lines(3))));
    }
    if !tip.body.is_empty() {
        let body = Text::new(tip.body.clone()).max_lines(8);
        let body = if tip.title.is_empty() { body } else { body.tone(TextTone::Muted) };
        children.push(Element::new(body));
    }
    Element::new(TooltipBox { children })
}

/// The title: the heading size follows the theme's font size.
struct TitleText(Text);

impl<M> Widget<M> for TitleText {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = (cx.theme.font_size * 1.15).round();
        let t = std::mem::replace(&mut self.0, Text::new(""));
        self.0 = t.size(size);
        <Text as Widget<M>>::layout(&mut self.0, cx, bc)
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        <Text as Widget<M>>::paint(&self.0, cx, size)
    }
    fn access(&self, cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        <Text as Widget<M>>::access(&self.0, cx)
    }
}

/// Plasma's `largeSpacing`.
const PAD: f32 = 8.0;

struct TooltipBox<M> {
    children: Vec<Element<M>>,
}

impl<M> Widget<M> for TooltipBox<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let max_text = (cx.theme.font_size * 26.0).min(bc.max.w - 2.0 * PAD).max(0.0);
        let loose = Constraints { min: Size::ZERO, max: Size::new(max_text, f32::INFINITY) };
        let (mut w, mut y) = (0.0f32, PAD);
        for c in &mut self.children {
            let s = c.layout(cx, loose);
            c.set_pos(Point::new(PAD, y));
            y += s.h;
            w = w.max(s.w);
        }
        bc.constrain(Size::new((w + 2.0 * PAD).ceil(), (y + PAD).ceil()))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        let radius = cx.theme.radius.min(6.0);
        cx.painter.shadow(r, radius, Point::new(0.0, 1.0), 6.0, Color::BLACK.with_alpha(0.3));
        cx.painter.fill(r, Radii::all(radius), cx.theme.surface);
        cx.painter.border(r, Radii::all(radius), 1.0, cx.theme.border);
    }
    fn children(&self) -> &[Element<M>] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.children
    }
}

/// Where wisp draws a tooltip of `size` for `anchor` inside a window of
/// `window` size: centred under the element, above it when there is no
/// room below, and inside the window.
pub(crate) fn place_in_window(anchor: Rect, size: Size, window: Size) -> Point {
    const GAP: f32 = 4.0;
    let x = (anchor.x + anchor.w / 2.0 - size.w / 2.0).min(window.w - size.w).max(0.0);
    let below = anchor.y + anchor.h + GAP;
    let above = anchor.y - GAP - size.h;
    let y = if below + size.h <= window.h || above < 0.0 { below.min(window.h - size.h).max(0.0) } else { above };
    Point::new(x.round(), y.round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tooltip_waits_switches_at_once_and_lingers() {
        let mut t = TipState::default();
        assert_eq!(t.hover(Some(1)), Some((DEFAULT_DELAY, 1)));
        assert_eq!(t.shown(), None);
        t.timer(1);
        assert_eq!(t.shown(), Some(1));
        // Another element while one is shown: at once, no timer.
        assert_eq!(t.hover(Some(2)), None);
        assert_eq!(t.shown(), Some(2));
        // Leaving: hidden after the dismiss delay, unless the pointer comes back.
        let (d, g) = t.hover(None).unwrap();
        assert_eq!(d, DISMISS_DELAY);
        assert_eq!(t.hover(Some(3)), None);
        t.timer(g);
        assert_eq!(t.shown(), Some(3), "a stale timer changes nothing");
        let (_, g) = t.hover(None).unwrap();
        t.timer(g);
        assert_eq!(t.shown(), None);
    }

    #[test]
    fn a_press_hides_until_another_element() {
        let mut t = TipState::default();
        let (_, g) = t.hover(Some(1)).unwrap();
        t.timer(g);
        t.press();
        assert_eq!(t.shown(), None);
        assert_eq!(t.hover(Some(1)), None, "still over the pressed element");
        assert!(t.hover(Some(2)).is_some());
        // A press before the delay cancels the pending show.
        let mut t = TipState::default();
        let (_, g) = t.hover(Some(1)).unwrap();
        t.press();
        t.timer(g);
        assert_eq!(t.shown(), None);
    }

    #[test]
    fn no_delay_means_no_tooltips() {
        let mut t = TipState { delay: None, ..TipState::default() };
        assert_eq!(t.hover(Some(1)), None);
        assert_eq!(t.shown(), None);
    }

    #[test]
    fn the_in_window_tooltip_stays_inside() {
        let win = Size::new(400.0, 300.0);
        let s = Size::new(120.0, 40.0);
        assert_eq!(place_in_window(Rect::new(100.0, 20.0, 40.0, 20.0), s, win), Point::new(60.0, 44.0));
        assert_eq!(place_in_window(Rect::new(0.0, 20.0, 10.0, 20.0), s, win).x, 0.0);
        assert_eq!(place_in_window(Rect::new(390.0, 20.0, 10.0, 20.0), s, win).x, 280.0);
        // No room below: above.
        assert_eq!(place_in_window(Rect::new(100.0, 270.0, 40.0, 20.0), s, win).y, 226.0);
    }
}
