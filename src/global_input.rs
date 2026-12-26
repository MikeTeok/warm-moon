//! Global pointer and key watch that does not take an input grab.
//!
//! A seat grab redirects clicks meant for other applications to the bar
//! window, so a click on another window's close button cannot reach it.
//! XInput2 raw events are delivered to every selecting client without
//! interfering with normal delivery, letting the calendar dismiss on an
//! outside click while the clicked application still receives it.

use glib::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::protocol::Event;

/// A global event relevant to dismissable popups.
#[derive(Clone, Copy, Debug)]
pub enum GlobalInput {
    ButtonPress { root_x: i32, root_y: i32 },
    Escape,
}

/// XK_Escape from the X11 keysym set.
const XK_ESCAPE: u32 = 0xff1b;

static STARTED: AtomicBool = AtomicBool::new(false);

/// Starts the single background watcher. Later calls are ignored.
#[allow(deprecated)]
pub fn start<F>(handler: F)
where
    F: Fn(GlobalInput) + 'static,
{
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let (sender, receiver) = glib::MainContext::channel::<GlobalInput>(glib::Priority::default());
    receiver.attach(None, move |event| {
        handler(event);
        ControlFlow::Continue
    });
    std::thread::spawn(move || watch(sender));
}

fn watch(sender: glib::Sender<GlobalInput>) {
    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return;
    };
    let root = conn.setup().roots[screen_num].root;
    if !matches!(
        conn.extension_information(xinput::X11_EXTENSION_NAME),
        Ok(Some(_))
    ) {
        return;
    }
    if conn
        .xinput_xi_query_version(2, 2)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_none()
    {
        return;
    }
    let escape = escape_keycode(&conn);
    let masks = [xinput::EventMask {
        // Master devices are the pointer and keyboard seen by applications;
        // selecting on them avoids duplicate events from slave devices.
        deviceid: u16::from(xinput::Device::ALL_MASTER),
        mask: vec![
            xinput::XIEventMask::RAW_BUTTON_PRESS,
            xinput::XIEventMask::RAW_KEY_PRESS,
        ],
    }];
    let Ok(cookie) = conn.xinput_xi_select_events(root, &masks) else {
        return;
    };
    if cookie.check().is_err() {
        return;
    }

    loop {
        let event = match conn.wait_for_event() {
            Ok(event) => event,
            Err(_) => break,
        };
        match event {
            Event::XinputRawButtonPress(_) => {
                let Ok(cookie) = conn.query_pointer(root) else {
                    break;
                };
                let Ok(reply) = cookie.reply() else {
                    break;
                };
                let press = GlobalInput::ButtonPress {
                    root_x: i32::from(reply.root_x),
                    root_y: i32::from(reply.root_y),
                };
                if sender.send(press).is_err() {
                    break;
                }
            }
            Event::XinputRawKeyPress(key) if Some(key.detail) == escape => {
                if sender.send(GlobalInput::Escape).is_err() {
                    break;
                }
            }
            _ => {}
        }
    }
}

/// Finds the keycode currently mapped to Escape for the global raw key watch.
fn escape_keycode(conn: &x11rb::rust_connection::RustConnection) -> Option<u32> {
    let setup = conn.setup();
    let min = setup.min_keycode;
    let count = setup.max_keycode.checked_sub(min)?.checked_add(1)?;
    let mapping = conn.get_keyboard_mapping(min, count).ok()?.reply().ok()?;
    let stride = usize::from(mapping.keysyms_per_keycode);
    if stride == 0 {
        return None;
    }
    let index = mapping
        .keysyms
        .chunks(stride)
        .position(|syms| syms.contains(&XK_ESCAPE))?;
    let keycode = min.checked_add(u8::try_from(index).ok()?)?;
    Some(u32::from(keycode))
}
