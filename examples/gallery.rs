//! A tour of the built-in widgets.
//!
//! `cargo run --release --example gallery`            opens a window
//! `cargo run --release --example gallery -- --png f`  renders offscreen to f
//! `cargo run --release --example gallery -- --bench`  times full repaints

use wisp::prelude::*;

#[derive(Clone, Debug)]
enum Msg {
    Name(String),
    Notes(String),
    Volume(f32),
    Toggle(usize, bool),
    Pick(usize),
    Count(i32),
    Dark(bool),
    Submit,
}

struct Gallery {
    name: String,
    notes: String,
    volume: f32,
    flags: [bool; 3],
    choice: usize,
    count: i32,
    dark: bool,
    submitted: Option<String>,
}

impl App for Gallery {
    type Message = Msg;

    fn update(&mut self, msg: Msg, _cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Name(s) => self.name = s,
            Msg::Notes(s) => self.notes = s,
            Msg::Volume(v) => self.volume = v,
            Msg::Toggle(i, on) => self.flags[i] = on,
            Msg::Pick(i) => self.choice = i,
            Msg::Count(d) => self.count += d,
            Msg::Dark(d) => self.dark = d,
            Msg::Submit => self.submitted = Some(self.name.clone()),
        }
    }

    fn theme(&self) -> Theme {
        if self.dark { Theme::dark() } else { Theme::light() }
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        let theme = self.theme();
        let card = |title: &'static str, body: Element<Msg>| -> Element<Msg> {
            container(col![heading(title).size(15.0), body].gap(12.0))
                .padding(16.0)
                .background(theme.surface)
                .border(1.0, theme.border)
                .radius(10.0)
                .shadow(2.0, 8.0, Color::rgba(0, 0, 0, if self.dark { 80 } else { 22 }))
                .fill_width()
        };

        let buttons = row![
            button("Primary").on_press(Msg::Count(1)),
            button("Secondary").secondary().on_press(Msg::Count(1)),
            button("Outline").outline().on_press(Msg::Count(1)),
            button("Ghost").ghost().on_press(Msg::Count(1)),
            button("Danger").danger().on_press(Msg::Count(-1)),
            button("Disabled"),
        ]
        .gap(8.0)
        .wrap();

        let counter = row![
            icon_button(IconKind::Minus).on_press(Msg::Count(-1)),
            text(format!("Clicked {} times", self.count)).semibold(),
            icon_button(IconKind::Plus).on_press(Msg::Count(1)),
        ]
        .gap(6.0);

        let form = col![
            text_input(self.name.clone()).placeholder("Your name").on_input(Msg::Name).on_submit(|| Msg::Submit).fill_width(),
            text_input(self.notes.clone()).placeholder("Notes (multi-line)").multiline(3).on_input(Msg::Notes).fill_width(),
            row![
                button("Submit").on_press(Msg::Submit),
                text(match &self.submitted {
                    Some(n) if n.is_empty() => "Submitted an empty name".to_string(),
                    Some(n) => format!("Hello, {n}!"),
                    None => "Press Enter or Submit".to_string(),
                })
                .muted(),
            ]
            .gap(12.0),
        ]
        .gap(10.0);

        let toggles = col![
            checkbox(self.flags[0], "Enable notifications").on_change(|v| Msg::Toggle(0, v)),
            checkbox(self.flags[1], "Send anonymous statistics").on_change(|v| Msg::Toggle(1, v)),
            switch(self.flags[2], "Compact mode").on_change(|v| Msg::Toggle(2, v)),
            switch(self.dark, "Dark theme").on_change(Msg::Dark),
            row![
                radio(self.choice == 0, "Small").on_change(|_| Msg::Pick(0)),
                radio(self.choice == 1, "Medium").on_change(|_| Msg::Pick(1)),
                radio(self.choice == 2, "Large").on_change(|_| Msg::Pick(2)),
            ]
            .gap(16.0),
        ]
        .gap(10.0);

        let values = col![
            row![text("Volume").fill_width(), text(format!("{:.0}%", self.volume))].gap(8.0),
            slider(0.0, 100.0, self.volume).step(1.0).on_change(Msg::Volume).fill_width(),
            progress(self.volume / 100.0).fill_width(),
            row![Spinner::new(18.0), text("Working…").muted()].gap(8.0),
        ]
        .gap(10.0);

        let list = virtual_list(100_000, 30.0, |i| {
            container(row![text(format!("Row {i}")).fill_width(), text(format!("#{:05}", i * 7 % 99991)).mono().muted()].gap(8.0))
                .padding((10.0, 6.0))
                .fill_width()
        })
        .height(150.0);

        let left = col![card("Buttons", col![buttons, counter].gap(12.0).into()), card("Form", form.into()), card("Virtual list · 100 000 rows", list)]
            .gap(14.0)
            .fill_width();
        let right = col![card("Toggles", toggles.into()), card("Values", values.into())].gap(14.0).fill_width();

        let body = col![
            row![heading("Wisp widget gallery").size(22.0), spacer(), text("zero dependencies · pure Rust").muted()],
            row![left, right].gap(14.0).align(Align::Start).fill_width(),
        ]
        .gap(16.0)
        .padding(20.0);
        scroll(body).fill()
    }
}

pub fn main() {
    let app = Gallery { name: String::new(), notes: String::new(), volume: 40.0, flags: [true, false, false], choice: 1, count: 0, dark: false, submitted: None };
    let opts = WindowOptions::new("Wisp gallery").size(980.0, 760.0).app_id("wisp-gallery");
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--bench") {
        // Full-window repaints, alternating sizes so every frame relayouts.
        let mut h = Headless::new(app, opts, 1.0);
        let n = 60;
        let t = std::time::Instant::now();
        for i in 0..n {
            h.resize(WindowId::MAIN, Size::new(980.0 + (i % 2) as f32, 760.0));
        }
        println!("full repaint at 980x760: {:.2} ms/frame", t.elapsed().as_secs_f64() * 1e3 / n as f64);
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--png") {
        let path = args.get(i + 1).cloned().unwrap_or_else(|| "gallery.png".into());
        let scale = args.iter().position(|a| a == "--scale").and_then(|j| args.get(j + 1)).and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let mut h = Headless::new(app, opts, scale);
        if args.iter().any(|a| a == "--dark") {
            h.send(Msg::Dark(true));
        }
        h.save_png(WindowId::MAIN, &path).expect("write png");
        return;
    }
    if let Err(e) = wisp::run(app, opts) {
        eprintln!("gallery: {e}");
        std::process::exit(1);
    }
}
