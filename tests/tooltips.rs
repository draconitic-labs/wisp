//! Tooltips through the headless backend: the delay, Plasma's keep-alive,
//! a press hiding one, the app taking them, and wisp drawing them.

use std::time::Duration;
use wisp::event::{MouseButton, PointerKind};
use wisp::prelude::*;

const DELAY: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Tips {
    /// Show tooltips itself (as a panel does).
    takes: bool,
    told: Vec<Option<TooltipInfo>>,
}

impl App for Tips {
    type Message = ();
    fn update(&mut self, _m: (), _cx: &mut Ctx<()>) {}
    fn view(&self, _w: WindowId) -> Element<()> {
        row![
            button("A").on_press(()).width(60.0).height(30.0).tooltip(Tooltip::new("First", "the first button")),
            button("B").on_press(()).width(60.0).height(30.0).tooltip("Second"),
            button("C").on_press(()).width(60.0).height(30.0),
        ]
        .padding(10.0)
        .gap(10.0)
        .into()
    }
    fn tooltip(&mut self, _w: WindowId, tip: Option<&TooltipInfo>, _cx: &mut Ctx<()>) -> bool {
        self.told.push(tip.cloned());
        self.takes
    }
    fn tooltip_delay(&self) -> Option<Duration> {
        Some(DELAY)
    }
}

fn app(takes: bool) -> Headless<Tips> {
    Headless::new(Tips { takes, ..Tips::default() }, WindowOptions::new("t").size(300.0, 200.0), 1.0)
}

fn rest(h: &mut Headless<Tips>, d: Duration) {
    std::thread::sleep(d);
    h.settle();
}

fn title(h: &Headless<Tips>) -> Option<String> {
    h.tooltip(WindowId::MAIN).map(|t| t.tooltip.title)
}

#[test]
fn a_tooltip_shows_after_the_delay_and_moves_at_once() {
    let mut h = app(true);
    let w = WindowId::MAIN;
    h.pointer(w, PointerKind::Move, Point::new(40.0, 100.0));
    assert_eq!(title(&h), None, "not before the delay");
    rest(&mut h, DELAY * 2);
    let t = h.tooltip(w).expect("shown after the delay");
    assert_eq!(t.tooltip, Tooltip::new("First", "the first button"));
    assert_eq!(t.anchor, Rect::new(10.0, 85.0, 60.0, 30.0));
    // The next button's tooltip replaces it with no delay.
    h.pointer(w, PointerKind::Move, Point::new(110.0, 100.0));
    assert_eq!(title(&h).as_deref(), Some("Second"));
    // A button without one: hidden after the short dismiss delay.
    h.pointer(w, PointerKind::Move, Point::new(180.0, 100.0));
    assert_eq!(title(&h).as_deref(), Some("Second"));
    rest(&mut h, Duration::from_millis(250));
    assert_eq!(title(&h), None);
    assert_eq!(h.app().told.last(), Some(&None), "the app heard it go");
}

#[test]
fn a_press_hides_the_tooltip_until_the_pointer_moves_on() {
    let mut h = app(true);
    let w = WindowId::MAIN;
    h.pointer(w, PointerKind::Move, Point::new(40.0, 100.0));
    rest(&mut h, DELAY * 2);
    assert!(title(&h).is_some());
    h.pointer(w, PointerKind::Down(MouseButton::Left), Point::new(40.0, 100.0));
    h.pointer(w, PointerKind::Up(MouseButton::Left), Point::new(40.0, 100.0));
    assert_eq!(title(&h), None);
    h.pointer(w, PointerKind::Move, Point::new(42.0, 100.0));
    rest(&mut h, DELAY * 2);
    assert_eq!(title(&h), None, "still on the pressed button");
    h.pointer(w, PointerKind::Move, Point::new(110.0, 100.0));
    rest(&mut h, DELAY * 2);
    assert_eq!(title(&h).as_deref(), Some("Second"));
}

#[test]
fn wisp_draws_a_tooltip_the_app_leaves_to_it() {
    let mut h = app(false);
    let w = WindowId::MAIN;
    let below = (40, 130);
    let before = h.pixel(w, below.0, below.1);
    h.pointer(w, PointerKind::Move, Point::new(40.0, 100.0));
    rest(&mut h, DELAY * 2);
    assert!(title(&h).is_some());
    assert_ne!(h.pixel(w, below.0, below.1), before, "the box is drawn under the button");
    h.pointer(w, PointerKind::Leave, Point::new(0.0, 0.0));
    rest(&mut h, Duration::from_millis(250));
    assert_eq!(h.pixel(w, below.0, below.1), before, "and gone after leaving");
}
