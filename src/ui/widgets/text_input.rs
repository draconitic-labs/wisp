//! Editable text: single line or multi-line, with selection, clipboard,
//! word navigation, password masking and a blinking caret. The caret moves
//! by grapheme, and the arrow keys move it on screen through
//! bidirectional text. Text an input method is composing is shown
//! underlined at the caret until it is committed.

use crate::event::{Cursor, DragData, DragEvent, DragKind, Event, ImeEvent, ImeState, Key, MouseButton, PointerKind};
use crate::geom::{Insets, Point, Radii, Rect, Size};
use crate::text::segment::{next_grapheme, prev_grapheme};
use crate::text::unicode::{self, Category};
use crate::text::{FamilyId, TextLayout, TextStyle};
use crate::ui::access::{Access, AccessAction, Role, TextState};
use crate::ui::{AccessCx, Constraints, EventCx, LayoutCx, PaintCx, Widget};
use std::time::{Duration, Instant};

const BLINK: Duration = Duration::from_millis(530);
const BLINK_TOKEN: u64 = 0x0042_6c69_6e6b;

/// Editing state that survives rebuilds.
#[derive(Debug, Clone)]
pub struct EditState {
    /// Caret byte offset into the value.
    pub cursor: usize,
    /// Other end of the selection (== cursor when nothing is selected).
    pub anchor: usize,
    scroll: Point,
    epoch: Instant,
    /// Remembered x for vertical caret movement.
    goal_x: Option<f32>,
    dragging: bool,
    /// Text an input method is composing, shown at the caret.
    preedit: String,
    /// The input method's caret or highlighted clause within `preedit`.
    preedit_cursor: Option<(usize, usize)>,
    /// Bumped when the field ends composing itself.
    ime_serial: u32,
}

impl Default for EditState {
    fn default() -> Self {
        EditState { cursor: 0, anchor: 0, scroll: Point::ZERO, epoch: Instant::now(), goal_x: None, dragging: false, preedit: String::new(), preedit_cursor: None, ime_serial: 0 }
    }
}

impl EditState {
    fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }
}

pub struct TextInput<M> {
    value: String,
    placeholder: String,
    on_input: Option<Box<dyn Fn(String) -> M>>,
    on_submit: Option<Box<dyn Fn() -> M>>,
    password: bool,
    multiline: bool,
    lines: usize,
    mono: bool,
    size: Option<f32>,
    padding: Insets,
    laid: TextLayout,
    placeholder_laid: TextLayout,
    inner: Size,
}

