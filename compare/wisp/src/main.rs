#![windows_subsystem = "windows"]
use wisp::prelude::*;

#[derive(Default)]
struct Todo {
    draft: String,
    items: Vec<(String, bool)>,
}

#[derive(Clone)]
enum Msg {
    Draft(String),
    Add,
    Done(usize, bool),
}

impl App for Todo {
    type Message = Msg;

    fn update(&mut self, msg: Msg, _cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Draft(s) => self.draft = s,
            Msg::Add if self.draft.is_empty() => {}
            Msg::Add => self.items.push((std::mem::take(&mut self.draft), false)),
            Msg::Done(i, d) => self.items[i].1 = d,
        }
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        let left = self.items.iter().filter(|i| !i.1).count();
        let list = column(self.items.iter().enumerate().map(|(i, (t, d))| checkbox(*d, t.as_str()).on_change(move |d| Msg::Done(i, d)).into()).collect::<Vec<_>>()).gap(8.0);
        col![
            text("To do").size(24.0).bold(),
            row![text_input(&self.draft).placeholder("What next?").on_input(Msg::Draft).on_submit(|| Msg::Add).fill_width(), button("Add").on_press(Msg::Add)].gap(8.0),
            scroll(list).fill(),
            text(format!("{left} left")),
        ]
        .gap(12.0)
        .padding(16.0)
        .fill()
    }
}

fn main() -> std::io::Result<()> {
    wisp::run(Todo::default(), WindowOptions::new("To do").size(420.0, 520.0))
}
