//! Compares wisp's text rendering with FreeType's and measures it.
//!
//! `text_probe points FONT PX ID...` prints the hinted points of glyphs
//! (`i x y` in 26.6 pixels), as `ftref FONT PX outline light ID` does.
//! `text_probe render FONT PX gray|rgb|bgr[-gamma] none|light FG BG W H X BASELINE
//! OUT.png TEXT` draws a line of text and prints its glyph positions (`id x
//! y` in pixels) for `ftref` to draw the same glyphs at the same places.
//! `text_probe ids FONT TEXT` prints the glyphs of the characters.
//! `text_probe bench FONT PX` times rasterizing the printable ASCII glyphs
//! and drawing them again from the cache.

use wisp::render::{DisplayList, Painter, Pixmap, Renderer};
use wisp::text::{Font, Fonts, LcdFilter, Subpixel, TextRender, TextStyle};
use wisp::{Color, IRect, Point};

fn load(path: &str) -> Font {
    Font::from_bytes(std::fs::read(path).expect("read font"), 0).expect("parse font")
}

fn fonts_with(path: &str, render: TextRender) -> Fonts {
    let mut fonts = Fonts::empty();
    let fam = fonts.add_family(load(path), None);
    fonts.set_default(fam);
    fonts.set_render(render);
    fonts
}

fn render_of(mode: &str, hint: &str) -> TextRender {
    let subpixel = match mode.trim_end_matches("-gamma") {
        "rgb" => Subpixel::Rgb,
        "bgr" => Subpixel::Bgr,
        _ => Subpixel::None,
    };
    TextRender { antialias: true, hinting: hint == "light", subpixel, lcd_filter: LcdFilter::Default, gamma: mode.ends_with("-gamma") }
}

fn color(hex: &str) -> Color {
    Color::hex(u32::from_str_radix(hex.trim_start_matches('#'), 16).expect("hex colour"))
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("points") => {
            let font = load(&a[1]);
            let px: f32 = a[2].parse().expect("px");
            for id in &a[3..] {
                let id: u16 = id.parse().expect("glyph id");
                println!("g {id}");
                match font.hinted_points(id, px) {
                    Some(pts) => pts.iter().enumerate().for_each(|(i, (x, y))| println!("{i} {x} {y}")),
                    None => println!("unhinted"),
                }
            }
        }
        Some("ids") => {
            let font = load(&a[1]);
            let ids: Vec<String> = a[2].chars().filter_map(|c| font.glyph_index(c)).map(|g| g.to_string()).collect();
            println!("{}", ids.join(" "));
        }
        Some("render") => {
            let [_, font, px, mode, hint, fg, bg, w, h, x, baseline, out, text] = &a[..] else {
                panic!("usage: render FONT PX MODE HINT FG BG W H X BASELINE OUT TEXT");
            };
            let px: f32 = px.parse().expect("px");
            let (w, h): (i32, i32) = (w.parse().expect("w"), h.parse().expect("h"));
            let (x, baseline): (f32, f32) = (x.parse().expect("x"), baseline.parse().expect("baseline"));
            let mut fonts = fonts_with(font, render_of(mode, hint));
            let layout = fonts.layout(text, &TextStyle { size: px, ..Default::default() }, None);
            let top = baseline - layout.lines[0].baseline;
            let mut list = DisplayList::default();
            let mut p = Painter::new(&mut list, 1.0, IRect::new(0, 0, w, h));
            p.text(&layout, Point::new(x, top), color(fg));
            for g in layout.glyphs.iter().filter(|g| !g.space) {
                println!("{} {} {}", g.id, x + g.x + g.offset.x, (top + layout.lines[0].baseline + g.offset.y).round());
            }
            let mut pix = Pixmap::new(w, h);
            Renderer::default().render(&list, &mut pix.target(), &[IRect::new(0, 0, w, h)], &fonts, color(bg));
            std::fs::write(out, pix.to_png()).expect("write png");
        }
        Some("bench") => {
            let px: f32 = a[2].parse().expect("px");
            let text: String = (0x21u8..0x7f).map(char::from).collect();
            for (name, render) in [("gray unhinted", render_of("gray", "none")), ("gray hinted", render_of("gray", "light")), ("rgb hinted", render_of("rgb", "light"))] {
                let mut fonts = fonts_with(&a[1], render);
                let layout = fonts.layout(&text, &TextStyle { size: px, ..Default::default() }, None);
                let n = layout.glyphs.len();
                let runs = 20;
                let t0 = std::time::Instant::now();
                let mut bytes = 0;
                for _ in 0..runs {
                    let mut r = Renderer::default();
                    for sub in 0..4u8 {
                        for g in &layout.glyphs {
                            let img = r.glyphs.get(&fonts, g.face, g.id, px, sub, false, Color::WHITE);
                            bytes += img.mask.len() + img.lcd.len() * 4;
                        }
                    }
                }
                let per = t0.elapsed().as_secs_f64() * 1e6 / (runs * n * 4) as f64;
                println!("{name}: {per:.1} us per glyph image, {} bytes per glyph image", bytes / (runs * n * 4));
                // Drawing the line again with the glyphs cached: the blending.
                let (w, h) = (1200, 24);
                let mut list = DisplayList::default();
                Painter::new(&mut list, 1.0, IRect::new(0, 0, w, h)).text(&layout, Point::new(2.0, 2.0), Color::WHITE);
                let mut pix = Pixmap::new(w, h);
                let mut r = Renderer::default();
                r.render(&list, &mut pix.target(), &[IRect::new(0, 0, w, h)], &fonts, color("292c30"));
                let t0 = std::time::Instant::now();
                for _ in 0..runs * 10 {
                    r.render(&list, &mut pix.target(), &[IRect::new(0, 0, w, h)], &fonts, color("292c30"));
                }
                let per = t0.elapsed().as_secs_f64() * 1e6 / (runs * 10 * n) as f64;
                println!("{name}: {per:.2} us per cached glyph drawn (with clearing {w}x{h})");
            }
        }
        _ => eprintln!("usage: text_probe points|render|bench ..."),
    }
}
