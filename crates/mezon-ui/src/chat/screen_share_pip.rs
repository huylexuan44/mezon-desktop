use std::rc::Rc;

use crate::chat::voice::{
    PIP_WINDOW_TITLE, VideoCell, build_pip_cards, render_pip_pin_layout, render_pip_presenter_bar,
    render_voice_call_pip_compact_bar, spawn_voice_frame_pump,
};
use crate::theme::{ActiveTheme, Theme};

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, FontWeight, MouseButton, Pixels, Point, Render,
    Size, Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea,
    WindowDecorations, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use mezon_store::{Settings, VoiceCallPipBounds, VoiceStore};

use crate::app::window_controls::{self, linux_app_id};

const PIP_DEFAULT_WIDTH: f32 = 520.;
const PIP_DEFAULT_HEIGHT: f32 = 480.;
const PIP_MIN_WIDTH: f32 = 320.;
const PIP_MIN_HEIGHT: f32 = 280.;
const PIP_MIN_VISIBLE: f32 = 80.;

pub struct VoiceCallPipView {
    voice: Entity<VoiceStore>,
    settings: Entity<Settings>,
    pinned: String,
    tracked_presentation_key: Option<u64>,
    window_bounds: Bounds<Pixels>,
    _frame_pump: Option<gpui::Task<()>>,
    _window_bounds: Subscription,
}

impl VoiceCallPipView {
    fn new(
        voice: Entity<VoiceStore>,
        settings: Entity<Settings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let window_id = window.window_handle().window_id();
        cx.observe(&voice, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        let release_voice = voice.clone();
        cx.on_release(move |view: &mut Self, cx| {
            remember_pip_bounds(&view.settings, view.window_bounds, cx);
            release_voice.update(cx, |store, cx| store.on_pip_closed(window_id, cx));
        })
        .detach();
        let window_bounds = cx.observe_window_bounds(window, |view, window, _| {
            view.window_bounds = window.bounds();
        });
        let mut this = Self {
            voice,
            settings,
            pinned: String::new(),
            tracked_presentation_key: None,
            window_bounds: window.bounds(),
            _frame_pump: None,
            _window_bounds: window_bounds,
        };
        this._frame_pump = Some(spawn_voice_frame_pump(cx));
        this
    }

    fn sync_pin(&mut self, presentation: Option<u64>, cards: &[VideoCell]) {
        if presentation != self.tracked_presentation_key {
            self.tracked_presentation_key = presentation;
            if let Some(screen) = cards
                .iter()
                .find(|card| card.is_screen() && card.key() == presentation)
            {
                self.pinned = screen.id().to_string();
            }
        }
        if !cards.iter().any(|card| card.id() == self.pinned)
            && let Some(first) = cards.first()
        {
            self.pinned = first.id().to_string();
        }
    }

    fn set_pinned(&mut self, tile_id: String, cx: &mut Context<Self>) {
        self.voice
            .update(cx, |store, cx| store.feature_pip_screen(&tile_id, cx));
        if self.pinned != tile_id {
            self.pinned = tile_id;
            cx.notify();
        }
    }

    fn render_title_chrome(
        &self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let drag_title = div()
            .flex()
            .flex_1()
            .items_center()
            .h_full()
            .when(cfg!(target_os = "windows"), |bar| {
                bar.window_control_area(WindowControlArea::Drag)
            })
            .when(cfg!(not(target_os = "windows")), |bar| {
                bar.on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count >= 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
            })
            .child(
                div().flex().items_center().px_3().child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(PIP_WINDOW_TITLE),
                ),
            );

        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .w_full()
            .h(px(window_controls::APP_HEADER_HEIGHT))
            .bg(theme.title_bar_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(drag_title)
            .when(window_controls::HAS_CUSTOM_TITLE_BAR, |row| {
                row.child(window_controls::render_controls(theme, window, cx))
            })
    }
}

impl Render for VoiceCallPipView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let (presentation, show_warning, cards) = {
            let store = self.voice.read(cx);
            (
                store.pip_key(),
                store.show_pip_full_display_capture_warning(),
                build_pip_cards(cx, store),
            )
        };
        self.sync_pin(presentation, &cards);
        let has_share = presentation.is_some();
        let viewport = window.viewport_size();
        let chrome_h = window_controls::APP_HEADER_HEIGHT;
        let bar_h = 48.;
        let presenter_h = if has_share { 36. } else { 0. };
        let warning_h = if show_warning { 28. } else { 0. };
        let content_h =
            px((f32::from(viewport.height) - chrome_h - bar_h - presenter_h - warning_h).max(120.));
        let pinned = self.pinned.clone();
        let presenter = has_share.then(|| {
            let store = self.voice.read(cx);
            render_pip_presenter_bar(&theme, &locale, cx, store)
        });
        let weak = cx.weak_entity();
        let on_pin: Rc<dyn Fn(String, &mut App)> = Rc::new(move |tile_id, app| {
            let _ = weak.update(app, |view, cx| view.set_pinned(tile_id, cx));
        });
        let cards_area = render_pip_pin_layout(
            &theme,
            &locale,
            &self.voice,
            pinned,
            viewport.width,
            content_h,
            on_pin,
            &cards,
            cx,
        );
        self.voice
            .update(cx, |store, cx| store.flush_texture_drops(Some(window), cx));
        let bar = render_voice_call_pip_compact_bar(
            &theme,
            &self.voice,
            &self.settings,
            self.voice.read(cx),
        );

