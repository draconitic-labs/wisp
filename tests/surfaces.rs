//! Layer and lock surfaces through the headless backend, which places them
//! as a compositor would: the app's side of panels, popups and lock
//! screens, with no display.

use wisp::prelude::*;

#[derive(Clone, Debug)]
enum Msg {
    Unlock,
}

#[derive(Default)]
struct Shell {
    outputs: Vec<OutputInfo>,
    panel: Option<WindowId>,
    events: Vec<DisplayEvent>,
}

fn panel() -> WindowOptions {
    let layer = LayerOptions::new(Layer::Top, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT).exclusive_zone(46).namespace("panel");
    WindowOptions::new("panel").size(0.0, 46.0).layer(layer)
}

impl App for Shell {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        self.panel = Some(cx.open_window(panel()));
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Unlock => cx.unlock_session(),
        }
    }

    fn display(&mut self, event: DisplayEvent, _cx: &mut Ctx<Msg>) {
        match &event {
            DisplayEvent::Outputs(list) => self.outputs = list.clone(),
            DisplayEvent::Closed(id) if Some(*id) == self.panel => self.panel = None,
            _ => {}
        }
        self.events.push(event);
    }

    fn theme(&self) -> Theme {
        Theme { background: Color::hex(0x000000), ..Theme::dark() }
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        row![text("panel")].into()
    }
}

#[test]
fn a_layer_surface_fills_the_edges_it_is_anchored_across() {
    let h = Headless::without_window(Shell::default(), 1.0);
    assert_eq!(h.app().outputs.len(), 1, "outputs are announced at start");
    let id = h.app().panel.unwrap();
    let opts = h.window_options(id).unwrap();
    let SurfaceRole::Layer(l) = &opts.role else { panic!("not a layer surface") };
    assert_eq!((l.layer, l.exclusive_zone, l.namespace.as_str()), (Layer::Top, 46, "panel"));
    let px = h.pixmap(id).unwrap();
    assert_eq!((px.width, px.height), (1920, 46), "anchored left and right: the output's width");
    assert_eq!(h.pixel(id, 1900, 40), Some(Color::hex(0x000000)));
}

#[test]
fn a_closed_layer_surface_is_gone_and_the_app_is_told() {
    let mut h = Headless::without_window(Shell::default(), 1.0);
    let id = h.app().panel.unwrap();
    h.compositor_closes(id);
    assert!(h.windows().is_empty());
    assert!(h.app().panel.is_none());
    assert_eq!(h.app().events.last(), Some(&DisplayEvent::Closed(id)));
}

#[test]
fn a_change_of_outputs_is_reported() {
    let mut h = Headless::without_window(Shell::default(), 1.0);
    let first = h.outputs()[0].clone();
    let second = OutputInfo { name: "HEADLESS-2".into(), x: 1920, ..first.clone() };
    h.set_outputs(vec![first.clone(), second.clone()]);
    assert_eq!(h.app().outputs, vec![first, second.clone()]);
    assert_eq!(h.outputs().len(), 2);
    assert_eq!(h.app().events.last(), Some(&DisplayEvent::Outputs(h.outputs().to_vec())));
}

struct Locker {
    surfaces: Vec<WindowId>,
    events: Vec<DisplayEvent>,
}

impl App for Locker {
    type Message = Msg;

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        match msg {
            Msg::Unlock => cx.unlock_session(),
        }
    }

    fn display(&mut self, event: DisplayEvent, cx: &mut Ctx<Msg>) {
        if let DisplayEvent::Outputs(list) = &event {
            // One lock surface per output, as the protocol asks.
            for o in list {
                self.surfaces.push(cx.open_window(WindowOptions::new("lock").lock().output(o.name.clone())));
            }
        }
        self.events.push(event);
    }

    fn view(&self, _w: WindowId) -> Element<Msg> {
        text("locked").into()
    }
}

#[test]
fn lock_surfaces_cover_their_output_until_the_app_unlocks() {
    let mut h = Headless::without_window(Locker { surfaces: Vec::new(), events: Vec::new() }, 1.0);
    let id = h.app().surfaces[0];
    assert!(h.locked());
    assert!(h.app().events.contains(&DisplayEvent::Locked));
    let px = h.pixmap(id).unwrap();
    assert_eq!((px.width, px.height), (1920, 1080));
    h.send(Msg::Unlock);
    assert!(!h.locked());
    assert!(h.windows().is_empty(), "unlocking closes the lock windows");
}

#[test]
fn a_lock_the_compositor_ends_closes_the_lock_windows() {
    let mut h = Headless::without_window(Locker { surfaces: Vec::new(), events: Vec::new() }, 1.0);
    h.compositor_ends_lock();
    assert!(h.windows().is_empty());
    assert_eq!(h.app().events.last(), Some(&DisplayEvent::LockFinished));
}

#[test]
fn a_lock_surface_on_a_missing_output_is_an_error() {
    struct Bad;
    impl App for Bad {
        type Message = Msg;
        fn init(&mut self, cx: &mut Ctx<Msg>) {
            cx.open_window(WindowOptions::new("lock").lock().output("NOWHERE-1"));
        }
        fn update(&mut self, _m: Msg, _cx: &mut Ctx<Msg>) {}
        fn view(&self, _w: WindowId) -> Element<Msg> {
            text("").into()
        }
    }
    let h = Headless::without_window(Bad, 1.0);
    assert!(h.windows().is_empty(), "the window was not opened");
    assert!(!h.locked());
}
