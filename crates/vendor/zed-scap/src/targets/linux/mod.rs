#[cfg(not(any(feature = "wayland", feature = "x11")))]
compile_error!("'wayland' or 'x11' feature must be enabled.");

#[cfg(feature = "x11")]
use std::ffi::{c_char, CStr, CString, NulError};

use super::{Display, Target};

use anyhow::anyhow;

#[cfg(feature = "x11")]
use x11::xlib::{XFreeStringList, XTextProperty, XmbTextPropertyToTextList};
#[cfg(feature = "x11")]
use xcb::{
    randr::{
        GetCrtcInfo, GetOutputInfo, GetOutputPrimary, GetScreenResources, GetScreenResourcesReply,
        SetConfig,
    },
    x::{self, GetPropertyReply, Screen},
    Xid,
};

#[cfg(feature = "x11")]
const CLIENT_LIST_MAX_LENGTH: u32 = 4096;

#[cfg(feature = "x11")]
fn get_atom(conn: &xcb::Connection, atom_name: &str) -> Result<x::Atom, xcb::Error> {
    let cookie = conn.send_request(&x::InternAtom {
        only_if_exists: true,
        name: atom_name.as_bytes(),
    });
    Ok(conn.wait_for_reply(cookie)?.atom())
}

#[cfg(feature = "x11")]
fn get_property(
    conn: &xcb::Connection,
    win: x::Window,
    prop: x::Atom,
    typ: x::Atom,
    length: u32,
) -> Result<GetPropertyReply, xcb::Error> {
    let cookie = conn.send_request(&x::GetProperty {
        delete: false,
        window: win,
        property: prop,
        r#type: typ,
        long_offset: 0,
        long_length: length,
    });
    Ok(conn.wait_for_reply(cookie)?)
}

#[cfg(feature = "x11")]
fn decode_compound_text(
    conn: &xcb::Connection,
    value: &[u8],
    ttype: xcb::x::Atom,
) -> Result<String, NulError> {
    let display = conn.get_raw_dpy();
    if display.is_null() {
        return Ok(String::from_utf8_lossy(value).into_owned());
    }

    let c_string = CString::new(value)?;
    let mut xname = XTextProperty {
        value: c_string.as_ptr() as *mut u8,
        encoding: ttype.resource_id() as _,
        format: 8,
        nitems: c_string.as_bytes().len() as _,
    };
    let mut list: *mut *mut c_char = std::ptr::null_mut();
    let mut count: i32 = 0;
    let result = unsafe { XmbTextPropertyToTextList(display, &mut xname, &mut list, &mut count) };
    if result < 0 || list.is_null() || count < 1 {
        if !list.is_null() {
            unsafe { XFreeStringList(list) };
        }
        Ok(String::from_utf8_lossy(value).into_owned())
    } else {
        let title = unsafe { CStr::from_ptr(*list).to_string_lossy().into_owned() };
        unsafe { XFreeStringList(list) };
        Ok(title)
    }
}

#[cfg(feature = "x11")]
fn decode_window_title_bytes(
    conn: &xcb::Connection,
    value: &[u8],
    ttype: x::Atom,
    atom_text: x::Atom,
    atom_utf8_string: x::Atom,
    atom_compound_text: x::Atom,
) -> String {
    if ttype == x::ATOM_STRING
        || (atom_utf8_string != x::ATOM_NONE && ttype == atom_utf8_string)
        || (atom_text != x::ATOM_NONE && ttype == atom_text)
    {
        String::from_utf8_lossy(value).into_owned()
    } else if atom_compound_text != x::ATOM_NONE && ttype == atom_compound_text {
        decode_compound_text(conn, value, ttype)
            .unwrap_or_else(|_| String::from_utf8_lossy(value).into_owned())
    } else {
        String::from_utf8_lossy(value).into_owned()
    }
}