        let linux_capture_warning =
            show_warning.then(|| render_pip_linux_capture_warning(&theme, &locale));

        let chrome = self.render_title_chrome(&theme, window, cx);

        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(presenter.flatten())
            .child(cards_area)
            .children(linux_capture_warning);

        let root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg_primary)
            .child(chrome)
            .child(body)
            .child(bar);

        #[cfg(target_os = "linux")]
        let root = root.child(crate::app::window_controls::render_resize_edges(window));
        root
    }
}

fn render_pip_linux_capture_warning(theme: &Theme, locale: &str) -> impl IntoElement {
    div()
        .flex_none()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(theme.text_secondary)
        .bg(theme.bg_tertiary)
        .border_t_1()
        .border_color(theme.border)
        .child(mezon_i18n::t(
            locale,
            "channelVoice.pipLinuxFullDisplayCaptureWarning",
        ))
}

fn pip_window_kind() -> WindowKind {
    #[cfg(target_os = "linux")]
    {
        WindowKind::Normal
    }
    #[cfg(not(target_os = "linux"))]
    {
        WindowKind::PopUp
    }
}

fn pip_window_decorations() -> Option<WindowDecorations> {
    #[cfg(target_os = "linux")]
    {
        Some(WindowDecorations::Client)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn pip_titlebar_options() -> TitlebarOptions {
    let mut options = window_controls::window_title_options();
    options.title = Some(PIP_WINDOW_TITLE.into());
    options
}

fn remember_pip_bounds(settings: &Entity<Settings>, bounds: Bounds<Pixels>, cx: &mut App) {
    let saved = Some(VoiceCallPipBounds {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    });
    if settings.read(cx).voice_call_pip_bounds == saved {
        return;
    }
    settings.update(cx, |settings, _| settings.voice_call_pip_bounds = saved);
    mezon_store::schedule_settings_save(settings, cx);
}

fn pip_open_size(saved: Option<VoiceCallPipBounds>) -> Size<Pixels> {
    let (width, height) = saved
        .filter(|saved| saved.width.is_finite() && saved.height.is_finite())
        .map_or((PIP_DEFAULT_WIDTH, PIP_DEFAULT_HEIGHT), |saved| {
            (
                saved.width.max(PIP_MIN_WIDTH),
                saved.height.max(PIP_MIN_HEIGHT),
            )
        });
    size(px(width), px(height))
}

fn pip_saved_origin(
    saved: Option<VoiceCallPipBounds>,
    open_size: Size<Pixels>,
    displays: &[Bounds<Pixels>],
) -> Option<Point<Pixels>> {
    let saved = saved.filter(|saved| saved.x.is_finite() && saved.y.is_finite())?;
    let bounds = Bounds::new(Point::new(px(saved.x), px(saved.y)), open_size);
    displays
        .iter()
        .any(|display| {
            let visible = display.intersect(&bounds).size;
            visible.width >= px(PIP_MIN_VISIBLE) && visible.height >= px(PIP_MIN_VISIBLE)
        })
        .then_some(bounds.origin)
}

fn pip_open_bounds(saved: Option<VoiceCallPipBounds>, cx: &App) -> Bounds<Pixels> {
    let open_size = pip_open_size(saved);
    let displays: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.bounds()).collect();
    match pip_saved_origin(saved, open_size, &displays) {
        Some(origin) => Bounds::new(origin, open_size),
        None => Bounds::centered(None, open_size, cx),
    }
}

pub fn open_voice_call_pip(voice: Entity<VoiceStore>, cx: &mut App) -> Option<AnyWindowHandle> {
    let settings = mezon_store::Settings::try_global(cx)?;
    let open_bounds = pip_open_bounds(settings.read(cx).voice_call_pip_bounds, cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(open_bounds)),
        titlebar: Some(pip_titlebar_options()),
        kind: pip_window_kind(),
        is_movable: true,
        is_resizable: true,
        window_min_size: Some(size(px(PIP_MIN_WIDTH), px(PIP_MIN_HEIGHT))),
        window_decorations: pip_window_decorations(),
        focus: false,
        show: true,
        app_id: linux_app_id(),
        ..Default::default()
    };

    let handle = cx
        .open_window(options, |window, cx| {
            window.set_window_title(PIP_WINDOW_TITLE);
            configure_pip_window(window);
            place_pip_window(window, open_bounds.origin);
            apply_pip_capture_exclusion(window);
            cx.new(|cx| VoiceCallPipView::new(voice, settings, window, cx))
        })
        .ok()?;

    Some(handle.into())
}