impl<M> TextInput<M> {
    pub fn new(value: impl Into<String>) -> Self {
        TextInput {
            value: value.into(),
            placeholder: String::new(),
            on_input: None,
            on_submit: None,
            password: false,
            multiline: false,
            lines: 4,
            mono: false,
            size: None,
            padding: Insets::xy(10.0, 7.0),
            laid: TextLayout::default(),
            placeholder_laid: TextLayout::default(),
            inner: Size::ZERO,
        }
    }
    pub fn placeholder(mut self, p: impl Into<String>) -> Self {
        self.placeholder = p.into();
        self
    }
    /// Called with the full new value after every edit.
    pub fn on_input(mut self, f: impl Fn(String) -> M + 'static) -> Self {
        self.on_input = Some(Box::new(f));
        self
    }
    /// Called when Enter is pressed (single-line) or Ctrl+Enter (multi-line).
    pub fn on_submit(mut self, f: impl Fn() -> M + 'static) -> Self {
        self.on_submit = Some(Box::new(f));
        self
    }
    pub fn password(mut self) -> Self {
        self.password = true;
        self
    }
    /// Multi-line editor showing `lines` lines (scrolls beyond that).
    pub fn multiline(mut self, lines: usize) -> Self {
        self.multiline = true;
        self.lines = lines.max(1);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn text_size(mut self, s: f32) -> Self {
        self.size = Some(s);
        self
    }

    fn style(&self, base: f32) -> TextStyle {
        TextStyle { family: if self.mono { FamilyId::MONO } else { FamilyId::SANS }, size: self.size.unwrap_or(base), line_height: 1.35, ..Default::default() }
    }

    /// The string actually laid out (bullets in password mode).
    fn display(&self) -> String {
        if self.password { "•".repeat(self.value.chars().count()) } else { self.value.clone() }
    }

    /// Value byte offset → display byte offset.
    fn display_offset(&self, b: usize) -> usize {
        if !self.password {
            return b;
        }
        self.value[..b.min(self.value.len())].chars().count() * '•'.len_utf8()
    }

    /// Display byte offset → value byte offset.
    fn value_offset(&self, d: usize) -> usize {
        if !self.password {
            return d;
        }
        let n = d / '•'.len_utf8();
        self.value.char_indices().nth(n).map(|(i, _)| i).unwrap_or(self.value.len())
    }

    /// What is laid out: the display string with any text being composed
    /// at the caret.
    fn shown(&self, st: &EditState) -> String {
        let d = self.display();
        if st.preedit.is_empty() {
            return d;
        }
        let at = self.display_offset(st.cursor).min(d.len());
        format!("{}{}{}", &d[..at], st.preedit, &d[at..])
    }

    fn caret_point(&self, cursor: usize) -> Point {
        self.point_at(self.display_offset(cursor))
    }

    /// Where the caret is drawn: inside the text being composed, if any.
    fn shown_caret(&self, st: &EditState) -> Point {
        if st.preedit.is_empty() {
            return self.caret_point(st.cursor);
        }
        let inside = st.preedit_cursor.map_or(st.preedit.len(), |c| c.0.min(st.preedit.len()));
        self.point_at(self.display_offset(st.cursor) + inside)
    }

    fn point_at(&self, shown: usize) -> Point {
        let (x, line) = self.laid.caret(shown);
        let y = self.laid.lines.get(line).map(|l| l.y).unwrap_or(0.0);
        Point::new(x, y)
    }

    fn line_height(&self) -> f32 {
        self.laid.lines.first().map(|l| l.height).unwrap_or(16.0)
    }

    /// A single line taller than the box (a script whose font needs more
    /// room, such as Arabic) is centred in it.
    fn content_dy(&self) -> f32 {
        if self.multiline { 0.0 } else { (self.inner.h - self.laid.size.h) * 0.5 }
    }

    fn hit(&self, local: Point, st: &EditState) -> usize {
        let p = Point::new(local.x - self.padding.left + st.scroll.x, local.y - self.padding.top - self.content_dy() + st.scroll.y);
        let d = self.laid.hit_test(p, self.display().len());
        self.value_offset(d)
    }

    fn edit(&mut self, cx: &mut EventCx<M>, st_update: impl FnOnce(&mut String, &mut EditState)) {
        let mut st = std::mem::take(cx.state::<EditState>());
        let before = self.value.clone();
        st_update(&mut self.value, &mut st);
        st.epoch = cx.now;
        st.goal_x = None;
        *cx.state::<EditState>() = st;
        if self.value != before {
            if let Some(f) = &self.on_input {
                cx.emit(f(self.value.clone()));
            }
        }
        cx.request_layout();
    }

    /// Commit what an input method was composing, as when the user clicks
    /// or leaves the field mid-word, and have the input method start over.
    fn end_composing(&mut self, cx: &mut EventCx<M>) {
        let st = cx.state::<EditState>();
        if st.preedit.is_empty() {
            return;
        }
        let text = std::mem::take(&mut st.preedit);
        st.preedit_cursor = None;
        st.ime_serial = st.ime_serial.wrapping_add(1);
        self.insert(cx, &text);
    }

    fn ime_event(&mut self, cx: &mut EventCx<M>, ev: &ImeEvent) -> bool {
        if self.on_input.is_none() {
            return false;
        }
        match ev {
            ImeEvent::Preedit { text, cursor } => {
                // Composing replaces the selection; a password is never composed.
                if self.password {
                    return true;
                }
                let (a, b) = cx.state::<EditState>().selection();
                if !text.is_empty() && a != b {
                    self.edit(cx, |v, st| {
                        v.replace_range(a..b, "");
                        st.cursor = a;
                        st.anchor = a;
                    });
                }
                let now = cx.now;
                let st = cx.state::<EditState>();
                st.preedit = text.clone();
                st.preedit_cursor = *cursor;
                st.epoch = now;
                cx.request_layout();
            }
            ImeEvent::Commit(text) => {
                let st = cx.state::<EditState>();
                st.preedit.clear();
                st.preedit_cursor = None;
                self.insert(cx, text);
            }
            ImeEvent::DeleteSurrounding { before, after } => {
                let st = cx.state::<EditState>();
                st.preedit.clear();
                st.preedit_cursor = None;
                let (before, after) = (*before, *after);
                self.edit(cx, |v, st| {
                    let (a, b) = st.selection();
                    let mut start = a.saturating_sub(before);
                    while !v.is_char_boundary(start) {
                        start -= 1;
                    }
                    let mut end = (b + after).min(v.len());
                    while !v.is_char_boundary(end) {
                        end += 1;
                    }
                    v.replace_range(b..end, "");
                    v.replace_range(start..a, "");
                    st.cursor -= a - start;
                    st.anchor -= a - start;
                });
            }
        }
        true
    }

    fn insert(&mut self, cx: &mut EventCx<M>, text: &str) {
        let text: String = if self.multiline { text.replace("\r\n", "\n") } else { text.replace(['\n', '\r'], " ") };
        self.edit(cx, |v, st| {
            let (a, b) = st.selection();
            v.replace_range(a..b, &text);
            st.cursor = a + text.len();
            st.anchor = st.cursor;
        });
    }
}

fn prev_char(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(j, _)| j).unwrap_or(0)
}

