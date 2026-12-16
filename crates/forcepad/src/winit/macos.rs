use std::{io, ptr::NonNull, sync::Arc};

use ::winit::{
    event::{MouseScrollDelta, WindowEvent},
    event_loop::EventLoopProxy,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSView};

use crate::{Gesture, appkit};

pub(super) struct Listener {
    monitor: Retained<AnyObject>,
    _window: Arc<Window>,
    _main: MainThreadMarker,
}

impl Listener {
    pub(super) fn attach<T: From<Gesture> + 'static>(
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<Option<Self>> {
        let main = MainThreadMarker::new().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "AppKit gestures require the main thread",
            )
        })?;
        let RawWindowHandle::AppKit(handle) =
            window.window_handle().map_err(io::Error::other)?.as_raw()
        else {
            return Ok(None);
        };
        // SAFETY: winit's AppKit handle contains a live NSView on the main
        // thread. Window retains the view throughout this borrow.
        let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        let Some(number) = view.window().map(|window| window.windowNumber()) else {
            return Ok(None);
        };
        let block = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit lends the original event throughout this callback.
            let native = unsafe { event.as_ref() };
            if native.windowNumber() == number
                && let Some(gesture) = appkit::gesture(native)
            {
                let _ = proxy.send_event(gesture.into());
            }
            // Leave the original event visible to winit and other responders.
            event.as_ptr()
        });
        let mask = NSEventMask::Magnify
            | NSEventMask::Rotate
            | NSEventMask::Swipe
            | NSEventMask::SmartMagnify
            | NSEventMask::ScrollWheel;
        // SAFETY: the handler always returns the same valid event pointer.
        let monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
        Ok(monitor.map(|monitor| Self {
            monitor,
            _window: window,
            _main: main,
        }))
    }

    pub(super) fn duplicates(event: &WindowEvent) -> bool {
        matches!(
            event,
            WindowEvent::PinchGesture { .. }
                | WindowEvent::RotationGesture { .. }
                | WindowEvent::DoubleTapGesture { .. }
                | WindowEvent::MouseWheel {
                    delta: MouseScrollDelta::PixelDelta(_),
                    ..
                }
        )
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: this is the token returned by addLocalMonitor on the main thread.
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}
