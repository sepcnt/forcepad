//! Gesture input for a winit 0.30 window. No platform imports in the app.
//!
//! Forward [`WindowEvent`]s to [`Gestures::window_event`] and flush contact motion
//! once in `about_to_wait`. Delivery is batched so two fingers translated in the
//! same event-loop iteration do not briefly look like a pinch.
//!
//! Call [`Gestures::install`] before creating the event loop and
//! [`Gestures::attach`] on resume for platform gesture sources. Native gestures
//! arrive through the application's `user_event` callback. Use one source per
//! input device.
//! On Windows, call [`Gestures::update`] in `about_to_wait` and merge its
//! deadline into your event loop's wait policy to preserve native inertia.

use std::{io, mem, sync::Arc, time::Instant};

use ::winit::{
    event::{MouseScrollDelta, Touch, TouchPhase, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoopBuilder, EventLoopProxy},
    window::Window,
};

use crate::{Contact, Delta, Gesture, Kind, Phase, Recognizer, Unit, Vector};

#[cfg(all(target_os = "ios", feature = "native"))]
mod ios;
#[cfg(all(target_os = "linux", feature = "native"))]
mod linux;
#[cfg(all(target_os = "macos", feature = "native"))]
mod macos;
#[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
mod web;
#[cfg(all(windows, feature = "native"))]
mod win32;

/// One window's gesture stream. The touchscreen path uses physical pixels for
/// output and an estimated pixel density for activation distances only.
pub struct Gestures {
    recognizer: Recognizer,
    contacts: Vec<Contact>,
    dirty: bool,
    estimated_pixels_per_mm: f64,
    calibrated_pixels_per_mm: Option<f64>,
    stream_pixels_per_mm: f64,
    #[cfg(target_os = "linux")]
    x11: bool,
    #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
    web: Option<web::Listener>,
    #[cfg(all(windows, feature = "native"))]
    hook: Option<win32::Hook>,
    #[cfg(all(windows, feature = "native"))]
    precision: Option<crate::windows::PrecisionOptions>,
    #[cfg(all(target_os = "linux", feature = "native"))]
    listener: Option<linux::Listener>,
    #[cfg(all(target_os = "macos", feature = "native"))]
    appkit: Option<macos::Listener>,
    #[cfg(all(target_os = "ios", feature = "native"))]
    uikit: Option<ios::Listener>,
}

