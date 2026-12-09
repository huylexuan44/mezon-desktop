use gpui::{AnyWindowHandle, App, AppContext, Entity, Window};
use mezon_store::{Settings, VoiceCallPipAutoOpen, VoiceStore};

use crate::app::main_window::{activate_main_window, handle as main_window_handle};
use crate::chat::screen_share_pip::open_voice_call_pip;

fn sync_voice_call_pip_auto_open(cx: &mut App) {
    let Some(settings) = Settings::try_global(cx) else {
        return;
    };
    let Some(voice) = VoiceStore::try_global(cx) else {
        return;
    };
    let mode = settings.read(cx).voice_call_pip_auto_open;
    let store = voice.read(cx);
    if store.pip_open()
        || store.pip_dismissed()
        || store.pip_would_be_captured()
        || store.connection().connected_channel().is_none()
        || store.primary_screen_key().is_none()
    {
        return;
    }
    let should_open = match mode {
        VoiceCallPipAutoOpen::Never => false,
        VoiceCallPipAutoOpen::OnShare => true,
        VoiceCallPipAutoOpen::WhenCallWindowInactive => !call_window_is_active(cx),
    };
    if !should_open {
        return;
    }
    if let Some(handle) = open_voice_call_pip(voice.clone(), cx) {
        voice.update(cx, |store, cx| store.set_pip(handle, cx));
    }
}

pub fn on_call_window_activation_changed(cx: &mut App) {
    cx.defer(|cx| {
        if !call_window_is_active(cx) {
            sync_voice_call_pip_auto_open(cx);
            return;
        }
        let reopens_on_leave = Settings::try_global(cx).is_some_and(|settings| {
            settings.read(cx).voice_call_pip_auto_open
                == VoiceCallPipAutoOpen::WhenCallWindowInactive
        });
        if reopens_on_leave && let Some(voice) = VoiceStore::try_global(cx) {
            voice.update(cx, |store, _| store.clear_pip_dismissed_on_call_focus());
        }
    });
}

pub fn focus_call_from_pip(pip_window: &mut Window, cx: &mut App) {
    activate_call_window(cx);
    pip_window.remove_window();
}

pub fn share_screen_from_pip(voice: Entity<VoiceStore>, settings: Entity<Settings>, cx: &mut App) {
    let Some(handle) = activate_call_window(cx) else {
        return;
    };
    let _ = cx.update_window(handle, |_, window, cx| {
        crate::chat::screen_share_modal::start_screen_share_flow(voice, settings, window, cx);
    });
}

pub fn install_voice_call_pip_observers(cx: &mut App) {
    let Some(voice) = VoiceStore::try_global(cx) else {
        return;
    };
    cx.observe(&voice, |_, cx: &mut App| sync_voice_call_pip_auto_open(cx))
        .detach();
}

fn meeting_call_window(cx: &App) -> Option<AnyWindowHandle> {
    let voice = VoiceStore::try_global(cx)?;
    let room_id = &voice.read(cx).external_meeting()?.room_id;
    crate::meeting::meeting_window(room_id, cx)
}

fn activate_call_window(cx: &mut App) -> Option<AnyWindowHandle> {
    let Some(meeting) = meeting_call_window(cx) else {
        activate_main_window(cx);
        return main_window_handle(cx);
    };
    cx.activate(true);
    let _ = cx.update_window(meeting, |_, window, _| window.activate_window());
    Some(meeting)
}

fn call_window_is_active(cx: &mut App) -> bool {
    let Some(handle) = meeting_call_window(cx).or_else(|| main_window_handle(cx)) else {
        return true;
    };
    cx.update_window(handle, |_, window, _| window.is_window_active())
        .unwrap_or(true)
}