fn apply_pip_capture_exclusion(window: &Window) {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        };
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let hwnd = HWND(win32.hwnd.get() as *mut _);
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
    #[cfg(target_os = "macos")]
    pip_macos_exclude_from_capture(window);
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = window;
    }
}

#[cfg(target_os = "macos")]
fn pip_macos_exclude_from_capture(window: &Window) {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    const NS_WINDOW_SHARING_NONE: u64 = 0;

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let view = appkit.ns_view.as_ptr().cast::<Object>();
    if view.is_null() {
        return;
    }
    unsafe {
        let ns_window: *mut Object = msg_send![view, window];
        if !ns_window.is_null() {
            let _: () = msg_send![ns_window, setSharingType: NS_WINDOW_SHARING_NONE];
        }
    }
}

#[cfg(target_os = "windows")]
fn configure_pip_window(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_THICKFRAME,
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut _);
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_THICKFRAME.0 as isize);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

#[cfg(target_os = "linux")]
fn configure_pip_window(window: &Window) {
    set_pip_window_hints_x11(window);
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn configure_pip_window(_window: &Window) {}

#[cfg(target_os = "linux")]
fn place_pip_window(window: &Window, origin: Point<Pixels>) {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    use x11rb::xcb_ffi::XCBConnection;

    const STATIC_GRAVITY: u32 = 10;
    const MOVE_X_AND_Y: u32 = (1 << 8) | (1 << 9);
    const SOURCE_APPLICATION: u32 = 1 << 12;

    let Ok(display) = window.display_handle() else {
        return;
    };
    let RawDisplayHandle::Xcb(display) = display.as_raw() else {
        return;
    };
    let Some(connection) = display.connection else {
        return;
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
        return;
    };
    let window_id = handle.window.get();
    let Ok(conn) = (unsafe { XCBConnection::from_raw_xcb_connection(connection.as_ptr(), false) })
    else {
        return;
    };
    let Some(root) = conn
        .setup()
        .roots
        .get(display.screen as usize)
        .map(|screen| screen.root)
    else {
        return;
    };
    let Ok(Ok(move_resize)) = conn
        .intern_atom(false, b"_NET_MOVERESIZE_WINDOW")
        .map(|c| c.reply())
    else {
        return;
    };
    let scale = window.scale_factor();
    let x = (f32::from(origin.x) * scale).round() as i32 as u32;
    let y = (f32::from(origin.y) * scale).round() as i32 as u32;
    let event = ClientMessageEvent::new(
        32,
        window_id,
        move_resize.atom,
        [
            STATIC_GRAVITY | MOVE_X_AND_Y | SOURCE_APPLICATION,
            x,
            y,
            0,
            0,
        ],
    );
    let _ = conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    );
    let _ = conn.flush();
}

