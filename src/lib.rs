//! Wisp: a native desktop app framework in pure Rust, with zero dependencies.

pub mod app;
pub mod color;
pub mod event;
pub mod geom;
pub mod image;
pub mod platform;
pub mod render;
pub mod text;
pub mod ui;

pub use color::Color;
pub use geom::{IRect, Insets, Point, Radii, Rect, Size};

pub use app::{App, Ctx, Headless, Proxy, WindowId, run};
pub use platform::WindowOptions;

/// Everything an app usually needs: `use wisp::prelude::*;`
pub mod prelude {
    pub use crate::app::{App, Ctx, Headless, Proxy, WindowId, run};
    pub use crate::color::Color;
    pub use crate::event::{Key, KeyEvent, Modifiers};
    pub use crate::geom::{Insets, Point, Radii, Rect, Size};
    pub use crate::image::Image;
    pub use crate::platform::WindowOptions;
    pub use crate::text::{TextAlign, Weight};
    pub use crate::ui::widgets::*;
    pub use crate::ui::{Element, Length, Theme};
    pub use crate::{children, col, row, stack};
}
