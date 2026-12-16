use std::{
    cell::RefCell,
    io,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ::winit::{
    event::WindowEvent,
    event_loop::{EventLoopBuilder, EventLoopProxy},
    platform::windows::EventLoopBuilderExtWindows,
    window::Window,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

use crate::{
    Gesture,
    windows::{Gestures, PrecisionOptions, PrecisionTouchpad},
};

#[derive(Default)]
pub(super) struct Hook {
    raw: Rc<RefCell<Option<Registration>>>,
    native: Option<PrecisionTouchpad<Arc<Window>>>,
    next: Option<Instant>,
}

struct Registration {
    pad: Gestures<Arc<Window>>,
    emit: Box<dyn Fn(Gesture)>,
}

impl Hook {
    pub(super) fn install<T: 'static>(builder: &mut EventLoopBuilder<T>) -> Self {
        let hook = Self::default();
        let state = Rc::downgrade(&hook.raw);
        builder.with_msg_hook(move |raw| {
            let Some(state) = state.upgrade() else {
                return false;
            };
            let Ok(mut slot) = state.try_borrow_mut() else {
                return false;
            };
            let Some(registration) = slot.as_mut() else {
                return false;
            };
            // SAFETY: winit passes a pointer to a live Win32 MSG for this callback.
            let message = unsafe { &*raw.cast::<MSG>() };
            registration.dispatch(message)
        });
        hook
    }

    pub(super) fn attach<T: From<Gesture> + Send + 'static>(
        &mut self,
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
        options: Option<PrecisionOptions>,
    ) -> io::Result<bool> {
        self.detach();
        if let Some(options) = options {
            let size = window.inner_size();
            let output = Mutex::new(proxy.clone());
            let wake = window.clone();
            let result = PrecisionTouchpad::attach(
                window.clone(),
                (size.width, size.height),
                options,
                move |gesture| {
                    if let Ok(output) = output.lock() {
                        let _ = output.send_event(gesture.into());
                    }
                },
                move || wake.request_redraw(),
            );
            if let Ok(native) = result {
                self.native = Some(native);
                return Ok(true);
            }
        }
        let pad = match Gestures::attach(window) {
            Ok(pad) => pad,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Ok(false),
            Err(error) => return Err(error),
        };
        self.raw.replace(Some(Registration {
            pad,
            emit: Box::new(move |event| {
                let _ = proxy.send_event(event.into());
            }),
        }));
        Ok(true)
    }

    pub(super) fn direct_manipulation(&self) -> bool {
        self.native.is_some()
    }

    pub(super) fn window_event(&mut self, event: &WindowEvent) -> io::Result<()> {
        match event {
            WindowEvent::Resized(size) => {
                if let Some(native) = &self.native {
                    native.resize(size.width, size.height)?;
                    self.next = None;
                }
            }
            WindowEvent::Focused(false) => {
                if let Some(native) = &self.native {
                    native.cancel()?;
                    self.next = None;
                }
                if let Some(registration) = &mut *self.raw.borrow_mut() {
                    registration.cancel();
                }
            }
            WindowEvent::Destroyed => self.detach(),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn update(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        let Some(native) = &self.native else {
            return Ok(None);
        };
        if self.next.is_some_and(|deadline| deadline > now) {
            return Ok(self.next);
        }
        self.next = native.update()?.then_some(now + Duration::from_millis(8));
        Ok(self.next)
    }

    pub(super) fn detach(&mut self) {
        self.native = None;
        self.next = None;
        if let Some(mut registration) = self.raw.take() {
            registration.cancel();
        }
    }
}

impl Registration {
    fn cancel(&mut self) {
        self.pad.cancel(&self.emit);
    }

    fn dispatch(&mut self, message: &MSG) -> bool {
        if !self.pad.owns(message.hwnd) {
            return false;
        }
        let result = self
            .pad
            .dispatch(message.message, message.wParam, &self.emit);
        match result {
            Ok(consumed) => consumed,
            Err(_) => {
                self.cancel();
                false
            }
        }
    }
}
