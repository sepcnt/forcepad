//! Windows precision touchpad input and Direct Manipulation transforms.
//!
//! Use one API per window. For the newer Windows 11 pointer API, hold a
//! [`Touchpad`] on the owner thread and dispatch messages synchronously. For
//! applications already managing a Direct Manipulation viewport, feed its
//! absolute content matrices into [`Manipulation`] instead.

mod precision;
pub use precision::{PrecisionOptions, PrecisionTouchpad};

use std::{collections::HashMap, io, mem, ptr};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::{
            Input::Pointer::{
                GetPointerType, POINTER_FLAG_CANCELED, POINTER_FLAG_INCONTACT, POINTER_TOUCH_INFO,
            },
            WindowsAndMessaging::{
                PT_TOUCHPAD, SystemParametersInfoW, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE,
            },
        },
    },
    core::{BOOL, w},
};

use crate::{Contact, Delta, Gesture, Kind, Phase, Recognizer, Unit, Vector};

type Register = unsafe extern "system" fn(HWND, BOOL) -> BOOL;
type History = unsafe extern "system" fn(u32, *mut u32, *mut u32, *mut POINTER_TOUCH_INFO) -> BOOL;
type Proc = unsafe extern "system" fn() -> isize;

struct Api {
    register: Register,
    history: History,
}

impl Api {
    fn load() -> io::Result<Self> {
        let unsupported = || {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Windows touchpad pointer APIs unavailable",
            )
        };
        // SAFETY: user32 is statically imported by GetPointerType and stays loaded.
        let user32 = unsafe { GetModuleHandleW(w!("user32.dll")) };
        if user32.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both C strings are static. Use named exports, not unverified
        // ordinal addresses on downlevel builds.
        let (register, history) = unsafe {
            (
                GetProcAddress(user32, c"RegisterTouchpadCapableWindow".as_ptr().cast()),
                GetProcAddress(
                    user32,
                    c"GetPointerFrameTouchpadInfoHistory".as_ptr().cast(),
                ),
            )
        };
        // SAFETY: the Winuser.h signatures use WINAPI, DWORD counts and
        // POINTER_TOUCH_INFO, matching the ABI aliases above.
        Ok(unsafe {
            Self {
                register: mem::transmute::<Proc, Register>(register.ok_or_else(unsupported)?),
                history: mem::transmute::<Proc, History>(history.ok_or_else(unsupported)?),
            }
        })
    }
}

/// A borrowed device frame, delivered oldest first even for coalesced input.
#[derive(Debug)]
pub struct Frame<'a> {
    /// An opaque source key, valid during the device's lifetime.
    pub device: usize,
    /// Native millisecond clock, wrapping at 32 bits.
    pub time_ms: u32,
    /// Pointer anchor in screen pixels, not the position of a finger.
    pub cursor: Vector,
    /// All contacts still down, measured in millimetres from the pad origin.
    pub contacts: &'a [Contact],
    /// Cancel the gesture rather than interpreting a lift as a release.
    pub cancelled: bool,
}

/// Exclusive touchpad registration for an application-owned window.
pub struct Touchpad<W> {
    _window: W,
    hwnd: HWND,
    api: Api,
    packets: Vec<POINTER_TOUCH_INFO>,
    contacts: Vec<Contact>,
    last_frame: Option<(usize, u32)>,
}

