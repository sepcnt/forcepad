use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use ::windows::Win32::{
    Foundation::{E_FAIL, HWND, RECT},
    Graphics::DirectManipulation::*,
    System::Com::*,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_core::{Error, Ref, Result, implement};
use windows_sys::Win32::UI::{
    Input::Pointer::GetPointerType,
    Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
    WindowsAndMessaging::{DM_POINTERHITTEST, PT_TOUCHPAD},
};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector, ViewportMotion, ViewportPose};

/// Windows touchpad source and Direct Manipulation tuning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrecisionOptions {
    /// Apply Windows' horizontal and vertical rails to two-finger panning.
    pub rails: bool,
    /// Keep Windows' system inertia after the fingers lift.
    pub inertia: bool,
    /// Relative scale change required to begin a pinch. Once engaged, every
    /// native ratio is preserved. Use zero to pass all native changes.
    pub pinch_start: f64,
}

impl Default for PrecisionOptions {
    fn default() -> Self {
        Self {
            rails: true,
            inertia: true,
            pinch_start: 1e-5,
        }
    }
}

struct Movement {
    last: ViewportPose,
    pinching: bool,
    started: bool,
}

impl Default for Movement {
    fn default() -> Self {
        Self {
            last: ViewportPose::IDENTITY,
            pinching: false,
            started: false,
        }
    }
}

impl Movement {
    fn advance(&mut self, current: ViewportPose, onset: f64) -> Option<Gesture> {
        let previous = self.last;
        let ratio = current.scale / previous.scale;
        self.pinching |= (ratio - 1.0).abs() > onset;
        let scale = if self.pinching { ratio } else { 1.0 };
        let translation = current.offset - previous.offset.scaled(scale);
        let delta = Delta {
            translation,
            scale,
            ..Delta::IDENTITY
        };
        if delta == Delta::IDENTITY {
            return None;
        }
        self.last = current;
        let phase = if std::mem::replace(&mut self.started, true) {
            Phase::Changed
        } else {
            Phase::Began
        };
        Some(Gesture {
            viewport: Some(ViewportMotion { previous, current }),
            ..Gesture::new(Kind::Transform, phase, Unit::Pixels, delta)
        })
    }

    fn finish(&mut self, phase: Phase) -> Option<Gesture> {
        self.pinching = false;
        std::mem::take(&mut self.started)
            .then(|| Gesture::new(Kind::Transform, phase, Unit::Pixels, Delta::IDENTITY))
    }
}

struct State {
    motion: Mutex<Movement>,
    interaction: AtomicBool,
    running: AtomicBool,
    resetting: AtomicBool,
    options: PrecisionOptions,
    emit: Box<dyn Fn(Gesture) + Send + Sync>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl State {
    fn motion(&self) -> Result<MutexGuard<'_, Movement>> {
        self.motion.lock().map_err(|_| Error::from_hresult(E_FAIL))
    }

    fn active(&self) -> bool {
        self.interaction.load(Relaxed) || self.running.load(Relaxed)
    }

    fn emit(&self, gesture: Option<Gesture>) {
        if let Some(gesture) = gesture {
            (self.emit)(gesture);
        }
    }
}

#[implement(
    IDirectManipulationViewportEventHandler,
    IDirectManipulationInteractionEventHandler
)]
struct Sink(Arc<State>);

impl IDirectManipulationInteractionEventHandler_Impl for Sink_Impl {
    fn OnInteraction(
        &self,
        _: Ref<IDirectManipulationViewport2>,
        phase: DIRECTMANIPULATION_INTERACTION_TYPE,
    ) -> Result<()> {
        match phase {
            DIRECTMANIPULATION_INTERACTION_BEGIN => {
                self.0.interaction.store(true, Relaxed);
                (self.0.wake)();
            }
            DIRECTMANIPULATION_INTERACTION_END => self.0.interaction.store(false, Relaxed),
            _ => {}
        }
        Ok(())
    }
}

impl IDirectManipulationViewportEventHandler_Impl for Sink_Impl {
    fn OnContentUpdated(
        &self,
        _: Ref<IDirectManipulationViewport>,
        content: Ref<IDirectManipulationContent>,
    ) -> Result<()> {
        if self.0.resetting.load(Relaxed) {
            return Ok(());
        }
        let mut matrix = [0.0; 6];
        // SAFETY: the callback lends a live COM content interface and six f32 outputs.
        unsafe { content.ok()?.GetContentTransform(&mut matrix)? };
        let [scale, _, _, _, x, y] = matrix.map(f64::from);
        if scale > 0.0 && scale.is_finite() && x.is_finite() && y.is_finite() {
            let current = ViewportPose {
                scale,
                offset: Vector::new(x, y),
            };
            let event = self
                .0
                .motion()?
                .advance(current, self.0.options.pinch_start);
            self.0.emit(event);
        }
        Ok(())
    }

