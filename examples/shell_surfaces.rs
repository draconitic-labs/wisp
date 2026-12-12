//! Desktop-shell surfaces on Wayland (wlr-layer-shell and ext-session-lock):
//! a panel along the bottom edge with a popup, or with `--lock`, a lock
//! screen on every output. Needs a compositor that offers them, such as
//! sway; other backends refuse the roles.
//!
//! ```sh
//! cargo run --example shell_surfaces            # panel; click "Menu" for the popup
//! cargo run --example shell_surfaces -- --lock  # lock screen; "Unlock" ends it
//! ```

use std::time::Duration;
use wisp::prelude::*;

#[derive(Clone, Debug)]
enum Msg {
    TogglePopup,
    ClosePopup,
    Unlock,
    Quit,
}

struct Shell {
    lock: bool,
    popup: Option<(WindowId, WindowId)>,
    locks: Vec<WindowId>,
    note: String,
}

const PANEL: f32 = 36.0;

impl App for Shell {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        if !self.lock {
            let layer = LayerOptions::new(Layer::Top, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT).exclusive_zone(PANEL as i32).namespace("wisp-panel");
            cx.open_window(WindowOptions::new("panel").size(0.0, PANEL).layer(layer));
        }
        if let Some(secs) = std::env::args().skip_while(|a| a != "--quit-after").nth(1).and_then(|s| s.parse().ok()) {
            cx.after(Duration::from_secs(secs), Msg::Quit);
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::TogglePopup if self.popup.is_none() => {
                // A click anywhere outside the popup (but not on the panel,
                // whose exclusive zone the catcher stays out of) closes it.
                let catcher = LayerOptions::new(Layer::Overlay, Anchor::ALL).namespace("wisp-catcher");
                let c = cx.open_window(WindowOptions::new("catcher").layer(catcher).invisible(true));
                let popup = LayerOptions::new(Layer::Overlay, Anchor::BOTTOM | Anchor::LEFT).margin([0, 0, 4, 8]).keyboard(KeyboardMode::Exclusive).namespace("wisp-popup");
                let p = cx.open_window(WindowOptions::new("popup").size(240.0, 160.0).layer(popup).transparent(true));
                self.popup = Some((c, p));
            }
            Msg::TogglePopup | Msg::ClosePopup => {
                if let Some((c, p)) = self.popup.take() {
                    cx.close_window(p);
                    cx.close_window(c);
                }
            }
            Msg::Unlock => {
                // The unlock reaches the compositor before the app exits.
                cx.unlock_session();
                cx.quit();
            }
            Msg::Quit => cx.quit(),
        }
    }

    fn display(&mut self, event: DisplayEvent, cx: &mut Ctx<Msg>) {
        match event {
            DisplayEvent::Outputs(outputs) if self.lock && self.locks.is_empty() => {
                for o in outputs {
                    self.locks.push(cx.open_window(WindowOptions::new("lock").lock().output(o.name)));
                }
            }
            DisplayEvent::Locked => self.note = "locked".into(),
            DisplayEvent::LockFinished => cx.quit(),
            DisplayEvent::Closed(_) => cx.quit(),
            _ => {}
        }
    }

    fn on_key(&mut self, key: &KeyEvent, _w: WindowId) -> Option<Msg> {
        (key.key == Key::Escape).then_some(Msg::ClosePopup)
    }

    fn theme(&self) -> Theme {
        Theme { background: Color::hex(0x000000), ..Theme::dark() }
    }

    fn view(&self, w: WindowId) -> Element<Msg> {
        if self.locks.contains(&w) {
            return col![text(format!("Session {}", if self.note.is_empty() { "locking" } else { &self.note })).size(28.0), button("Unlock").on_press(Msg::Unlock)]
                .gap(16.0)
                .align(Align::Center)
                .el()
                .center();
        }
        match self.popup {
            Some((c, _)) if c == w => button("").ghost().on_press(Msg::ClosePopup).fill(),
            Some((_, p)) if p == w => container(col![text("A popup").bold(), text("Escape or a click outside closes it.")].gap(8.0))
                .padding(12.0)
                .background(Theme::dark().surface)
                .radius(8.0)
                .fill(),
            _ => row![button("Menu").on_press(Msg::TogglePopup), spacer(), text("wisp panel")].gap(8.0).padding((8.0, 0.0)).fill(),
        }
    }
}

fn main() -> std::io::Result<()> {
    let lock = std::env::args().any(|a| a == "--lock");
    wisp::run_until_quit(Shell { lock, popup: None, locks: Vec::new(), note: String::new() })
}
