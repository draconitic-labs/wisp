//! Screen readers and other assistive technology on macOS: AppKit's
//! NSAccessibility protocol, serving the access tree the app sends (see
//! [`crate::ui::access`]).
//!
//! Each node is an element of a class of our own, a subclass of
//! `NSAccessibilityElement`, made when a client first needs it and kept
//! while its node lives. Its methods look the node up in the window's latest
//! tree, so an element whose node has gone reports nothing. The view stays
//! out of the tree, as a plain view does: it answers with the window's
//! top-level nodes, the focused node and the node at a point. AppKit calls
//! all of this on the main thread while the backend waits for events, so
//! what a client asks for (pressing a button, moving the caret) is queued
//! for the app with a wake-up. The first client to ask turns the bridge on;
//! the app's trees follow.
//!
//! Buttons, check boxes, switches and radio buttons are pressed, sliders
//! set and stepped, and text fields read and their selection moved. The
//! tree holds no glyph positions, so a range of text has its field's frame.
//! Replacing a field's text is not offered.

use super::objc::*;
use super::{SHARED, app, push, wake, with_win};
use crate::geom::{Point, Rect};
use crate::platform::{Handle, PlatformEvent};
use crate::ui::WidgetId;
use crate::ui::access::{Access, AccessAction, AccessNode, AccessTree, Role};
use std::collections::HashMap;
use std::ffi::{CStr, c_void};
use std::sync::OnceLock;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityGroupRole: Id;
    static NSAccessibilityStaticTextRole: Id;
    static NSAccessibilityButtonRole: Id;
    static NSAccessibilityCheckBoxRole: Id;
    static NSAccessibilityRadioButtonRole: Id;
    static NSAccessibilitySliderRole: Id;
    static NSAccessibilityProgressIndicatorRole: Id;
    static NSAccessibilityTextFieldRole: Id;
    static NSAccessibilityTextAreaRole: Id;
    static NSAccessibilityScrollAreaRole: Id;
    static NSAccessibilityListRole: Id;
    static NSAccessibilityImageRole: Id;
    static NSAccessibilitySplitterRole: Id;
    static NSAccessibilitySwitchSubrole: Id;
    static NSAccessibilitySecureTextFieldSubrole: Id;
    static NSAccessibilityFocusedUIElementChangedNotification: Id;
    static NSAccessibilityValueChangedNotification: Id;
    static NSAccessibilityTitleChangedNotification: Id;
    static NSAccessibilitySelectedTextChangedNotification: Id;
    static NSAccessibilityUIElementDestroyedNotification: Id;
    static NSAccessibilityLayoutChangedNotification: Id;
    fn NSAccessibilityUnignoredAncestor(element: Id) -> Id;
    fn NSAccessibilityRoleDescription(role: Id, subrole: Id) -> Id;
    fn NSAccessibilityPostNotification(element: Id, notification: Id);
}

// TEMPORARY diagnostics for CI (WISP_ACCESS_LOG=1); to be removed.
#[link(name = "objc")]
unsafe extern "C" {
    fn sel_getName(s: Sel) -> *const std::ffi::c_char;
}
fn log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WISP_ACCESS_LOG").is_some())
}
macro_rules! log {
    ($($t:tt)*) => {
        if log_on() {
            eprintln!($($t)*);
        }
    };
}
fn sel_name(s: Sel) -> String {
    // SAFETY: a live selector; its name is a static string.
    unsafe { CStr::from_ptr(sel_getName(s)).to_string_lossy().into_owned() }
}

/// What the backend keeps for all windows.
#[derive(Default)]
pub(super) struct State {
    /// A client has asked for elements.
    asked: bool,
    /// Every live element: its window's view and its node.
    elements: HashMap<usize, (usize, WidgetId)>,
}

/// What the backend keeps for one window.
#[derive(Default)]
pub(super) struct WinAccess {
    tree: Option<AccessTree>,
    /// The elements made so far, each owned (+1) until its node goes.
    elements: HashMap<WidgetId, Id>,
}

/// Assistive technology is about: the app should send its trees.
pub(super) fn active() -> bool {
    SHARED.with(|s| s.try_borrow().is_ok_and(|s| s.access.asked))
}

/// A client asked: the first time, the app is woken to send its trees.
fn asked() {
    let first = SHARED.with(|s| s.try_borrow_mut().is_ok_and(|mut s| !std::mem::replace(&mut s.access.asked, true)));
    if first {
        wake(app());
    }
}

