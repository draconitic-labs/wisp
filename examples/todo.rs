//! A todo list: text input, a filtered list, keyboard shortcuts, a timer,
//! background file I/O and a second window.
//!
//! Shortcuts: Ctrl+D toggles the dark theme, Ctrl+Q quits.

use std::path::PathBuf;
use std::time::Duration;
use wisp::prelude::*;

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Active,
    Done,
}

#[derive(Clone)]
enum Msg {
    Draft(String),
    Add,
    Toggle(usize, bool),
    Remove(usize),
    Filter(Filter),
    ClearDone,
    Loaded(Vec<(bool, String)>),
    Saved(Result<(), String>),
    HideStatus(u64),
    About,
    CloseAbout,
    Dark,
    Quit,
}

struct Todo {
    draft: String,
    items: Vec<(bool, String)>,
    filter: Filter,
    status: Option<(u64, String)>,
    status_seq: u64,
    about: Option<WindowId>,
    dark: bool,
}

fn store() -> PathBuf {
    // A web page has no temporary folder of its own, but any path will do.
    let dir = if cfg!(target_os = "wasi") { "/tmp".into() } else { std::env::temp_dir() };
    dir.join("wisp-todo.txt")
}

fn load() -> Vec<(bool, String)> {
    let text = std::fs::read_to_string(store()).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).map(|(d, t)| (d == "x", t.to_string())).collect()
}

fn save(items: Vec<(bool, String)>) -> Result<(), String> {
    let text: String = items.iter().map(|(d, t)| format!("{}\t{}\n", if *d { "x" } else { " " }, t)).collect();
    std::fs::write(store(), text).map_err(|e| e.to_string())
}

impl Todo {
    fn persist(&mut self, cx: &mut Ctx<Msg>) {
        let items = self.items.clone();
        cx.spawn(move || Msg::Saved(save(items)));
    }

    fn status(&mut self, text: String, cx: &mut Ctx<Msg>) {
        self.status_seq += 1;
        self.status = Some((self.status_seq, text));
        cx.after(Duration::from_secs(2), Msg::HideStatus(self.status_seq));
    }
}

impl App for Todo {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        cx.spawn(|| Msg::Loaded(load()));
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Draft(s) => self.draft = s,
            Msg::Add => {
                let t = self.draft.trim().to_string();
                if !t.is_empty() {
                    self.items.push((false, t));
                    self.draft.clear();
                    self.persist(cx);
                }
            }
            Msg::Toggle(i, done) => {
                if let Some(it) = self.items.get_mut(i) {
                    it.0 = done;
                    self.persist(cx);
                }
            }
            Msg::Remove(i) => {
                if i < self.items.len() {
                    self.items.remove(i);
                    self.persist(cx);
                }
            }
            Msg::Filter(f) => self.filter = f,
            Msg::ClearDone => {
                self.items.retain(|it| !it.0);
                self.persist(cx);
            }
            Msg::Loaded(items) => self.items = items,
            Msg::Saved(Ok(())) => self.status("Saved".into(), cx),
            Msg::Saved(Err(e)) => self.status(format!("Could not save: {e}"), cx),
            Msg::HideStatus(seq) => {
                if self.status.as_ref().is_some_and(|s| s.0 == seq) {
                    self.status = None;
                }
            }
            Msg::About => {
                if self.about.is_none() {
                    self.about = Some(cx.open_window(WindowOptions::new("About").size(320.0, 180.0).resizable(false)));
                }
            }
            Msg::CloseAbout => {
                if let Some(w) = self.about.take() {
                    cx.close_window(w);
                }
            }
            Msg::Dark => self.dark = !self.dark,
            Msg::Quit => cx.quit(),
        }
    }

    fn close_requested(&mut self, w: WindowId, _cx: &mut Ctx<Msg>) -> bool {
        if Some(w) == self.about {
            self.about = None;
        }
        true
    }

    fn on_key(&mut self, k: &KeyEvent, _w: WindowId) -> Option<Msg> {
        match k.key {
            Key::Char('d') if k.mods.ctrl => Some(Msg::Dark),
            Key::Char('q') if k.mods.ctrl => Some(Msg::Quit),
            _ => None,
        }
    }

    fn theme(&self) -> Theme {
        if self.dark { Theme::dark() } else { Theme::light() }
    }

    fn view(&self, w: WindowId) -> Element<Msg> {
        if Some(w) == self.about {
            return col![heading("Wisp todo"), text("A native app in one small binary.").muted(), button("Close").on_press(Msg::CloseAbout).ghost()]
                .gap(10.0)
                .padding(24.0)
                .into();
        }
        let shown = self.items.iter().enumerate().filter(|(_, it)| match self.filter {
            Filter::All => true,
            Filter::Active => !it.0,
            Filter::Done => it.0,
        });
        let list: Vec<Element<Msg>> = shown
            .map(|(i, (done, t))| {
                row![
                    checkbox(*done, t.clone()).on_change(move |v| Msg::Toggle(i, v)).fill_width(),
                    icon_button(IconKind::Trash).ghost().on_press(Msg::Remove(i)),
                ]
                .gap(8.0)
                // Keyed by content so per-row widget state follows the row.
                .key(t)
            })
            .collect();
        let left = self.items.iter().filter(|it| !it.0).count();
        let tab = |label: &'static str, f: Filter| {
            let b = button(label).on_press(Msg::Filter(f));
            if self.filter == f { b.secondary() } else { b.ghost() }
        };
        col![
            row![heading("Todo").size(24.0).fill_width(), button("About").ghost().on_press(Msg::About)],
            text_input(self.draft.clone()).placeholder("What needs doing? (Enter to add)").on_input(Msg::Draft).on_submit(|| Msg::Add).fill_width(),
            row![tab("All", Filter::All), tab("Active", Filter::Active), tab("Done", Filter::Done), spacer(), button("Clear done").outline().on_press(Msg::ClearDone)].gap(6.0),
            scroll(column(list).gap(6.0)).fill(),
            row![
                text(format!("{left} left")).muted().fill_width(),
                text(self.status.as_ref().map(|s| s.1.clone()).unwrap_or_default()).muted(),
            ],
        ]
        .gap(12.0)
        .padding(20.0)
        .into()
    }
}

pub fn main() -> std::io::Result<()> {
    let app = Todo { draft: String::new(), items: Vec::new(), filter: Filter::All, status: None, status_seq: 0, about: None, dark: false };
    wisp::run(app, WindowOptions::new("Todo").size(480.0, 560.0).min_size(320.0, 300.0).app_id("wisp-todo"))
}
