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
`about_to_wait`. Native input comes through `user_event`.

| Platform | Input |
| :-- | :-- |
| Windows 11 | Precision Touchpad contact frames where available; honors pan, zoom and direction settings |
| macOS | Native trackpad gestures and precision scroll |
| Wayland and X11 | Compositor gestures and XInput 2.4 when supported |
| Android, iOS and Web | Touchscreen gestures from winit contacts. On Android, enable the matching winit activity feature. |

For host-managed inputs, see the
[native examples](crates/forcepad/examples/native.rs). Use one input source per
device to avoid handling a gesture twice.

With `default-features = false`, the allocation-free core supports `no_std`.
Feed complete contact frames into `Recognizer`, or filter existing gesture
deltas with `Smoother`. Translation units vary by source; scale is a ratio and
rotation is in clockwise radians.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