impl<W: HasWindowHandle> Touchpad<W> {
    /// Register a Win32 window. Drop this value before destroying its window.
    /// Returns `Unsupported` if the named operating system exports are absent.
    pub fn attach(window: W) -> io::Result<Self> {
        let api = Api::load()?;
        let RawWindowHandle::Win32(raw) =
            window.window_handle().map_err(io::Error::other)?.as_raw()
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected Win32 HWND",
            ));
        };
        // SAFETY: the window borrow spans the registration; the call stores no Rust pointers.
        if unsafe { (api.register)(raw.hwnd.get() as HWND, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            _window: window,
            hwnd: raw.hwnd.get() as HWND,
            api,
            packets: Vec::new(),
            contacts: Vec::new(),
            last_frame: None,
        })
    }

    /// Call from the registered window's WndProc before reading another message.
    /// `true` means consume the message even if another pointer already supplied
    /// the frame. Forwarding it to DefWindowProc would synthesize a duplicate scroll.
    pub fn dispatch(
        &mut self,
        message: u32,
        wparam: usize,
        mut receive: impl FnMut(Frame<'_>),
    ) -> io::Result<bool> {
        if !matches!(message, WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP) {
            return Ok(false);
        }
        let id = (wparam & 0xffff) as u32;
        let mut kind = 0;
        // SAFETY: the pointer type output lives for this call.
        if unsafe { GetPointerType(id, &mut kind) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if kind != PT_TOUCHPAD {
            return Ok(false);
        }

        let (mut frames, mut width) = (0, 0);
        // SAFETY: a null output buffer queries the two required dimensions.
        if unsafe { (self.api.history)(id, &mut frames, &mut width, ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let count = (frames as usize)
            .checked_mul(width as usize)
            .ok_or(io::ErrorKind::InvalidData)?;
        if count == 0 {
            return Ok(true);
        }
        self.packets.resize_with(count, POINTER_TOUCH_INFO::default);
        // SAFETY: the initialized output slice covers frames * width entries.
        // The OS treats both dimensions as input capacities and output sizes.
        if unsafe { (self.api.history)(id, &mut frames, &mut width, self.packets.as_mut_ptr()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let used = frames as usize * width as usize;
        if used == 0 {
            return Ok(true);
        }

        let newest = self.packets[0].pointerInfo;
        let token = (newest.sourceDevice as usize, newest.frameId);
        if self.last_frame == Some(token) {
            return Ok(true);
        }
        self.last_frame = Some(token);
        for packets in self.packets[..used].chunks_exact(width as usize).rev() {
            let head = packets[0].pointerInfo;
            let cursor = head.ptPixelLocation;
            let mut cancelled = false;
            self.contacts.clear();
            for packet in packets {
                let info = packet.pointerInfo;
                cancelled |= info.pointerFlags & POINTER_FLAG_CANCELED != 0;
                if info.pointerFlags & POINTER_FLAG_INCONTACT != 0 {
                    let p = info.ptHimetricLocation;
                    self.contacts.push(Contact {
                        id: u64::from(info.pointerId),
                        position: Vector::new(f64::from(p.x), f64::from(p.y)).scaled(0.01),
                    });
                }
            }
            receive(Frame {
                device: head.sourceDevice as usize,
                time_ms: head.dwTime,
                cursor: Vector::new(f64::from(cursor.x), f64::from(cursor.y)),
                contacts: &self.contacts,
                cancelled,
            });
        }
        Ok(true)
    }
}

impl<W> Drop for Touchpad<W> {
    fn drop(&mut self) {
        // SAFETY: unregister the same handle before releasing the owner.
        unsafe { (self.api.register)(self.hwnd, 0) };
    }
}

/// User preferences affecting two-finger gestures. The low-level [`Touchpad`]
/// returns unmodified contact positions; [`Gestures`] applies these settings.
#[derive(Clone, Copy, Debug)]
pub struct Preferences {
    /// Two-finger pan is enabled.
    pub pan: bool,
    /// Pinch to zoom is enabled.
    pub zoom: bool,
    /// Reverse the direction of content movement relative to finger travel.
    pub reversed: bool,
}

impl Preferences {
    /// Read the active Windows Precision Touchpad preferences without modifying them.
    pub fn current() -> io::Result<Self> {
        // WinUser.h: TOUCHPAD_PARAMETERS_V1 has three leading UINT/enum fields,
        // two 32-bit BOOL bitfields and six trailing enum/UINT fields.
        #[derive(Default)]
        #[repr(C)]
        struct Parameters {
            version: u32,
            contacts: u32,
            legacy: u32,
            status: u32,
            settings: u32,
            tuning: [u32; 6],
        }
        const SPI_GETTOUCHPADPARAMETERS: u32 = 0x00ae;
        let mut params = Parameters {
            version: 1,
            ..Parameters::default()
        };
        // SAFETY: params has the exact V1 layout and remains writable for this call.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETTOUCHPADPARAMETERS,
                size_of::<Parameters>() as u32,
                ptr::from_mut(&mut params).cast(),
                0,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            pan: params.settings & (1 << 7) != 0,
            zoom: params.settings & (1 << 8) != 0,
            reversed: params.settings & (1 << 9) != 0,
        })
    }
}

#[derive(Default)]
struct Device {
    recognizer: Recognizer,
    visible: bool,
}

impl Device {
    fn apply(&mut self, mut event: Gesture, prefs: Preferences) -> Option<Gesture> {
        if matches!(event.phase, Phase::Ended | Phase::Cancelled) {
            return mem::take(&mut self.visible).then_some(event);
        }
        if !prefs.pan {
            event.delta.translation = Vector::ZERO;
        } else if prefs.reversed {
            event.delta.translation = event.delta.translation.scaled(-1.0);
        }
        if !prefs.zoom {
            event.delta.scale = 1.0;
        }
        if event.delta == Delta::IDENTITY {
            return None;
        }
        // A disabled axis may have opened the raw stream before the first
        // visible motion. Do not expose a Changed without a matching Began.
        if !mem::replace(&mut self.visible, true) {
            event.phase = Phase::Began;
        }
        Some(event)
    }
}

/// A window registration with per-device recognition and Windows preferences.
pub struct Gestures<W> {
    pad: Touchpad<W>,
    devices: HashMap<usize, Device>,
    prefs: Preferences,
}

impl<W: HasWindowHandle> Gestures<W> {
    /// Attach an application-owned window. Unsupported systems can use
    /// standard mouse wheel dispatch instead.
    pub fn attach(window: W) -> io::Result<Self> {
        Ok(Self {
            pad: Touchpad::attach(window)?,
            devices: HashMap::new(),
            prefs: Preferences::current()?,
        })
    }

    #[cfg(feature = "winit")]
    pub(crate) fn owns(&self, hwnd: HWND) -> bool {
        self.pad.hwnd == hwnd
    }

    /// Forward a pointer message. Consume it if this returns true.
    pub fn dispatch(
        &mut self,
        message: u32,
        wparam: usize,
        mut emit: impl FnMut(Gesture),
    ) -> io::Result<bool> {
        if message == WM_POINTERDOWN {
            self.prefs = Preferences::current()?;
        }
        self.pad.dispatch(message, wparam, |frame| {
            let device = self.devices.entry(frame.device).or_default();
            let raw = if frame.cancelled {
                device.recognizer.cancel()
            } else {
                device.recognizer.update(frame.contacts)
            };
            if let Some(event) = raw.and_then(|event| device.apply(event, self.prefs)) {
                emit(event);
            }
        })
    }

    /// Cancel visible streams on focus loss or device removal.
    pub fn cancel(&mut self, mut emit: impl FnMut(Gesture)) {
        for device in self.devices.values_mut() {
            if let Some(raw) = device.recognizer.cancel()
                && let Some(event) = device.apply(raw, self.prefs)
            {
                emit(event);
            }
        }
    }
}

/// Converts cumulative Direct Manipulation content transforms into incremental
/// deltas. This adapter does not register or reset an application's COM viewport.
#[derive(Debug, Default)]
pub struct Manipulation {
    previous: Delta,
    active: bool,
}

impl Manipulation {
    /// Feed a six-float matrix from `IDirectManipulationContent::GetContentTransform`.
    /// Begin at identity or call [`Self::rebase`] with the initial viewport matrix.
    pub fn update(&mut self, matrix: [f32; 6]) -> Gesture {
        let current = decode(matrix);
        let old = mem::replace(&mut self.previous, current);
        let phase = if self.active {
            Phase::Changed
        } else {
            Phase::Began
        };
        self.active = true;
        let scale = current.scale / old.scale;
        let angle = current.rotation - old.rotation;
        let (sin, cos) = angle.sin_cos();
        let v = old.translation;
        // M_new * inverse(M_previous), including translation about the original pivot.
        let offset = Vector::new(cos * v.x - sin * v.y, sin * v.x + cos * v.y).scaled(scale);
        let delta = Delta {
            translation: current.translation - offset,
            scale,
            rotation: sin.atan2(cos),
        };
        Gesture::new(Kind::Transform, phase, Unit::Pixels, delta)
    }

    /// Reset the transform origin when the host repositions content.
    pub fn rebase(&mut self, matrix: [f32; 6]) {
        self.previous = decode(matrix);
    }

    /// End the current sequence and reset its cumulative matrix.
    pub fn finish(&mut self, cancelled: bool) -> Option<Gesture> {
        if !mem::take(&mut self.active) {
            return None;
        }
        self.previous = Delta::IDENTITY;
        let phase = if cancelled {
            Phase::Cancelled
        } else {
            Phase::Ended
        };
        Some(Gesture::new(
            Kind::Transform,
            phase,
            Unit::Pixels,
            Delta::IDENTITY,
        ))
    }
}

fn decode(matrix: [f32; 6]) -> Delta {
    let [a, b, _, _, x, y] = matrix.map(f64::from);
    Delta {
        translation: Vector::new(x, y),
        scale: a.hypot(b),
        rotation: b.atan2(a),
    }
}
