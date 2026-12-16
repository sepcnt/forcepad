use core::{f64::consts::LN_2, time::Duration};

use crate::Delta;

/// Frame-rate independent smoothing for a single view's gesture deltas.
///
/// Feed [`Self::push`] in the input callback and consume [`Self::advance`]
/// at redraw time. Convert translations to a common unit first. Zoom uses
/// logarithmic interpolation so scaling up and down has a symmetric response.
/// Rotation is accumulated, not wrapped, so a full turn is not lost.
///
/// This is a visual filter, not an inertia model: the camera receives only
/// the motion supplied by the device. The last frame consumes the exact
/// remaining displacement instead of burning redraws on an asymptotic tail.
#[derive(Clone, Debug)]
pub struct Smoother {
    half_life: Duration,
    idle: Duration,
    pending: Delta,
}

impl Smoother {
    /// Time needed to halve the unrendered motion. Zero disables smoothing.
    pub const fn new(half_life: Duration) -> Self {
        Self {
            half_life,
            idle: Duration::ZERO,
            pending: Delta::IDENTITY,
        }
    }

    /// Accumulate motion between frames. Scale factors must be positive.
    pub fn push(&mut self, delta: Delta) {
        if delta == Delta::IDENTITY {
            return;
        }
        self.pending.translation = self.pending.translation + delta.translation;
        self.pending.scale *= delta.scale;
        self.pending.rotation += delta.rotation;
        self.idle = Duration::ZERO;
    }

    /// Whether another redraw is needed.
    pub fn is_active(&self) -> bool {
        self.pending != Delta::IDENTITY
    }

    /// Return the next camera increment using the actual elapsed frame time.
    /// After twelve half-lives, less than 1/4096 remains, so finish in one step.
    #[must_use]
    pub fn advance(&mut self, elapsed: Duration) -> Delta {
        if !self.is_active() {
            return Delta::IDENTITY;
        }
        self.idle = self.idle.saturating_add(elapsed);
        if self.idle >= self.half_life.saturating_mul(12) {
            return self.finish();
        }
        let fraction = -libm::expm1(-LN_2 * elapsed.as_secs_f64() / self.half_life.as_secs_f64());
        let step = Delta {
            translation: self.pending.translation.scaled(fraction),
            scale: libm::exp(libm::log(self.pending.scale) * fraction),
            rotation: self.pending.rotation * fraction,
        };
        self.pending.translation = self.pending.translation - step.translation;
        self.pending.scale /= step.scale;
        self.pending.rotation -= step.rotation;
        step
    }

    /// Consume all outstanding motion immediately, for example when toggling
    /// smoothing off. Discard the result to cancel the filter instead.
    pub fn finish(&mut self) -> Delta {
        self.idle = Duration::ZERO;
        core::mem::take(&mut self.pending)
    }
}
