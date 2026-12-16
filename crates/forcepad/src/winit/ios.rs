use std::{cell::RefCell, io, sync::Arc};

use ::winit::{
    event_loop::EventLoopProxy,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject,
    sel,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol};
use objc2_ui_kit::{
    UIGestureRecognizer, UIGestureRecognizerDelegate, UIGestureRecognizerState,
    UIPanGestureRecognizer, UIPinchGestureRecognizer, UIRotationGestureRecognizer, UIView,
};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};

struct Ivars {
    stream: RefCell<Stream>,
    emit: Box<dyn Fn(Gesture)>,
}

define_class!(
    // SAFETY: NSObject has no subclass-specific invariants; UIKit calls the
    // declared selectors with their respective recognizer on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct Sink;

    // SAFETY: NSObjectProtocol imposes no additional requirements.
    unsafe impl NSObjectProtocol for Sink {}

    // SAFETY: this implements UIKit's documented delegate signature.
    unsafe impl UIGestureRecognizerDelegate for Sink {
        #[unsafe(method(gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:))]
        fn simultaneously(&self, _: &UIGestureRecognizer, _: &UIGestureRecognizer) -> bool {
            true
        }
    }

    impl Sink {
        #[unsafe(method(forcepadPan:))]
        fn pan(&self, recognizer: &UIPanGestureRecognizer) {
            let point = recognizer.translationInView(recognizer.view().as_deref());
            self.sample(recognizer, Axis::Pan(Vector::new(point.x, point.y)));
        }

        #[unsafe(method(forcepadPinch:))]
        fn pinch(&self, recognizer: &UIPinchGestureRecognizer) {
            self.sample(recognizer, Axis::Scale(recognizer.scale()));
        }

        #[unsafe(method(forcepadRotate:))]
        fn rotate(&self, recognizer: &UIRotationGestureRecognizer) {
            self.sample(recognizer, Axis::Rotation(recognizer.rotation()));
        }
    }
);

impl Sink {
    fn sample(&self, recognizer: &UIGestureRecognizer, axis: Axis) {
        let event = self.ivars().stream.borrow_mut().update(
            recognizer.state(),
            axis,
            recognizer.numberOfTouches() as u32,
        );
        if let Some(event) = event {
            (self.ivars().emit)(event);
        }
    }

    fn cancel(&self) {
        let event = self.ivars().stream.borrow_mut().cancel();
        if let Some(event) = event {
            (self.ivars().emit)(event);
        }
    }
}

enum Axis {
    Pan(Vector),
    Scale(f64),
    Rotation(f64),
}

impl Axis {
    fn bit(&self) -> u8 {
        match self {
            Self::Pan(_) => 1,
            Self::Scale(_) => 2,
            Self::Rotation(_) => 4,
        }
    }
}

#[derive(Default)]
struct Stream {
    last: Delta,
    active: u8,
    fingers: Option<u32>,
}

impl Stream {
    fn update(
        &mut self,
        state: UIGestureRecognizerState,
        axis: Axis,
        fingers: u32,
    ) -> Option<Gesture> {
        use UIGestureRecognizerState as State;
        let bit = axis.bit();
        let began = state == State::Began;
        let was_active = self.active != 0;
        if began {
            self.active |= bit;
        } else if self.active & bit == 0 {
            return None;
        }
        if fingers != 0 {
            self.fingers = Some(fingers);
        }
        let cancelled = matches!(state, State::Cancelled | State::Failed);
        let ended = state == State::Ended || cancelled;
        if ended {
            self.active &= !bit;
        }
        let mut delta = Delta::IDENTITY;
        match axis {
            Axis::Pan(point) => {
                if !cancelled {
                    delta.translation = point - self.last.translation;
                }
                self.last.translation = if ended { Vector::ZERO } else { point };
            }
            Axis::Scale(scale) => {
                if !cancelled && scale > 0.0 {
                    delta.scale = scale / self.last.scale;
                }
                self.last.scale = if ended || scale <= 0.0 { 1.0 } else { scale };
            }
            Axis::Rotation(angle) => {
                if !cancelled {
                    delta.rotation = angle - self.last.rotation;
                }
                self.last.rotation = if ended { 0.0 } else { angle };
            }
        }
        let phase = match (was_active, self.active != 0, cancelled) {
            (false, true, _) => Phase::Began,
            (true, false, true) => Phase::Cancelled,
            (true, false, false) => Phase::Ended,
            _ if delta != Delta::IDENTITY => Phase::Changed,
            _ => return None,
        };
        let fingers = if self.active == 0 {
            self.fingers.take()
        } else {
            self.fingers
        };
        Some(Gesture {
            fingers,
            ..Gesture::new(Kind::Transform, phase, Unit::Logical, delta)
        })
    }

