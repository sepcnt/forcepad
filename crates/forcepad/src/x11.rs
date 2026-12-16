//! XInput 2.4 gesture events on X11 and XWayland.
//!
//! Negotiate XI 2.4 and select [`event_mask`] on the target window.
//! Merge its words with any existing selection for the same device before
//! calling XISelectEvents. Route by `sourceid` to one [`Pointer`] per device.

use x11rb::protocol::{
    Event,
    xinput::{self, GesturePinchEventFlags, GestureSwipeEventFlags},
};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};

/// XI2 uses 32-bit words. SwipeEnd is the first bit of the second word.
pub fn event_mask(deviceid: xinput::DeviceId) -> xinput::EventMask {
    let mut words = [0u32; 2];
    for event in xinput::GESTURE_PINCH_BEGIN_EVENT..=xinput::GESTURE_SWIPE_END_EVENT {
        words[usize::from(event / 32)] |= 1 << (event % 32);
    }
    xinput::EventMask {
        deviceid,
        mask: words.into_iter().map(Into::into).collect(),
    }
}

/// Tracks XI2's absolute pinch scale to produce relative ratios.
#[derive(Default)]
pub struct Pointer {
    scale: Option<f64>,
}

impl Pointer {
    /// Consume a decoded x11rb event. Ordinary pointer and wheel events are ignored.
    pub fn event(&mut self, event: &Event) -> Option<Gesture> {
        use Event::*;
        let (kind, phase, fingers, delta) = match event {
            XinputGesturePinchBegin(e) | XinputGesturePinchUpdate(e) | XinputGesturePinchEnd(e) => {
                let cancelled = u32::from(e.flags)
                    & u32::from(GesturePinchEventFlags::GESTURE_PINCH_CANCELLED)
                    != 0;
                let phase = match event {
                    XinputGesturePinchBegin(_) => Phase::Began,
                    XinputGesturePinchUpdate(_) => Phase::Changed,
                    _ if cancelled => Phase::Cancelled,
                    _ => Phase::Ended,
                };
                let previous = if phase == Phase::Began {
                    1.0
                } else {
                    self.scale.unwrap_or(1.0)
                };
                let current = if e.scale > 0 {
                    fixed(e.scale)
                } else {
                    previous
                };
                self.scale = matches!(phase, Phase::Began | Phase::Changed).then_some(current);
                let delta = Delta {
                    translation: Vector::new(fixed(e.delta_x), fixed(e.delta_y)),
                    scale: current / previous,
                    rotation: fixed(e.delta_angle).to_radians(),
                };
                (Kind::Transform, phase, e.detail, delta)
            }
            XinputGestureSwipeBegin(e) | XinputGestureSwipeUpdate(e) | XinputGestureSwipeEnd(e) => {
                let cancelled = u32::from(e.flags)
                    & u32::from(GestureSwipeEventFlags::GESTURE_SWIPE_CANCELLED)
                    != 0;
                let phase = match event {
                    XinputGestureSwipeBegin(_) => Phase::Began,
                    XinputGestureSwipeUpdate(_) => Phase::Changed,
                    _ if cancelled => Phase::Cancelled,
                    _ => Phase::Ended,
                };
                let delta = Delta::pan(Vector::new(fixed(e.delta_x), fixed(e.delta_y)));
                (Kind::Swipe, phase, e.detail, delta)
            }
            _ => return None,
        };
        Some(Gesture {
            fingers: Some(fingers),
            ..Gesture::new(kind, phase, Unit::Pixels, delta)
        })
    }
}

fn fixed(value: xinput::Fp1616) -> f64 {
    f64::from(value) / 65536.0
}
