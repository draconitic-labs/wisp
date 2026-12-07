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