/// `f` of an element's node, with its view, id and tree; `None` for an
/// element whose node is gone. `f` must not call into AppKit.
fn read<R>(el: Id, f: impl FnOnce(Id, WidgetId, &AccessTree, &AccessNode) -> R) -> Option<R> {
    SHARED.with(|s| {
        let s = s.try_borrow().ok()?;
        let &(view, id) = s.access.elements.get(&(el as usize))?;
        let t = s.wins.get(&view)?.access.tree.as_ref()?;
        Some(f(view as Id, id, t, t.nodes.get(&id)?))
    })
}

/// `f` of an element's node description.
fn node<R>(el: Id, f: impl FnOnce(&Access) -> R) -> Option<R> {
    read(el, |_, _, _, n| f(&n.access))
}

/// The element of node `id` of `view`'s window, made if need be; nil when
/// the window is gone.
fn element(view: Id, id: WidgetId) -> Id {
    if let Some(Some(e)) = with_win(view, |w, _| w.access.elements.get(&id).copied()) {
        return e;
    }
    // SAFETY: our class, whose `new` returns an object the window keeps.
    let e: Id = unsafe { send!(element_class(), c"new") };
    let kept = SHARED.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return false };
        let s = &mut *s;
        let Some(w) = s.wins.get_mut(&(view as usize)) else { return false };
        w.access.elements.insert(id, e);
        s.access.elements.insert(e as usize, (view as usize, id));
        true
    });
    if kept {
        e
    } else {
        // SAFETY: the object made above, which nothing else holds.
        unsafe { call!(e, c"release") };
        NIL
    }
}

/// An element made already, if any.
fn existing(view: Id, id: WidgetId) -> Option<Id> {
    with_win(view, |w, _| w.access.elements.get(&id).copied()).flatten()
}

/// An array of the elements of `ids`, autoreleased; nil for none.
fn elements(view: Id, ids: &[WidgetId]) -> Id {
    if ids.is_empty() {
        return NIL;
    }
    let v: Vec<Id> = ids.iter().map(|&id| element(view, id)).filter(|e| !e.is_null()).collect();
    ns_array(&v)
}

/// What the view stands under in the accessibility tree: its window.
fn above(view: Id) -> Id {
    // SAFETY: a live view.
    unsafe { NSAccessibilityUnignoredAncestor(view) }
}

/// A rectangle of the view (points from its top-left corner) on the screen.
fn screen_rect(view: Id, r: Rect) -> NSRect {
    // SAFETY: a live view in a window; nil converts to window coordinates.
    unsafe {
        let window: Id = send!(view, c"window");
        let r: NSRect = send!(view, c"convertRect:toView:", NSRect::new(r.x as f64, r.y as f64, r.w as f64, r.h as f64), NIL);
        if window.is_null() { r } else { send!(window, c"convertRectToScreen:", r) }
    }
}

/// Queue `a` on the element's node for the app.
fn act(el: Id, a: AccessAction) -> Bool {
    let Some((view, id)) = read(el, |v, id, _, _| (v, id)) else { return NO };
    push(view, PlatformEvent::Access(view as Handle, id, a));
    wake(app());
    YES
}

fn number(v: f64) -> Id {
    // SAFETY: a class method taking a double; autoreleased.
    unsafe { send!(class(c"NSNumber"), c"numberWithDouble:", v) }
}

fn integer(v: isize) -> Id {
    // SAFETY: a class method taking an NSInteger; autoreleased.
    unsafe { send!(class(c"NSNumber"), c"numberWithInteger:", v) }
}

fn yes_no(b: bool) -> Bool {
    if b { YES } else { NO }
}

// ---- The view ----

/// The view's methods, for `view_class`.
pub(super) fn view_methods(c: &mut ClassBuilder) {
    // SAFETY: each function takes the receiver, the selector and what AppKit
    // passes for its selector, and returns what it expects, as each type
    // encoding spells out.
    unsafe {
        c.method(c"accessibilityChildren", view_children as *const c_void, "@@:");
        c.method(c"accessibilityFocusedUIElement", view_focused as *const c_void, "@@:");
        c.method(c"accessibilityHitTest:", view_hit as *const c_void, &format!("@@:{POINT_ENC}"));
    }
}

extern "C" fn view_children(this: Id, _sel: Sel) -> Id {
    asked();
    let ids = with_win(this, |w, _| w.access.tree.as_ref().map(|t| t.children.clone())).flatten().unwrap_or_default();
    let a = elements(this, &ids);
    log!("access: view children: {} ids, array {:?}, count {}", ids.len(), a, array_items(a).len());
    a
}

