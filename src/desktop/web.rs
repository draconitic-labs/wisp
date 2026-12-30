//! In a web page only links can be opened: a dialog or a notification
//! needs the page's own scripts, which cannot run while the program waits.

use super::FileDialog;
use std::io;
use std::path::{Path, PathBuf};

#[link(wasm_import_module = "wisp")]
unsafe extern "C" {
    #[link_name = "open_uri"]
    fn page_open_uri(uri: *const u8, len: usize);
}

fn unsupported<T>(what: &str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("wisp: a web page has no {what}")))
}

/// Opens a link in a new tab.
pub fn open_uri(uri: &str) -> io::Result<()> {
    // SAFETY: the page reads `uri` during the call.
    unsafe { page_open_uri(uri.as_ptr(), uri.len()) };
    Ok(())
}

/// A page has no notifications; this is an error.
pub fn notify(_app_name: &str, _summary: &str, _body: &str, _replaces: Option<u32>) -> io::Result<u32> {
    unsupported("notifications")
}

/// A page has no file manager; this is an error.
pub fn reveal(_path: &Path) -> io::Result<()> {
    unsupported("file manager")
}

impl FileDialog {
    /// A page has no file dialog a program can wait for; this is an error.
    pub fn open(&self) -> io::Result<Vec<PathBuf>> {
        unsupported("file dialogs")
    }
    /// A page has no file dialog a program can wait for; this is an error.
    pub fn save(&self) -> io::Result<Option<PathBuf>> {
        unsupported("file dialogs")
    }
}
