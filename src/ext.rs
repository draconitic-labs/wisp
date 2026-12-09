//! Hooks for add-on crates: libraries that are not part of wisp but run
//! inside a wisp app, such as a webview or another toolkit's windows.
//!
//! wisp itself depends on nothing, and these hooks keep it that way: an
//! add-on brings its own dependencies, and wisp only lets it share the event
//! loop.
//!
//! * [`run_until_quit`](crate::app::run_until_quit) runs an app that starts
//!   with no wisp window, for apps whose windows come from an add-on.
//! * On Linux, [`add_loop_source`] lets an add-on wait on its own file
//!   descriptors in wisp's event loop. On Windows and macOS this is not
//!   needed: wisp's loop already serves every message and run-loop source of
//!   its thread, so an add-on's windows get their events as wisp's do.
//! * [`Proxy`](crate::Proxy) carries an add-on's events into
//!   [`App::update`](crate::App::update) as the app's own messages.

#[cfg(target_os = "linux")]
pub use linux::{LoopSource, PollFd, add_loop_source};
#[cfg(target_os = "linux")]
pub(crate) use linux::poll;

#[cfg(target_os = "linux")]
mod linux {
    use crate::platform::linux::sys;
    pub use crate::platform::linux::sys::PollFd;
    use std::cell::RefCell;
    use std::io;
    use std::time::Duration;

    /// Something besides wisp that the event loop must wait on, such as
    /// another library's main loop. Lives on the thread that runs the app.
    pub trait LoopSource {
        /// Called before the loop sleeps. Push the file descriptors to watch
        /// onto `fds`, and return the longest the loop may sleep (`None`: no
        /// limit). Return `Some(Duration::ZERO)` when work is already waiting.
        fn prepare(&mut self, fds: &mut Vec<PollFd>) -> Option<Duration>;
        /// Called after the loop wakes, with the descriptors this source
        /// pushed and what happened to them (`revents`), in the same order.
        fn dispatch(&mut self, fds: &[PollFd]);
    }

    thread_local! {
        static SOURCES: RefCell<Vec<Box<dyn LoopSource>>> = const { RefCell::new(Vec::new()) };
    }

    /// Have the event loop of this thread wait on `source` too, for as long
    /// as the app runs.
    pub fn add_loop_source(source: impl LoopSource + 'static) {
        SOURCES.with(|s| s.borrow_mut().push(Box::new(source)));
    }

    /// Wait like `poll(2)` on `fixed`, and on every loop source of this
    /// thread; then let the sources handle what they were waiting for.
    pub(crate) fn poll(fixed: &mut [PollFd], timeout_ms: i32) -> io::Result<()> {
        let mut sources = SOURCES.with(|s| std::mem::take(&mut *s.borrow_mut()));
        if sources.is_empty() {
            return sys::poll_fds(fixed, timeout_ms).map(drop);
        }
        let mut fds = fixed.to_vec();
        let mut spans = Vec::with_capacity(sources.len());
        let mut timeout_ms = timeout_ms;
        for source in &mut sources {
            let start = fds.len();
            if let Some(limit) = source.prepare(&mut fds) {
                let limit = limit.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
                timeout_ms = if timeout_ms < 0 { limit } else { timeout_ms.min(limit) };
            }
            spans.push(start..fds.len());
        }
        let polled = sys::poll_fds(&mut fds, timeout_ms);
        if polled.is_ok() {
            fixed.copy_from_slice(&fds[..fixed.len()]);
            for (source, span) in sources.iter_mut().zip(spans) {
                source.dispatch(&fds[span]);
            }
        }
        // A source may have added another while it ran; keep both.
        SOURCES.with(|s| {
            let mut s = s.borrow_mut();
            let added = std::mem::take(&mut *s);
            *s = sources;
            s.extend(added);
        });
        polled.map(drop)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::fd::AsRawFd;
        use std::cell::Cell;
        use std::rc::Rc;

        const POLLIN: i16 = 1;

        struct Pipe {
            fd: i32,
            limit: Option<Duration>,
            seen: Rc<Cell<i16>>,
            prepared: Rc<Cell<u32>>,
        }

        impl LoopSource for Pipe {
            fn prepare(&mut self, fds: &mut Vec<PollFd>) -> Option<Duration> {
                self.prepared.set(self.prepared.get() + 1);
                fds.push(PollFd { fd: self.fd, events: POLLIN, revents: 0 });
                self.limit
            }
            fn dispatch(&mut self, fds: &[PollFd]) {
                assert_eq!(fds.len(), 1);
                assert_eq!(fds[0].fd, self.fd);
                self.seen.set(fds[0].revents);
            }
        }

        #[test]
        fn sources_are_polled_and_shorten_the_wait() {
            let (r, w) = sys::pipe().unwrap();
            let mut w = std::fs::File::from(w);
            let seen = Rc::new(Cell::new(-1));
            let prepared = Rc::new(Cell::new(0));
            add_loop_source(Pipe { fd: r.as_raw_fd(), limit: Some(Duration::from_millis(1)), seen: seen.clone(), prepared: prepared.clone() });

            // Nothing to read: the source's 1 ms limit ends a wait that would
            // otherwise never end, and it is told nothing happened.
            poll(&mut [], -1).unwrap();
            assert_eq!(seen.get(), 0);

            std::io::Write::write_all(&mut w, b"x").unwrap();
            let mut fixed = [PollFd { fd: -1, events: POLLIN, revents: 0 }];
            poll(&mut fixed, -1).unwrap();
            assert_eq!(seen.get() & POLLIN, POLLIN, "the source saw its descriptor become readable");
            assert_eq!(fixed[0].revents, 0, "a negative descriptor is ignored, as poll(2) does");
            assert_eq!(prepared.get(), 2);
            SOURCES.with(|s| s.borrow_mut().clear());
        }
    }
}