extern "C" fn view_focused(this: Id, _sel: Sel) -> Id {
    asked();
    match with_win(this, |w, _| w.access.tree.as_ref().and_then(|t| t.focus.filter(|_| t.active))).flatten() {
        Some(id) => element(this, id),
        None => above(this),
    }
}

/// The deepest node at a point of the screen.
extern "C" fn view_hit(this: Id, _sel: Sel, p: NSPoint) -> Id {
    asked();
    // SAFETY: a live view; nil converts from window coordinates.
    let p: NSPoint = unsafe {
        let window: Id = send!(this, c"window");
        let p: NSPoint = if window.is_null() { p } else { send!(window, c"convertPointFromScreen:", p) };
        send!(this, c"convertPoint:fromView:", p, NIL)
    };
    let at = Point::new(p.x as f32, p.y as f32);
    match with_win(this, |w, _| w.access.tree.as_ref().and_then(|t| t.node_at(at))).flatten() {
        Some(id) => element(this, id),
        None => above(this),
    }
}

// ---- Elements ----

/// Selectors of text, offered by nodes with text only.
const TEXT_SELECTORS: [&CStr; 14] = [
    c"accessibilityNumberOfCharacters",
    c"accessibilitySelectedText",
    c"accessibilitySelectedTextRange",
    c"setAccessibilitySelectedTextRange:",
    c"accessibilityVisibleCharacterRange",
    c"accessibilityInsertionPointLineNumber",
    c"accessibilityStringForRange:",
    c"accessibilityAttributedStringForRange:",
    c"accessibilityRangeForLine:",
    c"accessibilityLineForIndex:",
    c"accessibilityRangeForIndex:",
    c"accessibilityFrameForRange:",
    c"accessibilityPlaceholderValue",
    c"accessibilitySelectedTextRanges",
];

fn element_class() -> Id {
    static CLASS: OnceLock<usize> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let Some(mut c) = ClassBuilder::new(c"WispAccessElement", c"NSAccessibilityElement") else { return class(c"WispAccessElement") as usize };
        let b = BOOL_ENC;
        let methods: [(&CStr, *const c_void, String); 34] = [
            (c"isAccessibilityElement", el_is_element as *const c_void, format!("{b}@:")),
            (c"accessibilityRole", el_role as *const c_void, "@@:".into()),
            (c"accessibilitySubrole", el_subrole as *const c_void, "@@:".into()),
            (c"accessibilityRoleDescription", el_role_description as *const c_void, "@@:".into()),
            (c"accessibilityLabel", el_label as *const c_void, "@@:".into()),
            (c"accessibilityHelp", el_help as *const c_void, "@@:".into()),
            (c"accessibilityPlaceholderValue", el_placeholder as *const c_void, "@@:".into()),
            (c"accessibilityValue", el_value as *const c_void, "@@:".into()),
            (c"setAccessibilityValue:", el_set_value as *const c_void, "v@:@".into()),
            (c"accessibilityMinValue", el_min as *const c_void, "@@:".into()),
            (c"accessibilityMaxValue", el_max as *const c_void, "@@:".into()),
            (c"accessibilityFrame", el_frame as *const c_void, format!("{RECT_ENC}@:")),
            (c"accessibilityParent", el_parent as *const c_void, "@@:".into()),
            (c"accessibilityChildren", el_children as *const c_void, "@@:".into()),
            (c"accessibilityWindow", el_window as *const c_void, "@@:".into()),
            (c"accessibilityTopLevelUIElement", el_window as *const c_void, "@@:".into()),
            (c"isAccessibilityFocused", el_focused as *const c_void, format!("{b}@:")),
            (c"setAccessibilityFocused:", el_set_focused as *const c_void, format!("v@:{b}")),
            (c"isAccessibilityEnabled", el_enabled as *const c_void, format!("{b}@:")),
            (c"accessibilityPerformPress", el_press as *const c_void, format!("{b}@:")),
            (c"accessibilityPerformIncrement", el_increment as *const c_void, format!("{b}@:")),
            (c"accessibilityPerformDecrement", el_decrement as *const c_void, format!("{b}@:")),
            (c"accessibilityNumberOfCharacters", el_characters as *const c_void, "q@:".into()),
            (c"accessibilitySelectedText", el_selected_text as *const c_void, "@@:".into()),
            (c"accessibilitySelectedTextRange", el_selected_range as *const c_void, format!("{RANGE_ENC}@:")),
            (c"setAccessibilitySelectedTextRange:", el_set_selected_range as *const c_void, format!("v@:{RANGE_ENC}")),
            (c"accessibilityVisibleCharacterRange", el_visible_range as *const c_void, format!("{RANGE_ENC}@:")),
            (c"accessibilityInsertionPointLineNumber", el_caret_line as *const c_void, "q@:".into()),
            (c"accessibilityStringForRange:", el_string_for_range as *const c_void, format!("@@:{RANGE_ENC}")),
            (c"accessibilityAttributedStringForRange:", el_attributed_for_range as *const c_void, format!("@@:{RANGE_ENC}")),
            (c"accessibilityRangeForLine:", el_range_for_line as *const c_void, format!("{RANGE_ENC}@:q")),
            (c"accessibilityLineForIndex:", el_line_for_index as *const c_void, "q@:q".into()),
            (c"accessibilityRangeForIndex:", el_range_for_index as *const c_void, format!("{RANGE_ENC}@:q")),
            (c"accessibilityFrameForRange:", el_frame_for_range as *const c_void, format!("{RECT_ENC}@:{RANGE_ENC}")),
        ];
        for (name, imp, types) in methods {
            // SAFETY: each function takes the receiver, the selector and
            // what AppKit passes for its selector, and returns what it
            // expects, as its type encoding spells out.
            unsafe { c.method(name, imp, &types) };
        }
        // SAFETY: as above.
        unsafe { c.method(c"isAccessibilitySelectorAllowed:", el_allowed as *const c_void, &format!("{b}@::")) };
        c.register() as usize
    }) as Id
}

