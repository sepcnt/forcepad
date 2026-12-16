//! Adapter for AppKit responder events on macOS.
//!
//! Forward events from `scrollWheel:`, `magnifyWithEvent:`, `rotateWithEvent:`,
//! `swipeWithEvent:` and `smartMagnifyWithEvent:`. Coarse wheel ticks are ignored.
//! AppKit also exposes precision scroll events on some mice: this is not a
//! hardware-origin detector.

use objc2_app_kit::{NSEvent, NSEventPhase, NSEventType};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};

/// Convert one native event. System scroll direction preferences are already applied.
pub fn gesture(event: &NSEvent) -> Option<Gesture> {
    let (kind, phase, delta) = match event.r#type() {
        NSEventType::ScrollWheel if event.hasPreciseScrollingDeltas() => {
            let inertia = event.momentumPhase();
            let (kind, phase) = if inertia.is_empty() {
                (Kind::Scroll, event.phase())
            } else {
                (Kind::Momentum, inertia)
            };
            let offset = Vector::new(-event.scrollingDeltaX(), -event.scrollingDeltaY());
            (kind, phase, Delta::pan(offset))
        }
        NSEventType::Magnify => (
            Kind::Transform,
            event.phase(),
            Delta {
                scale: 1.0 + event.magnification(),
                ..Delta::IDENTITY
            },
        ),
        NSEventType::Rotate => (
            Kind::Transform,
            event.phase(),
            Delta {
                rotation: -f64::from(event.rotation()).to_radians(),
                ..Delta::IDENTITY
            },
        ),
        NSEventType::Swipe => {
            let direction = Vector::new(-event.deltaX(), -event.deltaY());
            return Some(Gesture::new(
                Kind::Swipe,
                Phase::Discrete,
                Unit::Direction,
                Delta::pan(direction),
            ));
        }
        NSEventType::SmartMagnify => {
            return Some(Gesture::new(
                Kind::SmartZoom,
                Phase::Discrete,
                Unit::Logical,
                Delta::IDENTITY,
            ));
        }
        _ => return None,
    };
    Some(Gesture::new(
        kind,
        decode_phase(phase)?,
        Unit::Logical,
        delta,
    ))
}

fn decode_phase(phase: NSEventPhase) -> Option<Phase> {
    if phase.contains(NSEventPhase::Cancelled) {
        Some(Phase::Cancelled)
    } else if phase.contains(NSEventPhase::Ended) {
        Some(Phase::Ended)
    } else if phase.contains(NSEventPhase::Began) {
        Some(Phase::Began)
    } else if phase.contains(NSEventPhase::Changed) {
        Some(Phase::Changed)
    } else if phase.is_empty() {
        Some(Phase::Discrete)
    } else {
        None
    }
}
