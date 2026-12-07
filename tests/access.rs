//! The accessibility tree and actions, through the headless backend: what a
//! screen reader would see and do, without a platform bridge.

use wisp::prelude::*;
use wisp::ui::access::{AccessAction, AccessTree, Role};
use wisp::ui::widgets::IconKind;

#[derive(Clone, Debug)]
enum Msg {
    Inc,
    Check(bool),
    Volume(f32),
    Name(String),
    Secret(String),
    Delete,
}

#[derive(Default)]
struct Form {
    n: i32,
    checked: bool,
    volume: f32,
    name: String,
    secret: String,
    deleted: bool,
}

impl App for Form {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        match m {
            Msg::Inc => self.n += 1,
            Msg::Check(c) => self.checked = c,
            Msg::Volume(v) => self.volume = v,
            Msg::Name(s) => self.name = s,
            Msg::Secret(s) => self.secret = s,
            Msg::Delete => self.deleted = true,
        }
    }
    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            heading("Settings"),
            row![icon(IconKind::Search), text("Add one")].el().key("decor"),
            button(row![icon(IconKind::Plus), text(format!("Add ({})", self.n))]).on_press(Msg::Inc),
            checkbox(self.checked, "Notify me").on_change(Msg::Check),
            slider(0.0, 10.0, self.volume).step(1.0).on_change(Msg::Volume).width(200.0),
            text_input(self.name.clone()).placeholder("Your name").on_input(Msg::Name).width(200.0),
            text_input(self.secret.clone()).password().on_input(Msg::Secret).width(200.0),
            icon_button(IconKind::Trash).on_press(Msg::Delete).access_label("Delete item"),
            icon_button::<Msg>(IconKind::Close),
            progress(0.25),
        ]
        .gap(6.0)
        .padding(10.0)
        .into()
    }
}

fn app() -> Headless<Form> {
    Headless::new(Form::default(), WindowOptions::new("Form").size(320.0, 480.0), 1.0)
}

fn tree(h: &Headless<Form>) -> AccessTree {
    h.access_tree(WindowId::MAIN).unwrap()
}

/// Top-level nodes as (role, name).
fn top(t: &AccessTree) -> Vec<(Role, String)> {
    t.children.iter().map(|id| (t.nodes[id].access.role, t.nodes[id].access.name.clone())).collect()
}

fn find(t: &AccessTree, role: Role, nth: usize) -> u64 {
    *t.children.iter().filter(|id| t.nodes[id].access.role == role).nth(nth).unwrap()
}

#[test]
fn tree_has_roles_and_names() {
    let h = app();
    let t = tree(&h);
    assert_eq!(t.title, "Form");
    assert_eq!(
        top(&t),
        vec![
            (Role::Label, "Settings".into()),
            // Containers are not exposed; a decorative icon is not either.
            (Role::Label, "Add one".into()),
            // A button is named by the text inside it, not its icon.
            (Role::Button, "Add (0)".into()),
            (Role::CheckBox, "Notify me".into()),
            (Role::Slider, "".into()),
            (Role::TextInput, "".into()),
            (Role::TextInput, "".into()),
            (Role::Button, "Delete item".into()),
            // An icon-only button falls back on its icon's name.
            (Role::Button, "Close".into()),
            (Role::ProgressBar, "".into()),
        ]
    );
    // A button's content is folded into it, not exposed.
    let add = find(&t, Role::Button, 0);
    assert!(t.nodes[&add].children.is_empty());
    assert!(t.nodes[&add].focusable);
    assert!(t.nodes[&add].bounds.w > 0.0);
    let input = &t.nodes[&find(&t, Role::TextInput, 0)].access;
    assert_eq!(input.text.as_ref().unwrap().placeholder, "Your name");
    assert_eq!(t.nodes[&find(&t, Role::ProgressBar, 0)].access.value.unwrap().value, 0.25);
}

#[test]
fn actions_press_toggle_and_set() {
    let mut h = app();
    let t = tree(&h);
    h.access_action(WindowId::MAIN, find(&t, Role::Button, 0), AccessAction::Click);
    assert_eq!(h.app().n, 1);
    assert_eq!(top(&tree(&h))[2].1, "Add (1)");

    h.access_action(WindowId::MAIN, find(&t, Role::CheckBox, 0), AccessAction::Click);
    assert!(h.app().checked);
    assert_eq!(tree(&h).nodes[&find(&t, Role::CheckBox, 0)].access.checked, Some(true));

    h.access_action(WindowId::MAIN, find(&t, Role::Slider, 0), AccessAction::SetValue(6.6));
    assert_eq!(h.app().volume, 7.0, "snapped to the step");

    h.access_action(WindowId::MAIN, find(&t, Role::Button, 1), AccessAction::Click);
    assert!(h.app().deleted);
}

#[test]
fn focus_typing_and_selection() {
    let mut h = app();
    let t = tree(&h);
    let name = find(&t, Role::TextInput, 0);
    h.access_action(WindowId::MAIN, name, AccessAction::Focus);
    assert_eq!(tree(&h).focus, Some(name));
    h.type_text(WindowId::MAIN, "héllo");
    let text = tree(&h).nodes[&name].access.text.clone().unwrap();
    assert_eq!((text.text.as_str(), text.caret, text.anchor), ("héllo", 5, 5));
    // Offsets are characters, not bytes.
    h.access_action(WindowId::MAIN, name, AccessAction::SetSelection { anchor: 1, caret: 3 });
    let text = tree(&h).nodes[&name].access.text.clone().unwrap();
    assert_eq!((text.caret, text.anchor), (3, 1));

    // A password is shown as bullets, never as itself.
    let secret = find(&t, Role::TextInput, 1);
    h.access_action(WindowId::MAIN, secret, AccessAction::Focus);
    h.type_text(WindowId::MAIN, "pw");
    let text = tree(&h).nodes[&secret].access.text.clone().unwrap();
    assert!(text.password);
    assert_eq!(text.text, "••");
    assert_eq!(h.app().secret, "pw");

    // Labels cannot take focus.
    h.access_action(WindowId::MAIN, find(&t, Role::Label, 0), AccessAction::Focus);
    assert_eq!(tree(&h).focus, Some(secret));
}

#[test]
fn node_at_point_finds_the_deepest_node() {
    let h = app();
    let t = tree(&h);
    let check = find(&t, Role::CheckBox, 0);
    let b = t.nodes[&check].bounds;
    assert_eq!(t.node_at(Point::new(b.x + 2.0, b.y + b.h * 0.5)), Some(check));
    assert_eq!(t.node_at(Point::new(-5.0, -5.0)), None);
}
