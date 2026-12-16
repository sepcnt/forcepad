use std::{collections::HashMap, io};

use x11rb::{
    connection::Connection,
    protocol::{
        Event::*,
        xinput::{ConnectionExt, Device},
    },
    rust_connection::RustConnection,
};

use super::{Emit, Worker, readable};
use crate::x11::{Pointer, event_mask};

pub(super) fn subscribe(window: u32, emit: Emit) -> io::Result<Option<Worker>> {
    // A separate client avoids replacing winit's XI2 selection or draining
    // events from its connection. Winit and x11rb both use DISPLAY.
    let (conn, _) = RustConnection::connect(None).map_err(io::Error::other)?;
    let version = conn
        .xinput_xi_query_version(2, 4)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    if (version.major_version, version.minor_version) < (2, 4) {
        return Ok(None);
    }
    let mask = event_mask(Device::ALL_MASTER.into());
    conn.xinput_xi_select_events(window, &[mask])
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;

    Ok(Some(Box::new(move |stop| {
        let mut pointers = HashMap::<_, Pointer>::new();
        loop {
            match conn.poll_for_event() {
                Ok(Some(event)) => {
                    let id = match &event {
                        XinputGesturePinchBegin(e)
                        | XinputGesturePinchUpdate(e)
                        | XinputGesturePinchEnd(e) => e.sourceid,
                        XinputGestureSwipeBegin(e)
                        | XinputGestureSwipeUpdate(e)
                        | XinputGestureSwipeEnd(e) => e.sourceid,
                        _ => continue,
                    };
                    if let Some(gesture) = pointers.entry(id).or_default().event(&event) {
                        emit(gesture);
                    }
                }
                Ok(None) if readable(conn.stream(), stop) => {}
                _ => break,
            }
        }
    })))
}