#[cfg(feature = "x11")]
fn read_window_title(
    conn: &xcb::Connection,
    client: x::Window,
    atom_net_wm_name: x::Atom,
    atom_text: x::Atom,
    atom_utf8_string: x::Atom,
    atom_compound_text: x::Atom,
) -> Result<Option<String>, xcb::ConnError> {
    if atom_net_wm_name != x::ATOM_NONE {
        match get_property(conn, client, atom_net_wm_name, x::ATOM_ANY, 4096) {
            Ok(reply) => {
                if reply.format() == 8 {
                    let value: &[u8] = reply.value();
                    if !value.is_empty() {
                        return Ok(Some(decode_window_title_bytes(
                            conn,
                            value,
                            reply.r#type(),
                            atom_text,
                            atom_utf8_string,
                            atom_compound_text,
                        )));
                    }
                }
            }
            Err(xcb::Error::Protocol(error)) => {
                log::debug!(
                    "Skipping X11 window 0x{:x} after _NET_WM_NAME protocol error: {error:?}",
                    client.resource_id()
                );
                return Ok(None);
            }
            Err(xcb::Error::Connection(error)) => return Err(error),
        }
    }

    match get_property(conn, client, x::ATOM_WM_NAME, x::ATOM_ANY, 4096) {
        Ok(reply) => {
            if reply.format() == 8 {
                let value: &[u8] = reply.value();
                if !value.is_empty() {
                    return Ok(Some(decode_window_title_bytes(
                        conn,
                        value,
                        reply.r#type(),
                        atom_text,
                        atom_utf8_string,
                        atom_compound_text,
                    )));
                }
            }
            Ok(Some(String::from("n/a")))
        }
        Err(xcb::Error::Protocol(error)) => {
            log::debug!(
                "Skipping X11 window 0x{:x} after WM_NAME protocol error: {error:?}",
                client.resource_id()
            );
            Ok(None)
        }
        Err(xcb::Error::Connection(error)) => Err(error),
    }
}

#[cfg(feature = "x11")]
fn root_screen_display(screen: &Screen) -> Display {
    Display {
        id: screen.root().resource_id(),
        title: String::from("default"),
        width: screen.width_in_pixels(),
        height: screen.height_in_pixels(),
        x_offset: 0,
        y_offset: 0,
        raw_handle: screen.root(),
    }
}

#[cfg(feature = "x11")]
fn query_output_display(
    conn: &xcb::Connection,
    screen: &Screen,
    output: xcb::randr::Output,
    config_timestamp: x::Timestamp,
) -> Result<Option<Display>, xcb::ConnError> {
    if output.is_none() {
        return Ok(None);
    }

    let info_cookie = conn.send_request(&GetOutputInfo {
        output,
        config_timestamp,
    });
    let info = match conn.wait_for_reply(info_cookie) {
        Ok(info) => info,
        Err(xcb::Error::Protocol(error)) => {
            log::debug!(
                "Skipping X11 RandR output {} after GetOutputInfo protocol error: {error:?}",
                output.resource_id()
            );
            return Ok(None);
        }
        Err(xcb::Error::Connection(error)) => return Err(error),
    };

    if info.status() != SetConfig::Success || info.connection() != xcb::randr::Connection::Connected
    {
        return Ok(None);
    }

    let crtc = info.crtc();
    if crtc.is_none() {
        return Ok(None);
    }

    let crtc_info_cookie = conn.send_request(&GetCrtcInfo {
        crtc,
        config_timestamp,
    });
    let crtc_info = match conn.wait_for_reply(crtc_info_cookie) {
        Ok(crtc_info) => crtc_info,
        Err(xcb::Error::Protocol(error)) => {
            log::debug!(
                "Skipping X11 RandR output {} (crtc {}) after GetCrtcInfo protocol error: {error:?}",
                output.resource_id(),
                crtc.resource_id()
            );
            return Ok(None);
        }
        Err(xcb::Error::Connection(error)) => return Err(error),
    };

    if crtc_info.status() != SetConfig::Success || crtc_info.width() == 0 || crtc_info.height() == 0
    {
        return Ok(None);
    }

    let title = String::from_utf8_lossy(info.name()).into_owned();
    let title = if title.trim().is_empty() {
        String::from("default")
    } else {
        title
    };

    Ok(Some(Display {
        id: crtc.resource_id(),
        title,
        width: crtc_info.width(),
        height: crtc_info.height(),
        x_offset: crtc_info.x(),
        y_offset: crtc_info.y(),
        raw_handle: screen.root(),
    }))
}

