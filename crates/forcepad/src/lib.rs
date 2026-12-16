//! Touchpad gestures from native window events or raw, device-relative contact frames.
//!
//! Feed **one** source for a device. Platform gesture streams are already recognized;
//! never send them through the contact recognizer a second time.
//!
//! Native adapters borrow the application's event loop. Disable the default
//! features for the allocation-free, no_std recognizer alone.

#![cfg_attr(not(any(feature = "native", feature = "winit")), no_std)]

mod event;
mod recognizer;
mod smoother;

pub use event::{Delta, Gesture, Kind, Phase, Unit, Vector, ViewportMotion, ViewportPose};
pub use recognizer::{Contact, Recognizer, Thresholds};
pub use smoother::Smoother;

#[cfg(all(feature = "native", target_os = "macos"))]
pub mod appkit;
#[cfg(all(feature = "native", target_os = "linux"))]
pub mod wayland;
#[cfg(all(feature = "native", windows))]
pub mod windows;

#[cfg(feature = "winit")]
pub mod winit;
#[cfg(all(feature = "native", target_os = "linux"))]
pub mod x11;