impl Default for Gestures {
    fn default() -> Self {
        Self {
            recognizer: Recognizer::default(),
            contacts: Vec::new(),
            dirty: false,
            estimated_pixels_per_mm: 96.0 / 25.4,
            calibrated_pixels_per_mm: None,
            stream_pixels_per_mm: 96.0 / 25.4,
            #[cfg(target_os = "linux")]
            x11: false,
            #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
            web: None,
            #[cfg(all(windows, feature = "native"))]
            hook: None,
            #[cfg(all(windows, feature = "native"))]
            precision: Some(crate::windows::PrecisionOptions::default()),
            #[cfg(all(target_os = "linux", feature = "native"))]
            listener: None,
            #[cfg(all(target_os = "macos", feature = "native"))]
            appkit: None,
            #[cfg(all(target_os = "ios", feature = "native"))]
            uikit: None,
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

    /// Bind a window after resume. Returns true for an extra native listener,
    /// false when only ordinary winit events are used. Windows prefers
    /// Direct Manipulation, then raw pointer history on systems that lack it.
    /// `T` may be your own user-event enum implementing `From<Gesture>`.
    pub fn attach<T: From<Gesture> + Send + 'static>(
        &mut self,
        event_loop: &ActiveEventLoop,
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<bool> {
        self.estimated_pixels_per_mm = window.scale_factor() * 96.0 / 25.4;
        #[cfg(target_os = "linux")]
        {
            use ::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            self.x11 = window.window_handle().is_ok_and(|handle| {
                matches!(
                    handle.as_raw(),
                    RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)
                )
            });
        }
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &mut self.hook {
            return hook.attach(window, proxy, self.precision);
        }
        #[cfg(all(target_os = "linux", feature = "native"))]
        {
            self.listener = None;
            self.listener =
                linux::Listener::attach(event_loop.owned_display_handle(), window, proxy)?;
            Ok(self.listener.is_some())
        }
        #[cfg(all(target_os = "macos", feature = "native"))]
        {
            let _ = event_loop;
            self.appkit = None;
            self.appkit = macos::Listener::attach(window, proxy)?;
            Ok(self.appkit.is_some())
        }
        #[cfg(all(target_os = "ios", feature = "native"))]
        {
            let _ = event_loop;
            self.uikit = None;
            self.uikit = ios::Listener::attach(window, proxy)?;
            Ok(self.uikit.is_some())
        }
        #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
        {
            let _ = event_loop;
            self.web = None;
            self.web = web::Listener::attach(window, proxy)?;
            Ok(self.web.is_some())
        }
        #[cfg(not(all(
            any(
                target_os = "linux",
                target_os = "macos",
                target_os = "ios",
                all(target_family = "wasm", target_os = "unknown")
            ),
            feature = "native"
        )))]
        {
            let _ = (event_loop, window, proxy);
            Ok(false)
        }
    }

    /// Release native registrations before dropping a suspended window.
    pub fn detach(&mut self) {
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &mut self.hook {
            hook.detach();
        }
        #[cfg(all(target_os = "linux", feature = "native"))]
        {
            self.listener = None;
        }
        #[cfg(all(target_os = "macos", feature = "native"))]
        {
            self.appkit = None;
        }
        #[cfg(all(target_os = "ios", feature = "native"))]
        {
            self.uikit = None;
        }
        #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
        {
            self.web = None;
        }
        let _ = self.cancel();
    }

    /// Override the touchscreen estimate for future gestures. An active
    /// contact stream never changes density mid-gesture.
    pub fn set_pixels_per_mm(&mut self, pixels_per_mm: f64) {
        if pixels_per_mm.is_finite() && pixels_per_mm > 0.0 {
            self.calibrated_pixels_per_mm = Some(pixels_per_mm);
        }
    }

    /// Choose Windows Direct Manipulation settings before attaching.
    /// Pass `None` to explicitly choose raw Precision Touchpad frames instead.
    #[cfg(all(windows, feature = "native"))]
    pub fn set_precision_options(&mut self, options: Option<crate::windows::PrecisionOptions>) {
        self.precision = options;
    }

    /// Whether this window uses the native compositor-backed Windows source.
    pub fn uses_direct_manipulation(&self) -> bool {
        #[cfg(all(windows, feature = "native"))]
        return self
            .hook
            .as_ref()
            .is_some_and(win32::Hook::direct_manipulation);
        #[cfg(not(all(windows, feature = "native")))]
        false
    }

    /// Sample native Windows movement and return the next sampling deadline,
    /// if any. Merge it with your other wake deadlines. Other backends deliver
    /// events directly and do not require polling.
    pub fn update(&mut self, now: Instant) -> io::Result<Option<Instant>> {
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &mut self.hook {
            return hook.update(now);
        }
        let _ = now;
        Ok(None)
    }

    /// Handle a winit event. X11 wheel ticks retain their native line units.
    /// Do not enable platform touch recognizers on top of raw touchscreen events.
    pub fn window_event(
        &mut self,
        event: &WindowEvent,
        mut emit: impl FnMut(Gesture),
    ) -> io::Result<()> {
        #[cfg(all(windows, feature = "native"))]
        if let Some(hook) = &mut self.hook {
            hook.window_event(event)?;
        }
        #[cfg(all(target_os = "ios", feature = "native"))]
        if let Some(uikit) = &self.uikit {
            match event {
                WindowEvent::Focused(false) | WindowEvent::Destroyed => uikit.cancel(),
                WindowEvent::Touch(_)
                | WindowEvent::PanGesture { .. }
                | WindowEvent::PinchGesture { .. }
                | WindowEvent::RotationGesture { .. } => return Ok(()),
                _ => {}
            }
        }
        #[cfg(all(target_family = "wasm", target_os = "unknown", feature = "native"))]
        if matches!(event, WindowEvent::MouseWheel { .. })
            && self.web.as_ref().is_some_and(web::Listener::handles_wheel)
        {
            return Ok(());
        }
        match event {
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.estimated_pixels_per_mm = scale_factor * 96.0 / 25.4;
            }
            #[cfg(target_os = "linux")]
            WindowEvent::MouseWheel {
                delta: MouseScrollDelta::LineDelta(x, y),
                ..
            } if self.x11 => {
                // XI2 smooth scrolling is normalized to fractional line ticks
                // by winit. Preserve the fraction; do not synthesize pixels.
                emit(Gesture::new(
                    Kind::Scroll,
                    Phase::Discrete,
                    Unit::Lines,
                    Delta::pan(Vector::new(-f64::from(*x), -f64::from(*y))),
                ));
            }
            WindowEvent::Touch(touch) => self.touch(touch, &mut emit),
            WindowEvent::Focused(false) | WindowEvent::Destroyed => {
                if let Some(end) = self.cancel() {
                    emit(end);
                }
            }
            _ => {
                #[cfg(all(target_os = "macos", feature = "native"))]
                if self.appkit.is_some() && macos::Listener::duplicates(event) {
                    return Ok(());
                }
                if let Some(gesture) = window_gesture(event) {
                    emit(gesture);
                }
            }
        }
        Ok(())
    }

    /// Finish the current batch in `about_to_wait`, or before drawing.
    pub fn flush(&mut self) -> Option<Gesture> {
        if !mem::take(&mut self.dirty) {
            return None;
        }
        let mut event = self.recognizer.update(&self.contacts)?;
        event.unit = Unit::Pixels;
        event.delta.translation = event.delta.translation.scaled(self.stream_pixels_per_mm);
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
        if touch.phase == TouchPhase::Started && self.contacts.is_empty() {
            self.stream_pixels_per_mm = self
                .calibrated_pixels_per_mm
                .unwrap_or(self.estimated_pixels_per_mm);
        }
        let position = Vector::new(touch.location.x, touch.location.y)
            .scaled(self.stream_pixels_per_mm.recip());
        if matches!(touch.phase, TouchPhase::Moved | TouchPhase::Ended)
            && let Some(contact) = self.contacts.iter_mut().find(|c| c.id == touch.id)
            && contact.position != position
        {
            contact.position = position;
            self.dirty = true;
        }
        if touch.phase == TouchPhase::Moved {
            return;
        }
        // The release position can include the last movement; emit it before
        // the contact set changes and ends the previous gesture.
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
