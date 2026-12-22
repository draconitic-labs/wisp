//! A slider's `on_release`: once when a press on it ends, and after each key step; never for a
//! hover or for a release that began elsewhere.

use wisp::event::{MouseButton, PointerKind};
use wisp::prelude::*;
use wisp::ui::access::Role;

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Moved(f32),
    Released(f32),
}

#[derive(Default)]
struct S {
    value: f32,
    log: Vec<Msg>,
}

impl App for S {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        if let Msg::Moved(v) = m {
            self.value = v;
        }
        self.log.push(m);
    }
    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![slider(0.0, 100.0, self.value).step(1.0).on_change(Msg::Moved).on_release(Msg::Released).width(218.0)].padding(10.0).into()
    }
}

#[test]
fn release_follows_a_press_and_each_key_step() {
    let mut h = Headless::new(S::default(), WindowOptions::new("s").size(300.0, 100.0), 1.0);
    let t = h.access_tree(WindowId::MAIN).unwrap();
    let id = *t.children.iter().find(|id| t.nodes[id].access.role == Role::Slider).unwrap();
    let b = t.nodes[&id].bounds;
    // The track runs from 9 px to width − 9 px: 200 px for 0..=100.
    let at = |v: f32| Point::new(b.x + 9.0 + 2.0 * v, b.y + b.h / 2.0);
    let w = WindowId::MAIN;

    h.pointer(w, PointerKind::Move, at(10.0));
    assert!(h.app().log.is_empty(), "hovering does nothing");
    h.pointer(w, PointerKind::Down(MouseButton::Left), at(25.0));
    h.pointer(w, PointerKind::Move, at(40.0));
    h.pointer(w, PointerKind::Move, at(50.0));
    assert_eq!(h.app().log, [Msg::Moved(25.0), Msg::Moved(40.0), Msg::Moved(50.0)]);
    h.pointer(w, PointerKind::Up(MouseButton::Left), at(50.0));
    assert_eq!(h.app().log.last(), Some(&Msg::Released(50.0)));

    // Focused with Tab (a press doesn't focus it): a key step changes and releases.
    let key = |k| KeyEvent { key: k, text: None, mods: Default::default(), repeat: false };
    h.key(w, key(Key::Tab));
    let n = h.app().log.len();
    h.key(w, key(Key::Right));
    assert_eq!(h.app().log[n..], [Msg::Moved(51.0), Msg::Released(51.0)]);

    // A press elsewhere released over the slider.
    let n = h.app().log.len();
    h.pointer(w, PointerKind::Down(MouseButton::Left), Point::new(290.0, 90.0));
    h.pointer(w, PointerKind::Up(MouseButton::Left), at(50.0));
    assert_eq!(h.app().log.len(), n);
}
