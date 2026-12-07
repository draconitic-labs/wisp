//! End-to-end tests through the headless backend: real layout, painting,
//! damage tracking and input routing, no display needed.

use wisp::geom::IRect;
use wisp::prelude::*;

#[derive(Clone, Debug)]
enum Msg {
    Inc,
    Dark(bool),
    Name(String),
}

#[derive(Default)]
struct Counter {
    n: i32,
    dark: bool,
    name: String,
}

impl App for Counter {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        match m {
            Msg::Inc => self.n += 1,
            Msg::Dark(d) => self.dark = d,
            Msg::Name(s) => self.name = s,
        }
    }
    fn theme(&self) -> Theme {
        if self.dark { Theme::dark() } else { Theme::light() }
    }
    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            button("Add").on_press(Msg::Inc).width(100.0).height(40.0),
            text(format!("{}", self.n)),
            text_input(self.name.clone()).on_input(Msg::Name).width(200.0),
        ]
        .gap(10.0)
        .padding(10.0)
        .into()
    }
}

fn app() -> Headless<Counter> {
    Headless::new(Counter::default(), WindowOptions::new("t").size(300.0, 200.0), 1.0)
}

#[test]
fn click_dispatches_message() {
    let mut h = app();
    h.click(WindowId::MAIN, Point::new(50.0, 30.0));
    h.click(WindowId::MAIN, Point::new(50.0, 30.0));
    assert_eq!(h.app().n, 2);
    // Clicking outside the button does nothing.
    h.click(WindowId::MAIN, Point::new(250.0, 30.0));
    assert_eq!(h.app().n, 2);
}

#[test]
fn small_change_repaints_small_region() {
    let mut h = app();
    h.click(WindowId::MAIN, Point::new(50.0, 30.0));
    let area: i64 = h.last_damage(WindowId::MAIN).iter().map(|r| r.area()).sum();
    assert!(area > 0 && area < 300 * 200 / 4, "damage {area}");
}

#[test]
fn theme_change_repaints_everything() {
    let mut h = app();
    h.send(Msg::Dark(true));
    assert_eq!(h.last_damage(WindowId::MAIN), vec![IRect::new(0, 0, 300, 200)]);
    let corner = h.pixel(WindowId::MAIN, 299, 199).unwrap();
    assert_eq!(corner, Theme::dark().background);
}

#[test]
fn typing_into_focused_input() {
    let mut h = app();
    // Button 40 + gap 10 + text line + gap 10: the input sits below ~90px.
    h.click(WindowId::MAIN, Point::new(60.0, 100.0));
    h.type_text(WindowId::MAIN, "héllo");
    assert_eq!(h.app().name, "héllo");
}

#[test]
fn hidpi_renders_at_device_resolution() {
    let h = Headless::new(Counter::default(), WindowOptions::new("t").size(300.0, 200.0), 2.0);
    let p = h.pixmap(WindowId::MAIN).unwrap();
    assert_eq!((p.width, p.height), (600, 400));
}
