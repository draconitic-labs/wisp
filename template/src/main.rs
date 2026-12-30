#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use wisp::prelude::*;

/// Everything the app knows.
#[derive(Default)]
struct Todo {
    draft: String,
    items: Vec<(String, bool)>,
    dark: bool,
}

/// Everything that can happen to it.
#[derive(Clone)]
enum Msg {
    Draft(String),
    Add,
    Done(usize, bool),
    Clear,
    Dark(bool),
}

impl App for Todo {
    type Message = Msg;

    fn update(&mut self, msg: Msg, _cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Draft(s) => self.draft = s,
            Msg::Add if self.draft.trim().is_empty() => {}
            Msg::Add => self.items.push((std::mem::take(&mut self.draft), false)),
            Msg::Done(i, done) => self.items[i].1 = done,
            Msg::Clear => self.items.retain(|(_, done)| !done),
            Msg::Dark(on) => self.dark = on,
        }
    }

    /// What the window shows for the current state.
    fn view(&self, _window: WindowId) -> Element<Msg> {
        let left = self.items.iter().filter(|(_, done)| !done).count();
        let items = self.items.iter().enumerate().map(|(i, (text, done))| checkbox(*done, text.as_str()).on_change(move |on| Msg::Done(i, on)).into());

        col![
            row![heading("To do"), spacer(), switch(self.dark, "Dark").on_change(Msg::Dark)],
            row![text_input(&self.draft).placeholder("What next?").on_input(Msg::Draft).on_submit(|| Msg::Add).fill_width(), button("Add").on_press(Msg::Add)].gap(8.0),
            scroll(column(items.collect::<Vec<_>>()).gap(10.0)).fill(),
            row![text(format!("{left} left")), spacer(), button("Clear done").ghost().on_press(Msg::Clear)],
        ]
        .gap(16.0)
        .padding(20.0)
        .fill()
    }

    fn theme(&self) -> Theme {
        if self.dark { Theme::dark() } else { Theme::light() }
    }
}

fn main() -> std::io::Result<()> {
    wisp::run(Todo::default(), WindowOptions::new("To do").size(420.0, 520.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the real app without a display.
    #[test]
    fn typing_and_enter_adds_an_item() {
        let mut app = Headless::new(Todo::default(), WindowOptions::new("test").size(420.0, 520.0), 1.0);
        app.click(WindowId::MAIN, Point::new(150.0, 75.0));
        app.type_text(WindowId::MAIN, "Buy milk\n");
        assert_eq!(app.app().items, [("Buy milk".to_string(), false)]);
    }
}
