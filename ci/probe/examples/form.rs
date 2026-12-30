//! The form of tests/access.rs as a real app, for `ax` to inspect through
//! the platform's accessibility API. It prints each message it gets.

use wisp::prelude::*;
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
}

impl App for Form {
    type Message = Msg;
    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        // Never the password itself.
        match &m {
            Msg::Secret(s) => println!("msg Secret of {} characters", s.chars().count()),
            m => println!("msg {m:?}"),
        }
        match m {
            Msg::Inc => self.n += 1,
            Msg::Check(c) => self.checked = c,
            Msg::Volume(v) => self.volume = v,
            Msg::Name(s) => self.name = s,
            Msg::Secret(s) => self.secret = s,
            Msg::Delete => {}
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

fn main() -> std::io::Result<()> {
    wisp::run(Form::default(), WindowOptions::new("Form").size(320.0, 480.0))
}
