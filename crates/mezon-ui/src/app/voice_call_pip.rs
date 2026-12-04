use gpui::{App, AppContext};
use mezon_store::{Settings, VoiceCallPipAutoOpen, VoiceStore};

use crate::app::main_window::{activate_main_window, handle as main_window_handle};
use crate::chat::screen_share_pip::open_voice_call_pip;

pub fn sync_voice_call_pip_auto_open(cx: &mut App, main_window_active: bool) {
    let Some(settings) = Settings::try_global(cx) else {
        return;
    };
    let Some(voice) = VoiceStore::try_global(cx) else {
        return;
    };
    let mode = settings.read(cx).voice_call_pip_auto_open;
    let snapshot = voice.read(cx);
    if snapshot.pip_open()
        || snapshot.pip_dismissed()
        || snapshot.connection().connected_channel().is_none()
    {
        return;
    }
    let has_presentation = snapshot.primary_screen_key().is_some();
    let _ = snapshot;

    let should_open = match mode {
        VoiceCallPipAutoOpen::Never => false,
        VoiceCallPipAutoOpen::OnShare => has_presentation,
        VoiceCallPipAutoOpen::WhenCallWindowInactive => !main_window_active && has_presentation,
    };
    if !should_open {
        return;
    }
    let voice = voice.clone();
    if let Some(handle) = open_voice_call_pip(voice.clone(), cx) {
        voice.update(cx, |store, cx| store.set_pip(handle, cx));
    }
}

pub fn focus_call_from_pip(cx: &mut App) {
    activate_main_window(cx);
    if let Some(voice) = VoiceStore::try_global(cx) {
        voice.update(cx, |store, cx| store.close_pip(cx));
    }
}

pub fn install_voice_call_pip_observers(cx: &mut App) {
    let Some(voice) = VoiceStore::try_global(cx) else {
        return;
    };
    cx.observe(&voice, |_, cx: &mut App| {
        let main_active = main_window_is_active(cx);
        sync_voice_call_pip_auto_open(cx, main_active);
    })
    .detach();
}

fn main_window_is_active(cx: &mut App) -> bool {
    let Some(handle) = main_window_handle(cx) else {
        return true;
    };
    cx.update_window(handle, |_, window, _| window.is_window_active())
        .unwrap_or(true)
}
