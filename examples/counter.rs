//! The smallest useful wisp app.

use wisp::prelude::*;

struct Counter(i64);

#[derive(Clone)]
enum Msg {
    Add(i64),
}

impl App for Counter {
    type Message = Msg;

    fn update(&mut self, Msg::Add(n): Msg, _cx: &mut Ctx<Msg>) {
        self.0 += n;
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        col![
            text(self.0.to_string()).size(48.0).bold(),
            row![button("−").secondary().on_press(Msg::Add(-1)), button("+").on_press(Msg::Add(1))].gap(8.0),
        ]
        .gap(16.0)
        .align(Align::Center)
        .el()
        .center()
    }
}

pub fn main() -> std::io::Result<()> {
    wisp::run(Counter(0), WindowOptions::new("Counter").size(320.0, 240.0))
}