#[cfg(feature = "x11")]
fn collect_displays_from_resources(
    conn: &xcb::Connection,
    screen: &Screen,
    resources: &GetScreenResourcesReply,
) -> Result<Vec<Display>, xcb::ConnError> {
    let config_timestamp = resources.config_timestamp();
    let mut displays = Vec::new();
    for &output in resources.outputs() {
        if let Some(display) = query_output_display(conn, screen, output, config_timestamp)? {
            displays.push(display);
        }
    }
    Ok(displays)
}

#[cfg(feature = "x11")]
fn collect_screen_displays(
    conn: &xcb::Connection,
    screen: &Screen,
) -> Result<Vec<Display>, xcb::ConnError> {
    let mut displays = Vec::new();
    if conn
        .active_extensions()
        .any(|ext| ext == xcb::Extension::RandR)
    {
        let resources_cookie = conn.send_request(&GetScreenResources {
            window: screen.root(),
        });
        match conn.wait_for_reply(resources_cookie) {
            Ok(resources) => {
                displays = collect_displays_from_resources(conn, screen, &resources)?;
            }
            Err(xcb::Error::Protocol(error)) => {
                log::warn!(
                    "X11 GetScreenResources protocol error; falling back to root screen: {error:?}"
                );
            }
            Err(xcb::Error::Connection(error)) => return Err(error),
        }
    }

    if displays.is_empty() && screen.width_in_pixels() > 0 && screen.height_in_pixels() > 0 {
        displays.push(root_screen_display(screen));
    }

    Ok(displays)
}

#[cfg(feature = "x11")]
fn get_x11_targets() -> Result<Vec<Target>, xcb::Error> {
    let (conn, _screen_num) =
        xcb::Connection::connect_with_xlib_display_and_extensions(&[], &[xcb::Extension::RandR])?;
    let setup = conn.get_setup();
    let screens = setup.roots();

    let wm_client_list = get_atom(&conn, "_NET_CLIENT_LIST")?;
    if wm_client_list == x::ATOM_NONE {
        log::warn!("X11 window manager does not expose _NET_CLIENT_LIST; skipping window targets");
    }

    let atom_net_wm_name = get_atom(&conn, "_NET_WM_NAME")?;
    let atom_text = get_atom(&conn, "TEXT")?;
    let atom_utf8_string = get_atom(&conn, "UTF8_STRING")?;
    let atom_compound_text = get_atom(&conn, "COMPOUND_TEXT")?;

    let mut targets = Vec::new();
    for screen in screens {
        if wm_client_list != x::ATOM_NONE {
            match get_property(
                &conn,
                screen.root(),
                wm_client_list,
                x::ATOM_ANY,
                CLIENT_LIST_MAX_LENGTH,
            ) {
                Ok(window_list) if window_list.format() == 32 => {
                    for &client in window_list.value::<x::Window>() {
                        if client.is_none() {
                            continue;
                        }
                        if let Some(title) = read_window_title(
                            &conn,
                            client,
                            atom_net_wm_name,
                            atom_text,
                            atom_utf8_string,
                            atom_compound_text,
                        )? {
                            targets.push(Target::Window(crate::targets::Window {
                                id: 0,
                                title,
                                raw_handle: client,
                            }));
                        }
                    }
                }
                Ok(_) => {}
                Err(xcb::Error::Protocol(error)) => {
                    log::warn!("X11 _NET_CLIENT_LIST protocol error: {error:?}");
                }
                Err(xcb::Error::Connection(error)) => return Err(error.into()),
            }
        }

        for display in collect_screen_displays(&conn, screen)? {
            targets.push(Target::Display(display));
        }
    }

    Ok(targets)
}

