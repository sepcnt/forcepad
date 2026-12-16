use std::{collections::HashMap, io};

use ::winit::raw_window_handle::{WaylandDisplayHandle, WaylandWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    backend::{Backend, WaylandError},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_pointer::WlPointer,
        wl_registry,
        wl_seat::{self, WlSeat},
    },
};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_hold_v1 as hold, zwp_pointer_gesture_pinch_v1 as pinch,
    zwp_pointer_gesture_swipe_v1 as swipe, zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
};

use super::{Emit, Worker, readable};
use crate::wayland::Pointer;

struct State {
    surface: usize,
    emit: Emit,
    manager: ZwpPointerGesturesV1,
    seats: HashMap<u32, Seat>,
}

struct Seat {
    seat: WlSeat,
    input: Option<Input>,
}

struct Input {
    pointer: WlPointer,
    pinch: pinch::ZwpPointerGesturePinchV1,
    swipe: swipe::ZwpPointerGestureSwipeV1,
    hold: Option<hold::ZwpPointerGestureHoldV1>,
    decoder: Pointer,
    focused: bool,
}

/// Safety: keep the display alive while the returned worker exists.
pub(super) unsafe fn subscribe(
    display: WaylandDisplayHandle,
    surface: WaylandWindowHandle,
    emit: Emit,
) -> io::Result<Option<Worker>> {
    // SAFETY: the listener owns a persistent winit display handle and joins
    // this worker before releasing it. This guest backend never disconnects it.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(io::Error::other)?;
    let qh = queue.handle();
    let Ok(manager) = globals.bind(&qh, 1..=3, ()) else {
        return Ok(None);
    };
    let mut state = State {
        surface: surface.surface.as_ptr() as usize,
        emit,
        manager,
        seats: HashMap::new(),
    };
    globals.contents().with_list(|list| {
        for global in list {
            if global.interface == WlSeat::interface().name {
                state.add(globals.registry(), global.name, global.version, &qh);
            }
        }
    });

    Ok(Some(Box::new(move |stop| {
        // Share libwayland's socket read protocol, never winit's event queue.
        while queue.dispatch_pending(&mut state).is_ok() {
            if conn.flush().is_err() {
                break;
            }
            let Some(guard) = conn.prepare_read() else {
                continue;
            };
            if !readable(&guard.connection_fd(), stop) {
                break;
            }
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
        drop(state);
        drop(globals);
        let _ = conn.flush();
    })))
}

impl State {
    fn add(
        &mut self,
        registry: &wl_registry::WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<Self>,
    ) {
        let seat = registry.bind(name, version.min(5), qh, name);
        self.seats.insert(name, Seat { seat, input: None });
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlSeat::interface().name => {
                state.add(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.remove(&name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, u32> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        else {
            return;
        };
        let Some(seat_state) = state.seats.get_mut(name) else {
            return;
        };
        if !caps.contains(wl_seat::Capability::Pointer) {
            seat_state.input = None;
        } else if seat_state.input.is_none() {
            let pointer = seat.get_pointer(qh, ());
            let manager = &state.manager;
            seat_state.input = Some(Input {
                pinch: manager.get_pinch_gesture(&pointer, qh, *name),
                swipe: manager.get_swipe_gesture(&pointer, qh, *name),
                hold: (manager.version() >= 3)
                    .then(|| manager.get_hold_gesture(&pointer, qh, *name)),
                pointer,
                decoder: Pointer::default(),
                focused: false,
            });
        }
    }
}

delegate_noop!(State: ZwpPointerGesturesV1);
delegate_noop!(State: ignore WlPointer);

macro_rules! gesture {
    ($protocol:ident, $object:ty, $method:ident) => {
        impl Dispatch<$object, u32> for State {
            fn event(
                state: &mut Self,
                _: &$object,
                event: $protocol::Event,
                name: &u32,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                let Some(input) = state.seats.get_mut(name).and_then(|s| s.input.as_mut()) else {
                    return;
                };
                if let $protocol::Event::Begin { surface, .. } = &event {
                    input.focused = surface.id().as_ptr() as usize == state.surface;
                }
                if input.focused
                    && let Some(g) = input.decoder.$method(&event)
                {
                    (state.emit)(g);
                }
            }
        }
    };
}

gesture!(pinch, pinch::ZwpPointerGesturePinchV1, pinch);
gesture!(swipe, swipe::ZwpPointerGestureSwipeV1, swipe);
gesture!(hold, hold::ZwpPointerGestureHoldV1, hold);

impl Drop for Input {
    fn drop(&mut self) {
        self.pinch.destroy();
        self.swipe.destroy();
        if let Some(hold) = self.hold.take() {
            hold.destroy();
        }
        if self.pointer.version() >= 3 {
            self.pointer.release();
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.input = None;
        if self.seat.version() >= 5 {
            self.seat.release();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.seats.clear();
        if self.manager.version() >= 2 {
            self.manager.release();
        }
    }
}
