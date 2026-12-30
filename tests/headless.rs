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

fn press(h: &mut Headless<Counter>, key: Key) {
    h.key(WindowId::MAIN, KeyEvent { key, text: None, mods: Default::default(), repeat: false });
}

/// The arrow keys move the caret on screen through bidirectional text, not
/// in storage order. Needs a font with Hebrew, so it checks the layout used
/// one before relying on it.
#[test]
fn arrows_move_visually_through_mixed_direction_text() {
    let mut fonts = wisp::text::Fonts::system();
    let l = fonts.layout("שלום", &Default::default(), None);
    if l.glyphs.iter().any(|g| g.id == 0) {
        eprintln!("no Hebrew font; skipped");
        return;
    }
    let mut h = app();
    h.click(WindowId::MAIN, Point::new(60.0, 100.0));
    h.type_text(WindowId::MAIN, "ab שלום");
    // The caret is at the end of the text, which shows at the left edge of
    // the Hebrew word (its last letter is leftmost). One step left on screen
    // passes the space; in storage order it would pass the last letter.
    press(&mut h, Key::Left);
    h.type_text(WindowId::MAIN, "X");
    assert_eq!(h.app().name, "abX שלום");
    // Home, then right through "ab", the space and into the Hebrew word
    // from its left: the next stop is between its last two letters.
    press(&mut h, Key::Home);
    for _ in 0..5 {
        press(&mut h, Key::Right);
    }
    h.type_text(WindowId::MAIN, "Y");
    assert_eq!(h.app().name, "abX שלוYם");
}

#[test]
fn backspace_removes_one_vowel_sign() {
    let mut h = app();
    h.click(WindowId::MAIN, Point::new(60.0, 100.0));
    h.type_text(WindowId::MAIN, "कि");
    press(&mut h, Key::Backspace);
    assert_eq!(h.app().name, "क");
}

#[test]
fn an_update_can_name_the_windows_it_changes() {
    use std::cell::Cell;
    /// Counts how often each of two windows is built.
    struct Two {
        second: Option<WindowId>,
        built: [Cell<u32>; 2],
    }
    impl App for Two {
        type Message = Option<bool>;
        fn update(&mut self, m: Option<bool>, cx: &mut Ctx<Option<bool>>) {
            match m {
                None => self.second = Some(cx.open_window(WindowOptions::new("second"))),
                Some(first) => cx.changes_only(if first { Some(WindowId::MAIN) } else { self.second }),
            }
        }
        fn view(&self, w: WindowId) -> Element<Option<bool>> {
            let n = &self.built[usize::from(w != WindowId::MAIN)];
            n.set(n.get() + 1);
            text("x").into()
        }
    }
    let mut h = Headless::new(Two { second: None, built: Default::default() }, WindowOptions::new("first"), 1.0);
    h.send(None);
    let built = |h: &Headless<Two>| [h.app().built[0].get(), h.app().built[1].get()];
    let [a, b] = built(&h);
    h.send(Some(true));
    assert_eq!(built(&h), [a + 1, b]);
    h.send(Some(false));
    assert_eq!(built(&h), [a + 1, b + 1]);
}

#[test]
fn an_app_hears_the_room_it_has_before_it_is_drawn() {
    #[derive(Default)]
    struct Fits {
        wide: Vec<bool>,
    }
    impl App for Fits {
        type Message = bool;
        fn update(&mut self, wide: bool, _: &mut Ctx<bool>) {
            self.wide.push(wide);
        }
        fn on_resize(&mut self, _: WindowId, size: Size) -> Option<bool> {
            Some(size.w >= 600.0)
        }
        fn view(&self, _: WindowId) -> Element<bool> {
            text(if self.wide.last() == Some(&true) { "wide" } else { "narrow" }).into()
        }
    }
    let mut h = Headless::new(Fits::default(), WindowOptions::new("fits").size(800.0, 300.0), 1.0);
    assert_eq!(h.app().wide, [true]);
    h.resize(WindowId::MAIN, Size::new(400.0, 300.0));
    h.resize(WindowId::MAIN, Size::new(400.0, 300.0));
    assert_eq!(h.app().wide, [true, false]);
}
