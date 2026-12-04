use std::rc::Rc;

use crate::chat::voice::{
    PIP_WINDOW_TITLE, PipPinTarget, build_pip_cards, default_pip_pin, pip_pin_still_valid,
    render_pip_pin_layout, render_pip_presenter_bar, render_voice_call_pip_compact_bar,
    spawn_voice_frame_pump,
};
use crate::theme::{ActiveTheme, Theme};

use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, FontWeight, MouseButton, Render,
    TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowDecorations, WindowKind,
    WindowOptions, div, prelude::*, px, size,
};
use mezon_store::{Settings, VoiceStore};

use crate::app::window_controls::{self, linux_app_id};

const PIP_DEFAULT_WIDTH: f32 = 520.;
const PIP_DEFAULT_HEIGHT: f32 = 480.;
const PIP_MIN_WIDTH: f32 = 320.;
const PIP_MIN_HEIGHT: f32 = 280.;

pub struct VoiceCallPipView {
    voice: Entity<VoiceStore>,
    settings: Entity<Settings>,
    pinned: PipPinTarget,
    tracked_presentation_key: Option<u64>,
    _frame_pump: Option<gpui::Task<()>>,
}

impl VoiceCallPipView {
    fn new(voice: Entity<VoiceStore>, settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        cx.observe(&voice, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings, |_, _, cx| cx.notify()).detach();
        let release_voice = voice.clone();
        cx.on_release(move |_, cx| {
            release_voice.update(cx, |store, cx| store.on_pip_closed(cx));
        })
        .detach();
        let mut this = Self {
            voice,
            settings,
            pinned: PipPinTarget::ScreenShare,
            tracked_presentation_key: None,
            _frame_pump: None,
        };
        this._frame_pump = Some(spawn_voice_frame_pump(cx));
        this
    }

    fn sync_pin(&mut self, cx: &App) {
        let store = self.voice.read(cx);
        let presentation = store.primary_screen_key();
        if presentation != self.tracked_presentation_key {
            self.tracked_presentation_key = presentation;
            if presentation.is_some() {
                self.pinned = PipPinTarget::ScreenShare;
            }
        }
        let cards = build_pip_cards(cx, &store);
        if !pip_pin_still_valid(&self.pinned, &cards) {
            self.pinned = default_pip_pin(&cards);
        }
    }

    fn set_pinned(&mut self, target: PipPinTarget, cx: &mut Context<Self>) {
        if self.pinned != target {
            self.pinned = target;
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
        window.set_window_title(PIP_WINDOW_TITLE);
        self.sync_pin(cx);
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let (has_share, show_warning) = {
            let store = self.voice.read(cx);
            (
                store.primary_screen_key().is_some(),
                store.show_pip_full_display_capture_warning(),
            )
        };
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
            render_pip_presenter_bar(&theme, &locale, cx, &store)
        });
        let weak = cx.weak_entity();
        let on_pin: Rc<dyn Fn(PipPinTarget, &mut App)> = Rc::new(move |target, app| {
            let _ = weak.update(app, |view, cx| view.set_pinned(target, cx));
        });
        let cards_area = render_pip_pin_layout(
            &theme,
            &locale,
            &self.voice,
            pinned,
            viewport.width,
            content_h,
            on_pin,
            window,
            cx,
        );
        let bar = render_voice_call_pip_compact_bar(
            &theme,
            &locale,
            &self.voice,
            &self.settings,
            &self.voice.read(cx),
            cx,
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

pub fn open_voice_call_pip(voice: Entity<VoiceStore>, cx: &mut App) -> Option<AnyWindowHandle> {
    let settings = mezon_store::Settings::try_global(cx)?;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(PIP_DEFAULT_WIDTH), px(PIP_DEFAULT_HEIGHT)),
            cx,
        ))),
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
            apply_pip_capture_exclusion(window);
            cx.new(|cx| VoiceCallPipView::new(voice, settings, cx))
        })
        .ok()?;

    Some(handle.into())
}

pub fn open_screen_share_pip(
    voice: Entity<VoiceStore>,
    _key: u64,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    open_voice_call_pip(voice, cx)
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

    let names: [&[u8]; 3] = [
        b"_NET_WM_STATE_ABOVE",
        b"_NET_WM_STATE_SKIP_TASKBAR",
        b"_NET_WM_STATE_SKIP_PAGER",
    ];
    for name in names {
        let Ok(Ok(reply)) = conn.intern_atom(false, name).map(|c| c.reply()) else {
            continue;
        };
        let event = ClientMessageEvent::new(32, window_id, state, [1, reply.atom, 0, 1, 0]);
        let _ = conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        );
    }
    let _ = conn.flush();
}
