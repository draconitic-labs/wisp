//! Visual theme shared by built-in widgets.

use crate::color::Color;

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// Window background.
    pub background: Color,
    /// Cards, inputs, raised surfaces.
    pub surface: Color,
    /// Subtle fills: hover backgrounds, tracks, secondary buttons.
    pub muted: Color,
    pub border: Color,
    pub text: Color,
    pub text_muted: Color,
    pub primary: Color,
    pub on_primary: Color,
    pub danger: Color,
    pub on_danger: Color,
    pub success: Color,
    pub focus: Color,
    pub selection: Color,
    pub radius: f32,
    pub font_size: f32,
    pub spacing: f32,
}

impl Theme {
    pub fn light() -> Theme {
        Theme {
            dark: false,
            background: Color::hex(0xf6f7f9),
            surface: Color::WHITE,
            muted: Color::hex(0xeceef2),
            border: Color::hex(0xd5d9e0),
            text: Color::hex(0x161a22),
            text_muted: Color::hex(0x5d6675),
            primary: Color::hex(0x2f6fed),
            on_primary: Color::WHITE,
            danger: Color::hex(0xd93636),
            on_danger: Color::WHITE,
            success: Color::hex(0x1f9d55),
            focus: Color::hex(0x2f6fed).with_alpha(0.45),
            selection: Color::hex(0x2f6fed).with_alpha(0.25),
            radius: 6.0,
            font_size: 14.0,
            spacing: 8.0,
        }
    }

    pub fn dark() -> Theme {
        Theme {
            dark: true,
            background: Color::hex(0x15171c),
            surface: Color::hex(0x1e2128),
            muted: Color::hex(0x2a2e37),
            border: Color::hex(0x3a3f4a),
            text: Color::hex(0xe8eaef),
            text_muted: Color::hex(0x9aa2b1),
            primary: Color::hex(0x5b8cff),
            on_primary: Color::hex(0x0b0d12),
            danger: Color::hex(0xff6161),
            on_danger: Color::hex(0x0b0d12),
            success: Color::hex(0x43c47a),
            focus: Color::hex(0x5b8cff).with_alpha(0.55),
            selection: Color::hex(0x5b8cff).with_alpha(0.35),
            radius: 6.0,
            font_size: 14.0,
            spacing: 8.0,
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme::light()
    }
}