fn next_char(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(s.len())
}

/// Where Backspace deletes back to from `i`: one character, so a mistyped
/// vowel sign or accent can be fixed alone, but a whole emoji or flag.
fn backspace_to(s: &str, i: usize) -> usize {
    let g = prev_grapheme(s, i);
    let emoji = s[g..i].chars().any(|c| unicode::EmojiProps::of(c).extended_pictographic() || matches!(c as u32, 0x1f1e6..=0x1f1ff | 0x200d | 0xfe0f));
    if emoji { g } else { prev_char(s, i) }
}

/// Word characters, including the marks and joiners inside words of
/// scripts such as Devanagari.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || matches!(Category::of(c), Category::NonspacingMark | Category::SpacingMark | Category::EnclosingMark) || matches!(c, '\u{200c}' | '\u{200d}')
}

fn prev_word(s: &str, mut i: usize) -> usize {
    while i > 0 && !is_word(s[..i].chars().next_back().unwrap_or(' ')) {
        i = prev_char(s, i);
    }
    while i > 0 && is_word(s[..i].chars().next_back().unwrap_or(' ')) {
        i = prev_char(s, i);
    }
    i
}

fn next_word(s: &str, mut i: usize) -> usize {
    while i < s.len() && !is_word(s[i..].chars().next().unwrap_or(' ')) {
        i = next_char(s, i);
    }
    while i < s.len() && is_word(s[i..].chars().next().unwrap_or(' ')) {
        i = next_char(s, i);
    }
    i
}

fn word_at(s: &str, i: usize) -> (usize, usize) {
    let mut a = i;
    while a > 0 && is_word(s[..a].chars().next_back().unwrap_or(' ')) {
        a = prev_char(s, a);
    }
    let mut b = i;
    while b < s.len() && is_word(s[b..].chars().next().unwrap_or(' ')) {
        b = next_char(s, b);
    }
    (a, b)
}

fn line_bounds(s: &str, i: usize) -> (usize, usize) {
    let a = s[..i].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let b = s[i..].find('\n').map(|p| i + p).unwrap_or(s.len());
    (a, b)
}

