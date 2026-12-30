//! Apps for Linux, Windows, macOS, web pages and bare screens, with zero
//! dependencies.
//!
//! An app is a struct that implements [`App`]; [`run`] opens its first
//! window. The [`guide`] answers the questions that come up first, and
//! [`prelude`] holds what an app usually needs.
//!
//! ```no_run
//! use wisp::prelude::*;
//!
//! struct Counter(i64);
//!
//! #[derive(Clone)]
//! enum Msg { Add(i64) }
//!
//! impl App for Counter {
//!     type Message = Msg;
//!     fn update(&mut self, Msg::Add(n): Msg, _cx: &mut Ctx<Msg>) {
//!         self.0 += n;
//!     }
//!     fn view(&self, _window: WindowId) -> Element<Msg> {
//!         row![button("−").on_press(Msg::Add(-1)), text(self.0.to_string()), button("+").on_press(Msg::Add(1))].gap(8.0).into()
//!     }
//! }
//!
//! fn main() -> std::io::Result<()> {
//!     wisp::run(Counter(0), WindowOptions::new("Counter").size(320.0, 240.0))
//! }
//! ```
//!
//! The package is `wisp-gui` and the library is `wisp`:
//!
//! ```toml
//! [dependencies]
//! wisp = { package = "wisp-gui", git = "https://github.com/draconitic-labs/wisp" }
//! ```

pub mod app;
pub mod color;
pub mod desktop;
pub mod event;
pub mod ext;
pub mod geom;
pub mod image;
pub mod platform;
pub mod render;
pub mod text;
pub mod ui;

pub use color::Color;
pub use geom::{IRect, Insets, Point, Radii, Rect, Size};

pub use app::{App, Ctx, DisplayEvent, Headless, Proxy, WindowId, run, run_until_quit};
pub use platform::{Anchor, KeyboardMode, Layer, LayerOptions, OutputInfo, SurfaceRole, WindowOptions};
/// Low-level D-Bus client for desktop services wisp does not wrap yet.
#[cfg(target_os = "linux")]
pub use platform::linux::dbus;

/// Everything an app usually needs: `use wisp::prelude::*;`
pub mod prelude {
    pub use crate::app::{App, Ctx, DisplayEvent, Headless, Proxy, WindowId, run, run_until_quit};
    pub use crate::color::Color;
    pub use crate::event::{DragData, DragKind, Key, KeyEvent, Modifiers};
    pub use crate::geom::{Insets, Point, Radii, Rect, Size};
    pub use crate::image::Image;
    pub use crate::platform::{Anchor, KeyboardMode, Layer, LayerOptions, OutputInfo, SurfaceRole, WindowOptions};
    pub use crate::text::{FamilyId, Fonts, TextAlign, Weight};
    pub use crate::ui::widgets::*;
    pub use crate::ui::{Element, Length, Theme, Tooltip, TooltipInfo};
    pub use crate::{children, col, row, stack};
}

/// Compiles the README's examples as doctests so they stay correct.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[doc = include_str!("../docs/guide.md")]
pub mod guide {}
