use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, App, AppContext, Entity, Global, Subscription, Task, Window};
use mezon_store::{Settings, VoiceCallPipAutoOpen, VoiceStore};

use crate::app::main_window::{activate_main_window, handle as main_window_handle};
use crate::chat::screen_share_pip::open_voice_call_pip;

const BACKGROUND_GRACE: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackgroundState {
    Foreground,
    Settling(Duration),
    Settled,
}

#[derive(Default)]
struct BackgroundClock {
    since: Option<Instant>,
}

impl BackgroundClock {
    fn observe(&mut self, in_background: bool, now: Instant) -> BackgroundState {
        if !in_background {
            self.since = None;
            return BackgroundState::Foreground;
        }
        let since = *self.since.get_or_insert(now);
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= BACKGROUND_GRACE {
            BackgroundState::Settled
        } else {
            BackgroundState::Settling(BACKGROUND_GRACE - elapsed)
        }
    }
}

struct ActivationProbe;

#[derive(Default)]
struct PipAutoOpen {
    clock: BackgroundClock,
    recheck: Option<Task<()>>,
    mode: Option<VoiceCallPipAutoOpen>,
    _main_window_activation: Option<(Entity<ActivationProbe>, Subscription)>,
}

impl Global for PipAutoOpen {}

fn sync_voice_call_pip_auto_open(cx: &mut App) {
    let Some(settings) = Settings::try_global(cx) else {
        return;
    };
    let Some(voice) = VoiceStore::try_global(cx) else {
        return;
    };
    let mode = settings.read(cx).voice_call_pip_auto_open;
    let mode_changed = cx.default_global::<PipAutoOpen>().mode.replace(mode) != Some(mode);
    let background = observe_background(cx);
    let sharing_own_screen = voice.read(cx).screen_share_enabled();
    if voice.read(cx).pip_dismissed()
        && dismissal_expires(mode, sharing_own_screen, background, mode_changed)
    {
        voice.update(cx, |store, _| store.clear_pip_dismissed());
    }
    let store = voice.read(cx);
    let eligible = !store.pip_open()
        && !store.pip_dismissed()
        && !store.pip_would_be_captured()
        && store.connection().connected_channel().is_some();
    if !eligible {
        return;
    }
    if let BackgroundState::Settling(remaining) = background
        && mode.opens_when_switching_away()
    {
        schedule_recheck(remaining, cx);
    }
    let should_open = should_auto_open(mode, sharing_own_screen, background);
    if !should_open {
        return;
    }
    if let Some(handle) = open_voice_call_pip(voice.clone(), cx) {
        voice.update(cx, |store, cx| store.set_pip(handle, cx));
    }
}

fn should_auto_open(
    mode: VoiceCallPipAutoOpen,
    sharing_own_screen: bool,
    background: BackgroundState,
) -> bool {
    (mode.opens_when_sharing_screen() && sharing_own_screen)
        || (mode.opens_when_switching_away() && background == BackgroundState::Settled)
}

fn dismissal_expires(
    mode: VoiceCallPipAutoOpen,
    sharing_own_screen: bool,
    background: BackgroundState,
    mode_changed: bool,
) -> bool {
    let share_keeps_it_closed = mode.opens_when_sharing_screen() && sharing_own_screen;
    let in_app = background == BackgroundState::Foreground;
    mode_changed || (in_app && mode.opens_when_switching_away() && !share_keeps_it_closed)
}

fn observe_background(cx: &mut App) -> BackgroundState {
    let in_background = no_app_window_active(cx);
    let auto_open = cx.default_global::<PipAutoOpen>();
    let state = auto_open.clock.observe(in_background, Instant::now());
    if state == BackgroundState::Foreground {
        auto_open.recheck = None;
    }
    state
}

fn no_app_window_active(cx: &mut App) -> bool {
    cx.windows().into_iter().all(|handle| {
        cx.update_window(handle, |_, window, _| !window.is_window_active())
            .unwrap_or(false)
    })
}

fn schedule_recheck(delay: Duration, cx: &mut App) {
    if cx.default_global::<PipAutoOpen>().recheck.is_some() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        cx.update(|cx| {
            cx.default_global::<PipAutoOpen>().recheck = None;
            sync_voice_call_pip_auto_open(cx);
        });
    });
    cx.default_global::<PipAutoOpen>().recheck = Some(task);
}

pub fn on_call_window_activation_changed(cx: &mut App) {
    cx.defer(sync_voice_call_pip_auto_open);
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
    observe_main_window_activation(cx);
    cx.observe(&voice, |_, cx: &mut App| sync_voice_call_pip_auto_open(cx))
        .detach();
    if let Some(settings) = Settings::try_global(cx) {
        cx.observe(&settings, |_, cx: &mut App| {
            sync_voice_call_pip_auto_open(cx)
        })
        .detach();
    }
}