impl<M> Widget<M> for TextInput<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let style = self.style(cx.theme.font_size);
        let pad = self.padding;
        let width = if bc.max.w.is_finite() { bc.max.w } else { 220.0 };
        let width = width.max(bc.min.w);
        let inner_w = (width - pad.horizontal()).max(1.0);
        let display = self.shown(cx.state::<EditState>());
        self.laid = cx.fonts.layout(&display, &style, if self.multiline { Some(inner_w) } else { None });
        self.placeholder_laid = cx.fonts.layout(&self.placeholder, &style, if self.multiline { Some(inner_w) } else { None });
        let lh = cx.fonts.line_height(&style);
        let rows = if self.multiline { self.lines as f32 } else { 1.0 };
        let inner_h = lh * rows;
        self.inner = Size::new(inner_w, inner_h);
        // Keep the caret in view and indices valid.
        let len = self.value.len();
        let caret = {
            let st = cx.state::<EditState>();
            st.cursor = st.cursor.min(len);
            st.anchor = st.anchor.min(len);
            while !self.value.is_char_boundary(st.cursor) {
                st.cursor -= 1;
            }
            while !self.value.is_char_boundary(st.anchor) {
                st.anchor -= 1;
            }
            st.clone()
        };
        let cp = self.shown_caret(&caret);
        let content = self.laid.size;
        let st = cx.state::<EditState>();
        if self.multiline {
            st.scroll.x = 0.0;
            if cp.y < st.scroll.y {
                st.scroll.y = cp.y;
            } else if cp.y + lh > st.scroll.y + inner_h {
                st.scroll.y = cp.y + lh - inner_h;
            }
            st.scroll.y = st.scroll.y.clamp(0.0, (content.h - inner_h).max(0.0));
        } else {
            st.scroll.y = 0.0;
            if cp.x < st.scroll.x {
                st.scroll.x = cp.x;
            } else if cp.x > st.scroll.x + inner_w - 2.0 {
                st.scroll.x = cp.x - inner_w + 2.0;
            }
            st.scroll.x = st.scroll.x.clamp(0.0, (content.w - inner_w + 2.0).max(0.0));
        }
        bc.constrain(Size::new(width, inner_h + pad.vertical()))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme;
        let r = Rect::from_origin_size(Point::ZERO, size);
        let rad = Radii::all(t.radius);
        let focused = cx.is_focused();
        if focused {
            cx.painter.border(r.inflate(3.0), Radii::all(t.radius + 3.0), 2.0, t.focus);
        }
        cx.painter.fill(r, rad, t.surface);
        let border = if focused { t.primary } else if cx.is_hovered() { t.text_muted } else { t.border };
        cx.painter.border(r, rad, 1.0, border);
        let st = cx.state::<EditState>().cloned().unwrap_or_default();
        let pad = self.padding;
        let inner = Rect::new(pad.left, pad.top, self.inner.w, self.inner.h);
        cx.painter.push_clip(inner.inflate(1.0));
        let origin = Point::new(pad.left - st.scroll.x, pad.top - st.scroll.y + self.content_dy());
        if self.value.is_empty() && st.preedit.is_empty() {
            let dy = if self.multiline { 0.0 } else { (self.inner.h - self.placeholder_laid.size.h) * 0.5 };
            cx.painter.text(&self.placeholder_laid, Point::new(origin.x, pad.top + dy), t.text_muted);
        } else {
            // Selection highlight: in bidirectional text a line can need
            // several rectangles.
            let (a, b) = st.selection();
            if a != b && focused {
                for r in self.laid.selection_rects(self.display_offset(a), self.display_offset(b)) {
                    cx.painter.fill(r.translate(origin), Radii::all(2.0), t.selection);
                }
            }
            // Text being composed: underlined, with the input method's
            // highlighted clause (when converting) shaded.
            if !st.preedit.is_empty() {
                let at = self.display_offset(st.cursor);
                if let Some((c0, c1)) = st.preedit_cursor.filter(|c| c.0 < c.1) {
                    for r in self.laid.selection_rects(at + c0.min(st.preedit.len()), at + c1.min(st.preedit.len())) {
                        cx.painter.fill(r.translate(origin), Radii::all(2.0), t.selection);
                    }
                }
                for r in self.laid.selection_rects(at, at + st.preedit.len()) {
                    let r = r.translate(origin);
                    cx.painter.fill(Rect::new(r.x, r.y + r.h * 0.88, r.w, 1.0), Radii::ZERO, t.text);
                }
            }
            cx.painter.text(&self.laid, origin, t.text);
        }
        let caret_hidden = !st.preedit.is_empty() && st.preedit_cursor.is_none();
        if focused {
            let elapsed = cx.now.duration_since(st.epoch);
            let visible = (elapsed.as_millis() / BLINK.as_millis()) % 2 == 0 && !caret_hidden;
            if visible {
                let cp = self.shown_caret(&st);
                let lh = self.line_height();
                let caret = Rect::new(origin.x + cp.x - 0.5, origin.y + cp.y + lh * 0.12, 1.5, lh * 0.76);
                cx.painter.fill(caret, Radii::ZERO, t.text);
            }
            let left = BLINK.as_millis() as u64 - (elapsed.as_millis() as u64 % BLINK.as_millis() as u64);
            cx.request_timer(Duration::from_millis(left.max(16)), BLINK_TOKEN);
        }
        cx.painter.pop_clip();
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        match ev {
            Event::FocusGained | Event::FocusLost => {
                if matches!(ev, Event::FocusLost) {
                    self.end_composing(cx);
                }
                cx.state::<EditState>().epoch = cx.now;
                cx.request_paint();
                true
            }
            Event::Timer(BLINK_TOKEN) => {
                cx.request_paint();
                true
            }
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    // The text being composed is laid out where the click
                    // lands, so committing it keeps the hit offsets right.
                    self.end_composing(cx);
                    cx.request_focus();
                    cx.capture_pointer();
                    let st = std::mem::take(cx.state::<EditState>());
                    let i = self.hit(p.pos, &st);
                    let mut st = st;
                    match p.clicks {
                        2 => {
                            let (a, b) = word_at(&self.value, i);
                            st.anchor = a;
                            st.cursor = b;
                        }
                        n if n >= 3 => {
                            let (a, b) = if self.multiline { line_bounds(&self.value, i) } else { (0, self.value.len()) };
                            st.anchor = a;
                            st.cursor = b;
                        }
                        _ => {
                            st.cursor = i;
                            if !p.mods.shift {
                                st.anchor = i;
                            }
                        }
                    }
                    st.dragging = true;
                    st.epoch = cx.now;
                    st.goal_x = None;
                    *cx.state::<EditState>() = st;
                    cx.request_layout();
                    true
                }
                PointerKind::Move if cx.has_capture() => {
                    let st = std::mem::take(cx.state::<EditState>());
                    let i = self.hit(p.pos, &st);
                    let mut st = st;
                    if st.dragging && st.cursor != i {
                        st.cursor = i;
                        cx.request_layout();
                    }
                    *cx.state::<EditState>() = st;
                    true
                }
                PointerKind::Up(MouseButton::Left) => {
                    cx.state::<EditState>().dragging = false;
                    true
                }
                PointerKind::Wheel { dy, .. } if self.multiline => {
                    let max = (self.laid.size.h - self.inner.h).max(0.0);
                    let st = cx.state::<EditState>();
                    let before = st.scroll.y;
                    st.scroll.y = (st.scroll.y + dy).clamp(0.0, max);
                    let moved = st.scroll.y != before;
                    if moved {
                        cx.request_paint();
                    }
                    moved
                }
                _ => false,
            },
            Event::Text(s) => {
                let s = s.clone();
                self.insert(cx, &s);
                true
            }
            // Dropped text goes in where it is dropped.
            Event::Drag(DragEvent::Over { kind, .. }) => self.on_input.is_some() && *kind == DragKind::Text,
            Event::Drag(DragEvent::Drop { pos, data: DragData::Text(s) }) => {
                self.end_composing(cx);
                cx.request_focus();
                let mut st = std::mem::take(cx.state::<EditState>());
                st.cursor = self.hit(*pos, &st);
                st.anchor = st.cursor;
                *cx.state::<EditState>() = st;
                self.insert(cx, s);
                true
            }
            Event::Key(k) => {
                if !matches!(k.key, Key::Shift | Key::Control | Key::Alt | Key::Logo | Key::CapsLock) {
                    self.end_composing(cx);
                }
                self.key(cx, k)
            }
            Event::Ime(e) => self.ime_event(cx, e),
            Event::Access(AccessAction::SetSelection { anchor, caret }) => {
                self.end_composing(cx);
                let byte = |n: usize| self.value.char_indices().nth(n).map_or(self.value.len(), |(i, _)| i);
                let now = cx.now;
                let st = cx.state::<EditState>();
                st.anchor = byte(*anchor);
                st.cursor = byte(*caret);
                st.goal_x = None;
                st.epoch = now;
                cx.request_paint();
                true
            }
            _ => false,
        }
    }

    fn access(&self, cx: &AccessCx) -> Access {
        let st = cx.state::<EditState>();
        let chars = |b: usize| self.value[..b.min(self.value.len())].chars().count();
        let display = self.display();
        let line_starts = if self.multiline { self.laid.lines.iter().skip(1).map(|l| display[..l.text.start.min(display.len())].chars().count()).collect() } else { Vec::new() };
        let text = TextState {
            caret: st.map_or(0, |s| chars(s.cursor)),
            anchor: st.map_or(0, |s| chars(s.anchor)),
            text: display,
            line_starts,
            editable: self.on_input.is_some(),
            multiline: self.multiline,
            password: self.password,
            placeholder: self.placeholder.clone(),
        };
        Access { text: Some(text), ..Access::new(Role::TextInput) }
    }

    fn ime(&self, cx: &AccessCx) -> Option<ImeState> {
        self.on_input.as_ref()?;
        let st = cx.state::<EditState>().cloned().unwrap_or_default();
        let cp = self.shown_caret(&st);
        let x = (self.padding.left - st.scroll.x + cp.x).clamp(0.0, self.inner.w + self.padding.horizontal());
        let y = self.padding.top - st.scroll.y + self.content_dy() + cp.y;
        let (surrounding, cursor, anchor) = if self.password { (String::new(), 0, 0) } else { (self.value.clone(), st.cursor, st.anchor) };
        let caret = Rect::new(x, y, 1.0, self.line_height());
        Some(ImeState { id: 0, caret, surrounding, cursor, anchor, password: self.password, multiline: self.multiline, serial: st.ime_serial })
    }

    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Text)
    }
}

