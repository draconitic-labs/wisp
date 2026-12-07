//! Input event types shared by the platform layer and widgets.

use crate::geom::Point;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
}

impl Modifiers {
    /// Ctrl on Linux/Windows; the platform "command" modifier.
    pub fn command(&self) -> bool {
        self.ctrl || (cfg!(target_os = "macos") && self.logo)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// A key, independent of keyboard layout for named keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A key that produces text, lowercase where applicable (e.g. "a", "1", "/").
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Escape,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
    Shift,
    Control,
    Alt,
    Logo,
    CapsLock,
    Menu,
    Unknown(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyEvent {
    pub key: Key,
    /// Text this press produces with current modifiers and layout, if any.
    pub text: Option<String>,
    pub mods: Modifiers,
    pub repeat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerKind {
    Move,
    Down(MouseButton),
    Up(MouseButton),
    /// Scroll by logical pixels; positive y scrolls content down (wheel toward user).
    Wheel { dx: f32, dy: f32 },
    Leave,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerEvent {
    pub kind: PointerKind,
    /// Position in logical pixels relative to the widget receiving it.
    pub pos: Point,
    pub mods: Modifiers,
    /// Consecutive clicks at the same place (1 = single, 2 = double, ...).
    pub clicks: u8,
}

/// What a widget receives.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Pointer(PointerEvent),
    Key(KeyEvent),
    /// Text from an input method or paste, not tied to a key.
    Text(String),
    FocusGained,
    FocusLost,
    /// A timer requested with `request_timer` fired.
    Timer(u64),
    /// A request from assistive technology (a screen reader pressing a
    /// button, setting a slider). `Focus` is handled by the tree.
    Access(crate::ui::access::AccessAction),
    /// Text from an input method, for the focused widget.
    Ime(ImeEvent),
    /// A drag over the widget, from this app or another.
    Drag(DragEvent),
}

/// What a drag carries.
#[derive(Clone, Debug, PartialEq)]
pub enum DragData {
    Text(String),
    /// Files (local paths), from a file manager or another app.
    Files(Vec<std::path::PathBuf>),
}

impl DragData {
    pub fn kind(&self) -> DragKind {
        match self {
            DragData::Text(_) => DragKind::Text,
            DragData::Files(_) => DragKind::Files,
        }
    }
}

/// What a drag will most likely deliver, known before it is dropped.
/// (A list of links reads as `Files` until it is dropped, then as text if
/// any link is not a local file.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DragKind {
    Text,
    Files,
}

/// A drag, as a widget sees it.
#[derive(Clone, Debug, PartialEq)]
pub enum DragEvent {
    /// The drag is over the widget (local position). Returning true from
    /// `event` means a drop here would be taken; the deepest widget that
    /// does so is the target.
    Over { pos: Point, kind: DragKind },
    /// The drag left the widget, or ended without a drop on it.
    Leave,
    /// Dropped on the widget, which took the last `Over`.
    Drop { pos: Point, data: DragData },
    /// A drag this widget started ended, on a target that took it or not.
    Ended { accepted: bool },
}

/// What an input method (for Chinese, Japanese, Korean and other languages
/// typed by composing) does to the focused text. Offsets are bytes.
#[derive(Clone, Debug, PartialEq)]
pub enum ImeEvent {
    /// Replace the text being composed, shown at the caret but not yet part
    /// of the value; empty ends composing. `cursor` is a range within it
    /// (`None` hides the caret).
    Preedit { text: String, cursor: Option<(usize, usize)> },
    /// Insert finished text at the caret, replacing any selection.
    Commit(String),
    /// Delete this many bytes before the selection and after it.
    DeleteSurrounding { before: usize, after: usize },
}

/// What an input method is told about the focused text field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImeState {
    /// The field; moving to another field restarts the input method.
    pub id: crate::ui::WidgetId,
    /// The caret, in window coordinates (logical pixels), for placing the
    /// input method's candidate window.
    pub caret: crate::geom::Rect,
    /// The field's text (empty for a password), and the caret and the
    /// other end of the selection in it, in bytes.
    pub surrounding: String,
    pub cursor: usize,
    pub anchor: usize,
    pub password: bool,
    pub multiline: bool,
    /// Changes when the field ends composing itself (a click, losing
    /// focus), so the input method drops what it was composing.
    pub serial: u32,
}

/// Mouse cursor shapes a widget can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Grab,
    Grabbing,
    Crosshair,
    NotAllowed,
    Move,
    ResizeEW,
    ResizeNS,
    ResizeNWSE,
    ResizeNESW,
    Wait,
}
