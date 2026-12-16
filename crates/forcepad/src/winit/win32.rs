use std::{cell::RefCell, io, rc::Rc, sync::Arc};

use ::winit::{
    event_loop::{EventLoopBuilder, EventLoopProxy},
    platform::windows::EventLoopBuilderExtWindows,
    window::Window,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;

use crate::{Gesture, windows::Gestures};

pub(super) struct Hook(Rc<RefCell<Option<Registration>>>);

struct Registration {
    pad: Gestures<Arc<Window>>,
    emit: Box<dyn Fn(Gesture)>,
}

impl Hook {
    pub(super) fn install<T: 'static>(builder: &mut EventLoopBuilder<T>) -> Self {
        let hook = Self(Rc::default());
        let state = Rc::downgrade(&hook.0);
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

    pub(super) fn attach<T: From<Gesture> + 'static>(
        &self,
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<bool> {
        self.detach();
        let pad = match Gestures::attach(window) {
            Ok(pad) => pad,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Ok(false),
            Err(error) => return Err(error),
        };
        self.0.replace(Some(Registration {
            pad,
            emit: Box::new(move |event| {
                let _ = proxy.send_event(event.into());
            }),
        }));
        Ok(true)
    }

    pub(super) fn cancel(&self) {
        if let Some(registration) = &mut *self.0.borrow_mut() {
            registration.cancel();
        }
    }

    pub(super) fn detach(&self) {
        if let Some(mut registration) = self.0.take() {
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
