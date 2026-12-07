//! Static text.

use crate::color::Color;
use crate::geom::{Point, Size};
use crate::text::{FamilyId, TextAlign, TextLayout, TextStyle, Weight};
use crate::ui::access::{Access, Role};
use crate::ui::{AccessCx, Constraints, LayoutCx, PaintCx, Widget};
use std::borrow::Cow;

/// Which theme color a text uses when none is set explicitly. Without a
/// tone, text inherits the foreground of its parent (a button's label color).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTone {
    Normal,
    Muted,
    Primary,
    Danger,
    OnPrimary,
}

pub struct Text {
    content: Cow<'static, str>,
    size: Option<f32>,
    weight: Weight,
    family: FamilyId,
    align: TextAlign,
    line_height: f32,
    color: Option<Color>,
    tone: Option<TextTone>,
    wrap: bool,
    laid: TextLayout,
}

impl Text {
    pub fn new(s: impl Into<Cow<'static, str>>) -> Self {
        Text {
            content: s.into(),
            size: None,
            weight: Weight::Regular,
            family: FamilyId::SANS,
            align: TextAlign::Start,
            line_height: 1.3,
            color: None,
            tone: None,
            wrap: true,
            laid: TextLayout::default(),
        }
    }
    /// The text shown.
    pub fn content(&self) -> &str {
        &self.content
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = Some(s);
        self
    }
    pub fn weight(mut self, w: Weight) -> Self {
        self.weight = w;
        self
    }
    pub fn bold(self) -> Self {
        self.weight(Weight::Bold)
    }
    pub fn semibold(self) -> Self {
        self.weight(Weight::SemiBold)
    }
    pub fn mono(mut self) -> Self {
        self.family = FamilyId::MONO;
        self
    }
    pub fn family(mut self, f: FamilyId) -> Self {
        self.family = f;
        self
    }
    pub fn color(mut self, c: Color) -> Self {
        self.color = Some(c);
        self
    }
    pub fn tone(mut self, t: TextTone) -> Self {
        self.tone = Some(t);
        self
    }
    pub fn muted(self) -> Self {
        self.tone(TextTone::Muted)
    }
    pub fn align(mut self, a: TextAlign) -> Self {
        self.align = a;
        self
    }
    pub fn line_height(mut self, f: f32) -> Self {
        self.line_height = f;
        self
    }
    /// Keep on one line instead of wrapping at the available width.
    pub fn no_wrap(mut self) -> Self {
        self.wrap = false;
        self
    }

    /// Size computed by the last layout.
    pub fn laid_size(&self) -> Size {
        self.laid.size
    }

    pub(crate) fn style(&self, default_size: f32) -> TextStyle {
        TextStyle { family: self.family, size: self.size.unwrap_or(default_size), weight: self.weight, line_height: self.line_height, align: self.align }
    }
}

pub(crate) fn tone_color(theme: &crate::ui::Theme, tone: TextTone) -> Color {
    match tone {
        TextTone::Normal => theme.text,
        TextTone::Muted => theme.text_muted,
        TextTone::Primary => theme.primary,
        TextTone::Danger => theme.danger,
        TextTone::OnPrimary => theme.on_primary,
    }
}

impl<M> Widget<M> for Text {
    fn access(&self, _cx: &AccessCx) -> Access {
        Access::new(Role::Label).name(self.content.to_string())
    }
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let style = self.style(cx.theme.font_size);
        let max_w = if self.wrap && bc.max.w.is_finite() { Some(bc.max.w) } else { None };
        // Alignment needs a box width; use the tight width when given.
        let box_w = if self.align != TextAlign::Start && bc.min.w > 0.0 { Some(bc.min.w.max(max_w.unwrap_or(0.0))) } else { max_w };
        self.laid = cx.fonts.layout(&self.content, &style, box_w);
        let mut s = self.laid.size;
        if self.align != TextAlign::Start {
            if let Some(w) = box_w {
                s.w = w;
            }
        }
        bc.constrain(s)
    }
    fn paint(&self, cx: &mut PaintCx, _size: Size) {
        let c = match (self.color, self.tone) {
            (Some(c), _) => c,
            (None, Some(t)) => tone_color(cx.theme, t),
            (None, None) => cx.fg.unwrap_or(cx.theme.text),
        };
        cx.painter.text(&self.laid, Point::ZERO, c);
    }
}