extern "C" fn el_is_element(this: Id, _sel: Sel) -> Bool {
    let r = node(this, |a| format!("{:?} {:?}", a.role, a.name));
    log!("access: {this:?} isAccessibilityElement {r:?}");
    yes_no(r.is_some())
}

/// Which of its methods AppKit offers clients, by role: AppKit lists an
/// element's attributes and actions from the methods it has.
extern "C" fn el_allowed(this: Id, _sel: Sel, s: Sel) -> Bool {
    let Some((role, text, range, focusable)) = read(this, |_, _, _, n| (n.access.role, n.access.text.is_some(), n.access.value.is_some(), n.focusable)) else {
        log!("access: {this:?} allowed {} -> NO (no node)", sel_name(s));
        return NO;
    };
    let is = |name: &CStr| sel(name) == s;
    let ok = if is(c"accessibilityPerformPress") {
        matches!(role, Role::Button | Role::CheckBox | Role::Switch | Role::RadioButton)
    } else if is(c"accessibilityPerformIncrement") || is(c"accessibilityPerformDecrement") || is(c"setAccessibilityValue:") {
        role == Role::Slider && range
    } else if is(c"accessibilityMinValue") || is(c"accessibilityMaxValue") {
        range
    } else if is(c"setAccessibilityFocused:") {
        focusable
    } else if TEXT_SELECTORS.iter().any(|n| is(n)) {
        text
    } else {
        true
    };
    log!("access: {this:?} {role:?} allowed {} -> {ok}", sel_name(s));
    yes_no(ok)
}

fn role_of(a: &Access) -> Id {
    // SAFETY: AppKit's constant strings, read only.
    unsafe {
        match a.role {
            Role::None => NSAccessibilityGroupRole,
            Role::Label => NSAccessibilityStaticTextRole,
            Role::Button => NSAccessibilityButtonRole,
            Role::CheckBox | Role::Switch => NSAccessibilityCheckBoxRole,
            Role::RadioButton => NSAccessibilityRadioButtonRole,
            Role::Slider => NSAccessibilitySliderRole,
            Role::ProgressBar => NSAccessibilityProgressIndicatorRole,
            Role::TextInput if a.text.as_ref().is_some_and(|t| t.multiline) => NSAccessibilityTextAreaRole,
            Role::TextInput => NSAccessibilityTextFieldRole,
            Role::ScrollArea => NSAccessibilityScrollAreaRole,
            Role::List => NSAccessibilityListRole,
            Role::Image => NSAccessibilityImageRole,
            // As WebKit exposes a rule between parts of a page.
            Role::Separator => NSAccessibilitySplitterRole,
        }
    }
}

fn subrole_of(a: &Access) -> Id {
    // SAFETY: AppKit's constant strings, read only.
    unsafe {
        match a.role {
            Role::Switch => NSAccessibilitySwitchSubrole,
            Role::TextInput if a.text.as_ref().is_some_and(|t| t.password) => NSAccessibilitySecureTextFieldSubrole,
            _ => NIL,
        }
    }
}

extern "C" fn el_role(this: Id, _sel: Sel) -> Id {
    let r = node(this, role_of).unwrap_or(NIL);
    log!("access: {this:?} role {}", rust_string(r));
    r
}

