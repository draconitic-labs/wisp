#![windows_subsystem = "windows"]
use iced::widget::{button, checkbox, column, row, scrollable, text, text_input};
use iced::{Element, Fill};

#[derive(Default)]
struct Todo {
    draft: String,
    items: Vec<(String, bool)>,
}

#[derive(Clone, Debug)]
enum Msg {
    Draft(String),
    Add,
    Done(usize, bool),
}

impl Todo {
    fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Draft(s) => self.draft = s,
            Msg::Add if self.draft.is_empty() => {}
            Msg::Add => self.items.push((std::mem::take(&mut self.draft), false)),
            Msg::Done(i, d) => self.items[i].1 = d,
        }
    }

    fn view(&self) -> Element<'_, Msg> {
        let left = self.items.iter().filter(|i| !i.1).count();
        let list = self.items.iter().enumerate().map(|(i, (t, d))| checkbox(*d).label(t).on_toggle(move |d| Msg::Done(i, d)).into());
        column![
            text("To do").size(24),
            row![text_input("What next?", &self.draft).on_input(Msg::Draft).on_submit(Msg::Add), button("Add").on_press(Msg::Add)].spacing(8),
            scrollable(iced::widget::Column::with_children(list).spacing(8).width(Fill)).height(Fill),
            text!("{left} left"),
        ]
        .spacing(12)
        .padding(16)
        .into()
    }
}

fn main() -> iced::Result {
    iced::application(Todo::default, Todo::update, Todo::view).title("To do").window_size((420.0, 520.0)).run()
}
