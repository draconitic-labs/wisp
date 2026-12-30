//! Built-in widgets and the short constructor functions apps use.

pub mod chrome;
pub mod controls;
pub mod drag;
pub mod icon;
pub mod layout;
pub mod media;
pub mod scroll;
pub mod text;
pub mod text_input;

use crate::image::Image;
use crate::ui::{Element, Length, Widget};
use std::borrow::Cow;

pub(crate) use chrome::frame_size;
pub use chrome::{DragArea, WindowControls, title_bar};
pub use controls::{Button, Progress, Slider, Spinner, Toggle, Variant};
pub use drag::{DragSource, DropTarget};
pub use icon::{Icon, IconKind};
pub use layout::{Align, Axis, Container, Divider, Flex, Justify, Spacer, Stack};
pub use media::{Canvas, Fit, ImageView};
pub use scroll::{Scroll, VirtualList};
pub use text::{Text, TextTone};
pub use text_input::TextInput;

/// Layout helpers available on every widget, so builders chain naturally:
/// `text_input(&v).on_input(Msg::Edit).fill_width()`.
pub trait ElementExt<M>: Sized {
    fn el(self) -> Element<M>;
    fn width(self, l: impl Into<Length>) -> Element<M> {
        self.el().width(l)
    }
    fn height(self, l: impl Into<Length>) -> Element<M> {
        self.el().height(l)
    }
    fn fill(self) -> Element<M> {
        self.el().fill()
    }
    fn fill_width(self) -> Element<M> {
        self.el().fill_width()
    }
    fn fill_height(self) -> Element<M> {
        self.el().fill_height()
    }
    fn size_px(self, w: f32, h: f32) -> Element<M> {
        self.el().size_px(w, h)
    }
    fn key(self, k: impl std::hash::Hash) -> Element<M> {
        self.el().key(k)
    }
    fn access_label(self, name: impl Into<String>) -> Element<M> {
        self.el().access_label(name)
    }
    fn tooltip(self, tip: impl Into<crate::ui::Tooltip>) -> Element<M> {
        self.el().tooltip(tip)
    }
}

impl<M, W: Widget<M> + 'static> ElementExt<M> for W {
    fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> From<&'static str> for Element<M> {
    fn from(s: &'static str) -> Self {
        Element::new(Text::new(s))
    }
}

impl<M> From<String> for Element<M> {
    fn from(s: String) -> Self {
        Element::new(Text::new(s))
    }
}

pub fn text(s: impl Into<Cow<'static, str>>) -> Text {
    Text::new(s)
}

/// A heading-sized bold text.
pub fn heading(s: impl Into<Cow<'static, str>>) -> Text {
    Text::new(s).size(20.0).bold()
}

pub fn column<M>(children: Vec<Element<M>>) -> Flex<M> {
    Flex::new(Axis::Vertical, children)
}

pub fn row<M>(children: Vec<Element<M>>) -> Flex<M> {
    Flex::new(Axis::Horizontal, children).align(Align::Center)
}

pub fn stack<M>(children: Vec<Element<M>>) -> Stack<M> {
    Stack::new(children)
}

pub fn container<M>(child: impl Into<Element<M>>) -> Container<M> {
    Container::new(Some(child.into()))
}

/// An empty box (for backgrounds and separators).
pub fn boxed<M>() -> Container<M> {
    Container::new(None)
}

/// Space that grows to push siblings apart in a row or column.
pub fn spacer<M: 'static>() -> Element<M> {
    Element::new(Spacer::new(0.0, 0.0)).fill()
}

/// Fixed empty space.
pub fn gap<M: 'static>(px: f32) -> Element<M> {
    Element::new(Spacer::new(px, px))
}

pub fn hdivider() -> Divider {
    Divider::new(Axis::Horizontal)
}

pub fn vdivider() -> Divider {
    Divider::new(Axis::Vertical)
}

/// A button. The content is usually a string: `button("Save")`.
pub fn button<M: Clone + 'static>(content: impl Into<Element<M>>) -> Button<M> {
    Button::new(content.into())
}

/// A square icon-only button.
pub fn icon_button<M: Clone + 'static>(kind: IconKind) -> Button<M> {
    Button::new(Element::new(Icon::new(kind))).ghost().padding(6.0)
}

pub fn checkbox<M>(checked: bool, label: impl Into<String>) -> Toggle<M> {
    Toggle::checkbox(checked, label)
}

pub fn switch<M>(on: bool, label: impl Into<String>) -> Toggle<M> {
    Toggle::switch(on, label)
}

pub fn radio<M>(selected: bool, label: impl Into<String>) -> Toggle<M> {
    Toggle::radio(selected, label)
}

pub fn slider<M>(min: f32, max: f32, value: f32) -> Slider<M> {
    Slider::new(min, max, value)
}

pub fn progress(value: f32) -> Progress {
    Progress::new(value)
}

pub fn text_input<M>(value: impl Into<String>) -> TextInput<M> {
    TextInput::new(value)
}

pub fn scroll<M>(child: impl Into<Element<M>>) -> Scroll<M> {
    Scroll::new(child.into())
}

pub fn virtual_list<M>(len: usize, row_height: f32, build: impl Fn(usize) -> Element<M> + 'static) -> VirtualList<M> {
    VirtualList::new(len, row_height, build)
}

pub fn image(img: &Image) -> ImageView {
    ImageView::new(img.clone())
}

pub fn icon(kind: IconKind) -> Icon {
    Icon::new(kind)
}

pub fn canvas(draw: impl Fn(&mut crate::ui::PaintCx, crate::geom::Size) + 'static) -> Canvas {
    Canvas::new(draw)
}

/// A place to drop files or text: `drop_target(content).on_drop(Msg::Dropped)`.
pub fn drop_target<M>(child: impl Into<Element<M>>) -> DropTarget<M> {
    DropTarget::new(child.into())
}

/// Content that can be dragged out, carrying `data`.
pub fn drag_source<M>(data: crate::event::DragData, child: impl Into<Element<M>>) -> DragSource<M> {
    DragSource::new(data, child.into())
}

/// Build a `Vec<Element<M>>` from mixed widgets: `children![text("a"), button("b")]`.
#[macro_export]
macro_rules! children {
    ($($e:expr),* $(,)?) => { vec![$($crate::ui::Element::from($e)),*] };
}

/// A vertical flex container: `col![a, b, c].gap(8.0)`. (Not `column!`,
/// which is a std macro.)
#[macro_export]
macro_rules! col {
    ($($e:expr),* $(,)?) => { $crate::ui::widgets::column(vec![$($crate::ui::Element::from($e)),*]) };
}

/// A horizontal flex container (children centered vertically).
#[macro_export]
macro_rules! row {
    ($($e:expr),* $(,)?) => { $crate::ui::widgets::row(vec![$($crate::ui::Element::from($e)),*]) };
}

/// Layers drawn on top of each other.
#[macro_export]
macro_rules! stack {
    ($($e:expr),* $(,)?) => { $crate::ui::widgets::stack(vec![$($crate::ui::Element::from($e)),*]) };
}