fn observe_main_window_activation(cx: &mut App) {
    let Some(main) = main_window_handle(cx) else {
        return;
    };
    let probe = cx.new(|_| ActivationProbe);
    let subscription = cx
        .update_window(main, |_, window, cx| {
            probe.update(cx, |_, cx| {
                cx.observe_window_activation(window, |_, _, cx| {
                    on_call_window_activation_changed(cx)
                })
            })
        })
        .ok();
    cx.default_global::<PipAutoOpen>()._main_window_activation =
        subscription.map(|subscription| (probe, subscription));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_pip_comes_back_on_the_next_switch_away() {
        let mode = VoiceCallPipAutoOpen::WhenSwitchingAway;
        assert!(dismissal_expires(
            mode,
            false,
            BackgroundState::Foreground,
            false
        ));
        assert!(!dismissal_expires(
            mode,
            false,
            BackgroundState::Settled,
            false
        ));
    }

    #[test]
    fn returning_to_the_call_from_pip_keeps_it_closed_until_the_app_is_in_front() {
        let mode = VoiceCallPipAutoOpen::WhenSwitchingAway;
        assert!(!dismissal_expires(
            mode,
            false,
            BackgroundState::Settled,
            false
        ));
        assert!(!should_auto_open(mode, false, BackgroundState::Foreground));
    }

    #[test]
    fn a_closed_pip_stays_closed_for_the_rest_of_my_share() {
        for mode in [
            VoiceCallPipAutoOpen::Always,
            VoiceCallPipAutoOpen::WhenSharingScreen,
        ] {
            assert!(!dismissal_expires(
                mode,
                true,
                BackgroundState::Foreground,
                false
            ));
        }
    }

    #[test]
    fn picking_another_option_forgets_a_closed_pip() {
        assert!(dismissal_expires(
            VoiceCallPipAutoOpen::WhenSharingScreen,
            true,
            BackgroundState::Settled,
            true
        ));
    }

    #[test]
    fn never_opens_on_its_own() {
        for background in [
            BackgroundState::Foreground,
            BackgroundState::Settling(BACKGROUND_GRACE),
            BackgroundState::Settled,
        ] {
            assert!(!should_auto_open(
                VoiceCallPipAutoOpen::Never,
                true,
                background
            ));
        }
    }

    #[test]
    fn sharing_my_screen_opens_without_leaving_the_app() {
        let mode = VoiceCallPipAutoOpen::WhenSharingScreen;
        assert!(should_auto_open(mode, true, BackgroundState::Foreground));
        assert!(!should_auto_open(mode, false, BackgroundState::Settled));
    }

    #[test]
    fn switching_away_opens_only_once_the_grace_has_passed() {
        let mode = VoiceCallPipAutoOpen::WhenSwitchingAway;
        assert!(!should_auto_open(mode, true, BackgroundState::Foreground));
        assert!(!should_auto_open(
            mode,
            false,
            BackgroundState::Settling(BACKGROUND_GRACE)
        ));
        assert!(should_auto_open(mode, false, BackgroundState::Settled));
    }

    #[test]
    fn always_opens_on_either_trigger() {
        let mode = VoiceCallPipAutoOpen::Always;
        assert!(should_auto_open(mode, true, BackgroundState::Foreground));
        assert!(should_auto_open(mode, false, BackgroundState::Settled));
        assert!(!should_auto_open(mode, false, BackgroundState::Foreground));
    }

    #[test]
    fn foreground_never_settles() {
        let mut clock = BackgroundClock::default();
        let now = Instant::now();
        assert_eq!(clock.observe(false, now), BackgroundState::Foreground);
        assert_eq!(
            clock.observe(false, now + BACKGROUND_GRACE * 2),
            BackgroundState::Foreground
        );
    }

    #[test]
    fn a_brief_focus_loss_does_not_settle() {
        let mut clock = BackgroundClock::default();
        let now = Instant::now();
        assert_eq!(
            clock.observe(true, now),
            BackgroundState::Settling(BACKGROUND_GRACE)
        );
        let half = BACKGROUND_GRACE / 2;
        assert_eq!(
            clock.observe(true, now + half),
            BackgroundState::Settling(BACKGROUND_GRACE - half)
        );
        assert_eq!(
            clock.observe(false, now + half),
            BackgroundState::Foreground
        );
    }

    #[test]
    fn staying_in_background_past_the_grace_settles() {
        let mut clock = BackgroundClock::default();
        let now = Instant::now();
        clock.observe(true, now);
        assert_eq!(
            clock.observe(true, now + BACKGROUND_GRACE),
            BackgroundState::Settled
        );
    }

    #[test]
    fn returning_to_the_app_restarts_the_grace() {
        let mut clock = BackgroundClock::default();
        let now = Instant::now();
        clock.observe(true, now);
        clock.observe(false, now + BACKGROUND_GRACE * 2);
        assert_eq!(
            clock.observe(true, now + BACKGROUND_GRACE * 3),
            BackgroundState::Settling(BACKGROUND_GRACE)
        );
    }
}
