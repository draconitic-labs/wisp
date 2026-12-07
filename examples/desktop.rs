//! Native desktop integration: notifications, the system file dialogs and
//! opening links, through D-Bus on Linux, the shell on Windows and AppKit on
//! macOS. Each call
//! runs on a background task so the window stays responsive while a dialog
//! is open.

use std::path::PathBuf;
use wisp::desktop::{self, FileDialog};
use wisp::prelude::*;

#[derive(Clone)]
enum Msg {
    Notify,
    Open,
    Save,
    Link,
    Done(String),
}

struct Demo {
    log: Vec<String>,
}

fn describe(paths: &[PathBuf]) -> String {
    match paths.len() {
        0 => "cancelled".into(),
        _ => paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "),
    }
}

impl App for Demo {
    type Message = Msg;

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Notify => cx.spawn(|| {
                Msg::Done(match desktop::notify("Wisp", "Hello from wisp", "Sent by a 0-dependency binary.", None) {
                    Ok(id) => format!("notification #{id} shown"),
                    Err(e) => format!("notify failed: {e}"),
                })
            }),
            Msg::Open => cx.spawn(|| {
                let r = FileDialog::new().title("Open files").filter("Images", &["*.png", "*.jpg"]).filter("All files", &["*"]).multiple(true).open();
                Msg::Done(match r {
                    Ok(p) => format!("open: {}", describe(&p)),
                    Err(e) => format!("open failed: {e}"),
                })
            }),
            Msg::Save => cx.spawn(|| {
                let r = FileDialog::new().title("Save as").file_name("untitled.txt").save();
                Msg::Done(match r {
                    Ok(p) => format!("save: {}", describe(&p.into_iter().collect::<Vec<_>>())),
                    Err(e) => format!("save failed: {e}"),
                })
            }),
            Msg::Link => cx.spawn(|| {
                Msg::Done(match desktop::open_uri("https://www.rust-lang.org") {
                    Ok(()) => "opened link".into(),
                    Err(e) => format!("open link failed: {e}"),
                })
            }),
            Msg::Done(s) => self.log.push(s),
        }
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        let log: Vec<Element<Msg>> = self.log.iter().rev().map(|l| text(l.clone()).mono().size(12.0).into()).collect();
        col![
            heading("Desktop integration"),
            row![
                button("Notify").on_press(Msg::Notify),
                button("Open files…").secondary().on_press(Msg::Open),
                button("Save as…").secondary().on_press(Msg::Save),
                button("Open rust-lang.org").outline().on_press(Msg::Link),
            ]
            .gap(8.0)
            .wrap(),
            scroll(column(log).gap(4.0)).fill(),
        ]
        .gap(14.0)
        .padding(20.0)
        .into()
    }
}

fn main() -> std::io::Result<()> {
    wisp::run(Demo { log: Vec::new() }, WindowOptions::new("Wisp desktop integration").size(560.0, 360.0).app_id("wisp-desktop"))
}
