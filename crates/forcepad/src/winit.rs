//! Gesture input for a winit 0.30 window. No platform imports in the app.
//!
//! Forward [`WindowEvent`]s to [`Gestures::window_event`] and flush contact motion
//! once in `about_to_wait`. Delivery is batched so two fingers translated in the
//! same event-loop iteration do not briefly look like a pinch.
//!
//! [`Gestures::default`] needs no setup. For Windows Precision Touchpad,
//! XI2 and Wayland protocol gestures, use [`Gestures::install`] before the loop is
//! built, then [`Gestures::attach`] on resume. Such frames arrive through the
//! application's `user_event` callback instead of duplicated wheel events.

use std::{io, mem, sync::Arc};

use ::winit::{
    event::{MouseScrollDelta, Touch, TouchPhase, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoopBuilder, EventLoopProxy},
    window::Window,
};

use crate::{Contact, Delta, Gesture, Kind, Phase, Recognizer, Unit, Vector};

#[cfg(all(target_os = "linux", feature = "native"))]
mod linux;
#[cfg(all(windows, feature = "native"))]
mod win32;

/// One window's gesture stream. The touchscreen path uses physical pixels for
/// output and an estimated pixel density for activation distances only.
pub struct Gestures {
    recognizer: Recognizer,
    contacts: Vec<Contact>,
    dirty: bool,
    pixels_per_mm: f64,
    #[cfg(all(windows, feature = "native"))]
    hook: Option<win32::Hook>,
    #[cfg(all(target_os = "linux", feature = "native"))]
    listener: Option<linux::Listener>,
}

impl Default for Gestures {
    fn default() -> Self {
        Self {
            recognizer: Recognizer::default(),
            contacts: Vec::new(),
            dirty: false,
            pixels_per_mm: 96.0 / 25.4,
            #[cfg(all(windows, feature = "native"))]
            hook: None,
            #[cfg(all(target_os = "linux", feature = "native"))]
            listener: None,
        }
    }
}

