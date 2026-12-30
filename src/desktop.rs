//! Desktop integration: notifications, the system's file dialogs, opening
//! links with the user's preferred applications, and showing a file in the
//! file manager.
//!
//! On Linux these go through standard D-Bus services: notifications
//! (`org.freedesktop.Notifications`), file dialogs and URI opening (XDG
//! desktop portals, which also work inside Flatpak sandboxes). On Windows
//! through the shell: a notification balloon from the notification area,
//! the Common Item Dialog, and `ShellExecuteW`. On macOS through AppKit's
//! open and save panels, Launch Services, and AppleScript's `display
//! notification` (an app's own notifications need it bundled and signed).
//! A file dialog called off the main thread on macOS needs the app's event
//! loop running there, which shows it. In a web page only links open; the
//! rest are errors.
//!
//! Every function blocks while it talks to the desktop, and file dialogs
//! block until the user answers. Call them from a background task:
//!
//! ```no_run
//! # use wisp::prelude::*;
//! # #[derive(Clone)] enum Msg { Picked(Vec<std::path::PathBuf>) }
//! # fn f(cx: &mut Ctx<Msg>) {
//! cx.spawn(|| {
//!     let picked = wisp::desktop::FileDialog::new().title("Open image").filter("Images", &["*.png", "*.jpg"]).open().unwrap_or_default();
//!     Msg::Picked(picked)
//! });
//! # }
//! ```

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{notify, open_uri, reveal};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{notify, open_uri, reveal};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{notify, open_uri, reveal};
#[cfg(target_os = "wasi")]
mod web;
#[cfg(target_os = "wasi")]
pub use web::{notify, open_uri, reveal};

use std::path::PathBuf;

/// A native open/save dialog: the desktop's file-chooser portal on Linux,
/// the Common Item Dialog on Windows, AppKit's panels on macOS.
#[derive(Clone, Debug, Default)]
#[cfg_attr(target_os = "wasi", allow(dead_code))]
pub struct FileDialog {
    title: String,
    accept_label: Option<String>,
    filters: Vec<(String, Vec<String>)>,
    folder: Option<PathBuf>,
    name: Option<String>,
    multiple: bool,
    directory: bool,
}

impl FileDialog {
    pub fn new() -> Self {
        FileDialog { title: "Open".into(), ..Default::default() }
    }
    pub fn title(mut self, t: impl Into<String>) -> Self {
        self.title = t.into();
        self
    }
    pub fn accept_label(mut self, l: impl Into<String>) -> Self {
        self.accept_label = Some(l.into());
        self
    }
    /// A named filter of glob patterns, e.g. `("Images", &["*.png"])`.
    pub fn filter(mut self, name: impl Into<String>, globs: &[&str]) -> Self {
        self.filters.push((name.into(), globs.iter().map(|g| g.to_string()).collect()));
        self
    }
    /// Start in this folder.
    pub fn folder(mut self, p: impl Into<PathBuf>) -> Self {
        self.folder = Some(p.into());
        self
    }
    /// Suggested file name (save dialogs).
    pub fn file_name(mut self, n: impl Into<String>) -> Self {
        self.name = Some(n.into());
        self
    }
    pub fn multiple(mut self, m: bool) -> Self {
        self.multiple = m;
        self
    }
    /// Pick folders instead of files.
    pub fn directory(mut self, d: bool) -> Self {
        self.directory = d;
        self
    }
}
