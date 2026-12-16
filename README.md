# Forcepad

[![CI](https://github.com/sepcnt/forcepad/actions/workflows/ci.yml/badge.svg)](https://github.com/sepcnt/forcepad/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/forcepad.svg)](https://crates.io/crates/forcepad)
[![Documentation](https://docs.rs/forcepad/badge.svg)](https://docs.rs/forcepad)
[![License: MIT or Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Native trackpad and touchscreen gestures for winit. Pan, pinch, rotate and
swipe through one event API, without replacing your event loop.

## Use it

```sh
cargo add forcepad
```

See the [winit example](crates/forcepad/examples/gestures.rs) for a complete
application. Install `forcepad::winit::Gestures` on the event loop builder,
attach your window on resume, forward `WindowEvent` and flush in
`about_to_wait`. Native input comes through `user_event`. On Windows, also
call `update(now)` there and honor its next wake deadline for native inertia.

| Platform | Input |
| :-- | :-- |
| Windows | Direct Manipulation with system rails and inertia; Precision Touchpad raw frames as fallback |
| macOS | AppKit trackpad gestures, precision scroll and its native momentum phases |
| Wayland and X11 | Compositor gestures and XInput 2.4; X11 keeps fractional scroll lines |
| iOS | Simultaneous UIKit pan, pinch and rotation |
| Android | Touchscreen gestures from winit contacts; enable the matching winit activity feature |
| Web | Touch gestures, plus trackpad pinch and wheel on a canvas that owns its scroll events |

For host-managed inputs, see the
[native examples](crates/forcepad/examples/native.rs). Use one input source per
device to avoid handling a gesture twice. For a canvas that zooms around its own
pivot, use `gesture.delta_at(pivot_in_window_pixels)`. Windows delivers native
physical-pixel deltas without DPI conversion; rails and inertia can be disabled
before attaching.

With `default-features = false`, the allocation-free core supports `no_std`.
Feed complete contact frames into `Recognizer`, or filter existing gesture
deltas with `Smoother`. Translation units vary by source; scale is a ratio and
rotation is in clockwise radians.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