pub fn get_all_targets() -> anyhow::Result<Vec<Target>> {
    #[cfg(feature = "wayland")]
    if std::env::var("WAYLAND_DISPLAY").is_ok() {
        return Ok(Vec::new());
    }

    #[cfg(feature = "x11")]
    if std::env::var("DISPLAY").is_ok() {
        return get_x11_targets()
            .map_err(|error| anyhow!("X11 target enumeration failed: {error:?}"));
    }

    #[cfg(all(feature = "wayland", feature = "x11"))]
    let error_msg = "Unsupported platform. Could not detect Wayland or X11 displays";
    #[cfg(all(not(feature = "wayland"), feature = "x11"))]
    let error_msg = "Unsupported platform. Could not detect X11 display. Enable the 'wayland' feature for Wayland support.";
    #[cfg(all(feature = "wayland", not(feature = "x11")))]
    let error_msg = "Unsupported platform. Could not detect Wayland display. Enable the 'x11' feature for X11 support.";

    Err(anyhow!(error_msg))
}

#[cfg(feature = "x11")]
pub(crate) fn get_default_x_display(
    conn: &xcb::Connection,
    screen: &Screen,
) -> Result<Display, xcb::Error> {
    if conn
        .active_extensions()
        .any(|ext| ext == xcb::Extension::RandR)
    {
        let resources_cookie = conn.send_request(&GetScreenResources {
            window: screen.root(),
        });
        match conn.wait_for_reply(resources_cookie) {
            Ok(resources) => {
                let config_timestamp = resources.config_timestamp();
                let primary_cookie = conn.send_request(&GetOutputPrimary {
                    window: screen.root(),
                });
                match conn.wait_for_reply(primary_cookie) {
                    Ok(primary) => {
                        if let Some(display) =
                            query_output_display(conn, screen, primary.output(), config_timestamp)?
                        {
                            return Ok(display);
                        }
                    }
                    Err(xcb::Error::Protocol(error)) => {
                        log::debug!("X11 GetOutputPrimary protocol error: {error:?}");
                    }
                    Err(xcb::Error::Connection(error)) => return Err(error.into()),
                }

                if let Some(display) = collect_displays_from_resources(conn, screen, &resources)?
                    .into_iter()
                    .next()
                {
                    return Ok(display);
                }
            }
            Err(xcb::Error::Protocol(error)) => {
                log::warn!(
                    "X11 GetScreenResources protocol error; falling back to root screen: {error:?}"
                );
            }
            Err(xcb::Error::Connection(error)) => return Err(error.into()),
        }
    }

    Ok(root_screen_display(screen))
}

pub fn get_main_display() -> anyhow::Result<Display> {
    #[cfg(feature = "wayland")]
    if std::env::var("WAYLAND_DISPLAY").is_ok() {
        return Err(anyhow!(
            "Getting main display not currently supported on Wayland."
        ));
    }

    #[cfg(feature = "x11")]
    if std::env::var("DISPLAY").is_ok() {
        let (conn, screen_num) =
            xcb::Connection::connect_with_extensions(None, &[], &[xcb::Extension::RandR])
                .map_err(|error| anyhow!("Failed to connect to X11 display: {error:?}"))?;
        let setup = conn.get_setup();
        let screen = usize::try_from(screen_num)
            .ok()
            .and_then(|idx| setup.roots().nth(idx))
            .ok_or_else(|| anyhow!("Failed to get default X11 screen {screen_num}"))?;
        return get_default_x_display(&conn, screen)
            .map_err(|error| anyhow!("Failed to get main X11 display: {error:?}"));
    }

    #[cfg(all(feature = "wayland", feature = "x11"))]
    let error_msg = "Unsupported platform. Could not detect Wayland or X11 displays";
    #[cfg(all(not(feature = "wayland"), feature = "x11"))]
    let error_msg = "Unsupported platform. Could not detect X11 display. Enable the 'wayland' feature for Wayland support.";
    #[cfg(all(feature = "wayland", not(feature = "x11")))]
    let error_msg = "Unsupported platform. Could not detect Wayland display. Enable the 'x11' feature for X11 support.";

    Err(anyhow!(error_msg))
}

pub fn get_target_dimensions(target: &Target) -> (u64, u64) {
    match target {
        Target::Window(_w) => (0, 0), // TODO
        Target::Display(d) => (d.width as u64, d.height as u64),
    }
}
