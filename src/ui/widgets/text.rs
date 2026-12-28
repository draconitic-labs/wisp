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
    max_lines: Option<usize>,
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
            max_lines: None,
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

    /// At most `n` lines at the available width; the last one shown ends
    /// in "…" when text is left over (Qt's `maximumLineCount` with
    /// `ElideRight`).
    pub fn max_lines(mut self, n: usize) -> Self {
        self.max_lines = Some(n.max(1));
        self
    }
    /// One line, cut with "…" where it would pass the available width.
    pub fn elide(mut self) -> Self {
        self.wrap = false;
        self.max_lines = Some(1);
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

/// `text` cut to `n` lines of at most `width`, the last ending in "…",
/// or `None` when it already fits. `laid` is its layout at `width` (one
/// line when it does not wrap).
fn elided(text: &str, laid: &TextLayout, n: usize, width: f32, mut measure: impl FnMut(&str) -> f32) -> Option<String> {
    let over_lines = laid.lines.len() > n;
    let over_width = laid.lines.len() <= 1 && laid.size.w > width + 0.5;
    if !over_lines && !over_width {
        return None;
    }
    // Lines before the last one shown stay as laid out.
    let start = if n > 1 { laid.lines.get(n - 1).map_or(0, |l| l.text.start) } else { 0 };
    let start = start.min(text.len());
    let (head, rest) = text.split_at(start);
    let line = rest.split('\n').next().unwrap_or("");
    // The longest prefix (at a character boundary) that fits with "…".
    let ends: Vec<usize> = line.char_indices().map(|(i, _)| i).skip(1).chain(std::iter::once(line.len())).collect();
    let mut fits = |end: usize| measure(&format!("{}…", line[..end].trim_end())) <= width;
    let (mut lo, mut hi) = (0usize, ends.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(ends[mid - 1]) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let kept = if lo == 0 { "" } else { line[..ends[lo - 1]].trim_end() };
    Some(format!("{head}{kept}…"))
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
        if let Some(n) = self.max_lines {
            if bc.max.w.is_finite() {
                if let Some(cut) = elided(&self.content, &self.laid, n, bc.max.w, |t| cx.fonts.measure(t, &style, None).w) {
                    self.laid = cx.fonts.layout(&cut, &style, box_w);
                }
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Fonts;

    #[test]
    fn elided_text_fits_its_lines_and_ends_in_an_ellipsis() {
        let mut fonts = Fonts::system();
        if !fonts.has_fonts() {
            return;
        }
        let style = Text::new("").style(14.0);
        let long = "Maximum CPU Temperature across every core and package sensor";
        // One line.
        let laid = fonts.layout(long, &style, None);
        let cut = elided(long, &laid, 1, 120.0, |t| fonts.measure(t, &style, None).w).expect("too wide");
        assert!(cut.ends_with('…') && cut.starts_with("Max"), "{cut}");
        assert!(fonts.measure(&cut, &style, None).w <= 120.0);
        assert_eq!(elided("CPU", &fonts.layout("CPU", &style, None), 1, 120.0, |t| fonts.measure(t, &style, None).w), None);
        // Two wrapped lines.
        let laid = fonts.layout(long, &style, Some(120.0));
        assert!(laid.lines.len() > 2);
        let cut = elided(long, &laid, 2, 120.0, |t| fonts.measure(t, &style, None).w).expect("too many lines");
        let relaid = fonts.layout(&cut, &style, Some(120.0));
        assert_eq!(relaid.lines.len(), 2, "{cut}");
        assert!(cut.ends_with('…'));
        // Lines after a newline count too.
        let text = "one\ntwo\nthree";
        let laid = fonts.layout(text, &style, Some(400.0));
        assert_eq!(elided(text, &laid, 2, 400.0, |t| fonts.measure(t, &style, None).w).as_deref(), Some("one\ntwo…"));
    }
}
