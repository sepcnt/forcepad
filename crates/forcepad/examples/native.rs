//! Integration snippets, compiled as a library against the current desktop API.
//! The host owns its event loop, windows and rendering.

#[cfg(windows)]
/// One registration per window. Return zero from WndProc when this returns
/// true, and cancel the stream on focus loss.
pub fn message(
    input: &mut forcepad::windows::Gestures<raw_window_handle::WindowHandle<'_>>,
    msg: u32,
    wparam: usize,
    emit: impl FnMut(forcepad::Gesture),
) -> std::io::Result<bool> {
    if msg == windows_sys::Win32::UI::WindowsAndMessaging::WM_KILLFOCUS {
        input.cancel(emit);
        return Ok(false);
    }
    input.dispatch(msg, wparam, emit)
}

#[cfg(target_os = "macos")]
/// An NSResponder handler. Return false to defer unrelated events to super.
pub fn handle(event: &objc2_app_kit::NSEvent, emit: impl FnOnce(forcepad::Gesture)) -> bool {
    if let Some(event) = forcepad::appkit::gesture(event) {
        emit(event);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
/// Host-side Wayland registration and event dispatch.
pub mod wayland {
    use forcepad::wayland::Pointer;
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, protocol::wl_pointer};
    use wayland_protocols::wp::pointer_gestures::zv1::client::{
        zwp_pointer_gesture_hold_v1 as hold, zwp_pointer_gesture_pinch_v1 as pinch,
        zwp_pointer_gesture_swipe_v1 as swipe, zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
    };

    /// Use a separate receiver per pointer. This example has a single seat.
    #[derive(Default)]
    pub struct State(Pointer);

    /// Lifetime of the host's gesture subscriptions.
    pub struct Listeners {
        pinch: pinch::ZwpPointerGesturePinchV1,
        swipe: swipe::ZwpPointerGestureSwipeV1,
        hold: Option<hold::ZwpPointerGestureHoldV1>,
    }

    impl Listeners {
        /// Bind to the seat pointer once, after acquiring pointer capability.
        pub fn new(
            manager: &ZwpPointerGesturesV1,
            pointer: &wl_pointer::WlPointer,
            qh: &QueueHandle<State>,
        ) -> Self {
            Self {
                pinch: manager.get_pinch_gesture(pointer, qh, ()),
                swipe: manager.get_swipe_gesture(pointer, qh, ()),
                hold: (manager.version() >= 3).then(|| manager.get_hold_gesture(pointer, qh, ())),
            }
        }
    }

    impl Drop for Listeners {
        fn drop(&mut self) {
            self.pinch.destroy();
            self.swipe.destroy();
            if let Some(hold) = self.hold.take() {
                hold.destroy();
            }
        }
    }

    macro_rules! handler {
        ($proxy:ty, $event:ty, $method:ident) => {
            impl Dispatch<$proxy, ()> for State {
                fn event(
                    state: &mut Self,
                    _: &$proxy,
                    event: $event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    if let Some(gesture) = state.0.$method(&event) {
                        println!("{gesture:?}");
                    }
                }
            }
        };
    }

    handler!(pinch::ZwpPointerGesturePinchV1, pinch::Event, pinch);
    handler!(swipe::ZwpPointerGestureSwipeV1, swipe::Event, swipe);
    handler!(hold::ZwpPointerGestureHoldV1, hold::Event, hold);
    handler!(wl_pointer::WlPointer, wl_pointer::Event, scroll);
}
