//! Drag and drop through the headless backend: which widget takes a drag,
//! what a drop delivers, and dragging out of a widget.

use std::path::PathBuf;
use wisp::event::MouseButton;
use wisp::prelude::*;
use wisp::ui::access::{AccessTree, Role};
use wisp::event::PointerKind;

#[derive(Clone, Debug)]
enum Msg {
    Dropped(DragData),
    Name(String),
    Ended(bool),
}

#[derive(Default)]
struct Board {
    dropped: Vec<DragData>,
    name: String,
    ended: Vec<bool>,
}

impl App for Board {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        match m {
            Msg::Dropped(d) => self.dropped.push(d),
            Msg::Name(s) => self.name = s,
            Msg::Ended(a) => self.ended.push(a),
        }
    }
    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            drop_target(text("Files here")).only(DragKind::Files).on_drop(Msg::Dropped).size_px(200.0, 60.0),
            drop_target(text_input(self.name.clone()).on_input(Msg::Name).width(200.0)).only(DragKind::Files).on_drop(Msg::Dropped),
            drag_source(DragData::Text("hello".into()), text("Drag me")).on_end(Msg::Ended).size_px(100.0, 30.0),
        ]
        .gap(8.0)
        .padding(10.0)
        .into()
    }
}

const W: WindowId = WindowId::MAIN;

fn app() -> Headless<Board> {
    Headless::new(Board::default(), WindowOptions::new("Board").size(320.0, 240.0), 1.0)
}

/// A point inside the nth node with this role, `fx` of the way across.
fn spot(h: &Headless<Board>, role: Role, nth: usize, fx: f32) -> Point {
    let t: AccessTree = h.access_tree(W).unwrap();
    let id = t.children.iter().filter(|id| t.nodes[id].access.role == role).nth(nth).unwrap();
    let b = t.nodes[id].bounds;
    Point::new(b.x + b.w * fx, b.y + b.h * 0.5)
}

#[test]
fn files_go_to_the_target_that_takes_them() {
    let mut h = app();
    let files = DragData::Files(vec![PathBuf::from("/tmp/a b.txt")]);
    let target = Point::new(60.0, 40.0);
    assert!(h.drag_over(W, target, DragKind::Files), "the files target takes files");
    assert!(!h.drag_over(W, Point::new(300.0, 230.0), DragKind::Files), "empty space takes nothing");
    assert!(!h.drag_over(W, target, DragKind::Text), "a files-only target refuses text");
    assert!(h.drag_over(W, target, DragKind::Files));
    h.drop_data(W, target, files.clone());
    assert_eq!(h.app().dropped, vec![files]);

    // After a drag leaves, a drop goes nowhere.
    assert!(h.drag_over(W, target, DragKind::Files));
    h.drag_leave(W);
    h.drop_data(W, target, DragData::Files(vec![PathBuf::from("/x")]));
    assert_eq!(h.app().dropped.len(), 1);
}

#[test]
fn text_goes_into_a_field_where_it_is_dropped_and_files_past_it() {
    let mut h = app();
    h.click(W, spot(&h, Role::TextInput, 0, 0.5));
    h.type_text(W, "ac");
    // Drop between "a" and "c": the field's left padding is about 10 px.
    let field = spot(&h, Role::TextInput, 0, 0.0);
    let between = Point::new(field.x + 18.0, field.y);
    assert!(h.drag_over(W, between, DragKind::Text), "an editable field takes text");
    h.drop_data(W, between, DragData::Text("b".into()));
    assert_eq!(h.app().name, "abc");
    assert!(h.app().dropped.is_empty());

    // Files pass the field to the target around it.
    let files = DragData::Files(vec![PathBuf::from("/tmp/x")]);
    assert!(h.drag_over(W, between, DragKind::Files));
    h.drop_data(W, between, files.clone());
    assert_eq!(h.app().dropped, vec![files]);
    assert_eq!(h.app().name, "abc");
}

#[test]
fn dragging_out_of_a_source() {
    let mut h = app();
    let at = spot(&h, Role::Label, 1, 0.3);
    // A press that does not move is not a drag.
    h.pointer(W, PointerKind::Move, at);
    h.pointer(W, PointerKind::Down(MouseButton::Left), at);
    h.pointer(W, PointerKind::Move, Point::new(at.x + 2.0, at.y));
    h.pointer(W, PointerKind::Up(MouseButton::Left), at);
    assert_eq!(h.dragging(W), None);

    h.pointer(W, PointerKind::Down(MouseButton::Left), at);
    h.pointer(W, PointerKind::Move, Point::new(at.x + 10.0, at.y + 3.0));
    assert_eq!(h.dragging(W), Some(DragData::Text("hello".into())));
    h.end_drag(W, true);
    assert_eq!(h.app().ended, vec![true]);
    assert_eq!(h.dragging(W), None);
}
