//! `run_until_quit`: an app whose windows come from an add-on starts with no
//! wisp window, and the loop runs until the app quits, not until the last
//! wisp window closes.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use wisp::app::run_until_quit_with;
use wisp::platform::headless::HeadlessBackend;
use wisp::prelude::*;

#[derive(Debug)]
enum Msg {
    OpenOne,
    CloseIt,
    FromAnotherThread,
    Done,
}

struct Windowless {
    log: Arc<Mutex<Vec<String>>>,
    opened: Option<WindowId>,
}

impl App for Windowless {
    type Message = Msg;

    fn init(&mut self, cx: &mut Ctx<Msg>) {
        self.log.lock().unwrap().push("init".into());
        cx.after(Duration::ZERO, Msg::OpenOne);
    }

    fn update(&mut self, msg: Msg, cx: &mut Ctx<Msg>) {
        self.log.lock().unwrap().push(format!("{msg:?}"));
        match msg {
            Msg::OpenOne => {
                let id = cx.open_window(WindowOptions::new("opened by the app"));
                self.opened = Some(id);
                cx.after(Duration::ZERO, Msg::CloseIt);
            }
            Msg::CloseIt => {
                cx.close_window(self.opened.take().unwrap());
                // With no wisp window left, the loop keeps running: an add-on
                // would deliver this through a proxy.
                let proxy = cx.proxy();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(20));
                    proxy.send(Msg::FromAnotherThread);
                });
            }
            Msg::FromAnotherThread => cx.after(Duration::ZERO, Msg::Done),
            Msg::Done => cx.quit(),
        }
    }

    fn view(&self, _window: WindowId) -> Element<Msg> {
        text("a window an app opened itself").into()
    }
}

#[test]
fn the_loop_runs_without_wisp_windows_until_the_app_quits() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let app = Windowless { log: log.clone(), opened: None };
    let mut backend = HeadlessBackend::new(1.0);
    run_until_quit_with(app, &mut backend).unwrap();
    assert_eq!(*log.lock().unwrap(), ["init", "OpenOne", "CloseIt", "FromAnotherThread", "Done"]);
}

/// On a real backend, a message the app sends from its own thread is
/// handled at once, not when some later event wakes the loop. (Windows'
/// pump used to take the wake such a message posts, and the wait after it
/// then slept until the next timer.)
#[cfg(windows)]
#[test]
fn a_message_sent_from_the_apps_own_thread_is_not_left_waiting() {
    use std::time::Instant;

    enum Note {
        Sent,
        TooLate,
    }

    struct SelfSend {
        started: Instant,
        took: Arc<Mutex<Option<Duration>>>,
    }

    impl App for SelfSend {
        type Message = Note;

        fn init(&mut self, cx: &mut Ctx<Note>) {
            cx.after(Duration::from_secs(30), Note::TooLate);
            self.started = Instant::now();
            cx.proxy().send(Note::Sent);
        }

        fn update(&mut self, msg: Note, cx: &mut Ctx<Note>) {
            if let Note::Sent = msg {
                *self.took.lock().unwrap() = Some(self.started.elapsed());
            }
            cx.quit();
        }

        fn view(&self, _window: WindowId) -> Element<Note> {
            text("").into()
        }
    }

    let took = Arc::new(Mutex::new(None));
    wisp::run_until_quit(SelfSend { started: Instant::now(), took: took.clone() }).unwrap();
    let took = took.lock().unwrap().expect("the timer came first: the message was left waiting");
    assert!(took < Duration::from_secs(5), "{took:?}");
}