    fn OnViewportUpdated(&self, _: Ref<IDirectManipulationViewport>) -> Result<()> {
        Ok(())
    }

    fn OnViewportStatusChanged(
        &self,
        viewport: Ref<IDirectManipulationViewport>,
        current: DIRECTMANIPULATION_STATUS,
        previous: DIRECTMANIPULATION_STATUS,
    ) -> Result<()> {
        let running = matches!(
            current,
            DIRECTMANIPULATION_RUNNING | DIRECTMANIPULATION_INERTIA
        );
        self.0.running.store(running, Relaxed);
        if current == previous {
            return Ok(());
        }
        if current == DIRECTMANIPULATION_RUNNING {
            self.0.resetting.store(false, Relaxed);
            if previous == DIRECTMANIPULATION_INERTIA {
                let end = self.0.motion()?.finish(Phase::Ended);
                self.0.emit(end);
            }
            (self.0.wake)();
        }
        if current == DIRECTMANIPULATION_READY {
            let (end, reset) = {
                let mut motion = self.0.motion()?;
                let end = motion.finish(Phase::Ended);
                let last = std::mem::replace(&mut motion.last, ViewportPose::IDENTITY);
                (end, last != ViewportPose::IDENTITY)
            };
            self.0.emit(end);
            if reset {
                self.0.resetting.store(true, Relaxed);
                // SAFETY: the callback lends the viewport; no mutex is held
                // while its methods may synchronously reenter this handler.
                unsafe {
                    let viewport = viewport.ok()?;
                    let rect = viewport.GetViewportRect()?;
                    viewport.ZoomToRect(0.0, 0.0, rect.right as f32, rect.bottom as f32, false)?;
                }
            }
        }
        Ok(())
    }
}

thread_local! {
    static VIEWPORTS: RefCell<HashMap<usize, IDirectManipulationViewport>> = RefCell::default();
}

unsafe extern "system" fn hit_test(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    _: usize,
    _: usize,
) -> isize {
    if message == DM_POINTERHITTEST {
        let id = (wparam & 0xffff) as u32;
        let mut kind = 0;
        // SAFETY: this message supplies a current pointer ID and the output is local.
        if unsafe { GetPointerType(id, &mut kind) } != 0 && kind == PT_TOUCHPAD
            && let Some(viewport) = VIEWPORTS.with_borrow(|all| all.get(&(hwnd as usize)).cloned())
            // SAFETY: this HWND's thread retains the viewport; TLS is no longer borrowed.
            && unsafe { viewport.SetContact(id) }.is_ok()
        {
            return 0;
        }
    }
    // SAFETY: forward the unchanged parameters down the same subclass chain.
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balances successful CoInitializeEx on this same thread.
        unsafe { CoUninitialize() };
    }
}

/// A native Direct Manipulation viewport for an application-owned HWND.
///
/// Attach, update and drop on the window's thread. Do not also register
/// [`super::Touchpad`] for the same window. There is no added smoothing or
/// conversion to millimetres or logical pixels.
pub struct PrecisionTouchpad<W> {
    hwnd: HWND,
    manager: IDirectManipulationManager,
    viewport: IDirectManipulationViewport,
    updates: IDirectManipulationUpdateManager,
    state: Arc<State>,
    cookie: Option<u32>,
    hooked: bool,
    _window: W,
    _apartment: Apartment,
}