impl Gestures {
    /// Install a native input hook where available. On Windows this occupies
    /// winit's single `with_msg_hook` slot. Other targets need no builder changes.
    pub fn install<T: 'static>(builder: &mut EventLoopBuilder<T>) -> Self {
        #[cfg(all(windows, feature = "native"))]
        return Self {
            hook: Some(win32::Hook::install(builder)),
            ..Self::default()
        };
        #[cfg(not(all(windows, feature = "native")))]
        {
            let _ = builder;
            Self::default()
        }
    }

    /// Bind a window after resume. Returns true for a native pointer hook,
    /// false for the ordinary winit event path (including downlevel Windows).
    /// `T` may be your own user-event enum implementing `From<Gesture>`.
    pub fn attach<T: From<Gesture> + Send + 'static>(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<bool> {
        self.set_pixels_per_mm(window.scale_factor() * 96.0 / 25.4);
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &self.hook {
            return hook.attach(window, proxy);
        }
        #[cfg(all(target_os = "linux", feature = "native"))]
        {
            self.listener = None;
            self.listener =
                linux::Listener::attach(event_loop.owned_display_handle(), window, proxy)?;
            Ok(self.listener.is_some())
        }
        #[cfg(not(all(target_os = "linux", feature = "native")))]
        {
            let _ = (event_loop, window, proxy);
            Ok(false)
        }
    }

    /// Release native registrations before dropping a suspended window.
    pub fn detach(&mut self) {
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &self.hook {
            hook.detach();
        }
        #[cfg(all(target_os = "linux", feature = "native"))]
        {
            self.listener = None;
        }
        let _ = self.cancel();
    }

    /// Override the touchscreen estimate with a measured density. Call between
    /// gestures. OS scale factors describe UI sizing, not calibrated DPI.
    pub fn set_pixels_per_mm(&mut self, pixels_per_mm: f64) {
        if pixels_per_mm.is_finite() && pixels_per_mm > 0.0 {
            self.pixels_per_mm = pixels_per_mm;
        }
    }

    /// Handle a winit event. Line-based mouse-wheel ticks are left to the app.
    /// Do not enable platform touch recognizers on top of raw touchscreen events.
    pub fn window_event(&mut self, event: &WindowEvent, mut emit: impl FnMut(Gesture)) {
        match event {
            WindowEvent::Touch(touch) => self.touch(touch, &mut emit),
            WindowEvent::Focused(false) | WindowEvent::Destroyed => {
                #[cfg(all(windows, feature = "native"))]
                if let Some(hook) = &self.hook {
                    hook.cancel();
                }
                if let Some(end) = self.cancel() {
                    emit(end);
                }
            }
            _ => {
                if let Some(gesture) = window_gesture(event) {
                    emit(gesture);
                }
            }
        }
    }

    /// Finish the current batch in `about_to_wait`, or before drawing.
    pub fn flush(&mut self) -> Option<Gesture> {
        if !mem::take(&mut self.dirty) {
            return None;
        }
        let mut event = self.recognizer.update(&self.contacts)?;
        event.unit = Unit::Pixels;
        event.delta.translation = event.delta.translation.scaled(self.pixels_per_mm);
        Some(event)
    }

    fn cancel(&mut self) -> Option<Gesture> {
        self.contacts.clear();
        self.dirty = false;
        self.recognizer.cancel().map(|g| Gesture {
            unit: Unit::Pixels,
            ..g
        })
    }

    fn touch(&mut self, touch: &Touch, emit: &mut impl FnMut(Gesture)) {
        if touch.phase == TouchPhase::Cancelled {
            if let Some(end) = self.cancel() {
                emit(end);
            }
            return;
        }
        let position =
            Vector::new(touch.location.x, touch.location.y).scaled(self.pixels_per_mm.recip());
        if touch.phase == TouchPhase::Moved {
            if let Some(c) = self.contacts.iter_mut().find(|c| c.id == touch.id) {
                c.position = position;
                self.dirty = true;
            }
            return;
        }
        // Membership changes define sampling boundaries; never lose the last move.
        if let Some(event) = self.flush() {
            emit(event);
        }
        if touch.phase == TouchPhase::Started {
            self.contacts.push(Contact {
                id: touch.id,
                position,
            });
        } else {
            self.contacts.retain(|c| c.id != touch.id);
        }
        self.dirty = true;
        if let Some(event) = self.flush() {
            emit(event);
        }
    }
}

/// Decode native winit gesture and pixel-scroll events without tracking contacts.
pub fn window_gesture(event: &WindowEvent) -> Option<Gesture> {
    let (kind, phase, delta) = match event {
        WindowEvent::PinchGesture { delta, phase, .. } => {
            let scale = 1.0 + delta;
            let scale = if scale.is_finite() && scale > 0.0 {
                scale
            } else {
                1.0
            };
            (
                Kind::Transform,
                phase,
                Delta {
                    scale,
                    ..Delta::IDENTITY
                },
            )
        }
        WindowEvent::RotationGesture { delta, phase, .. } => {
            let rotation = -f64::from(*delta).to_radians();
            (
                Kind::Transform,
                phase,
                Delta {
                    rotation,
                    ..Delta::IDENTITY
                },
            )
        }
        WindowEvent::PanGesture { delta, phase, .. } => (
            Kind::Transform,
            phase,
            Delta::pan(Vector::new(delta.x.into(), delta.y.into())),
        ),
        WindowEvent::DoubleTapGesture { .. } => {
            return Some(Gesture::new(
                Kind::SmartZoom,
                Phase::Discrete,
                Unit::Pixels,
                Delta::IDENTITY,
            ));
        }
        WindowEvent::MouseWheel {
            delta: MouseScrollDelta::PixelDelta(d),
            phase,
            ..
        } => (Kind::Scroll, phase, Delta::pan(Vector::new(-d.x, -d.y))),
        _ => return None,
    };
    let phase = match phase {
        TouchPhase::Started => Phase::Began,
        TouchPhase::Moved => Phase::Changed,
        TouchPhase::Ended => Phase::Ended,
        TouchPhase::Cancelled => Phase::Cancelled,
    };
    Some(Gesture::new(kind, phase, Unit::Pixels, delta))
}
