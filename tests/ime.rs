//! Input methods through the headless backend: what a text field tells the
//! input method, and how composing, committing and deleting change it.

use wisp::event::{ImeEvent, Key, KeyEvent, Modifiers};
use wisp::prelude::*;
use wisp::ui::access::{AccessTree, Role};

#[derive(Clone, Debug)]
enum Msg {
    Name(String),
    Secret(String),
    Ok,
}

#[derive(Default)]
struct Form {
    name: String,
    secret: String,
}

impl App for Form {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        match m {
            Msg::Name(s) => self.name = s,
            Msg::Secret(s) => self.secret = s,
            Msg::Ok => {}
        }
    }
    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            text_input(self.name.clone()).on_input(Msg::Name).width(260.0),
            text_input(self.secret.clone()).password().on_input(Msg::Secret).width(260.0),
            button("OK").on_press(Msg::Ok),
        ]
        .gap(8.0)
        .padding(10.0)
        .into()
    }
}

const W: WindowId = WindowId::MAIN;

fn app() -> Headless<Form> {
    Headless::new(Form::default(), WindowOptions::new("Form").size(320.0, 200.0), 1.0)
}

/// The middle of the nth node with this role.
fn spot(h: &Headless<Form>, role: Role, nth: usize) -> Point {
    let t: AccessTree = h.access_tree(W).unwrap();
    let id = t.children.iter().filter(|id| t.nodes[id].access.role == role).nth(nth).unwrap();
    let b = t.nodes[id].bounds;
    Point::new(b.x + b.w * 0.5, b.y + b.h * 0.5)
}

fn preedit(h: &mut Headless<Form>, text: &str, cursor: usize) {
    h.ime(W, ImeEvent::Preedit { text: text.into(), cursor: Some((cursor, cursor)) });
}

#[test]
fn composing_then_committing() {
    let mut h = app();
    assert_eq!(h.ime_state(W), None, "nothing is focused");
    h.click(W, spot(&h, Role::TextInput, 0));
    let st = h.ime_state(W).expect("a focused field tells the input method");
    assert_eq!((st.surrounding.as_str(), st.cursor, st.password), ("", 0, false));
    let field = spot(&h, Role::TextInput, 0);
    assert!(st.caret.y < field.y && st.caret.y + st.caret.h > field.y, "caret {:?} is in the field", st.caret);
    let x0 = st.caret.x;

    // Composing shows text at the caret without changing the value.
    preedit(&mut h, "nihao", 5);
    assert_eq!(h.app().name, "");
    let st = h.ime_state(W).unwrap();
    assert_eq!(st.surrounding, "", "the text being composed is not surrounding text");
    assert!(st.caret.x > x0 + 20.0, "the caret follows the composed text");

    // Committing replaces the composed text.
    h.ime(W, ImeEvent::Commit("你好".into()));
    h.ime(W, ImeEvent::Preedit { text: String::new(), cursor: None });
    assert_eq!(h.app().name, "你好");
    let st = h.ime_state(W).unwrap();
    assert_eq!((st.surrounding.as_str(), st.cursor, st.anchor), ("你好", 6, 6));

    // Deleting around the caret counts bytes and keeps to characters.
    h.ime(W, ImeEvent::DeleteSurrounding { before: 3, after: 0 });
    assert_eq!(h.app().name, "你");
}

#[test]
fn composing_replaces_the_selection_and_a_click_commits_it() {
    let mut h = app();
    let field = spot(&h, Role::TextInput, 0);
    h.click(W, field);
    h.type_text(W, "abc");
    let serial = h.ime_state(W).unwrap().serial;
    h.key(W, KeyEvent { key: Key::Char('a'), text: None, mods: Modifiers { ctrl: true, ..Default::default() }, repeat: false });
    preedit(&mut h, "x", 1);
    assert_eq!(h.app().name, "", "the selection was replaced");

    // A click mid-composition keeps the composed text and restarts the
    // input method.
    h.click(W, field);
    assert_eq!(h.app().name, "x");
    assert_ne!(h.ime_state(W).unwrap().serial, serial);
}

#[test]
fn passwords_and_focus() {
    let mut h = app();
    h.click(W, spot(&h, Role::TextInput, 1));
    let st = h.ime_state(W).unwrap();
    assert!(st.password);
    preedit(&mut h, "x", 1);
    h.ime(W, ImeEvent::Commit("pw".into()));
    assert_eq!(h.app().secret, "pw");
    let st = h.ime_state(W).unwrap();
    assert_eq!((st.surrounding.as_str(), st.cursor), ("", 0), "a password is never sent");

    // Another field is another input; a button is none.
    let id = st.id;
    h.click(W, spot(&h, Role::TextInput, 0));
    assert_ne!(h.ime_state(W).unwrap().id, id);
    h.key(W, KeyEvent { key: Key::Tab, text: None, mods: Default::default(), repeat: false });
    h.key(W, KeyEvent { key: Key::Tab, text: None, mods: Default::default(), repeat: false });
    assert_eq!(h.ime_state(W), None);
}