extern "C" fn el_subrole(this: Id, _sel: Sel) -> Id {
    node(this, subrole_of).unwrap_or(NIL)
}

extern "C" fn el_role_description(this: Id, _sel: Sel) -> Id {
    match node(this, |a| (role_of(a), subrole_of(a))) {
        // SAFETY: a role and a subrole (or nil) of AppKit's.
        Some((role, subrole)) => unsafe { NSAccessibilityRoleDescription(role, subrole) },
        None => NIL,
    }
}

/// The name; a label's text is its value instead.
extern "C" fn el_label(this: Id, _sel: Sel) -> Id {
    match node(this, |a| (a.role != Role::Label && !a.name.is_empty()).then(|| a.name.clone())) {
        Some(Some(s)) => ns_string(&s),
        _ => NIL,
    }
}

extern "C" fn el_help(this: Id, _sel: Sel) -> Id {
    match node(this, |a| (!a.description.is_empty()).then(|| a.description.clone())) {
        Some(Some(s)) => ns_string(&s),
        _ => NIL,
    }
}

extern "C" fn el_placeholder(this: Id, _sel: Sel) -> Id {
    match node(this, |a| a.text.as_ref().map(|t| t.placeholder.clone()).filter(|p| !p.is_empty())) {
        Some(Some(s)) => ns_string(&s),
        _ => NIL,
    }
}

enum Value {
    Text(String),
    Int(isize),
    Number(f64),
}

fn value_of(a: &Access) -> Option<Value> {
    match a.role {
        Role::Label => Some(Value::Text(a.name.clone())),
        // On, off or mixed, as AppKit's check boxes report.
        Role::CheckBox | Role::Switch => Some(Value::Int(match a.checked {
            Some(false) => 0,
            Some(true) => 1,
            None => 2,
        })),
        Role::RadioButton => Some(Value::Int((a.checked == Some(true)) as isize)),
        Role::Slider | Role::ProgressBar => a.value.map(|r| Value::Number(r.value)),
        // Bullets for a password: the tree never holds one.
        Role::TextInput => a.text.as_ref().map(|t| Value::Text(t.text.clone())),
        _ => None,
    }
}

extern "C" fn el_value(this: Id, _sel: Sel) -> Id {
    match node(this, value_of).flatten() {
        Some(Value::Text(s)) => ns_string(&s),
        Some(Value::Int(i)) => integer(i),
        Some(Value::Number(v)) => number(v),
        None => NIL,
    }
}

/// The slider's range, when it can be set.
fn settable(this: Id) -> Option<crate::ui::access::Range> {
    node(this, |a| a.value.filter(|_| a.role == Role::Slider && !a.disabled)).flatten()
}

extern "C" fn el_set_value(this: Id, _sel: Sel, v: Id) {
    let Some(r) = settable(this) else { return };
    if is_kind(v, c"NSNumber") {
        // SAFETY: an NSNumber answers doubleValue.
        let v: f64 = unsafe { send!(v, c"doubleValue") };
        act(this, AccessAction::SetValue(v.clamp(r.min, r.max)));
    }
}

/// A step up or down: the slider's step, or a hundredth of a continuous
/// range, as on Windows.
fn nudge(this: Id, up: bool) -> Bool {
    let Some(r) = settable(this) else { return NO };
    let step = if r.step > 0.0 { r.step } else { (r.max - r.min) / 100.0 };
    act(this, AccessAction::SetValue((r.value + if up { step } else { -step }).clamp(r.min, r.max)))
}

extern "C" fn el_increment(this: Id, _sel: Sel) -> Bool {
    nudge(this, true)
}

extern "C" fn el_decrement(this: Id, _sel: Sel) -> Bool {
    nudge(this, false)
}

extern "C" fn el_min(this: Id, _sel: Sel) -> Id {
    node(this, |a| a.value).flatten().map_or(NIL, |r| number(r.min))
}

extern "C" fn el_max(this: Id, _sel: Sel) -> Id {
    node(this, |a| a.value).flatten().map_or(NIL, |r| number(r.max))
}

extern "C" fn el_frame(this: Id, _sel: Sel) -> NSRect {
    let r = match read(this, |v, _, _, n| (v, n.bounds)) {
        Some((view, b)) => screen_rect(view, b),
        None => NSRect::default(),
    };
    log!("access: {this:?} frame {r:?}");
    r
}

extern "C" fn el_parent(this: Id, _sel: Sel) -> Id {
    log!("access: {this:?} parent");
    match read(this, |v, _, _, n| (v, n.parent)) {
        Some((view, Some(p))) => element(view, p),
        Some((view, None)) => above(view),
        None => NIL,
    }
}