#[cfg(not(target_os = "linux"))]
fn place_pip_window(_window: &Window, _origin: Point<Pixels>) {}

#[cfg(target_os = "linux")]
fn set_pip_window_hints_x11(window: &Window) {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    use x11rb::xcb_ffi::XCBConnection;

    let Ok(display) = window.display_handle() else {
        return;
    };
    let RawDisplayHandle::Xcb(display) = display.as_raw() else {
        return;
    };
    let Some(connection) = display.connection else {
        return;
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Xcb(handle) = handle.as_raw() else {
        return;
    };
    let window_id = handle.window.get();

    let Ok(conn) = (unsafe { XCBConnection::from_raw_xcb_connection(connection.as_ptr(), false) })
    else {
        return;
    };
    let Some(root) = conn
        .setup()
        .roots
        .get(display.screen as usize)
        .map(|screen| screen.root)
    else {
        return;
    };

    let Ok(Ok(state)) = conn.intern_atom(false, b"_NET_WM_STATE").map(|c| c.reply()) else {
        return;
    };
    let state = state.atom;

    let Ok(Ok(above)) = conn
        .intern_atom(false, b"_NET_WM_STATE_ABOVE")
        .map(|c| c.reply())
    else {
        return;
    };
    let event = ClientMessageEvent::new(32, window_id, state, [1, above.atom, 0, 1, 0]);
    let _ = conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    );
    let _ = conn.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(x: f32, y: f32, width: f32, height: f32) -> VoiceCallPipBounds {
        VoiceCallPipBounds {
            x,
            y,
            width,
            height,
        }
    }

    fn screen() -> Vec<Bounds<Pixels>> {
        vec![Bounds::new(
            Point::new(px(0.), px(0.)),
            size(px(1920.), px(1080.)),
        )]
    }

    #[test]
    fn pip_reopens_at_the_size_it_was_closed_at() {
        assert_eq!(
            pip_open_size(Some(saved(0., 0., 700., 400.))),
            size(px(700.), px(400.))
        );
    }

    #[test]
    fn pip_reopens_where_it_was_closed() {
        let bounds = Some(saved(1300., 560., 520., 480.));
        assert_eq!(
            pip_saved_origin(bounds, pip_open_size(bounds), &screen()),
            Some(Point::new(px(1300.), px(560.)))
        );
    }

    #[test]
    fn pip_is_recentred_when_its_old_place_is_off_every_screen() {
        let size = size(px(520.), px(480.));
        assert_eq!(pip_saved_origin(None, size, &screen()), None);
        assert_eq!(
            pip_saved_origin(Some(saved(2500., 300., 520., 480.)), size, &screen()),
            None
        );
        assert_eq!(
            pip_saved_origin(Some(saved(1890., 300., 520., 480.)), size, &screen()),
            None
        );
        assert_eq!(
            pip_saved_origin(Some(saved(f32::NAN, 300., 520., 480.)), size, &screen()),
            None
        );
    }

    #[test]
    fn pip_opens_at_the_default_size_until_one_is_saved_and_never_below_the_minimum() {
        assert_eq!(
            pip_open_size(None),
            size(px(PIP_DEFAULT_WIDTH), px(PIP_DEFAULT_HEIGHT))
        );
        let tiny = saved(0., 0., 10., f32::NAN);
        assert_eq!(
            pip_open_size(Some(tiny)),
            size(px(PIP_DEFAULT_WIDTH), px(PIP_DEFAULT_HEIGHT))
        );
        let small = saved(0., 0., 10., 10.);
        assert_eq!(
            pip_open_size(Some(small)),
            size(px(PIP_MIN_WIDTH), px(PIP_MIN_HEIGHT))
        );
    }
}