impl<W: HasWindowHandle> PrecisionTouchpad<W> {
    /// Attach with a viewport size in physical pixels. The wake callback
    /// schedules the host's next update. Keep both callbacks nonblocking.
    pub fn attach(
        window: W,
        size: (u32, u32),
        options: PrecisionOptions,
        emit: impl Fn(Gesture) + Send + Sync + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let RawWindowHandle::Win32(handle) =
            window.window_handle().map_err(io::Error::other)?.as_raw()
        else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let hwnd = HWND(handle.hwnd.get() as _);
        if VIEWPORTS.with_borrow(|all| all.contains_key(&(hwnd.0 as usize))) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Direct Manipulation already attached",
            ));
        }
        // SAFETY: initialize COM on the owning thread. Every returned interface
        // and the HWND, which is retained by window, live until teardown.
        let pad = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(io::Error::other)?;
            let apartment = Apartment;
            let manager: IDirectManipulationManager =
                CoCreateInstance(&DirectManipulationManager, None, CLSCTX_INPROC_SERVER)
                    .map_err(io::Error::other)?;
            let updates = manager.GetUpdateManager().map_err(io::Error::other)?;
            let viewport = manager
                .CreateViewport(None, hwnd)
                .map_err(io::Error::other)?;
            Self {
                hwnd,
                manager,
                viewport,
                updates,
                state: Arc::new(State {
                    motion: Mutex::default(),
                    interaction: AtomicBool::default(),
                    running: AtomicBool::default(),
                    resetting: AtomicBool::default(),
                    options,
                    emit: Box::new(emit),
                    wake: Box::new(wake),
                }),
                cookie: None,
                hooked: false,
                _window: window,
                _apartment: apartment,
            }
        };
        pad.configure(size).map_err(io::Error::other)
    }

    fn configure(mut self, size: (u32, u32)) -> Result<Self> {
        let mut config = DIRECTMANIPULATION_CONFIGURATION_INTERACTION
            | DIRECTMANIPULATION_CONFIGURATION_SCALING
            | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_X
            | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_Y;
        if self.state.options.inertia {
            config |= DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_INERTIA;
        }
        if self.state.options.rails {
            config |=
                DIRECTMANIPULATION_CONFIGURATION_RAILS_X | DIRECTMANIPULATION_CONFIGURATION_RAILS_Y;
        }
        // SAFETY: interface calls run on the window thread. AddEventHandler
        // retains the sink until its cookie is removed on drop.
        unsafe {
            self.viewport.ActivateConfiguration(config)?;
            self.viewport
                .SetViewportOptions(DIRECTMANIPULATION_VIEWPORT_OPTIONS_MANUALUPDATE)?;
            self.viewport.SetViewportRect(&bounds(size))?;
            let handler: IDirectManipulationViewportEventHandler = Sink(self.state.clone()).into();
            self.cookie = Some(self.viewport.AddEventHandler(Some(self.hwnd), &handler)?);
            self.manager.Activate(self.hwnd)?;
            self.viewport.Enable()?;
            self.updates.Update(None)?;
            if SetWindowSubclass(self.hwnd.0, Some(hit_test), 0, 0) == 0 {
                return Err(Error::from_thread());
            }
        }
        VIEWPORTS.with_borrow_mut(|all| all.insert(self.hwnd.0 as usize, self.viewport.clone()));
        self.hooked = true;
        Ok(self)
    }

    /// Sample once. True requests another sample while the fingers or native
    /// inertia are active. No idle polling is required.
    pub fn update(&self) -> io::Result<bool> {
        if !self.state.active() {
            return Ok(false);
        }
        // SAFETY: the update manager is live on this COM apartment.
        unsafe { self.updates.Update(None) }.map_err(io::Error::other)?;
        Ok(self.state.active())
    }

    /// Set the physical viewport extent, cancelling an active sequence.
    pub fn resize(&self, width: u32, height: u32) -> io::Result<()> {
        self.cancel()?;
        // SAFETY: the live viewport copies this rectangle synchronously.
        unsafe { self.viewport.SetViewportRect(&bounds((width, height))) }.map_err(io::Error::other)
    }

    /// Cancel on focus loss, suspension, or a host viewport change.
    pub fn cancel(&self) -> io::Result<()> {
        let end = self
            .state
            .motion()
            .map_err(io::Error::other)?
            .finish(Phase::Cancelled);
        self.state.interaction.store(false, Relaxed);
        self.state.running.store(false, Relaxed);
        self.state.emit(end);
        // SAFETY: Stop runs on the owning apartment with the mutex released.
        unsafe { self.viewport.Stop() }.map_err(io::Error::other)
    }
}

fn bounds((width, height): (u32, u32)) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: width.max(1) as i32,
        bottom: height.max(1) as i32,
    }
}

impl<W> Drop for PrecisionTouchpad<W> {
    fn drop(&mut self) {
        // SAFETY: undo registrations while the HWND and apartment remain live.
        unsafe {
            if self.hooked {
                RemoveWindowSubclass(self.hwnd.0, Some(hit_test), 0);
                VIEWPORTS.with_borrow_mut(|all| all.remove(&(self.hwnd.0 as usize)));
            }
            if let Some(cookie) = self.cookie {
                let _ = self.viewport.RemoveEventHandler(cookie);
            }
            let _ = self.manager.Deactivate(self.hwnd);
            let _ = self.viewport.Abandon();
        }
    }
}
