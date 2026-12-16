//! Wayland pointer gestures and finger-axis scroll frames.
//!
//! Keep a receiver per seat's pointer. Feed it borrowed events from your
//! `Dispatch` implementations. Use `zwp_pointer_gestures_v1` version 1 or later
//! for pinch/swipe, v3 for hold, and a v5+ `wl_pointer` for framed scrolling.

use std::mem;

use wayland_client::{
    WEnum,
    protocol::wl_pointer::{Axis, AxisSource, Event as PointerEvent},
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1::Event as Hold, zwp_pointer_gesture_pinch_v1::Event as Pinch,
    zwp_pointer_gesture_swipe_v1::Event as Swipe,
};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};

/// Per-pointer state. Absolute Wayland pinch factors become incremental ratios.
#[derive(Debug, Default)]
pub struct Pointer {
    fingers: Option<u32>,
    scale: Option<f64>,
    frame: AxisFrame,
    scrolling: u8,
}

impl Pointer {
    /// Dispatch a pinch, including simultaneous movement and rotation.
    pub fn pinch(&mut self, event: &Pinch) -> Option<Gesture> {
        let (phase, delta) = match *event {
            Pinch::Begin { fingers, .. } => {
                self.fingers = Some(fingers);
                self.scale = Some(1.0);
                (Phase::Began, Delta::IDENTITY)
            }
            Pinch::Update {
                dx,
                dy,
                scale,
                rotation,
                ..
            } => {
                let previous = self.scale?;
                self.scale = Some(scale);
                (
                    Phase::Changed,
                    Delta {
                        translation: Vector::new(dx, dy),
                        scale: scale / previous,
                        rotation: rotation.to_radians(),
                    },
                )
            }
            Pinch::End { cancelled, .. } => {
                self.scale = None;
                (terminal(cancelled), Delta::IDENTITY)
            }
            _ => return None,
        };
        self.emit(Kind::Transform, phase, delta)
    }

    /// Dispatch a multi-finger swipe.
    pub fn swipe(&mut self, event: &Swipe) -> Option<Gesture> {
        let (phase, delta) = match *event {
            Swipe::Begin { fingers, .. } => {
                self.fingers = Some(fingers);
                (Phase::Began, Delta::IDENTITY)
            }
            Swipe::Update { dx, dy, .. } => (Phase::Changed, Delta::pan(Vector::new(dx, dy))),
            Swipe::End { cancelled, .. } => (terminal(cancelled), Delta::IDENTITY),
            _ => return None,
        };
        self.emit(Kind::Swipe, phase, delta)
    }

    /// Dispatch a hold. A compositor may cancel a hold to begin another gesture.
    pub fn hold(&mut self, event: &Hold) -> Option<Gesture> {
        let phase = match *event {
            Hold::Begin { fingers, .. } => {
                self.fingers = Some(fingers);
                Phase::Began
            }
            Hold::End { cancelled, .. } => terminal(cancelled),
            _ => return None,
        };
        self.emit(Kind::Hold, phase, Delta::IDENTITY)
    }

    /// Dispatch every `wl_pointer` event, including Frame. Only finger scroll
    /// is consumed. Each frame produces at most one two-dimensional delta.
    pub fn scroll(&mut self, event: &PointerEvent) -> Option<Gesture> {
        match *event {
            PointerEvent::AxisSource { axis_source } => {
                self.frame.finger = Some(matches!(axis_source, WEnum::Value(AxisSource::Finger)));
            }
            PointerEvent::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                match axis {
                    Axis::HorizontalScroll => self.frame.delta.x += value,
                    Axis::VerticalScroll => self.frame.delta.y += value,
                    _ => return None,
                }
                self.frame.moving |= mask(axis);
            }
            PointerEvent::AxisStop {
                axis: WEnum::Value(axis),
                ..
            } => {
                self.frame.stopped |= mask(axis);
            }
            PointerEvent::Frame => return self.flush(),
            PointerEvent::Leave { .. } => {
                self.frame = AxisFrame::default();
                if mem::take(&mut self.scrolling) != 0 {
                    return Some(Gesture::new(
                        Kind::Scroll,
                        Phase::Cancelled,
                        Unit::Logical,
                        Delta::IDENTITY,
                    ));
                }
            }
            _ => {}
        }
        None
    }

    fn emit(&mut self, kind: Kind, phase: Phase, delta: Delta) -> Option<Gesture> {
        let fingers = self.fingers?;
        if matches!(phase, Phase::Ended | Phase::Cancelled) {
            self.fingers = None;
        }
        Some(Gesture {
            fingers: Some(fingers),
            ..Gesture::new(kind, phase, Unit::Logical, delta)
        })
    }

    fn flush(&mut self) -> Option<Gesture> {
        let frame = mem::take(&mut self.frame);
        let was_active = self.scrolling != 0;
        if !frame.finger.unwrap_or(was_active) || (frame.moving | frame.stopped) == 0 {
            return None;
        }
        self.scrolling = (self.scrolling | frame.moving) & !frame.stopped;
        let phase = match (was_active, self.scrolling != 0) {
            (true, true) => Phase::Changed,
            (true, false) => Phase::Ended,
            (false, true) => Phase::Began,
            (false, false) if frame.moving != 0 => Phase::Discrete,
            (false, false) => return None,
        };
        Some(Gesture::new(
            Kind::Scroll,
            phase,
            Unit::Logical,
            Delta::pan(frame.delta),
        ))
    }
}

#[derive(Debug, Default)]
struct AxisFrame {
    finger: Option<bool>,
    moving: u8,
    stopped: u8,
    delta: Vector,
}

fn mask(axis: Axis) -> u8 {
    match axis {
        Axis::HorizontalScroll => 1,
        Axis::VerticalScroll => 2,
        _ => 0,
    }
}

fn terminal(cancelled: i32) -> Phase {
    if cancelled == 0 {
        Phase::Ended
    } else {
        Phase::Cancelled
    }
}
