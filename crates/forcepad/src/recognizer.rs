use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};
use arrayvec::ArrayVec;

/// A physical contact. IDs must be unique within a frame and stable until lift.
#[derive(Debug, Clone, Copy)]
pub struct Contact {
    /// Device-local tracking ID.
    pub id: u64,
    /// Device position in millimetres, x right and y down.
    pub position: Vector,
}

/// Physical activation distances, independent of display DPI or sampling rate.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Centroid displacement in millimetres.
    pub pan_mm: f64,
    /// RMS radial or tangential finger travel in millimetres.
    pub deformation_mm: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            pan_mm: 0.6,
            deformation_mm: 0.45,
        }
    }
}

/// Recognizes two-finger pans, multi-finger swipes and simultaneous pinch/twist.
///
/// The first frame establishes an anchor. Independent motion gates accumulate
/// sub-threshold travel from that anchor, rather than dropping slow gestures.
/// Each gate remains open until the contact set changes. A swipe is translation
/// only; use the two-finger transform path for multi-axis editing.
///
/// One instance per device. Uses ten inline contact slots; an overfull frame cancels.
#[derive(Debug, Default)]
pub struct Recognizer {
    thresholds: Thresholds,
    anchors: ArrayVec<Contact, 10>,
    center: Vector,
    energy: f64,
    active: Option<Kind>,
    applied: Delta,
    pan: bool,
    deform: bool,
}

impl Recognizer {
    /// Start with custom physical thresholds.
    pub fn new(thresholds: Thresholds) -> Self {
        Self {
            thresholds,
            ..Self::default()
        }
    }

    /// Supply all live contacts at once, even if only one moved. Order is irrelevant.
    /// An empty frame means all fingers lifted.
    pub fn update(&mut self, contacts: &[Contact]) -> Option<Gesture> {
        if contacts.len() < 2 {
            return self.finish(Phase::Ended);
        }
        let center = centroid(contacts);
        let Some((dot, cross)) = self.correlation(contacts, center) else {
            let interrupted = self.cancel();
            if self.anchors.try_extend_from_slice(contacts).is_err() {
                return interrupted;
            }
            self.center = center;
            self.energy = contacts
                .iter()
                .map(|c| {
                    let p = c.position - center;
                    p.dot(p)
                })
                .sum();
            return interrupted;
        };

        // Complex least-squares fit around the centroid. Translation is orthogonal
        // to rotation and dilation, even during a pinch about a moving pivot.
        let travel = center - self.center;
        self.pan |= travel.dot(travel) >= self.thresholds.pan_mm * self.thresholds.pan_mm;
        let mut total = Delta::IDENTITY;
        if self.pan {
            total.translation = travel;
        }
        if self.energy > 0.0 && self.active != Some(Kind::Swipe) {
            let magnitude = libm::hypot(dot, cross);
            let offset = libm::hypot(dot - self.energy, cross);
            let rms = offset / libm::sqrt(self.energy * contacts.len() as f64);
            self.deform |= rms >= self.thresholds.deformation_mm;
            if self.deform && magnitude > 0.0 {
                total.scale = magnitude / self.energy;
                total.rotation = libm::atan2(cross, dot);
            } else {
                total.scale = self.applied.scale;
                total.rotation = self.applied.rotation;
            }
        }
        if self.active.is_none() && !self.pan && !self.deform {
            return None;
        }
        let phase = if self.active.is_some() {
            Phase::Changed
        } else {
            Phase::Began
        };
        let kind = *self
            .active
            .get_or_insert(if self.pan && !self.deform && contacts.len() >= 3 {
                Kind::Swipe
            } else {
                Kind::Transform
            });
        if kind == Kind::Swipe {
            total = Delta::pan(travel);
        }
        let turn = total.rotation - self.applied.rotation;
        let delta = Delta {
            translation: total.translation - self.applied.translation,
            scale: total.scale / self.applied.scale,
            rotation: wrap_radians(turn),
        };
        self.applied = total;
        Some(self.event(kind, phase, delta))
    }

    /// Discard a stream on loss of focus or device removal.
    pub fn cancel(&mut self) -> Option<Gesture> {
        self.finish(Phase::Cancelled)
    }

    fn finish(&mut self, phase: Phase) -> Option<Gesture> {
        let event = self
            .active
            .take()
            .map(|kind| self.event(kind, phase, Delta::IDENTITY));
        self.anchors.clear();
        self.applied = Delta::IDENTITY;
        self.pan = false;
        self.deform = false;
        event
    }

    fn event(&self, kind: Kind, phase: Phase, delta: Delta) -> Gesture {
        Gesture {
            fingers: Some(self.anchors.len() as u32),
            ..Gesture::new(kind, phase, Unit::Millimetres, delta)
        }
    }

    fn correlation(&self, contacts: &[Contact], center: Vector) -> Option<(f64, f64)> {
        if self.anchors.len() != contacts.len() {
            return None;
        }
        let (mut dot, mut cross) = (0.0, 0.0);
        for c in contacts {
            let anchor = self.anchors.iter().find(|a| a.id == c.id)?;
            let a = anchor.position - self.center;
            let b = c.position - center;
            dot += a.dot(b);
            cross += a.cross(b);
        }
        Some((dot, cross))
    }
}

fn centroid(contacts: &[Contact]) -> Vector {
    let sum = contacts
        .iter()
        .fold(Vector::ZERO, |sum, c| sum + c.position);
    sum.scaled(1.0 / contacts.len() as f64)
}

fn wrap_radians(turn: f64) -> f64 {
    use core::f64::consts::{PI, TAU};
    if turn > PI {
        turn - TAU
    } else if turn < -PI {
        turn + TAU
    } else {
        turn
    }
}