extern "C" fn el_children(this: Id, _sel: Sel) -> Id {
    match read(this, |v, _, _, n| (v, n.children.clone())) {
        Some((view, ids)) => elements(view, &ids),
        None => NIL,
    }
}

extern "C" fn el_window(this: Id, _sel: Sel) -> Id {
    match read(this, |v, _, _, _| v) {
        // SAFETY: a live view.
        Some(view) => unsafe { send!(view, c"window") },
        None => NIL,
    }
}

extern "C" fn el_focused(this: Id, _sel: Sel) -> Bool {
    yes_no(read(this, |_, id, t, _| t.active && t.focus == Some(id)) == Some(true))
}

extern "C" fn el_set_focused(this: Id, _sel: Sel, focus: Bool) {
    if focus != NO && read(this, |_, _, _, n| n.focusable) == Some(true) {
        act(this, AccessAction::Focus);
    }
}

extern "C" fn el_enabled(this: Id, _sel: Sel) -> Bool {
    yes_no(node(this, |a| !a.disabled) == Some(true))
}

extern "C" fn el_press(this: Id, _sel: Sel) -> Bool {
    if node(this, |a| matches!(a.role, Role::Button | Role::CheckBox | Role::Switch | Role::RadioButton) && !a.disabled) == Some(true) {
        act(this, AccessAction::Click)
    } else {
        NO
    }
}

// ---- Text ----

/// A node's text as characters, with its caret, anchor and line starts
/// (offsets in characters, as the tree gives them).
struct Text {
    chars: Vec<char>,
    caret: usize,
    anchor: usize,
    line_starts: Vec<usize>,
}

impl Text {
    /// UTF-16 code units (AppKit's unit) before character `c`.
    fn units(&self, c: usize) -> usize {
        self.chars[..c.min(self.chars.len())].iter().map(|ch| ch.len_utf16()).sum()
    }

    /// The character at UTF-16 offset `u` (the one it falls in).
    fn char_at(&self, u: usize) -> usize {
        let mut n = 0;
        for (i, ch) in self.chars.iter().enumerate() {
            n += ch.len_utf16();
            if n > u {
                return i;
            }
        }
        self.chars.len()
    }

    /// Characters `a..b` as an AppKit range.
    fn range(&self, a: usize, b: usize) -> NSRange {
        let (s, e) = (self.units(a), self.units(b));
        NSRange { location: s, length: e - s }
    }

    /// The characters of an AppKit range, within the text.
    fn chars_of(&self, r: NSRange) -> (usize, usize) {
        let a = self.char_at(r.location);
        (a, self.char_at(r.location.saturating_add(r.length)).max(a))
    }

    fn line_of(&self, c: usize) -> usize {
        self.line_starts.iter().filter(|&&s| s <= c).count()
    }

    /// The characters of line `l`.
    fn line(&self, l: usize) -> Option<(usize, usize)> {
        let start = if l == 0 { 0 } else { *self.line_starts.get(l - 1)? };
        Some((start, self.line_starts.get(l).copied().unwrap_or(self.chars.len())))
    }

    fn string(&self, a: usize, b: usize) -> String {
        self.chars[a.min(self.chars.len())..b.min(self.chars.len())].iter().collect()
    }
}

fn text(this: Id) -> Option<Text> {
    node(this, |a| {
        a.text.as_ref().map(|t| {
            let chars: Vec<char> = t.text.chars().collect();
            let n = chars.len();
            Text { chars, caret: t.caret.min(n), anchor: t.anchor.min(n), line_starts: t.line_starts.clone() }
        })
    })
    .flatten()
}

extern "C" fn el_characters(this: Id, _sel: Sel) -> isize {
    text(this).map_or(0, |t| t.units(t.chars.len()) as isize)
}

extern "C" fn el_selected_text(this: Id, _sel: Sel) -> Id {
    match text(this) {
        Some(t) => ns_string(&t.string(t.caret.min(t.anchor), t.caret.max(t.anchor))),
        None => NIL,
    }
}

extern "C" fn el_selected_range(this: Id, _sel: Sel) -> NSRange {
    text(this).map_or(NSRange::NONE, |t| t.range(t.caret.min(t.anchor), t.caret.max(t.anchor)))
}

extern "C" fn el_set_selected_range(this: Id, _sel: Sel, r: NSRange) {
    if let Some(t) = text(this) {
        let (anchor, caret) = t.chars_of(r);
        act(this, AccessAction::SetSelection { anchor, caret });
    }
}