impl<M> TextInput<M> {
    fn key(&mut self, cx: &mut EventCx<M>, k: &crate::event::KeyEvent) -> bool {
        let m = k.mods;
        let shift = m.shift;
        let word = m.command();
        let move_to = |this: &mut Self, cx: &mut EventCx<M>, f: &dyn Fn(&str, &EditState) -> usize| {
            let now = cx.now;
            let st = cx.state::<EditState>();
            let to = f(&this.value, st);
            st.cursor = to;
            if !shift {
                st.anchor = to;
            }
            st.epoch = now;
            if !matches!(k.key, Key::Up | Key::Down) {
                st.goal_x = None;
            }
            cx.request_layout();
        };
        match &k.key {
            Key::Char('a') if m.command() => {
                let len = self.value.len();
                let st = cx.state::<EditState>();
                st.anchor = 0;
                st.cursor = len;
                cx.request_paint();
                true
            }
            Key::Char('c') | Key::Char('x') if m.command() => {
                let (a, b) = cx.state::<EditState>().selection();
                if a != b && !self.password {
                    cx.clipboard_set(self.value[a..b].to_string());
                    if k.key == Key::Char('x') {
                        self.edit(cx, |v, st| {
                            v.replace_range(a..b, "");
                            st.cursor = a;
                            st.anchor = a;
                        });
                    }
                }
                true
            }
            Key::Char('v') if m.command() => {
                if let Some(text) = cx.clipboard_paste() {
                    self.insert(cx, &text);
                }
                true
            }
            Key::Backspace | Key::Delete => {
                let back = k.key == Key::Backspace;
                self.edit(cx, |v, st| {
                    let (mut a, mut b) = st.selection();
                    if a == b {
                        if back {
                            a = if word { prev_word(v, a) } else { backspace_to(v, a) };
                        } else {
                            b = if word { next_word(v, b) } else { next_grapheme(v, b) };
                        }
                    }
                    v.replace_range(a..b, "");
                    st.cursor = a;
                    st.anchor = a;
                });
                true
            }
            Key::Left | Key::Right => {
                let right = k.key == Key::Right;
                let to = {
                    let st = cx.state::<EditState>();
                    let (a, b) = st.selection();
                    let cursor = st.cursor;
                    // Which way is forward in the text on the caret's line.
                    let line_rtl = self.laid.lines.get(self.laid.caret(self.display_offset(cursor)).1).is_some_and(|l| l.rtl);
                    let forward = right != line_rtl;
                    if a != b && !shift {
                        if forward { b } else { a }
                    } else if word {
                        if forward { next_word(&self.value, cursor) } else { prev_word(&self.value, cursor) }
                    } else if self.password {
                        if forward { next_char(&self.value, cursor) } else { prev_char(&self.value, cursor) }
                    } else {
                        // On screen, by grapheme; at the line's edge, on to
                        // the next or previous line.
                        self.laid.move_visual(cursor, right).unwrap_or_else(|| if forward { next_grapheme(&self.value, cursor) } else { prev_grapheme(&self.value, cursor) })
                    }
                };
                move_to(self, cx, &|_, _| to);
                true
            }
            Key::Home => {
                let multi = self.multiline;
                move_to(self, cx, &|v, st| if word || !multi { 0 } else { line_bounds(v, st.cursor).0 });
                true
            }
            Key::End => {
                let multi = self.multiline;
                move_to(self, cx, &|v, st| if word || !multi { v.len() } else { line_bounds(v, st.cursor).1 });
                true
            }
            Key::Up | Key::Down if self.multiline => {
                let st = cx.state::<EditState>();
                let cp = self.caret_point(st.cursor);
                let gx = *st.goal_x.get_or_insert(cp.x);
                let lh = self.line_height();
                let ty = if k.key == Key::Up { cp.y - lh * 0.5 } else { cp.y + lh * 1.5 };
                let to = if ty < 0.0 {
                    0
                } else {
                    let d = self.laid.hit_test(Point::new(gx, ty), self.display().len());
                    self.value_offset(d)
                };
                move_to(self, cx, &|_, _| to);
                true
            }
            Key::Enter => {
                if self.multiline && !m.command() {
                    self.insert(cx, "\n");
                } else if let Some(f) = &self.on_submit {
                    cx.emit(f());
                }
                true
            }
            _ => {
                if let Some(t) = &k.text {
                    if !m.ctrl && !m.alt && !t.chars().any(|c| c.is_control()) {
                        let t = t.clone();
                        self.insert(cx, &t);
                        return true;
                    }
                }
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_motion() {
        let s = "hello, big world";
        assert_eq!(next_word(s, 0), 5);
        assert_eq!(next_word(s, 5), 10);
        assert_eq!(prev_word(s, s.len()), 11);
        assert_eq!(prev_word(s, 11), 7);
        assert_eq!(word_at(s, 8), (7, 10));
    }

    #[test]
    fn backspace_deletes_a_character_but_a_whole_emoji() {
        // "कि": Backspace removes only the vowel sign.
        assert_eq!(backspace_to("कि", 6), 3);
        let family = "a👨\u{200d}👩";
        assert_eq!(backspace_to(family, family.len()), 1);
        // Word motion does not stop inside a Devanagari word.
        assert_eq!(next_word("नमस्ते दुनिया", 0), "नमस्ते".len());
    }

    #[test]
    fn char_motion_is_utf8_safe() {
        let s = "aé✓";
        assert_eq!(next_char(s, 1), 3);
        assert_eq!(next_char(s, 3), 6);
        assert_eq!(prev_char(s, 6), 3);
        assert_eq!(prev_char(s, 0), 0);
    }

    #[test]
    fn line_bounds_work() {
        let s = "ab\ncd\nef";
        assert_eq!(line_bounds(s, 4), (3, 5));
        assert_eq!(line_bounds(s, 0), (0, 2));
        assert_eq!(line_bounds(s, 8), (6, 8));
    }
}
