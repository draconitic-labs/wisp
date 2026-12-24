//! Wisp: a native desktop app framework in pure Rust, with zero dependencies.

pub mod app;
pub mod color;
#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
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
    pub use crate::text::{TextAlign, Weight};
    pub use crate::ui::widgets::*;
    pub use crate::ui::{Element, Length, Theme, Tooltip, TooltipInfo};
    pub use crate::{children, col, row, stack};
}

/// Compiles the README's examples as doctests so they stay correct.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