extern "C" fn el_visible_range(this: Id, _sel: Sel) -> NSRange {
    text(this).map_or(NSRange::NONE, |t| t.range(0, t.chars.len()))
}

extern "C" fn el_caret_line(this: Id, _sel: Sel) -> isize {
    text(this).map_or(0, |t| t.line_of(t.caret) as isize)
}

extern "C" fn el_string_for_range(this: Id, _sel: Sel, r: NSRange) -> Id {
    match text(this) {
        Some(t) => {
            let (a, b) = t.chars_of(r);
            ns_string(&t.string(a, b))
        }
        None => NIL,
    }
}

extern "C" fn el_attributed_for_range(this: Id, cmd: Sel, r: NSRange) -> Id {
    let s = el_string_for_range(this, cmd, r);
    if s.is_null() {
        return NIL;
    }
    // SAFETY: an NSAttributedString made from a live string; autoreleased.
    unsafe {
        let a: Id = send!(class(c"NSAttributedString"), c"alloc");
        let a: Id = send!(a, c"initWithString:", s);
        send!(a, c"autorelease")
    }
}

extern "C" fn el_range_for_line(this: Id, _sel: Sel, line: isize) -> NSRange {
    let Some(t) = text(this) else { return NSRange::NONE };
    match usize::try_from(line).ok().and_then(|l| t.line(l)) {
        Some((a, b)) => t.range(a, b),
        None => NSRange::NONE,
    }
}

extern "C" fn el_line_for_index(this: Id, _sel: Sel, index: isize) -> isize {
    text(this).map_or(0, |t| t.line_of(t.char_at(index.max(0) as usize)) as isize)
}

/// The character at a UTF-16 offset, as a range (two units for a character
/// beyond the Basic Multilingual Plane).
extern "C" fn el_range_for_index(this: Id, _sel: Sel, index: isize) -> NSRange {
    let Some(t) = text(this) else { return NSRange::NONE };
    let c = t.char_at(index.max(0) as usize);
    t.range(c, (c + 1).min(t.chars.len()))
}

/// The tree has no glyph positions: the field's frame.
extern "C" fn el_frame_for_range(this: Id, cmd: Sel, _r: NSRange) -> NSRect {
    el_frame(this, cmd)
}

// ---- Changes ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Note {
    /// Children changed: of a node, or of the window.
    Layout(Option<WidgetId>),
    Title(WidgetId),
    Value(WidgetId),
    Selection(WidgetId),
    Focus(WidgetId),
}

/// What clients should hear between two trees of a window.
fn diff(old: &AccessTree, new: &AccessTree) -> Vec<Note> {
    let mut out = Vec::new();
    if old.children != new.children {
        out.push(Note::Layout(None));
    }
    let mut ids: Vec<&WidgetId> = new.nodes.keys().collect();
    ids.sort();
    for &id in ids {
        let n = &new.nodes[&id];
        let Some(o) = old.nodes.get(&id) else { continue };
        let (oa, na) = (&o.access, &n.access);
        if oa.name != na.name {
            // A label's name is its value.
            out.push(if na.role == Role::Label { Note::Value(id) } else { Note::Title(id) });
        }
        let text = |a: &Access| a.text.as_ref().map(|t| t.text.clone());
        if oa.checked != na.checked || oa.value.map(|r| r.value) != na.value.map(|r| r.value) || text(oa) != text(na) {
            out.push(Note::Value(id));
        }
        let sel = |a: &Access| a.text.as_ref().map(|t| (t.caret, t.anchor));
        if sel(oa) != sel(na) {
            out.push(Note::Selection(id));
        }
        if o.children != n.children {
            out.push(Note::Layout(Some(id)));
        }
    }
    // Focus last, after the content it lands in.
    let now = new.focus.filter(|_| new.active);
    if now != old.focus.filter(|_| old.active) {
        if let Some(f) = now {
            out.push(Note::Focus(f));
        }
    }
    out
}