    fn cancel(&mut self) -> Option<Gesture> {
        let old = std::mem::take(self);
        (old.active != 0).then(|| Gesture {
            fingers: old.fingers,
            ..Gesture::new(
                Kind::Transform,
                Phase::Cancelled,
                Unit::Logical,
                Delta::IDENTITY,
            )
        })
    }
}

pub(super) struct Listener {
    pan: Retained<UIPanGestureRecognizer>,
    pinch: Retained<UIPinchGestureRecognizer>,
    rotation: Retained<UIRotationGestureRecognizer>,
    view: Retained<UIView>,
    sink: Retained<Sink>,
    _window: Arc<Window>,
}

impl Listener {
    pub(super) fn attach<T: From<Gesture> + 'static>(
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<Option<Self>> {
        let Some(main) = MainThreadMarker::new() else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "UIKit gestures require the main thread",
            ));
        };
        let RawWindowHandle::UiKit(handle) =
            window.window_handle().map_err(io::Error::other)?.as_raw()
        else {
            return Ok(None);
        };
        // SAFETY: winit lends a UIKit UIView for this live window, on the main thread.
        let view = unsafe { Retained::retain(handle.ui_view.cast::<UIView>().as_ptr()) }
            .ok_or(io::ErrorKind::NotConnected)?;
        let emit = Box::new(move |gesture: Gesture| {
            let _ = proxy.send_event(gesture.into());
        });
        let allocated = Sink::alloc(main).set_ivars(Ivars {
            stream: RefCell::default(),
            emit,
        });
        // SAFETY: initialize the NSObject superclass after installing the ivars.
        let sink: Retained<Sink> = unsafe { msg_send![super(allocated), init] };
        // SAFETY: each selector above takes exactly the sender's recognizer class.
        let (pan, pinch, rotation) = unsafe {
            (
                UIPanGestureRecognizer::initWithTarget_action(
                    main.alloc(),
                    Some(&sink),
                    Some(sel!(forcepadPan:)),
                ),
                UIPinchGestureRecognizer::initWithTarget_action(
                    main.alloc(),
                    Some(&sink),
                    Some(sel!(forcepadPinch:)),
                ),
                UIRotationGestureRecognizer::initWithTarget_action(
                    main.alloc(),
                    Some(&sink),
                    Some(sel!(forcepadRotate:)),
                ),
            )
        };
        pan.setMinimumNumberOfTouches(2);
        pan.setMaximumNumberOfTouches(2);
        for recognizer in [&**pan, &**pinch, &**rotation] {
            recognizer.setDelegate(Some(ProtocolObject::from_ref(&*sink)));
            recognizer.setCancelsTouchesInView(false);
            view.addGestureRecognizer(recognizer);
        }
        Ok(Some(Self {
            pan,
            pinch,
            rotation,
            view,
            sink,
            _window: window,
        }))
    }

    pub(super) fn cancel(&self) {
        self.sink.cancel();
        for recognizer in [&**self.pan, &**self.pinch, &**self.rotation] {
            recognizer.setEnabled(false);
            recognizer.setEnabled(true);
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.sink.cancel();
        for recognizer in [&**self.pan, &**self.pinch, &**self.rotation] {
            self.view.removeGestureRecognizer(recognizer);
        }
    }
}
