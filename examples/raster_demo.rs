//! Draws primitives straight into an offscreen pixmap and writes a PNG.
//! `cargo run --example raster_demo -- out.png`

use std::rc::Rc;
use wisp::render::path::{LineCap, Path};
use wisp::render::raster::Paint;
use wisp::render::{DisplayList, Painter, Pixmap, Renderer};
use wisp::text::{Fonts, TextStyle, Weight};
use wisp::{Color, IRect, Point, Radii, Rect};

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "raster_demo.png".into());
    let scale = 2.0;
    let (w, h) = (480, 300);
    let mut fonts = Fonts::system();
    let mut list = DisplayList::default();
    let mut p = Painter::new(&mut list, scale, IRect::new(0, 0, (w as f32 * scale) as i32, (h as f32 * scale) as i32));

    p.shadow(Rect::new(20.0, 20.0, 200.0, 120.0), 12.0, Point::new(0.0, 6.0), 18.0, Color::rgba(0, 0, 0, 90));
    p.fill(Rect::new(20.0, 20.0, 200.0, 120.0), Radii::all(12.0), Color::WHITE);
    p.border(Rect::new(20.0, 20.0, 200.0, 120.0), Radii::all(12.0), 1.0, Color::hex(0xd0d4dc));
    let grad = Paint::Linear {
        from: Point::new(250.0, 20.0),
        to: Point::new(460.0, 140.0),
        stops: vec![(0.0, Color::hex(0x6366f1)), (1.0, Color::hex(0xec4899))],
    };
    p.fill(Rect::new(250.0, 20.0, 210.0, 120.0), Radii { tl: 30.0, tr: 4.0, br: 30.0, bl: 4.0 }, grad);
    p.path(&Rc::new(Path::circle(Point::new(60.0, 220.0), 30.0)), None, Color::hex(0x10b981));
    let mut check = Path::new();
    check.move_to(110.0, 220.0).line_to(125.0, 235.0).line_to(155.0, 200.0);
    p.path(&Rc::new(check), Some((5.0, LineCap::Round)), Color::hex(0x0f172a));
    let mut star = Path::new();
    for i in 0..10 {
        let a = i as f32 * std::f32::consts::PI / 5.0 - std::f32::consts::FRAC_PI_2;
        let r = if i % 2 == 0 { 34.0 } else { 14.0 };
        let (x, y) = (220.0 + r * a.cos(), 220.0 + r * a.sin());
        if i == 0 { star.move_to(x, y) } else { star.line_to(x, y) };
    }
    star.close();
    p.path(&Rc::new(star), None, Color::hex(0xf59e0b));

    let title = TextStyle { size: 20.0, weight: Weight::Bold, ..Default::default() };
    let body = TextStyle { size: 13.0, ..Default::default() };
    let l1 = fonts.layout("Wisp renders this", &title, None);
    p.text(&l1, Point::new(36.0, 36.0), Color::hex(0x0f172a));
    let l2 = fonts.layout("Anti-aliased text, shapes, shadows and gradients, no dependencies.", &body, Some(170.0));
    p.text(&l2, Point::new(36.0, 70.0), Color::hex(0x475569));
    let l3 = fonts.layout("Gradient + mixed radii", &body, None);
    p.text(&l3, Point::new(266.0, 110.0), Color::WHITE);
    let mono = TextStyle { family: wisp::text::FamilyId::MONO, size: 12.0, ..Default::default() };
    let l4 = fonts.layout("fn main() { wisp::run() } // ünïcödé → ✓", &mono, None);
    p.text(&l4, Point::new(270.0, 210.0), Color::hex(0x334155));

    let mut pix = Pixmap::new((w as f32 * scale) as i32, (h as f32 * scale) as i32);
    let full = IRect::new(0, 0, pix.width, pix.height);
    let mut r = Renderer::default();
    let t0 = std::time::Instant::now();
    r.render(&list, &mut pix.target(), &[full], &fonts, Color::hex(0xf1f5f9));
    eprintln!("rendered {} items in {:?}", list.items.len(), t0.elapsed());
    std::fs::write(&out, pix.to_png()).expect("write png");
}