/// Take window `view`'s new tree and tell clients what changed.
pub(super) fn update(view: Id, tree: AccessTree) {
    log!("access: update with {} nodes, {} top-level", tree.nodes.len(), tree.children.len());
    let Some((notes, gone)) = with_win(view, |w, _| {
        let old = w.access.tree.take().unwrap_or_default();
        let notes = diff(&old, &tree);
        let gone: Vec<(WidgetId, Id)> = w.access.elements.iter().filter(|(id, _)| !tree.nodes.contains_key(id)).map(|(&id, &e)| (id, e)).collect();
        for (id, _) in &gone {
            w.access.elements.remove(id);
        }
        w.access.tree = Some(tree);
        (notes, gone)
    }) else {
        return;
    };
    forget(&gone.iter().map(|&(_, e)| e).collect::<Vec<_>>());
    let _pool = Pool::new();
    for n in notes {
        // SAFETY: AppKit's constant strings, read only.
        let (el, what) = unsafe {
            match n {
                Note::Layout(None) => (Some(above(view)), NSAccessibilityLayoutChangedNotification),
                Note::Layout(Some(id)) => (existing(view, id), NSAccessibilityLayoutChangedNotification),
                Note::Title(id) => (existing(view, id), NSAccessibilityTitleChangedNotification),
                Note::Value(id) => (existing(view, id), NSAccessibilityValueChangedNotification),
                Note::Selection(id) => (existing(view, id), NSAccessibilitySelectedTextChangedNotification),
                Note::Focus(id) => (Some(element(view, id)), NSAccessibilityFocusedUIElementChangedNotification),
            }
        };
        // Clients have not seen an element not made yet.
        if let Some(el) = el.filter(|e| !e.is_null()) {
            // SAFETY: a live element (or window) and a notification name.
            unsafe { NSAccessibilityPostNotification(el, what) };
        }
    }
}

/// Elements whose nodes are gone: clients are told, and they are released.
fn forget(gone: &[Id]) {
    if gone.is_empty() {
        return;
    }
    SHARED.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            for e in gone {
                s.access.elements.remove(&(*e as usize));
            }
        }
    });
    let _pool = Pool::new();
    for &e in gone {
        // SAFETY: elements the window owned (+1), released once; AppKit's
        // constant string.
        unsafe {
            NSAccessibilityPostNotification(e, NSAccessibilityUIElementDestroyedNotification);
            call!(e, c"release");
        }
    }
}

/// A window is being destroyed: its elements go.
pub(super) fn destroyed(w: WinAccess) {
    forget(&w.elements.into_values().collect::<Vec<_>>());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::access::{Range, TextState};

    fn tree(nodes: Vec<(WidgetId, Access)>, focus: Option<WidgetId>) -> AccessTree {
        let children = nodes.iter().map(|n| n.0).collect();
        let nodes = nodes.into_iter().map(|(id, access)| (id, AccessNode { access, parent: None, children: vec![], bounds: Rect::new(0.0, 0.0, 10.0, 10.0), focusable: true })).collect();
        AccessTree { title: "T".into(), active: true, focus, children, nodes, ..Default::default() }
    }

    #[test]
    fn changes_become_notifications() {
        let field = |text: &str, caret| Access { text: Some(TextState { text: text.into(), caret, anchor: caret, ..Default::default() }), ..Access::new(Role::TextInput) };
        let slider = |v| Access { value: Some(Range { value: v, min: 0.0, max: 10.0, step: 1.0 }), ..Access::new(Role::Slider) };
        let old = tree(vec![(1, Access::new(Role::Button).name("Add (0)")), (2, slider(1.0)), (3, field("ab", 2)), (4, Access::new(Role::Label).name("x"))], None);
        let new = tree(vec![(1, Access::new(Role::Button).name("Add (1)")), (2, slider(2.0)), (3, field("ab", 1)), (4, Access::new(Role::Label).name("y"))], Some(3));
        assert_eq!(diff(&old, &new), vec![Note::Title(1), Note::Value(2), Note::Selection(3), Note::Value(4), Note::Focus(3)]);
        let fewer = tree(vec![(1, Access::new(Role::Button).name("Add (1)"))], Some(3));
        assert_eq!(diff(&new, &fewer)[0], Note::Layout(None));
        assert!(diff(&new, &new).is_empty());
    }

    #[test]
    fn text_offsets_are_utf16_units() {
        let t = Text { chars: "a😀b\ncd".chars().collect(), caret: 2, anchor: 1, line_starts: vec![4] };
        assert_eq!(t.units(2), 3);
        assert_eq!(t.range(1, 2), NSRange { location: 1, length: 2 });
        assert_eq!(t.char_at(1), 1);
        assert_eq!(t.char_at(2), 1, "inside the surrogate pair");
        assert_eq!(t.char_at(3), 2);
        assert_eq!(t.chars_of(NSRange { location: 1, length: 3 }), (1, 3));
        assert_eq!(t.string(1, 3), "😀b");
        assert_eq!((t.line_of(3), t.line_of(4)), (0, 1));
        assert_eq!(t.line(1), Some((4, 6)));
        assert_eq!(t.line(2), None);
        assert_eq!(t.char_at(99), 6);
    }
}
