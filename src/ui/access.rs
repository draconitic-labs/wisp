//! What assistive technology (screen readers, voice control, switch access)
//! sees of a window: a tree of nodes, each with a role, a name and its
//! state, built from the widget tree. A platform bridge (AT-SPI on Linux,
//! UI Automation on Windows) serves it in the platform's protocol and sends
//! [`AccessAction`]s back.
//!
//! Widgets describe themselves with [`Widget::access`](super::Widget::access).
//! A widget with [`Role::None`] is not exposed: its children take its place.
//! Controls such as buttons speak for their content: the text inside them
//! becomes their name, and their descendants are not exposed separately.

use super::WidgetId;
use crate::geom::{Rect, Size};
use std::collections::HashMap;

/// What kind of thing a node is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Role {
    /// Not exposed; its children are exposed in its place.
    #[default]
    None,
    Label,
    Button,
    CheckBox,
    RadioButton,
    Switch,
    Slider,
    ProgressBar,
    TextInput,
    ScrollArea,
    List,
    Image,
    Separator,
}

impl Role {
    /// Roles whose descendants are folded into their name rather than
    /// exposed: everything except groups of other nodes.
    pub fn is_leaf(self) -> bool {
        !matches!(self, Role::None | Role::ScrollArea | Role::List)
    }
}

/// A value within a range (sliders, progress bars).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    /// Smallest change, 0 for continuous.
    pub step: f64,
}

/// Text a node shows or edits. Offsets count characters (Unicode scalar
/// values), as assistive technologies do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextState {
    /// What is shown: bullets for a password, never the password.
    pub text: String,
    pub caret: usize,
    /// The other end of the selection (equal to `caret` when nothing is
    /// selected).
    pub anchor: usize,
    /// Where each visual line starts, after the first (empty for one line).
    pub line_starts: Vec<usize>,
    pub editable: bool,
    pub multiline: bool,
    pub password: bool,
    pub placeholder: String,
}

/// How a widget describes itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Access {
    pub role: Role,
    /// What a screen reader announces. Left empty, controls take the text
    /// inside them.
    pub name: String,
    pub description: String,
    pub disabled: bool,
    /// For check boxes, radio buttons and switches.
    pub checked: Option<bool>,
    /// For sliders and progress bars. A progress bar without one is
    /// indeterminate (busy).
    pub value: Option<Range>,
    pub text: Option<TextState>,
}

impl Access {
    pub fn new(role: Role) -> Self {
        Access { role, ..Default::default() }
    }
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }
}

/// One exposed node of a window.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessNode {
    pub access: Access,
    /// The nearest exposed ancestor; `None` for children of the window.
    pub parent: Option<WidgetId>,
    pub children: Vec<WidgetId>,
    /// In window coordinates (logical pixels).
    pub bounds: Rect,
    pub focusable: bool,
}

/// A window as assistive technology sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccessTree {
    pub title: String,
    /// The window has keyboard focus.
    pub active: bool,
    pub size: Size,
    /// The focused node, if it is exposed.
    pub focus: Option<WidgetId>,
    /// Top-level nodes, in order.
    pub children: Vec<WidgetId>,
    pub nodes: HashMap<WidgetId, AccessNode>,
}

impl AccessTree {
    /// The deepest node at `p` (window coordinates).
    pub fn node_at(&self, p: crate::geom::Point) -> Option<WidgetId> {
        self.node_at_below(&self.children, p)
    }

    /// The deepest node at `p` among `level` and their descendants.
    pub fn node_at_below<'a>(&'a self, mut level: &'a [WidgetId], p: crate::geom::Point) -> Option<WidgetId> {
        let mut found = None;
        'down: loop {
            for id in level.iter().rev() {
                if let Some(n) = self.nodes.get(id) {
                    if n.bounds.contains(p) {
                        found = Some(*id);
                        level = &n.children;
                        continue 'down;
                    }
                }
            }
            return found;
        }
    }
}

/// What assistive technology asks a widget to do.
#[derive(Clone, Debug, PartialEq)]
pub enum AccessAction {
    /// Press a button, toggle a check box.
    Click,
    /// Move keyboard focus here (handled by the tree, not the widget).
    Focus,
    /// Set a slider.
    SetValue(f64),
    /// Select text, in characters (`anchor == caret` moves the caret).
    SetSelection { anchor: usize, caret: usize },
}

/// A unit of text that assistive technology reads by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextUnit {
    Char,
    Word,
    Sentence,
    Line,
    Paragraph,
}

/// The unit of text around character offset `o` (clamped to the text),
/// from its start to the next one's. `line_starts` are the visual lines the
/// layout made, as in [`TextState::line_starts`].
pub fn text_unit(chars: &[char], line_starts: &[usize], u: TextUnit, o: usize) -> (usize, usize) {
    let len = chars.len();
    let o = o.min(len);
    if u == TextUnit::Char {
        return if o < len { (o, o + 1) } else { (len, len) };
    }
    let mut starts = vec![0];
    match u {
        TextUnit::Word => starts.extend((1..len).filter(|&k| chars[k].is_alphanumeric() && !chars[k - 1].is_alphanumeric())),
        TextUnit::Sentence => {
            let (mut last, mut gap) = (None, false);
            for (k, &c) in chars.iter().enumerate() {
                if c.is_whitespace() {
                    gap = true;
                } else {
                    if gap && matches!(last, Some('.' | '!' | '?')) {
                        starts.push(k);
                    }
                    last = Some(c);
                    gap = false;
                }
            }
        }
        TextUnit::Line | TextUnit::Paragraph => {
            if u == TextUnit::Line {
                starts.extend(line_starts.iter().copied().filter(|&s| s < len));
            }
            starts.extend((1..len).filter(|&k| chars[k - 1] == '\n'));
        }
        TextUnit::Char => {}
    }
    starts.sort_unstable();
    starts.dedup();
    let k = starts.partition_point(|&s| s <= o) - 1;
    (starts[k], starts.get(k + 1).copied().unwrap_or(len))
}
