use std::{io, sync::Arc};

use ::winit::{event_loop::EventLoopProxy, platform::web::WindowExtWebSys, window::Window};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{HtmlCanvasElement, WheelEvent};

use crate::{Delta, Gesture, Kind, Phase, Unit, Vector};

pub(super) struct Listener {
    canvas: HtmlCanvasElement,
    window: Arc<Window>,
    on_wheel: Closure<dyn FnMut(WheelEvent)>,
    owns_touch_action: bool,
}

impl Listener {
    pub(super) fn attach<T: From<Gesture> + 'static>(
        window: Arc<Window>,
        proxy: EventLoopProxy<T>,
    ) -> io::Result<Option<Self>> {
        let Some(canvas) = window.canvas() else {
            return Ok(None);
        };
        let source = window.clone();
        let element = canvas.clone();
        let on_wheel = Closure::<dyn FnMut(WheelEvent)>::new(move |event: WheelEvent| {
            // Respect the host's canvas policy. Winit already calls
            // preventDefault here when requested; never cancel page zoom ourselves.
            if source.prevent_default()
                && let Some(gesture) = decode(&event, &element)
            {
                let _ = proxy.send_event(gesture.into());
            }
        });
        canvas
            .add_event_listener_with_callback("wheel", on_wheel.as_ref().unchecked_ref())
            .map_err(|_| io::Error::other("cannot attach canvas wheel events"))?;
        // Pointer Events honor touch-action, not preventDefault on pointer
        // moves. Do not let the page claim an app-owned canvas mid-gesture.
        let style = canvas.style();
        let owns_touch_action = window.prevent_default()
            && style
                .get_property_value("touch-action")
                .is_ok_and(|value| value.is_empty())
            && style.set_property("touch-action", "none").is_ok();
        Ok(Some(Self {
            canvas,
            window,
            on_wheel,
            owns_touch_action,
        }))
    }

    pub(super) fn handles_wheel(&self) -> bool {
        self.window.prevent_default()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self
            .canvas
            .remove_event_listener_with_callback("wheel", self.on_wheel.as_ref().unchecked_ref());
        let style = self.canvas.style();
        if self.owns_touch_action
            && style
                .get_property_value("touch-action")
                .is_ok_and(|value| value == "none")
        {
            let _ = style.remove_property("touch-action");
        }
    }
}

fn decode(event: &WheelEvent, canvas: &HtmlCanvasElement) -> Option<Gesture> {
    // Read deltaMode before values: some DOM implementations use the read to
    // determine whether the handler understands non-pixel wheel units.
    let mode = event.delta_mode();
    let (x, y) = (event.delta_x(), event.delta_y());
    if event.ctrl_key() {
        // Chromium encodes a pinch as ctrl-wheel with deltaY = -100*ln(scale).
        // ctrl+line scrolling uses a discrete zoom step instead.
        let log_scale = match mode {
            WheelEvent::DOM_DELTA_PIXEL => -y * 0.01,
            WheelEvent::DOM_DELTA_LINE => -y * 0.1,
            _ => return None,
        };
        return (log_scale != 0.0).then(|| {
            Gesture::new(
                Kind::Transform,
                Phase::Discrete,
                Unit::Logical,
                Delta {
                    scale: log_scale.clamp(-6.0, 6.0).exp(),
                    ..Delta::IDENTITY
                },
            )
        });
    }
    let (offset, unit) = match mode {
        WheelEvent::DOM_DELTA_PIXEL => (Vector::new(x, y), Unit::Logical),
        WheelEvent::DOM_DELTA_LINE => (Vector::new(x, y), Unit::Lines),
        WheelEvent::DOM_DELTA_PAGE => (
            Vector::new(
                x * f64::from(canvas.client_width()),
                y * f64::from(canvas.client_height()),
            ),
            Unit::Logical,
        ),
        _ => return None,
    };
    (offset != Vector::ZERO)
        .then(|| Gesture::new(Kind::Scroll, Phase::Discrete, unit, Delta::pan(offset)))
}
