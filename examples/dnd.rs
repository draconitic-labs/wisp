//! Drag and drop. Drag a chip into another app (a text editor, a file
//! manager) or onto the zone; drop files or text from other apps onto the
//! zone or into the text field.

use wisp::prelude::*;

#[derive(Default)]
struct Dnd {
    /// What was dropped on the zone, newest first.
    dropped: Vec<String>,
    note: String,
    ended: Option<bool>,
}

#[derive(Clone)]
enum Msg {
    Dropped(DragData),
    Note(String),
    Ended(bool),
}

fn chip(label: &'static str) -> Element<Msg> {
    container(text(label)).padding(Insets::xy(12.0, 8.0)).background(Color::hex(0xe8eefc)).border(1.0, Color::hex(0x9db4ef)).radius(8.0).into()
}

impl App for Dnd {
    type Message = Msg;

    fn update(&mut self, m: Msg, _cx: &mut Ctx<Msg>) {
        match m {
            Msg::Dropped(DragData::Files(paths)) => {
                for p in paths.iter().rev() {
                    self.dropped.insert(0, format!("file: {}", p.display()));
                }
            }
            Msg::Dropped(DragData::Text(t)) => self.dropped.insert(0, format!("text: {t}")),
            Msg::Note(s) => self.note = s,
            Msg::Ended(accepted) => self.ended = Some(accepted),
        }
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        let file = std::env::current_dir().unwrap_or_default().join("Cargo.toml");
        let ended = match self.ended {
            None => "",
            Some(true) => "Last drag: dropped",
            Some(false) => "Last drag: cancelled",
        };
        let list: Vec<Element<Msg>> = if self.dropped.is_empty() {
            vec![text("Drop files or text here").muted().into()]
        } else {
            self.dropped.iter().take(8).map(|d| text(d.clone()).into()).collect()
        };
        col![
            text("Drag out").semibold(),
            row![
                drag_source(DragData::Text("Hello from wisp".into()), chip("Text: Hello from wisp")).on_end(Msg::Ended),
                drag_source(DragData::Files(vec![file]), chip("File: Cargo.toml")).on_end(Msg::Ended),
            ]
            .gap(8.0),
            text(ended).muted(),
            text("Drop in").semibold(),
            drop_target(container(column(list).gap(4.0)).padding(12.0).border(1.0, Color::hex(0xc9ced8)).radius(8.0)).on_drop(Msg::Dropped).fill_width().height(180.0),
            text_input(self.note.clone()).placeholder("Text can be dropped here too").on_input(Msg::Note).fill_width(),
        ]
        .gap(10.0)
        .padding(16.0)
        .into()
    }
}

fn main() -> std::io::Result<()> {
    wisp::run(Dnd::default(), WindowOptions::new("Drag and drop").size(460.0, 420.0))
}
