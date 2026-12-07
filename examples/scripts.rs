//! Text in several scripts and directions, drawn offscreen to a PNG: shaping,
//! bidirectional reordering, font fallback, colour emoji, wrapping and
//! selection.
//! `cargo run --example scripts -- out.png`

use wisp::render::{DisplayList, Painter, Pixmap, Renderer};
use wisp::text::{Fonts, TextAlign, TextStyle};
use wisp::{Color, IRect, Point, Radii};

const SAMPLES: &[&str] = &[
    "Latin with ligatures and kerning: office, AVATAR, Ty",
    "العربية: بِسْمِ ٱللَّٰهِ ٱلرَّحْمَٰنِ ٱلرَّحِيمِ",
    "עברית: שָׁלוֹם עוֹלָם, with 123 inside",
    "हिन्दी: नमस्ते दुनिया, क्षत्रिय, र्कि",
    "বাংলা: আমার সোনার বাংলা",
    "தமிழ்: வணக்கம் உலகம்",
    "ไทย: สวัสดีครับ น้ำ",
    "ಕನ್ನಡ: ನಮಸ್ಕಾರ",
    "中文 日本語 한국어",
    "Emoji: 😀 👍🏽 👨‍👩‍👧 🇯🇵 #️⃣ ❤️ ☺︎ 🦀🌈🎉",
];

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "scripts.png".into());
    let scale = 2.0;
    let (w, h) = (560, 600);
    let mut fonts = Fonts::system();
    let mut list = DisplayList::default();
    let mut p = Painter::new(&mut list, scale, IRect::new(0, 0, (w as f32 * scale) as i32, (h as f32 * scale) as i32));
    let style = TextStyle { size: 18.0, ..Default::default() };
    let ink = Color::hex(0x0f172a);
    let mut y = 16.0;
    for s in SAMPLES {
        let l = fonts.layout(s, &style, None);
        p.text(&l, Point::new(20.0, y), ink);
        y += l.size.h + 4.0;
    }
    // A right-to-left paragraph wrapped in a box, with a selection that
    // spans a change of direction.
    let para = "هذا نص عربي طويل يلتف داخل صندوق ضيق، مع كلمة English في الوسط.";
    let boxed = TextStyle { size: 16.0, align: TextAlign::Start, ..Default::default() };
    let l = fonts.layout(para, &boxed, Some(300.0));
    let origin = Point::new(20.0, y + 10.0);
    p.border(wisp::Rect::new(origin.x - 4.0, origin.y - 4.0, 308.0, l.size.h + 8.0), Radii::all(4.0), 1.0, Color::hex(0xcbd5e1));
    let from = para.find("عربي").unwrap();
    let to = para.find("English").unwrap() + 3;
    for r in l.selection_rects(from, to) {
        p.fill(r.translate(origin), Radii::all(2.0), Color::rgba(99, 102, 241, 70));
    }
    p.text(&l, origin, ink);

    let mut pix = Pixmap::new((w as f32 * scale) as i32, (h as f32 * scale) as i32);
    let full = IRect::new(0, 0, pix.width, pix.height);
    Renderer::default().render(&list, &mut pix.target(), &[full], &fonts, Color::WHITE);
    std::fs::write(&out, pix.to_png()).expect("write png");
}
