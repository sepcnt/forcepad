//! The extra protocols winit does not surface as WindowEvents. Never select
//! wheel events here: those already belong to the application's winit queue.

mod wayland;
mod x11;

use std::{
    io,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::Arc,
    thread::{self, JoinHandle},
};

use ::winit::{
    event_loop::{EventLoopProxy, OwnedDisplayHandle},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};
use rustix::{
    event::{PollFd, PollFlags, poll},
    fd::AsFd,
    io::Errno,
};

use crate::Gesture;

type Emit = Box<dyn Fn(Gesture) + Send>;

pub(super) struct Listener {
    stop: UnixStream,
    worker: Option<JoinHandle<()>>,
    _window: Arc<Window>,
}

impl Listener {
    pub(super) fn attach<T: From<Gesture> + Send + 'static>(
        display: OwnedDisplayHandle,
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<Option<Self>> {
        let raw = window.window_handle().map_err(io::Error::other)?.as_raw();
        let emit: Emit = Box::new(move |event| {
            let _ = proxy.send_event(event.into());
        });
        let worker = match raw {
            RawWindowHandle::Wayland(surface) => {
                let RawDisplayHandle::Wayland(handle) =
                    display.display_handle().map_err(io::Error::other)?.as_raw()
                else {
                    return Ok(None);
                };
                // SAFETY: the winit-owned display is retained during setup
                // and moved into the worker for the guest backend’s lifetime.
                unsafe { wayland::subscribe(handle, surface, emit)? }
            }
            RawWindowHandle::Xlib(id) => x11::subscribe(id.window as u32, emit)?,
            RawWindowHandle::Xcb(id) => x11::subscribe(id.window.get(), emit)?,
            _ => None,
        };
        let Some(run) = worker else { return Ok(None) };
        let (stop, receiver) = UnixStream::pair()?;
        // Keep the display alive inside the worker too, even if the owner
        // is dropped from a user event conversion running on this thread.
        let lifetime = display.clone();
        let worker = thread::Builder::new()
            .name("forcepad".into())
            .spawn(move || {
                let _display = lifetime;
                run(&receiver)
            })?;
        Ok(Some(Self {
            stop,
            worker: Some(worker),
            _window: window,
        }))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.stop.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

type Worker = Box<dyn FnOnce(&UnixStream) + Send>;

/// Block until input or explicit detach. No timer, spin or extra frame wakeups.
fn readable(source: &impl AsFd, stop: &UnixStream) -> bool {
    let mut fds = [
        PollFd::new(source, PollFlags::IN),
        PollFd::new(stop, PollFlags::IN),
    ];
    loop {
        match poll(&mut fds, None) {
            Ok(_) => {
                return fds[1].revents().is_empty() && fds[0].revents().contains(PollFlags::IN);
            }
            Err(Errno::INTR) => continue,
            Err(_) => return false,
        }
    }
}
