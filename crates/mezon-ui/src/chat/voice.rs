use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, App, ClickEvent, ClipboardItem, Context,
    CursorStyle, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable, FontFeatures,
    FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent, ObjectFit, Pixels, RenderOnce,
    Rgba, ScrollHandle, SharedString, Stateful, StyledImage, Subscription, WeakEntity, Window,
    anchored, canvas, deferred, div, img, point, prelude::*, px, relative, rems, svg,
};
use mezon_store::{
    AppConfig, AudioStore, Channel, ChannelId, ChannelList, ClanId, DeviceKind, DeviceMenuKind,
    DisplayedFlower, DisplayedReaction, MediaDevice, MeetingChatStatus, NoiseSuppressionStatus,
    PERMISSION_MANAGE_CHANNEL, PermissionStore, RecordingState, ScreenShareMode, Settings, SfuRole,
    UserId, VoiceCallStatus, VoiceConnection, VoiceMember, VoiceParticipant, VoiceRenderFrame,
    VoiceStore, WalletStore, flower_menu_blocked,
};

use crate::ChatLayout;
use crate::Shell;
use crate::chat::flower_celebration::FlowerCelebrationElement;
use crate::chat::inbox::{InboxPopoverPanel, clan_has_inbox_badge};
use crate::chat::live_comments::{
    LiveCommentSide, LiveCommentView, live_comment_input, live_comment_stack,
};
use crate::chat::media_permission_prompt::{
    media_access_missing, media_access_needed_label, media_permission_badge,
};
use crate::chat::profile_badges::{
    UserDecor, decorated_avatar_shared_cache, name_pro_badge, resolve_user_decor,
};
use crate::chat::screen_annotation::{desktop_annotation_supported, toggle_desktop_annotation};
use crate::chat::screen_draw::{render_draw_toolbox, render_screen_draw_overlay};
use crate::components::compositions::channel_row::channel_type_icon;
use crate::components::primitives::{
    Avatar, ContextMenu, Icon, IconName, InputState, Sizable, Size, Slider, SliderEvent,
    SliderState, Spinner, TriggerBounds, context_menu_at, h_flex, v_flex,
};
use crate::theme::{ActiveTheme, Theme};
use ui::{
    Clickable, PopoverMenu, PopoverMenuHandle, ScrollAxes, Scrollbars, Toggleable, Tooltip,
    WithScrollbar,
};

/// Shared brand accent (Discord-style blurple) used across the voice UI and
/// the screen-share modal. Single source of truth — do not duplicate.
pub(crate) const ACCENT_BLUE: u32 = 0x5865f2;

const RAISE_HAND_GOLD: u32 = 0xefbc39;

const LEAVE_RED: u32 = 0xda373c;
const LEAVE_RED_HOVER: u32 = 0xa12829;

const SPEAKING_BLUE: u32 = 0x1f8cf9;
const SPEAKING_BORDER_WIDTH: f32 = 2.5;

const PARTICIPANT_TILE_BG: u32 = 0x5c5e66;

fn speaking_border_color(cell: &VideoCell) -> Hsla {
    if cell.speaking && !cell.muted && !cell.is_screen {
        gpui::rgb(SPEAKING_BLUE).into()
    } else {
        gpui::transparent_black()
    }
}

struct VoiceRoom<'a> {
    clan_id: ClanId,
    name: &'a str,
    voice_members: &'a [VoiceMember],
    external: bool,
    header_icon: IconName,
}

impl<'a> VoiceRoom<'a> {
    fn channel(channel: &'a Channel) -> Self {
        Self {
            clan_id: channel.clan_id,
            name: &channel.name,
            voice_members: &channel.voice_members,
            external: false,
            header_icon: channel_type_icon(
                channel.channel_type,
                channel.private,
                channel.age_restricted,
            ),
        }
    }

    fn external_meeting(name: &'a str) -> Self {
        Self {
            clan_id: ClanId(0),
            name,
            voice_members: &[],
            external: true,
            header_icon: IconName::Speaker,
        }
    }

    fn cell_identity(&self, cx: &App, p: &VoiceParticipant) -> (String, String, String) {
        if !self.external || p.is_local {
            return resolve_cell_identity(cx, self.clan_id, self.voice_members, p);
        }
        (
            p.metadata_name.clone(),
            guest_avatar_url(cx, &p.metadata_avatar, 320),
            String::new(),
        )
    }
}

pub(crate) fn guest_avatar_url(cx: &App, avatar: &str, size: u32) -> String {
    AppConfig::try_global(cx)
        .map(|config| config.own_media_avatar_url(avatar, size))
        .unwrap_or_default()
}

pub(crate) trait CallLayoutHost: Sized + 'static {
    fn record_voice_grid_size(&mut self, size: gpui::Size<Pixels>, cx: &mut Context<Self>);
    fn record_voice_pane_width(&mut self, width: Pixels, cx: &mut Context<Self>);
    fn scroll_voice_grid_page(&mut self, delta: f32, total_pages: usize, cx: &mut Context<Self>);
    fn record_voice_strip_width(&mut self, width: Pixels, cx: &mut Context<Self>);
    fn toggle_voice_member_strip(&mut self, cx: &mut Context<Self>);
    fn toggle_voice_chat(&mut self, cx: &mut Context<Self>);
}

pub(crate) fn next_voice_grid_page(
    page: usize,
    wheel_accum: &mut f32,
    delta: f32,
    total_pages: usize,
) -> usize {
    const STEP: f32 = 100.;
    let last_page = total_pages.saturating_sub(1);
    *wheel_accum += delta;
    let mut page = page.min(last_page);
    while *wheel_accum <= -STEP {
        *wheel_accum += STEP;
        page = (page + 1).min(last_page);
    }
    while *wheel_accum >= STEP {
        *wheel_accum -= STEP;
        page = page.saturating_sub(1);
    }
    page
}

pub(crate) fn spawn_voice_frame_pump<V: 'static>(cx: &mut Context<V>) -> gpui::Task<()> {
    const VOICE_FRAME_FALLBACK: std::time::Duration = std::time::Duration::from_millis(200);
    cx.spawn(async move |this, cx| {
        let mut last_seq = 0u64;
        loop {
            let store = match this.update(cx, |_, cx| VoiceStore::global(cx).read(cx).frame_store())
            {
                Ok(store) => store,
                Err(_) => break,
            };
            let Some(store) = store else {
                cx.background_executor().timer(VOICE_FRAME_FALLBACK).await;
                continue;
            };
            let mut rx = store.frame_watch();
            loop {
                let seq = store.publish_seq();
                if seq != last_seq {
                    last_seq = seq;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
                let frame_published = {
                    let changed = std::pin::pin!(rx.changed());
                    let fallback =
                        std::pin::pin!(cx.background_executor().timer(VOICE_FRAME_FALLBACK));
                    matches!(
                        futures::future::select(changed, fallback).await,
                        futures::future::Either::Left((Ok(()), _))
                    )
                };
                if !frame_published {
                    break;
                }
            }
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub fn render_voice_channel(
    locale: &str,
    channel: &Channel,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
    strip_scroll: &ScrollHandle,
    strip_width: Pixels,
    grid_page: usize,
    grid_size: gpui::Size<Pixels>,
    pane_width: Pixels,
    show_members: bool,
    show_chat: bool,
    comment_input: Option<&Entity<InputState>>,
    inbox_handle: PopoverMenuHandle<InboxPopoverPanel>,
    visual: &mut VoiceVisualState,
    window_width: Pixels,
    window: &mut Window,
    cx: &mut Context<ChatLayout>,
) -> AnyElement {
    let connecting = {
        let store = voice.read(cx);
        matches!(
            store.connection(),
            VoiceConnection::Connecting { channel_id, .. } if *channel_id == channel.id.to_string()
        )
    };
    let in_call = voice.read(cx).is_connected_to(&channel.id.to_string()) || connecting;

    if in_call {
        let chat = cx.entity();
        return render_in_call(
            locale,
            &VoiceRoom::channel(channel),
            voice,
            settings,
            connecting,
            &chat,
            Some(&chat),
            strip_scroll,
            strip_width,
            grid_page,
            grid_size,
            pane_width,
            show_members,
            show_chat,
            comment_input,
            0,
            inbox_handle,
            visual,
            window,
            cx,
        );
    }

    let error = match voice.read(cx).connection() {
        VoiceConnection::Failed {
            channel_id,
            message,
        } if *channel_id == channel.id.to_string() => Some(message.clone()),
        _ => None,
    };

    let chat = cx.entity();
    render_pre_join(
        cx.theme(),
        locale,
        channel,
        voice,
        input_device_id,
        output_device_id,
        camera_device_id,
        error,
        window_width,
        show_chat,
        &chat,
        window.viewport_size(),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_external_meeting<H: CallLayoutHost>(
    locale: &str,
    code: &str,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
    host: &Entity<H>,
    strip_scroll: &ScrollHandle,
    strip_width: Pixels,
    grid_page: usize,
    grid_size: gpui::Size<Pixels>,
    pane_width: Pixels,
    show_members: bool,
    show_chat: bool,
    chat_unread: usize,
    visual: &mut VoiceVisualState,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let label = mezon_i18n::t(locale, "eventCreator.eventDetail.privateRoom");
    let room_id = mezon_store::meeting_room_id(code).unwrap_or_default();
    let (joined, connecting, error) = {
        let store = voice.read(cx);
        let joined = store
            .external_meeting()
            .is_some_and(|meeting| meeting.room_id == room_id)
            && store.is_active_in(&room_id);
        let connecting = matches!(
            store.connection(),
            VoiceConnection::Connecting { channel_id, .. } if *channel_id == room_id
        );
        let error = match store.connection() {
            VoiceConnection::Failed {
                channel_id,
                message,
            } if *channel_id == room_id => Some(message.clone()),
            _ => None,
        };
        (joined, connecting, error)
    };

    if joined {
        return render_in_call(
            locale,
            &VoiceRoom::external_meeting(label),
            voice,
            settings,
            connecting,
            host,
            None,
            strip_scroll,
            strip_width,
            grid_page,
            grid_size,
            pane_width,
            show_members,
            show_chat,
            None,
            chat_unread,
            PopoverMenuHandle::default(),
            visual,
            window,
            cx,
        );
    }

    render_meeting_pre_join(
        cx.theme(),
        locale,
        code,
        label,
        voice,
        input_device_id,
        output_device_id,
        camera_device_id,
        error,
        window.viewport_size(),
        cx,
    )
}

fn local_voice_identity(cx: &App) -> (Option<UserId>, String, String, String) {
    let fallback = mezon_store::AccountStore::try_global(cx)
        .and_then(|account| {
            account.read(cx).account.as_ref().map(|me| {
                if me.display_name.is_empty() {
                    me.username.clone()
                } else {
                    me.display_name.clone()
                }
            })
        })
        .unwrap_or_default();
    match mezon_store::BadgeService::global(cx)
        .read(cx)
        .current_user_id(cx)
    {
        Some(uid) => {
            let (name, avatar_url, avatar_raw) =
                resolve_voice_identity(cx, ClanId(0), &[], &uid.to_string(), &fallback);
            (Some(uid), name, avatar_url, avatar_raw)
        }
        None => (None, fallback, String::new(), String::new()),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_meeting_pre_join(
    theme: &Theme,
    locale: &str,
    code: &str,
    label: &'static str,
    voice: &Entity<VoiceStore>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
    error: Option<String>,
    viewport_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let (local_uid, name, avatar_url, avatar_raw) = local_voice_identity(cx);
    let decor = local_uid
        .map(|uid| resolve_user_decor(uid, cx))
        .unwrap_or_default();
    let pro_badge = local_uid.and_then(|uid| {
        name_pro_badge(
            ("meeting-prejoin-pro", uid.0 as usize),
            decor.pro,
            locale,
            cx,
        )
    });
    let mut avatar = Avatar::new().size_px(px(80.));
    if !avatar_url.is_empty() {
        avatar = avatar.src(avatar_url);
    }
    if !avatar_raw.is_empty() {
        avatar = avatar.fallback_src(avatar_raw);
    }
    let avatar = decorated_avatar_shared_cache(avatar, px(80.), decor.frame);

    let join_role = voice.read(cx).join_role_for(code, 0);
    let join_action = {
        let voice = voice.clone();
        let code = code.to_string();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            voice.update(cx, |store, cx| {
                store.join_external_meeting(
                    code.clone(),
                    label.to_string(),
                    join_role,
                    input_device_id.clone(),
                    output_device_id.clone(),
                    camera_device_id.clone(),
                    window,
                    cx,
                );
            });
        }
    };

    let body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_4()
        .bg(theme.bg_tertiary)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(avatar)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .child(div().text_color(theme.text_secondary).text_sm().child(name))
                        .when_some(pro_badge, |row, badge| {
                            row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                        }),
                ),
        )
        .child(
            div()
                .text_color(theme.text_primary)
                .text_xl()
                .font_weight(FontWeight::BOLD)
                .child(label),
        )
        .child(
            div()
                .max_w(px(360.))
                .px_4()
                .text_center()
                .text_color(theme.text_secondary)
                .text_sm()
                .child(mezon_i18n::t(locale, "meeting.preJoinHint")),
        )
        .when_some(error, |this, message| {
            this.child(
                div()
                    .max_w(px(360.))
                    .px_4()
                    .text_center()
                    .text_color(theme.danger_text)
                    .text_sm()
                    .child(message),
            )
        })
        .child(join_role_button(
            theme,
            locale,
            voice,
            code,
            join_role,
            join_action,
            cx,
        ));

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(voice_header::<ChatLayout>(
            theme,
            locale,
            label,
            IconName::Speaker,
            None,
            false,
            0,
            PopoverMenuHandle::default(),
            ClanId(0),
            false,
            None,
            false,
            viewport_size,
            cx,
        ))
        .child(body)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_mini_bar(
    theme: &Theme,
    locale: &str,
    channel_label: &str,
    clan_name: &str,
    channel_id: &str,
    clan_id: &str,
    meeting_code: Option<&str>,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    connecting: bool,
    mic_enabled: bool,
    camera_enabled: bool,
    screen_enabled: bool,
    is_audience: bool,
    ptt_active: bool,
    link_copied: bool,
    mic_access_missing: bool,
    camera_access_missing: bool,
    noise_status: Option<NoiseSuppressionStatus>,
    noise_control: AnyElement,
) -> AnyElement {
    let neutral_bg = theme.bg_secondary;
    let neutral_hover = darken(theme.bg_secondary, 0.1);

    let header_key = if connecting {
        "channelVoice.connecting"
    } else if camera_enabled {
        "channelVoice.videoConnected"
    } else {
        "channelVoice.voiceConnected"
    };
    let header_color = if connecting {
        theme.status_idle
    } else {
        theme.status_online
    };

    let address = if meeting_code.is_some() {
        channel_label.to_string()
    } else {
        format!("{channel_label} / {clan_name}")
    };
    let address = if address.chars().count() > 30 {
        format!("{}...", address.chars().take(30).collect::<String>())
    } else {
        address
    };

    let address_subtitle = {
        let channel_id = channel_id.to_string();
        let clan_id = clan_id.to_string();
        let meeting_code = meeting_code.map(str::to_string);
        let hover_color = theme.text_primary;
        div()
            .id("voice-panel-jump")
            .cursor_pointer()
            .text_xs()
            .text_color(theme.text_secondary)
            .hover(move |s| s.text_color(hover_color))
            .child(address)
            .on_click(move |_, _, cx| {
                if let Some(code) = meeting_code.clone() {
                    crate::meeting::open_meeting_window(code, cx);
                    return;
                }
                let (Ok(cid), Ok(clan)) =
                    (channel_id.parse::<ChannelId>(), clan_id.parse::<ClanId>())
                else {
                    return;
                };
                crate::router::navigate(
                    cx,
                    crate::router::Route::Channel {
                        clan_id: clan,
                        channel_id: cid,
                    },
                );
            })
            .into_any_element()
    };
    let subtitle = if let Some(status) = noise_status {
        let (label, color) = match status {
            NoiseSuppressionStatus::Applying => ("Applying noise filter…", theme.text_secondary),
            NoiseSuppressionStatus::Applied => ("Noise filter applied", theme.status_online),
            NoiseSuppressionStatus::Disabled => ("Noise filter off", theme.text_secondary),
            NoiseSuppressionStatus::Error => ("Noise filter failed", theme.danger_text),
        };
        div()
            .text_xs()
            .text_color(color)
            .child(label)
            .into_any_element()
    } else {
        address_subtitle
    };

    let copy_button = {
        let channel_id = channel_id.to_string();
        let clan_id = clan_id.to_string();
        let meeting_code = meeting_code.map(str::to_string);
        let voice = voice.clone();
        div()
            .id("voice-panel-copy")
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.))
            .rounded_md()
            .cursor_pointer()
            .hover(move |s| s.bg(neutral_hover))
            .tooltip(Tooltip::text(mezon_i18n::t(locale, "contextMenu.copyLink")))
            .child(
                Icon::new(if link_copied {
                    IconName::Check
                } else {
                    IconName::Copy
                })
                .size(px(16.))
                .text_color(if link_copied {
                    theme.status_online
                } else {
                    theme.text_secondary
                }),
            )
            .on_click(move |_, _, cx| {
                let link = AppConfig::try_global(cx)
                    .map(|cfg| match &meeting_code {
                        Some(code) => cfg.meeting_link(code),
                        None => cfg.voice_link(&clan_id, &channel_id),
                    })
                    .unwrap_or_default();
                if !link.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                    voice.update(cx, |store, cx| store.mark_link_copied(cx));
                }
            })
    };

    let header = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            Icon::new(IconName::Speaker)
                                .size(px(16.))
                                .text_color(header_color),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(header_color)
                                .child(mezon_i18n::t(locale, header_key).to_string()),
                        ),
                )
                .child(div().flex().flex_row().child(subtitle)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(noise_control)
                .child(copy_button),
        );

    let mic_button = {
        let voice = voice.clone();
        panel_control_button(
            "voice-panel-mic",
            if mic_enabled {
                IconName::Mic
            } else {
                IconName::MicOff
            },
            neutral_bg,
            neutral_hover,
            theme.text_primary,
        )
        .relative()
        .tooltip(Tooltip::text(if mic_access_missing {
            media_access_needed_label(MediaDevice::Microphone, locale)
        } else {
            mezon_i18n::t(
                locale,
                if mic_enabled {
                    "channelVoice.turnOffMicrophone"
                } else {
                    "channelVoice.turnOnMicrophone"
                },
            )
        }))
        .children(mic_access_missing.then(|| mini_bar_permission_badge(theme)))
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_mic(cx)))
    };

    let camera_button = {
        let voice = voice.clone();
        panel_control_button(
            "voice-panel-camera",
            if camera_enabled {
                IconName::Video
            } else {
                IconName::VideoOff
            },
            neutral_bg,
            neutral_hover,
            theme.text_primary,
        )
        .relative()
        .tooltip(Tooltip::text(if camera_access_missing {
            media_access_needed_label(MediaDevice::Camera, locale)
        } else {
            mezon_i18n::t(
                locale,
                if camera_enabled {
                    "channelVoice.turnOffCamera"
                } else {
                    "channelVoice.turnOnCamera"
                },
            )
        }))
        .children(camera_access_missing.then(|| mini_bar_permission_badge(theme)))
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_camera(cx)))
    };

    let screen_button = {
        let voice = voice.clone();
        let settings = settings.clone();
        let (bg, hover, color): (Hsla, Hsla, Hsla) = if screen_enabled {
            (
                gpui::rgb(ACCENT_BLUE).into(),
                darken(gpui::rgb(ACCENT_BLUE), 0.1),
                gpui::rgb(0xffffff).into(),
            )
        } else {
            (neutral_bg.into(), neutral_hover, theme.text_primary.into())
        };
        panel_control_button(
            "voice-panel-screen",
            if screen_enabled {
                IconName::ScreenShareOff
            } else {
                IconName::ScreenShare
            },
            bg,
            hover,
            color,
        )
        .tooltip(Tooltip::text(mezon_i18n::t(
            locale,
            if screen_enabled {
                "channelVoice.stopScreenShare"
            } else {
                "channelVoice.shareYourScreen"
            },
        )))
        .on_click(move |_, window, cx| {
            if screen_enabled {
                voice.update(cx, |store, cx| store.stop_screen_share(cx));
            } else {
                crate::chat::screen_share_modal::start_screen_share_flow(
                    voice.clone(),
                    settings.clone(),
                    window,
                    cx,
                );
            }
        })
    };

    let ptt_button = is_audience.then(|| {
        let (bg, hover, color): (Hsla, Hsla, Hsla) = if ptt_active {
            (
                theme.status_online.into(),
                darken(theme.status_online, 0.12),
                gpui::rgb(0xffffff).into(),
            )
        } else {
            (neutral_bg.into(), neutral_hover, theme.text_primary.into())
        };
        push_to_talk_press(
            panel_control_button("voice-panel-ptt", IconName::Ptt, bg, hover, color)
                .relative()
                .tooltip(Tooltip::text(mezon_i18n::t(
                    locale,
                    "channelVoice.pushToTalk.hold",
                )))
                .children(mic_access_missing.then(|| mini_bar_permission_badge(theme))),
            voice,
        )
    });

    let leave_button = {
        let voice = voice.clone();
        panel_control_button(
            "voice-panel-leave",
            IconName::CallEnd,
            gpui::rgb(LEAVE_RED),
            gpui::rgb(LEAVE_RED_HOVER),
            gpui::rgb(0xffffff),
        )
        .tooltip(Tooltip::text(mezon_i18n::t(
            locale,
            "channelVoice.disconnect",
        )))
        .on_click(move |_, window, cx| voice.update(cx, |store, cx| store.leave(window, cx)))
    };

    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_2()
        .border_color(theme.tokens.border_primary)
        .child(header)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .children(ptt_button)
                .children((!is_audience).then_some(mic_button))
                .children((!is_audience).then_some(camera_button))
                .children((!is_audience).then_some(screen_button))
                .child(leave_button),
        )
        .into_any_element()
}

fn push_to_talk_press(
    button: gpui::Stateful<gpui::Div>,
    voice: &Entity<VoiceStore>,
) -> gpui::Stateful<gpui::Div> {
    let press = voice.clone();
    let release = voice.clone();
    let release_outside = voice.clone();
    button
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            press.update(cx, |store, cx| store.set_push_to_talk(true, cx));
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            release.update(cx, |store, cx| store.set_push_to_talk(false, cx));
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            release_outside.update(cx, |store, cx| store.set_push_to_talk(false, cx));
        })
}

fn mini_bar_permission_badge(theme: &Theme) -> gpui::Div {
    media_permission_badge(theme, px(16.), theme.surfaces.surface.solid)
        .top(px(-6.))
        .right(px(-6.))
}

fn panel_control_button(
    id: &'static str,
    icon: IconName,
    bg: impl Into<Hsla>,
    bg_hover: impl Into<Hsla>,
    icon_color: impl Into<Hsla>,
) -> gpui::Stateful<gpui::Div> {
    let bg = bg.into();
    let bg_hover = bg_hover.into();
    let icon_color = icon_color.into();
    div()
        .id(id)
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .h(px(36.))
        .rounded_md()
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| s.bg(bg_hover))
        .child(Icon::new(icon).size(px(20.)).text_color(icon_color))
}

pub(crate) fn chat_toggle_icon(color: Rgba, size: Pixels) -> Icon {
    Icon::new(IconName::Chat).text_color(color).size(size)
}

fn voice_header_icon_shell(
    id: &'static str,
    theme: &Theme,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let bg_hover = theme.bg_hover;
    let bg_active = theme.bg_tertiary;
    div()
        .id(id)
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .w(px(32.))
        .h(px(32.))
        .rounded_md()
        .cursor_pointer()
        .when(active, move |s| s.bg(bg_active))
        .hover(move |s| s.bg(bg_hover))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VtbgFlyoutPlacement {
    BelowHeader,
    AboveControlBar,
}

const VTBG_FLYOUT_WIDTH: f32 = 316.;
const VTBG_FLYOUT_MIN_WIDTH: f32 = 240.;
const VTBG_FLYOUT_VIEWPORT_MARGIN: f32 = 8.;
const VTBG_FLYOUT_LIST_MAX_HEIGHT: f32 = 460.;
const VTBG_FLYOUT_LIST_MIN_HEIGHT: f32 = 140.;
const VTBG_FLYOUT_HEADER_RESERVE_HEIGHT: f32 = 176.;
const VTBG_FLYOUT_CONTROL_BAR_RESERVE_HEIGHT: f32 = 216.;
const VOICE_HEADER_COMPACT_MAX_WIDTH: f32 = 460.;
const MEETING_CHAT_PANEL_WIDTH: f32 = 340.;

fn vtbg_flyout_width(viewport_width: f32) -> f32 {
    let available = (viewport_width - 2. * VTBG_FLYOUT_VIEWPORT_MARGIN).max(0.);
    if available <= VTBG_FLYOUT_MIN_WIDTH {
        available
    } else {
        available.min(VTBG_FLYOUT_WIDTH)
    }
}

fn vtbg_flyout_list_max_height(viewport_height: f32, placement: VtbgFlyoutPlacement) -> f32 {
    let reserve = match placement {
        VtbgFlyoutPlacement::BelowHeader => VTBG_FLYOUT_HEADER_RESERVE_HEIGHT,
        VtbgFlyoutPlacement::AboveControlBar => VTBG_FLYOUT_CONTROL_BAR_RESERVE_HEIGHT,
    };
    (viewport_height - reserve).clamp(VTBG_FLYOUT_LIST_MIN_HEIGHT, VTBG_FLYOUT_LIST_MAX_HEIGHT)
}

fn voice_header_is_compact(viewport_width: f32, measured_pane_width: f32, show_chat: bool) -> bool {
    let pane_width = if measured_pane_width > 0. {
        measured_pane_width
    } else if show_chat {
        (viewport_width - MEETING_CHAT_PANEL_WIDTH).max(0.)
    } else {
        viewport_width
    };
    pane_width < VOICE_HEADER_COMPACT_MAX_WIDTH
}

fn can_open_vtbg_flyout(store: &VoiceStore) -> bool {
    store.camera_enabled() && !store.is_audience()
}

fn should_render_camera_vtbg_flyout(
    menu_kind: DeviceMenuKind,
    in_fullscreen: bool,
    store: &VoiceStore,
) -> bool {
    in_fullscreen
        && menu_kind == DeviceMenuKind::Camera
        && store.device_menu() == Some(DeviceMenuKind::VirtualBackground)
        && can_open_vtbg_flyout(store)
}

#[allow(clippy::too_many_arguments)]
fn voice_header<H: CallLayoutHost>(
    theme: &Theme,
    locale: &str,
    name: &str,
    icon: IconName,
    voice: Option<&Entity<VoiceStore>>,
    show_chat: bool,
    chat_unread: usize,
    inbox_handle: PopoverMenuHandle<InboxPopoverPanel>,
    clan_id: ClanId,
    show_inbox: bool,
    host: Option<&Entity<H>>,
    compact: bool,
    viewport_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let right = (voice.is_some() || host.is_some()).then(|| {
        let chat_tooltip = if show_chat {
            mezon_i18n::t(locale, "channelTopbar.tooltips.hideChat")
        } else {
            mezon_i18n::t(locale, "channelTopbar.tooltips.showChat")
        };
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .when(compact, |row| row.gap_2())
            .when(!compact, |row| row.gap_4())
            .when_some(voice.cloned(), |row, voice| {
                let store = voice.read(cx);
                if !can_open_vtbg_flyout(store) {
                    return row;
                }
                let effects_active =
                    store.virtual_background().is_enabled() || store.beauty().is_active();
                let is_vtbg_open = store.device_menu() == Some(DeviceMenuKind::VirtualBackground);
                let accent: Hsla = gpui::rgb(ACCENT_BLUE).into();
                let (bg, border_c, text_c): (Hsla, Hsla, Hsla) = if effects_active || is_vtbg_open {
                    (with_alpha(accent, 0.15), accent, accent)
                } else {
                    (
                        theme.bg_secondary.into(),
                        theme.border.into(),
                        theme.text_primary.into(),
                    )
                };
                let hover_bg = theme.bg_hover;
                let trigger_bounds = TriggerBounds::new();

                let btn = div()
                    .id("voice-header-vtbg-btn")
                    .debug_selector(|| "voice-header-vtbg-btn".into())
                    .relative()
                    .occlude()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(bg)
                    .border_1()
                    .border_color(border_c)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .tooltip(Tooltip::text("Backgrounds & Beauty"))
                    .when(is_vtbg_open, |el| el.child(trigger_bounds.tracker()))
                    .on_click({
                        let voice = voice.clone();
                        move |_, _, cx| {
                            voice.update(cx, |store, cx| {
                                store.toggle_device_menu(DeviceMenuKind::VirtualBackground, cx);
                            });
                        }
                    })
                    .child(
                        Icon::new(IconName::Sparkles)
                            .size(px(14.))
                            .text_color(text_c),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_c)
                            .child("Effects"),
                    );

                let flyout = is_vtbg_open.then(|| {
                    virtual_background_flyout(
                        theme,
                        locale,
                        &voice,
                        store,
                        VtbgFlyoutPlacement::BelowHeader,
                        viewport_size,
                        trigger_bounds,
                    )
                });

                row.child(div().relative().child(btn).children(flyout))
            })
            .when(show_inbox, |row| {
                row.child(voice_inbox_button(
                    theme,
                    locale,
                    inbox_handle,
                    clan_id.to_string(),
                    cx,
                ))
            })
            .when_some(voice.cloned(), |row, voice| {
                let layout_icon = if voice.read(cx).focused_tile().is_some() {
                    IconName::Grid
                } else {
                    IconName::LayoutFocus
                };
                row.child(
                    voice_header_icon_shell("voice-layout-toggle", theme, false)
                        .tooltip(Tooltip::text(mezon_i18n::t(
                            locale,
                            "channelVoice.switchLayout",
                        )))
                        .child(
                            Icon::new(layout_icon)
                                .size(px(18.))
                                .text_color(theme.tokens.bg_icon_theme),
                        )
                        .on_click(move |_, _, cx| {
                            voice.update(cx, |store, cx| store.toggle_layout_view(cx));
                        }),
                )
            })
            .when_some(host.cloned(), |row, chat_toggle| {
                row.child(
                    voice_header_icon_shell("voice-chat-toggle", theme, show_chat)
                        .relative()
                        .tooltip(Tooltip::text(chat_tooltip))
                        .child(chat_toggle_icon(
                            if show_chat {
                                theme.tokens.bg_icon_theme_active
                            } else {
                                theme.tokens.bg_icon_theme
                            },
                            px(18.),
                        ))
                        .when(!show_chat && chat_unread > 0, |shell| {
                            shell.child(
                                div()
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(4.))
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(theme.danger_text),
                            )
                        })
                        .on_click(move |_, _, cx| {
                            chat_toggle.update(cx, |layout, cx| layout.toggle_voice_chat(cx));
                        }),
                )
            })
    });

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .when(compact, |el| el.px_3())
        .when(!compact, |el| el.px_4())
        .py_2()
        .h(px(50.))
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.bg_primary)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .child(Icon::new(icon).size(px(20.0)).text_color(theme.text_muted)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(name.to_string()),
                ),
        )
        .children(right)
        .into_any_element()
}

const VOICE_INBOX_POPOVER_Y_OFFSET: f32 = 4.;

fn voice_inbox_button(
    theme: &Theme,
    locale: &str,
    handle: PopoverMenuHandle<InboxPopoverPanel>,
    clan_id: String,
    cx: &App,
) -> AnyElement {
    let show_badge = clan_has_inbox_badge(&clan_id, cx);
    let is_open = handle.is_deployed();
    let inbox_label = mezon_i18n::t(locale, "notifications.inbox");
    let trigger_bounds = TriggerBounds::new();

    PopoverMenu::new("voice-inbox-popover")
        .with_handle(handle.clone())
        .anchor(Anchor::TopRight)
        .attach(Anchor::BottomRight)
        .offset(point(px(0.), px(VOICE_INBOX_POPOVER_Y_OFFSET)))
        .menu({
            let handle = handle.clone();
            let locale = locale.to_string();
            let trigger_bounds = trigger_bounds.clone();
            move |window, cx| {
                let panel_top = trigger_bounds
                    .get()
                    .map(|bounds| bounds.bottom() + px(VOICE_INBOX_POPOVER_Y_OFFSET * 2.));
                Some(cx.new(|cx| {
                    InboxPopoverPanel::new(
                        clan_id.clone(),
                        locale.clone(),
                        handle.clone(),
                        panel_top,
                        window,
                        cx,
                    )
                }))
            }
        })
        .trigger(VoiceInboxTrigger::new(
            theme,
            is_open,
            show_badge,
            theme.mention_badge,
            inbox_label,
            trigger_bounds,
        ))
        .into_any_element()
}

#[derive(IntoElement)]
struct VoiceInboxTrigger {
    open: bool,
    show_badge: bool,
    badge_color: gpui::Rgba,
    icon_color: gpui::Rgba,
    icon_active: gpui::Rgba,
    bg_hover: gpui::Rgba,
    bg_active: gpui::Rgba,
    inbox_label: SharedString,
    trigger_bounds: TriggerBounds,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl VoiceInboxTrigger {
    fn new(
        theme: &Theme,
        open: bool,
        show_badge: bool,
        badge_color: gpui::Rgba,
        inbox_label: impl Into<SharedString>,
        trigger_bounds: TriggerBounds,
    ) -> Self {
        Self {
            open,
            show_badge,
            badge_color,
            icon_color: theme.tokens.bg_icon_theme,
            icon_active: theme.tokens.bg_icon_theme_active,
            bg_hover: theme.bg_hover,
            bg_active: theme.bg_tertiary,
            inbox_label: inbox_label.into(),
            trigger_bounds,
            on_click: None,
        }
    }
}

impl Toggleable for VoiceInboxTrigger {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }
}

impl Clickable for VoiceInboxTrigger {
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(self, _cursor_style: CursorStyle) -> Self {
        self
    }
}

impl RenderOnce for VoiceInboxTrigger {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tint = if self.open {
            self.icon_active
        } else {
            self.icon_color
        };
        let inbox_label = self.inbox_label;
        let bg_hover = self.bg_hover;
        let bg_active = self.bg_active;
        let open = self.open;
        let mut button = div()
            .id("voice-inbox-trigger")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(32.))
            .h(px(32.))
            .rounded_md()
            .cursor_pointer()
            .when(open, move |s| s.bg(bg_active))
            .hover(move |s| s.bg(bg_hover))
            .occlude()
            .tooltip(Tooltip::text(inbox_label))
            .child(self.trigger_bounds.tracker())
            .child(
                div()
                    .relative()
                    .child(Icon::new(IconName::Inbox).size(px(20.)).text_color(tint))
                    .when(self.show_badge, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .right(px(0.))
                                .w(px(8.))
                                .h(px(8.))
                                .rounded_full()
                                .bg(self.badge_color),
                        )
                    }),
            );
        if let Some(on_click) = self.on_click {
            button = button.on_click(on_click);
        }
        button
    }
}

fn pre_join_max_members(window_width: f32) -> usize {
    if window_width < 1000. {
        2
    } else if window_width < 1200. {
        3
    } else if window_width < 1300. {
        4
    } else if window_width < 1400. {
        5
    } else if window_width < 1700. {
        6
    } else {
        3
    }
}

#[allow(clippy::too_many_arguments)]
fn render_pre_join(
    theme: &Theme,
    locale: &str,
    channel: &Channel,
    voice: &Entity<VoiceStore>,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
    error: Option<String>,
    window_width: Pixels,
    show_chat: bool,
    chat: &Entity<ChatLayout>,
    viewport_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let members = &channel.voice_members;
    let subtitle = if members.is_empty() {
        mezon_i18n::t(locale, "channelVoice.noOneInRoom")
    } else {
        mezon_i18n::t(locale, "channelVoice.everyoneWaiting")
    };

    let avatars = (!members.is_empty()).then(|| {
        let max_members = pre_join_max_members(f32::from(window_width));
        let remaining = members.len().saturating_sub(max_members);
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .children(members.iter().take(max_members).map(|m| {
                let (_, avatar_url, avatar_raw) = resolve_voice_member(cx, channel.clan_id, m);
                let decor = resolve_user_decor(m.user_id, cx);
                let mut avatar = Avatar::new().size_px(px(56.));
                if !avatar_url.is_empty() {
                    avatar = avatar.src(avatar_url);
                }
                if !avatar_raw.is_empty() {
                    avatar = avatar.fallback_src(avatar_raw);
                }
                decorated_avatar_shared_cache(avatar, px(56.), decor.frame)
            }))
            .when(remaining > 0, |this| {
                this.child(
                    div()
                        .size(px(56.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.bg_secondary)
                        .text_color(theme.text_primary)
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("+{remaining}")),
                )
            })
    });

    let make_join_action = {
        let voice = voice.clone();
        let channel_id = channel.id.to_string();
        let clan_id = channel.clan_id.to_string();
        let channel_label = channel.name.clone();
        let input_device_id = input_device_id.clone();
        let output_device_id = output_device_id.clone();
        let camera_device_id = camera_device_id.clone();
        move |role: SfuRole| {
            let voice = voice.clone();
            let channel_id = channel_id.clone();
            let clan_id = clan_id.clone();
            let channel_label = channel_label.clone();
            let input_device_id = input_device_id.clone();
            let output_device_id = output_device_id.clone();
            let camera_device_id = camera_device_id.clone();
            move |_: &gpui::ClickEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
                voice.update(cx, |store, cx| {
                    store.join(
                        channel_id.clone(),
                        clan_id.clone(),
                        channel_label.clone(),
                        role,
                        input_device_id.clone(),
                        output_device_id.clone(),
                        camera_device_id.clone(),
                        window,
                        cx,
                    );
                });
            }
        }
    };

    let room_id = channel.id.to_string();
    let is_waiting = voice.read(cx).is_waiting_for(&room_id);
    let participant_count = members.iter().filter(|m| m.user_id.0 > 0).count();
    let join_role = voice.read(cx).join_role_for(&room_id, participant_count);
    let join_control = if is_waiting {
        let cancel_voice = voice.clone();
        v_flex()
            .items_center()
            .gap_3()
            .max_w(px(360.))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Spinner::new()
                            .with_size(Size::Small)
                            .color(theme.brand.into()),
                    )
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(mezon_i18n::t(locale, "channelVoice.waiting.title").to_string()),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_center()
                    .text_color(theme.text_secondary)
                    .child(mezon_i18n::t(locale, "channelVoice.waiting.subtitle").to_string()),
            )
            .child(
                div()
                    .id("voice-waiting-cancel-btn")
                    .px_6()
                    .py_2()
                    .rounded_full()
                    .border_1()
                    .border_color(theme.border)
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_secondary))
                    .child(mezon_i18n::t(locale, "channelVoice.waiting.cancel").to_string())
                    .on_click(move |_, _, cx| {
                        cancel_voice.update(cx, |store, cx| store.cancel_waiting_join(cx));
                    }),
            )
            .into_any_element()
    } else {
        join_role_button(
            theme,
            locale,
            voice,
            &room_id,
            join_role,
            make_join_action(join_role),
            cx,
        )
        .into_any_element()
    };

    let body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_4()
        .px_4()
        .bg(theme.bg_tertiary)
        .when(members.is_empty(), |this| {
            this.child(
                div()
                    .size(px(80.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.bg_secondary)
                    .child(
                        Icon::new(IconName::Speaker)
                            .size(px(40.))
                            .text_color(theme.text_primary),
                    ),
            )
        })
        .children(avatars)
        .child(
            div()
                .text_color(theme.text_primary)
                .text_3xl()
                .max_w(px(420.))
                .truncate()
                .font_weight(FontWeight::BOLD)
                .child(channel.name.clone()),
        )
        .when(!is_waiting, |this| {
            this.child(
                div()
                    .text_color(theme.text_primary)
                    .text_center()
                    .child(subtitle.to_string()),
            )
        })
        .when_some(error, |this, message| {
            this.child(
                div()
                    .max_w(px(360.))
                    .px_4()
                    .text_center()
                    .text_color(theme.danger_text)
                    .text_sm()
                    .child(message),
            )
        })
        .child(join_control);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(voice_header(
            theme,
            locale,
            &channel.name,
            channel_type_icon(
                channel.channel_type,
                channel.private,
                channel.age_restricted,
            ),
            None,
            show_chat,
            0,
            PopoverMenuHandle::default(),
            channel.clan_id,
            false,
            Some(chat),
            false,
            viewport_size,
            cx,
        ))
        .child(body)
        .into_any_element()
}

fn join_role_button(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    room_id: &str,
    selected: SfuRole,
    on_join: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let green = theme.status_online;
    let green_hover = darken(theme.status_online, 0.12);
    let divider = darken(theme.status_online, 0.3);
    let menu_open = voice.read(cx).join_role_menu_open();

    let role_label = |role: SfuRole| {
        let key = if role.is_audience() {
            "channelVoice.joinChannelVoiceBS.joinAsAudience"
        } else {
            "channelVoice.joinChannelVoiceBS.joinAsSpeaker"
        };
        mezon_i18n::t(locale, key).to_string()
    };

    let role_row = |id: &'static str, role: SfuRole| {
        let voice = voice.clone();
        let room_id = room_id.to_string();
        div()
            .id(id)
            .w_full()
            .px_4()
            .py_2()
            .text_sm()
            .text_color(theme.text_primary)
            .cursor_pointer()
            .hover(|s| s.bg(theme.bg_tertiary))
            .child(role_label(role))
            .on_click(move |_, _, cx| {
                voice.update(cx, |store, cx| {
                    store.set_pending_join_role(room_id.clone(), role, cx)
                });
            })
    };

    let trigger_bounds = TriggerBounds::new();
    let menu = menu_open.then(|| {
        deferred(
            div()
                .id("voice-join-role-menu")
                .absolute()
                .top_full()
                .left_0()
                .w_full()
                .mt_1()
                .py_1()
                .rounded_lg()
                .bg(theme.bg_secondary)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .occlude()
                .on_mouse_down_out({
                    let voice = voice.clone();
                    trigger_bounds.dismiss_outside(move |_, _, cx| {
                        voice.update(cx, |store, cx| store.close_join_role_menu(cx));
                    })
                })
                .child(role_row("voice-join-role-speaker", SfuRole::Speaker))
                .child(role_row("voice-join-role-audience", SfuRole::Audience)),
        )
    });

    div()
        .relative()
        .w(px(256.))
        .child(
            div()
                .flex()
                .flex_row()
                .h(px(40.))
                .child(
                    div()
                        .id("voice-join-btn")
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h_full()
                        .rounded_l(px(20.))
                        .bg(green)
                        .cursor_pointer()
                        .hover(move |s| s.bg(green_hover))
                        .text_color(gpui::rgb(0xffffff))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(role_label(selected))
                        .on_click(on_join),
                )
                .child(
                    div()
                        .id("voice-join-role-toggle")
                        .relative()
                        .w(px(40.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_r(px(20.))
                        .bg(green)
                        .border_l(px(1.))
                        .border_color(divider)
                        .cursor_pointer()
                        .hover(move |s| s.bg(green_hover))
                        .text_color(gpui::rgb(0xffffff))
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(16.))
                                .text_color(gpui::rgb(0xffffff)),
                        )
                        .when(menu_open, |toggle| toggle.child(trigger_bounds.tracker()))
                        .on_click({
                            let voice = voice.clone();
                            move |_, _, cx| {
                                voice.update(cx, |store, cx| store.toggle_join_role_menu(cx));
                            }
                        }),
                ),
        )
        .children(menu)
}

pub(crate) struct VideoCell {
    id: String,
    session_id: String,
    identity: String,
    user_id: Option<UserId>,
    name: String,
    avatar_url: String,
    avatar_raw: String,
    key: Option<u64>,
    is_screen: bool,
    is_local: bool,
    is_audience: bool,
    speaking: bool,
    muted: bool,
}

impl VideoCell {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn key(&self) -> Option<u64> {
        self.key
    }

    pub(crate) fn is_screen(&self) -> bool {
        self.is_screen
    }
}

impl VideoCell {
    fn camera(p: &VoiceParticipant, name: String, avatar_url: String, avatar_raw: String) -> Self {
        Self {
            id: mezon_store::camera_tile_id(&p.session_id),
            session_id: p.session_id.clone(),
            identity: p.identity.clone(),
            user_id: (!p.is_agent)
                .then(|| p.identity.parse::<UserId>().ok())
                .flatten(),
            name,
            avatar_url,
            avatar_raw,
            key: p.camera,
            is_screen: false,
            is_local: p.is_local,
            is_audience: p.is_audience,
            speaking: p.speaking,
            muted: p.muted,
        }
    }

    fn screen(p: &VoiceParticipant, name: String, avatar_url: String, avatar_raw: String) -> Self {
        Self {
            id: mezon_store::screen_tile_id(&p.session_id),
            session_id: p.session_id.clone(),
            identity: p.identity.clone(),
            user_id: (!p.is_agent)
                .then(|| p.identity.parse::<UserId>().ok())
                .flatten(),
            name,
            avatar_url,
            avatar_raw,
            key: p.screenshare,
            is_screen: true,
            is_local: p.is_local,
            is_audience: p.is_audience,
            speaking: p.speaking,
            muted: p.muted,
        }
    }

    fn placeholder(identity: String, name: String, avatar_url: String, avatar_raw: String) -> Self {
        let user_id = identity.parse::<UserId>().ok();
        Self {
            id: mezon_store::camera_tile_id(&identity),
            session_id: identity.clone(),
            identity,
            user_id,
            name,
            avatar_url,
            avatar_raw,
            key: None,
            is_screen: false,
            is_local: false,
            is_audience: false,
            speaking: false,
            muted: false,
        }
    }
}

#[derive(Default)]
pub struct VoiceVisualState {
    order: Vec<String>,
    max_items: usize,
}

fn cell_category(cell: &VideoCell) -> u8 {
    match (cell.is_local, cell.is_screen) {
        (true, false) => 0,
        (false, true) => 1,
        (true, true) => 2,
        (false, false) => 3,
    }
}

fn target_visual_order(
    cells: &[VideoCell],
    join_rank: &dyn Fn(&str) -> usize,
    last_spoke_rank: &dyn Fn(&str) -> u64,
) -> Vec<String> {
    let mut idx: Vec<usize> = (0..cells.len()).collect();
    idx.sort_by(|&a, &b| {
        let ca = &cells[a];
        let cb = &cells[b];
        cell_category(ca)
            .cmp(&cell_category(cb))
            .then_with(|| match cell_category(ca) {
                1 | 2 => join_rank(&ca.session_id).cmp(&join_rank(&cb.session_id)),
                3 => cb
                    .speaking
                    .cmp(&ca.speaking)
                    .then_with(|| {
                        last_spoke_rank(&cb.session_id).cmp(&last_spoke_rank(&ca.session_id))
                    })
                    .then_with(|| cb.key.is_some().cmp(&ca.key.is_some()))
                    .then_with(|| join_rank(&ca.session_id).cmp(&join_rank(&cb.session_id))),
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| ca.id.cmp(&cb.id))
    });
    idx.into_iter().map(|i| cells[i].id.clone()).collect()
}

fn stable_visual_order(
    state: &mut VoiceVisualState,
    target: &[String],
    max_items: usize,
) -> Vec<String> {
    if max_items == 0 || max_items != state.max_items {
        state.order = target.to_vec();
        state.max_items = max_items;
        return state.order.clone();
    }
    state.order = update_pages(&state.order, target, max_items);
    state.order.clone()
}

fn update_pages(current: &[String], next: &[String], max_items: usize) -> Vec<String> {
    let mut updated: Vec<String> = current.to_vec();
    if updated.len() < next.len() {
        let missing: Vec<String> = next
            .iter()
            .filter(|id| !updated.contains(id))
            .cloned()
            .collect();
        updated.extend(missing);
    }
    let page_count = updated
        .len()
        .div_ceil(max_items)
        .min(next.len().div_ceil(max_items));
    for page in 0..page_count {
        let page_of = |list: &[String]| -> Vec<String> {
            list.iter()
                .skip(page * max_items)
                .take(max_items)
                .cloned()
                .collect()
        };
        let updated_page = page_of(&updated);
        let next_page = page_of(next);
        let dropped: Vec<String> = updated_page
            .iter()
            .filter(|id| !next_page.contains(id))
            .cloned()
            .collect();
        let added: Vec<String> = next_page
            .iter()
            .filter(|id| !updated_page.contains(id))
            .cloned()
            .collect();
        if added.len() == dropped.len() {
            for (add, drop) in added.iter().zip(dropped.iter()) {
                let (Some(add_at), Some(drop_at)) = (
                    updated.iter().position(|x| x == add),
                    updated.iter().position(|x| x == drop),
                ) else {
                    return next.to_vec();
                };
                updated.swap(add_at, drop_at);
            }
        } else if added.is_empty() {
            updated.retain(|id| !dropped.contains(id));
        } else if dropped.is_empty() {
            for add in added {
                if !updated.contains(&add) {
                    updated.push(add);
                }
            }
        }
    }
    if updated.len() > next.len() {
        updated.retain(|id| next.contains(id));
    }
    updated
}

fn resolve_cell_identity(
    cx: &App,
    clan_id: ClanId,
    voice_members: &[VoiceMember],
    p: &VoiceParticipant,
) -> (String, String, String) {
    let (name, avatar_url, avatar_raw) =
        resolve_voice_identity(cx, clan_id, voice_members, &p.identity, &p.name);
    if p.is_agent {
        let avatar = crate::util::voice_member::VOICE_AGENT_AVATAR_URL;
        (
            name,
            crate::util::imgproxy::avatar_url(cx, avatar),
            avatar.to_string(),
        )
    } else {
        (name, avatar_url, avatar_raw)
    }
}

static TILE_AVATAR_SEEN: LazyLock<Mutex<HashMap<UserId, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn log_tile_avatar(uid: UserId, members: usize, row: bool, seed: bool, resolved: bool) {
    let Ok(mut seen) = TILE_AVATAR_SEEN.lock() else {
        return;
    };
    if seen.insert(uid, resolved) == Some(resolved) {
        return;
    }
    tracing::info!(
        user = uid.get(),
        members,
        row,
        seed,
        resolved,
        "voice tile avatar"
    );
}

fn resolve_voice_identity(
    cx: &App,
    clan_id: ClanId,
    voice_members: &[VoiceMember],
    identity: &str,
    fallback_name: &str,
) -> (String, String, String) {
    let Ok(uid) = identity.parse::<UserId>() else {
        return (fallback_name.to_string(), String::new(), String::new());
    };
    let member = voice_members.iter().find(|m| m.user_id == uid);
    let seed_name = member.map_or(fallback_name, |m| m.display_name.as_str());
    let seed_avatar = member.map_or("", |m| m.avatar_url.as_str());
    let resolved = crate::util::voice_member::resolve_user_display(
        cx,
        Some(clan_id),
        uid,
        seed_name,
        seed_avatar,
    );
    log_tile_avatar(
        uid,
        voice_members.len(),
        member.is_some(),
        !seed_avatar.is_empty(),
        !resolved.avatar_raw.is_empty(),
    );
    let name = if resolved.name.is_empty() {
        fallback_name.to_string()
    } else {
        resolved.name
    };
    let avatar_url = if resolved.avatar_raw.is_empty() {
        String::new()
    } else {
        crate::util::imgproxy::proxied(cx, &resolved.avatar_raw, 320, 320, "fit")
    };
    (name, avatar_url, resolved.avatar_raw)
}

fn resolve_voice_member(cx: &App, clan_id: ClanId, m: &VoiceMember) -> (String, String, String) {
    let resolved = crate::util::voice_member::resolve_display(cx, Some(clan_id), m);
    (resolved.name, resolved.avatar_src, resolved.avatar_raw)
}

fn recording_indicator(
    cx: &App,
    theme: &Theme,
    locale: &str,
    clan_id: ClanId,
    voice_members: &[VoiceMember],
    store: &VoiceStore,
) -> Option<AnyElement> {
    let (first, others) = store.recording_users().split_first()?;
    let fallback = store
        .participants()
        .iter()
        .find(|p| &p.identity == first)
        .map(|p| p.name.as_str())
        .unwrap_or_default();
    let (name, _, _) = resolve_voice_identity(cx, clan_id, voice_members, first, fallback);
    let label = if others.is_empty() {
        mezon_i18n::t(locale, "channelVoice.recordingBy").replace("{{name}}", &name)
    } else {
        mezon_i18n::t(locale, "channelVoice.recordingByMany")
            .replace("{{name}}", &name)
            .replace("{{count}}", &others.len().to_string())
    };
    Some(
        div()
            .absolute()
            .top(px(60.))
            .left(px(12.))
            .max_w(px(360.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(6.))
            .rounded_full()
            .bg(theme.bg_floating)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .child(
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded_full()
                    .bg(gpui::rgb(LEAVE_RED)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary)
                    .child(label),
            )
            .into_any_element(),
    )
}

fn raised_hands_overlay(
    cx: &App,
    locale: &str,
    clan_id: ClanId,
    voice_members: &[VoiceMember],
    store: &VoiceStore,
) -> Option<AnyElement> {
    let hands = store.raised_hands();
    if hands.is_empty() {
        return None;
    }
    Some(
        div()
            .absolute()
            .top(px(68.))
            .right(px(8.))
            .min_w(px(100.))
            .max_w(px(360.))
            .flex()
            .flex_col()
            .gap_1()
            .items_end()
            .children(hands.iter().map(|user_id| {
                let (name, avatar_url, avatar_raw) =
                    resolve_voice_identity(cx, clan_id, voice_members, user_id, "");
                let name = SharedString::from(name);
                let uid = user_id.parse::<UserId>().ok();
                let decor = uid.map(|id| resolve_user_decor(id, cx)).unwrap_or_default();
                let pro_badge = uid.and_then(|id| {
                    name_pro_badge(("raised-hand-pro", id.0 as usize), decor.pro, locale, cx)
                });
                let mut avatar = Avatar::new().size_px(px(32.));
                if !avatar_url.is_empty() {
                    avatar = avatar.src(avatar_url);
                }
                if !avatar_raw.is_empty() {
                    avatar = avatar.fallback_src(avatar_raw);
                }
                let avatar = decorated_avatar_shared_cache(avatar, px(32.), decor.frame);
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .p_1()
                    .w(px(160.))
                    .h(px(36.))
                    .rounded_full()
                    .bg(gpui::rgb(0xffffff))
                    .child(avatar)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gpui::rgb(0x000000))
                                    .child(name),
                            )
                            .when_some(pro_badge, |row, badge| {
                                row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                            }),
                    )
                    .child(
                        Icon::new(IconName::HandRaise)
                            .id(format!("raised-hand-{user_id}"))
                            .size(px(20.))
                            .text_color(gpui::rgb(RAISE_HAND_GOLD)),
                    )
            }))
            .into_any_element(),
    )
}

fn reaction_opacity(delta: f32) -> f32 {
    if delta < 0.1 {
        delta / 0.1
    } else if delta > 0.75 {
        ((1.0 - delta) / 0.25).max(0.0)
    } else {
        1.0
    }
}

fn reaction_float(r: &DisplayedReaction) -> AnyElement {
    let name = r.display_name.as_str();
    let left = r.left;
    let drift = r.drift;
    let seq = r.seq as usize;

    div()
        .absolute()
        .bottom(relative(0.15))
        .left(relative(left))
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(
            div()
                .w(px(56.))
                .h(px(56.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(r.emoji_src.clone())
                        .id(("voice-reaction-frames", seq))
                        .size(px(40.))
                        .aspect_square()
                        .object_fit(ObjectFit::Contain)
                        .with_animation(
                            ("voice-reaction-scale", seq),
                            Animation::new(r.duration),
                            |el, delta| el.size(px(16.0 + delta * 40.0)),
                        ),
                ),
        )
        .when(!name.is_empty(), |this| {
            this.child(
                div()
                    .px_2()
                    .py(px(1.))
                    .rounded_full()
                    .bg(gpui::rgba(0x000000b0))
                    .text_size(px(10.))
                    .text_color(gpui::rgb(0xffffff))
                    .child(SharedString::from(name.to_string())),
            )
        })
        .with_animation(
            ("voice-reaction-float", seq),
            Animation::new(r.duration),
            move |el, delta| {
                el.bottom(relative(0.15 + delta))
                    .left(relative(left + drift * delta))
                    .opacity(reaction_opacity(delta))
            },
        )
        .into_any_element()
}

fn live_comments_overlay(
    voice: &Entity<VoiceStore>,
    store: &VoiceStore,
    locale: &str,
    cx: &App,
) -> Option<AnyElement> {
    if store.live_comments_hidden() {
        return None;
    }
    let hide_voice = voice.clone();
    live_comment_stack(
        "voice",
        LiveCommentSide::Right,
        store.live_comments(cx).map(|message| LiveCommentView {
            key: message.seq,
            name: message.name.clone(),
            avatar_url: message.avatar_url.clone(),
            content: message.content.clone(),
            sending: message.status == MeetingChatStatus::Sending,
            failed: message.is_me && message.status == MeetingChatStatus::Failed,
        }),
        move |cx| {
            hide_voice.update(cx, |store, cx| store.toggle_live_comments_hidden(cx));
        },
        locale,
        cx,
    )
}

fn reactions_overlay(
    store: &VoiceStore,
    emoji_cache: Entity<crate::image_cache::LruImageCache>,
) -> Option<AnyElement> {
    let reactions = store.displayed_reactions();
    if reactions.is_empty() {
        return None;
    }
    Some(
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .image_cache(emoji_cache)
            .children(reactions.iter().map(reaction_float))
            .into_any_element(),
    )
}

fn flower_burst(flower: &DisplayedFlower, caption: Option<SharedString>) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .size_full()
        .child(FlowerCelebrationElement::new(
            &flower.key,
            flower.started_at,
            caption,
        ))
        .into_any_element()
}

fn flowers_overlay(store: &VoiceStore) -> Option<AnyElement> {
    let flowers = store.displayed_flowers();
    if flowers.is_empty() {
        return None;
    }
    let caption = store.flower_caption().cloned();
    Some(
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .children(
                flowers
                    .iter()
                    .map(|flower| flower_burst(flower, caption.clone())),
            )
            .into_any_element(),
    )
}

enum InCallBodyLayout {
    Focus {
        cells: Vec<VideoCell>,
        focused_idx: usize,
    },
    Grid {
        cells: Vec<VideoCell>,
    },
    InPip,
}

fn render_call_in_pip_illustration(theme: &Theme) -> impl IntoElement {
    let accent: Hsla = gpui::rgb(ACCENT_BLUE).into();
    let outline: Hsla = theme.tokens.text_secondary.into();
    div()
        .relative()
        .w(px(168.))
        .h(px(112.))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w(px(136.))
                .h(px(88.))
                .rounded(px(10.))
                .border_2()
                .border_color(outline.opacity(0.6))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(5.))
                        .px(px(10.))
                        .py(px(8.))
                        .children(
                            (0..3).map(|_| {
                                div().size(px(6.)).rounded_full().bg(outline.opacity(0.6))
                            }),
                        ),
                ),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .right_0()
                .w(px(92.))
                .h(px(62.))
                .rounded(px(10.))
                .bg(accent)
                .shadow_lg()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::ScreenShare)
                        .size(px(28.))
                        .text_color(gpui::white()),
                ),
        )
}

fn render_call_in_pip_notice(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
) -> AnyElement {
    let accent: Hsla = gpui::rgb(ACCENT_BLUE).into();
    let voice = voice.clone();
    v_flex()
        .flex_1()
        .min_h_0()
        .m_3()
        .rounded(px(12.))
        .bg(theme.tokens.bg_secondary)
        .items_center()
        .justify_center()
        .gap_4()
        .px_6()
        .child(render_call_in_pip_illustration(theme))
        .child(
            div()
                .text_xl()
                .text_center()
                .text_color(theme.tokens.text_theme_primary)
                .child(SharedString::from(mezon_i18n::t(
                    locale,
                    "channelVoice.pipNotice.title",
                ))),
        )
        .child(
            div()
                .text_sm()
                .text_center()
                .text_color(theme.tokens.text_secondary)
                .child(SharedString::from(mezon_i18n::t(
                    locale,
                    "channelVoice.pipNotice.description",
                ))),
        )
        .child(
            div()
                .id("voice-pip-bring-back")
                .mt_4()
                .px_3()
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .hover(move |this| this.bg(accent.opacity(0.12)))
                .on_click(move |_, _, cx| {
                    voice.update(cx, |store, cx| store.close_pip(cx));
                })
                .child(SharedString::from(mezon_i18n::t(
                    locale,
                    "channelVoice.pipNotice.bringBack",
                ))),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_in_call<H: CallLayoutHost>(
    locale: &str,
    room: &VoiceRoom,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    connecting: bool,
    host: &Entity<H>,
    chat: Option<&Entity<ChatLayout>>,
    strip_scroll: &ScrollHandle,
    strip_width: Pixels,
    grid_page: usize,
    grid_size: gpui::Size<Pixels>,
    pane_width: Pixels,
    show_members: bool,
    show_chat: bool,
    comment_input: Option<&Entity<InputState>>,
    chat_unread: usize,
    inbox_handle: PopoverMenuHandle<InboxPopoverPanel>,
    visual: &mut VoiceVisualState,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (fullscreen_active, screens_popped_out) = {
        let store = voice.read(cx);
        (store.fullscreen_screen().is_some(), store.pip_open())
    };

    let body_layout = (!fullscreen_active).then(|| {
        let store = voice.read(cx);
        let participants = store.participants();
        if screens_popped_out && participants.iter().any(|p| p.screenshare.is_some()) {
            return InCallBodyLayout::InPip;
        }
        let focused = store.focused_tile();

        let mut cells: Vec<VideoCell> = Vec::new();
        for p in participants {
            if p.screenshare.is_some() && !screens_popped_out {
                let (name, avatar, raw) = room.cell_identity(cx, p);
                cells.push(VideoCell::screen(p, name, avatar, raw));
            }
        }
        for p in participants {
            let (name, avatar, raw) = room.cell_identity(cx, p);
            cells.push(VideoCell::camera(p, name, avatar, raw));
        }

        let focused_id = focused
            .filter(|id| cells.iter().any(|c| c.id == *id))
            .map(|id| id.to_string());
        let target = target_visual_order(&cells, &|id| store.join_rank(id), &|id| {
            store.last_spoke_rank(id)
        });
        let stable = match &focused_id {
            None => {
                let (cols, rows) = select_grid_layout(
                    GRID_LAYOUTS,
                    cells.len().max(1),
                    f32::from(grid_size.width),
                    f32::from(grid_size.height),
                );
                Some(stable_visual_order(visual, &target, cols * rows))
            }
            Some(fid) if show_members => {
                let screen_focus = cells.iter().any(|c| &c.id == fid && c.is_screen);
                let strip_target: Vec<String> = if screen_focus {
                    target
                } else {
                    target.into_iter().filter(|id| id != fid).collect()
                };
                let bounds = strip_scroll.bounds();
                let viewport_w = f32::from(if strip_width > px(0.) {
                    strip_width
                } else {
                    bounds.size.width
                });
                let aside_h = carousel_aside_height(f32::from(bounds.size.height));
                let max_items = if viewport_w > 0. {
                    carousel_max_visible_tiles(viewport_w, aside_h)
                } else {
                    0
                };
                Some(stable_visual_order(visual, &strip_target, max_items))
            }
            Some(_) => None,
        };
        if let Some(order) = stable {
            let ranks: HashMap<&str, usize> = order
                .iter()
                .enumerate()
                .map(|(rank, id)| (id.as_str(), rank))
                .collect();
            cells.sort_by_key(|c| ranks.get(c.id.as_str()).copied().unwrap_or(usize::MAX));
        }

        let focused_idx = focused_id.and_then(|fid| cells.iter().position(|c| c.id == fid));
        match focused_idx {
            Some(idx) => InCallBodyLayout::Focus {
                cells,
                focused_idx: idx,
            },
            None => InCallBodyLayout::Grid { cells },
        }
    });

    let body = body_layout.map(|layout| match layout {
        InCallBodyLayout::Focus { cells, focused_idx } => render_focus_layout(
            locale,
            voice,
            &cells,
            focused_idx,
            host,
            show_members,
            strip_scroll,
            strip_width,
            window,
            cx,
        ),
        InCallBodyLayout::Grid { cells } => render_grid(
            cx.theme(),
            locale,
            voice,
            &cells,
            room.voice_members,
            connecting,
            room.clan_id,
            host,
            grid_page,
            grid_size,
            cx,
        ),
        InCallBodyLayout::InPip => render_call_in_pip_notice(cx.theme(), locale, voice),
    });

    let emoji_cache = crate::image_cache::shared_emoji_cache(cx);
    let reactions = reactions_overlay(voice.read(cx), emoji_cache);
    let theme = cx.theme();
    let flowers = flowers_overlay(voice.read(cx));
    let connection_status: Option<(SharedString, Hsla, bool)> = if connecting {
        Some((
            SharedString::from(mezon_i18n::t(locale, "channelVoice.connecting").to_string()),
            theme.text_primary.into(),
            true,
        ))
    } else {
        match voice.read(cx).call_status() {
            VoiceCallStatus::Reconnecting => Some((
                SharedString::from(mezon_i18n::t(locale, "channelVoice.reconnecting").to_string()),
                theme.status_idle.into(),
                true,
            )),
            VoiceCallStatus::WeakNetwork | VoiceCallStatus::Stable => None,
        }
    };

    let connection_toast = connection_status.map(|(label, color, spinner)| {
        div()
            .absolute()
            .top(px(12.))
            .left_0()
            .right_0()
            .flex()
            .flex_row()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(6.))
                    .rounded_full()
                    .bg(theme.bg_floating)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .when(spinner, |this| {
                        this.child(Spinner::new().with_size(Size::XSmall).color(color))
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(label),
                    ),
            )
            .into_any_element()
    });

    let participant_menu = voice
        .read(cx)
        .participant_menu()
        .and_then(|(identity, position)| {
            let participant = voice
                .read(cx)
                .participants()
                .iter()
                .find(|p| p.identity == identity)?;
            let (name, _, _) = resolve_voice_identity(
                cx,
                room.clan_id,
                room.voice_members,
                identity,
                &participant.name,
            );
            let can_moderate = !participant.is_local
                && PermissionStore::try_global(cx).is_some_and(|store| {
                    store
                        .read(cx)
                        .check_permission(room.clan_id, PERMISSION_MANAGE_CHANNEL, cx)
                });
            let menu = build_participant_menu(
                voice,
                identity.to_string(),
                name,
                can_moderate,
                participant.muted,
                participant.is_local,
                flower_menu_disabled(cx),
                locale,
            );
            Some(context_menu_at(position, menu).into_any_element())
        });

    let kick_modal = voice
        .read(cx)
        .pending_kick()
        .map(|(_, name)| kick_confirm_modal(theme, locale, voice, name));
    let live_comments = (!fullscreen_active)
        .then(|| chat.and_then(|_| live_comments_overlay(voice, voice.read(cx), locale, cx)))
        .flatten();
    let comment_input_row = (!fullscreen_active)
        .then(|| chat.zip(comment_input))
        .flatten()
        .map(|(chat, input)| {
            let send_chat = chat.clone();
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_row()
                .justify_end()
                .px(px(16.))
                .py(px(6.))
                .bg(theme.bg_tertiary)
                .child(live_comment_input(
                    "voice",
                    input,
                    move |cx| {
                        send_chat.update(cx, |layout, cx| layout.send_voice_comment(cx));
                    },
                    locale,
                    window,
                    cx,
                ))
        });

    let waiting_banner = (!room.external)
        .then(|| {
            let store = voice.read(cx);
            let waiting = store.waiting_users();
            if waiting.is_empty() {
                return None;
            }
            let busy_user = store.waiting_reviewing_user();
            let wants_label = mezon_i18n::t(locale, "channelVoice.waiting.wantsToJoin").to_string();
            let admit_label = mezon_i18n::t(locale, "channelVoice.waiting.admit").to_string();
            let decline_label = mezon_i18n::t(locale, "channelVoice.waiting.decline").to_string();
            let cards: Vec<AnyElement> = waiting
                .iter()
                .map(|u| {
                    let uid = u.user_id;
                    let decor = resolve_user_decor(UserId(uid), cx);
                    let pro_badge =
                        name_pro_badge(("voice-wait-pro", uid as usize), decor.pro, locale, cx);
                    let label = if !u.display_name.trim().is_empty() {
                        u.display_name.clone()
                    } else if !u.username.trim().is_empty() {
                        u.username.clone()
                    } else {
                        uid.to_string()
                    };
                    let avatar_url = guest_avatar_url(cx, &u.avatar, 80);
                    let mut avatar = Avatar::new().size_px(px(32.));
                    if !avatar_url.is_empty() {
                        avatar = avatar.src(avatar_url);
                    }
                    if !u.avatar.is_empty() {
                        avatar = avatar.fallback_src(u.avatar.clone());
                    }
                    let avatar = decorated_avatar_shared_cache(avatar, px(32.), decor.frame);
                    let is_disabled = busy_user.is_some();
                    let admit_voice = voice.clone();
                    let decline_voice = voice.clone();
                    h_flex()
                        .w(px(380.))
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(10.))
                        .bg(theme.bg_floating)
                        .border_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(avatar)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_sm()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.text_primary)
                                                        .child(label),
                                                )
                                                .when_some(pro_badge, |row, badge| {
                                                    row.child(
                                                        div()
                                                            .ml(px(4.))
                                                            .flex_shrink_0()
                                                            .child(badge),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .child(wants_label.clone()),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .id(("voice-wait-decline", uid as u64))
                                        .px_2()
                                        .py_1()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(theme.danger_text)
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.danger_text)
                                        .when(!is_disabled, |el| {
                                            el.cursor_pointer().on_click(move |_, _, cx| {
                                                decline_voice.update(cx, |store, cx| {
                                                    store.review_waiting_user(uid, false, cx);
                                                });
                                            })
                                        })
                                        .when(is_disabled, |el| el.opacity(0.5))
                                        .child(decline_label.clone()),
                                )
                                .child(
                                    div()
                                        .id(("voice-wait-admit", uid as u64))
                                        .px_3()
                                        .py_1()
                                        .rounded(px(6.))
                                        .bg(theme.status_online)
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(gpui::rgb(0xffffff))
                                        .when(!is_disabled, |el| {
                                            el.cursor_pointer().on_click(move |_, _, cx| {
                                                admit_voice.update(cx, |store, cx| {
                                                    store.review_waiting_user(uid, true, cx);
                                                });
                                            })
                                        })
                                        .when(is_disabled, |el| el.opacity(0.5))
                                        .child(admit_label.clone()),
                                ),
                        )
                        .into_any_element()
                })
                .collect();
            Some(
                div()
                    .absolute()
                    .top(px(76.))
                    .left_0()
                    .right_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .children(cards)
                    .into_any_element(),
            )
        })
        .flatten();

    let viewport_size = window.viewport_size();
    let compact_header = voice_header_is_compact(
        f32::from(viewport_size.width),
        f32::from(pane_width),
        show_chat,
    );
    let pane_probe = {
        let host = host.clone();
        canvas(
            move |bounds, _, cx| {
                host.update(cx, |layout, cx| {
                    layout.record_voice_pane_width(bounds.size.width, cx)
                })
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    };

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(pane_probe)
        .when(!fullscreen_active, |this| {
            this.child(voice_header(
                theme,
                locale,
                room.name,
                room.header_icon,
                Some(voice),
                show_chat,
                chat_unread,
                inbox_handle,
                room.clan_id,
                chat.is_some(),
                Some(host),
                compact_header,
                viewport_size,
                cx,
            ))
        })
        .children(body)
        .children(comment_input_row)
        .when(!fullscreen_active, |this| {
            this.child(control_bar(
                theme,
                locale,
                voice,
                settings,
                voice.read(cx),
                chat,
                Some(comment_input.is_some()),
                false,
                viewport_size,
                cx,
            ))
        })
        .children(connection_toast)
        .children(waiting_banner)
        .children(recording_indicator(
            cx,
            theme,
            locale,
            room.clan_id,
            room.voice_members,
            voice.read(cx),
        ))
        .children(reactions)
        .children(live_comments)
        .children(flowers)
        .children(raised_hands_overlay(
            cx,
            locale,
            room.clan_id,
            room.voice_members,
            voice.read(cx),
        ))
        .children(participant_menu)
        .children(kick_modal)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_screen_fullscreen_overlay(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    store: &VoiceStore,
    chat: Option<&Entity<ChatLayout>>,
    window: &Window,
    cx: &App,
) -> Option<AnyElement> {
    let key = store.fullscreen_screen()?;
    let exit_voice = voice.clone();
    let bg_voice = voice.clone();

    let frame_opt = store.render_frame(key);
    let frame_dims = frame_opt.as_ref().map(|f| f.dimensions());
    let media = match frame_opt {
        Some(frame) => render_voice_frame(frame, ObjectFit::Contain),
        None => Icon::new(IconName::ScreenShare)
            .size(px(48.))
            .size(px(64.))
            .selected(false)
            .into_any_element(),
    };

    let exit_btn = div()
        .id("screen-fs-exit")
        .absolute()
        .top_4()
        .right_4()
        .flex()
        .items_center()
        .justify_center()
        .w(px(40.))
        .h(px(40.))
        .rounded_full()
        .bg(gpui::rgba(0x000000a6))
        .cursor_pointer()
        .hover(|s| s.bg(gpui::rgba(0x000000d9)))
        .child(
            Icon::new(IconName::FullscreenExit)
                .size(px(20.))
                .text_color(gpui::rgb(0xffffff)),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            exit_voice.update(cx, |store, cx| store.clear_fullscreen_screen(cx));
        });

    let screen_draw_active = store.screen_draw().is_active;
    let has_annotations = !store.screen_draw().annotations.is_empty();

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .bg(gpui::rgb(0x000000))
            .child(
                div()
                    .id("screen-fs-video")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(media)
                    .children(
                        (screen_draw_active || has_annotations)
                            .then(|| render_screen_draw_overlay(voice, theme, frame_dims, cx)),
                    )
                    .children(screen_draw_active.then(|| render_draw_toolbox(voice, theme, cx)))
                    .child(exit_btn)
                    .on_click(move |_, _, cx| {
                        if !bg_voice.read(cx).screen_draw().is_active {
                            bg_voice.update(cx, |store, cx| store.clear_fullscreen_screen(cx));
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_4()
                    .child(control_bar(
                        theme,
                        locale,
                        voice,
                        settings,
                        store,
                        chat,
                        None,
                        true,
                        window.viewport_size(),
                        cx,
                    )),
            )
            .into_any_element(),
    )
}

fn kick_confirm_modal(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    name: &str,
) -> AnyElement {
    let title =
        SharedString::from(mezon_i18n::t(locale, "channelVoice.kickModal.title").to_string());
    let body = SharedString::from(
        mezon_i18n::t(locale, "channelVoice.kickModal.content").replace("{{userName}}", name),
    );
    let cancel_label = SharedString::from(mezon_i18n::t(locale, "common.cancel").to_string());
    let kick_label =
        SharedString::from(mezon_i18n::t(locale, "channelVoice.kickModal.kick").to_string());

    let cancel_hover = darken(theme.bg_tertiary, 0.03);
    let kick_hover = darken(theme.danger_text, 0.12);
    let voice_cancel = voice.clone();
    let voice_confirm = voice.clone();

    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x000000b3))
        .occlude()
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_4()
                .w(px(380.))
                .p_6()
                .rounded_xl()
                .bg(theme.bg_floating)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(56.))
                        .h(px(56.))
                        .rounded_full()
                        .bg(theme.bg_hover)
                        .child(
                            Icon::new(IconName::CloseCircle)
                                .size(px(24.))
                                .text_color(theme.danger_text),
                        ),
                )
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_sm()
                        .text_center()
                        .text_color(theme.text_muted)
                        .child(body),
                )
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .w_full()
                        .child(
                            div()
                                .id("kick-cancel")
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(theme.bg_tertiary)
                                .text_color(theme.text_primary)
                                .hover(move |s| s.bg(cancel_hover))
                                .on_click(move |_, _, cx| {
                                    voice_cancel.update(cx, |store, cx| store.cancel_kick(cx))
                                })
                                .child(cancel_label),
                        )
                        .child(
                            div()
                                .id("kick-confirm")
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .bg(theme.danger_text)
                                .text_color(gpui::rgb(0xffffff))
                                .hover(move |s| s.bg(kick_hover))
                                .on_click(move |_, _, cx| {
                                    voice_confirm.update(cx, |store, cx| store.confirm_kick(cx))
                                })
                                .child(kick_label),
                        ),
                ),
        )
        .into_any_element()
}

fn in_call_placeholder_cells(
    cx: &App,
    clan_id: ClanId,
    room_members: &[VoiceMember],
) -> Vec<VideoCell> {
    let local_id = mezon_store::BadgeService::global(cx)
        .read(cx)
        .current_user_id(cx);

    let mut cells = Vec::new();
    if let Some(uid) = local_id {
        let fallback = mezon_store::AccountStore::try_global(cx)
            .and_then(|account| {
                account
                    .read(cx)
                    .account
                    .as_ref()
                    .map(|a| a.display_name.clone())
            })
            .unwrap_or_default();
        let identity = uid.to_string();
        let (name, avatar_url, avatar_raw) =
            resolve_voice_identity(cx, clan_id, room_members, &identity, &fallback);
        cells.push(VideoCell::placeholder(
            identity, name, avatar_url, avatar_raw,
        ));
    }
    for member in room_members {
        if Some(member.user_id) == local_id {
            continue;
        }
        let (name, avatar_url, avatar_raw) = resolve_voice_member(cx, clan_id, member);
        cells.push(VideoCell::placeholder(
            member.user_id.to_string(),
            name,
            avatar_url,
            avatar_raw,
        ));
    }
    cells
}

#[allow(clippy::too_many_arguments)]
fn render_grid<H: CallLayoutHost>(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    cells: &[VideoCell],
    room_members: &[VoiceMember],
    connecting: bool,
    clan_id: ClanId,
    host: &Entity<H>,
    grid_page: usize,
    grid_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let store = voice.read(cx);
    let placeholder_cells: Vec<VideoCell>;
    let cells: &[VideoCell] = if !cells.is_empty() {
        cells
    } else {
        placeholder_cells = in_call_placeholder_cells(cx, clan_id, room_members);
        if placeholder_cells.is_empty() {
            let key = if connecting {
                "channelVoice.connecting"
            } else {
                "channelVoice.noOneInRoom"
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .bg(theme.bg_tertiary)
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text_secondary)
                        .child(mezon_i18n::t(locale, key).to_string()),
                )
                .into_any_element();
        }
        &placeholder_cells
    };

    let count = cells.len();
    let measured = grid_size.width > px(0.) && grid_size.height > px(0.);
    let (cols, rows) = select_grid_layout(
        GRID_LAYOUTS,
        count,
        f32::from(grid_size.width),
        f32::from(grid_size.height),
    );
    let max_tiles = cols * rows;
    let total_pages = count.div_ceil(max_tiles).max(1);
    let page = grid_page.min(total_pages - 1);
    let page_offset = page * max_tiles;
    let paginated = measured && total_pages > 1;

    let tile_h = if measured && rows > 0 {
        let gap = 8.0_f32; // gap_2 between rows
        let usable = f32::from(grid_size.height)
            - gap * 2.0 // p_2 top + bottom
            - gap * rows.saturating_sub(1) as f32
            - if paginated { 16.0 } else { 0.0 };
        (usable / rows as f32).max(0.0)
    } else {
        0.0
    };
    let avatar_size = if tile_h > 0.0 {
        px((tile_h * 0.33).clamp(44.0, 80.0))
    } else {
        px(80.0)
    };

    let mut grid = div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap_2()
        .p_2()
        .when(paginated, |this| this.pb(px(16.)))
        .bg(theme.bg_tertiary);
    for r in 0..rows {
        let mut row = div().flex().flex_row().flex_1().min_h_0().w_full().gap_2();
        for c in 0..cols {
            let index = page_offset + r * cols + c;
            let mut cell_el = div().flex_1().min_w_0().min_h_0().w_full();
            if index < count {
                cell_el = cell_el.child(video_tile(
                    theme,
                    locale,
                    store,
                    voice,
                    &cells[index],
                    avatar_size,
                    cx,
                ));
            }
            row = row.child(cell_el);
        }
        grid = grid.child(row);
    }

    grid = grid.child({
        let host = host.clone();
        canvas(
            move |bounds, _, cx| {
                host.update(cx, |layout, cx| {
                    layout.record_voice_grid_size(bounds.size, cx)
                })
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    });

    if paginated {
        let host = host.clone();
        grid = grid
            .on_scroll_wheel(move |event, window, cx| {
                let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
                host.update(cx, |layout, cx| {
                    layout.scroll_voice_grid_page(delta, total_pages, cx)
                });
            })
            .child(
                div()
                    .absolute()
                    .bottom(px(4.))
                    .left_0()
                    .right_0()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(3.))
                            .px_2()
                            .py(px(3.))
                            .rounded_full()
                            .bg(gpui::rgb(0x1e1e1e))
                            .children((0..total_pages).map(|i| {
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(gpui::rgb(0xffffff))
                                    .opacity(if i == page { 0.9 } else { 0.35 })
                            })),
                    ),
            );
    }
    grid.into_any_element()
}

enum GridOrientation {
    Portrait,
    Landscape,
}

struct GridLayoutDef {
    columns: usize,
    rows: usize,
    min_width: f32,
    orientation: Option<GridOrientation>,
}

impl GridLayoutDef {
    const fn new(columns: usize, rows: usize, min_width: f32) -> Self {
        Self {
            columns,
            rows,
            min_width,
            orientation: None,
        }
    }

    const fn oriented(columns: usize, rows: usize, orientation: GridOrientation) -> Self {
        Self {
            columns,
            rows,
            min_width: 0.,
            orientation: Some(orientation),
        }
    }

    fn max_tiles(&self) -> usize {
        self.columns * self.rows
    }

    fn fits_orientation(&self, landscape: bool) -> bool {
        match self.orientation {
            None => true,
            Some(GridOrientation::Landscape) => landscape,
            Some(GridOrientation::Portrait) => !landscape,
        }
    }
}

const GRID_LAYOUTS: &[GridLayoutDef] = &[
    GridLayoutDef::new(1, 1, 0.),
    GridLayoutDef::oriented(1, 2, GridOrientation::Portrait),
    GridLayoutDef::oriented(2, 1, GridOrientation::Landscape),
    GridLayoutDef::new(2, 2, 560.),
    GridLayoutDef::new(3, 3, 700.),
    GridLayoutDef::new(4, 4, 960.),
    GridLayoutDef::new(5, 5, 1100.),
];

fn select_grid_layout(
    layouts: &[GridLayoutDef],
    participant_count: usize,
    width: f32,
    height: f32,
) -> (usize, usize) {
    if width <= 0. || height <= 0. {
        return (layouts[0].columns, layouts[0].rows);
    }
    let landscape = width / height > 1.;
    let mut selected = None;
    for (index, layout) in layouts.iter().enumerate() {
        let bigger_same_capacity = layouts[index + 1..]
            .iter()
            .any(|l| l.max_tiles() == layout.max_tiles() && l.fits_orientation(landscape));
        if layout.max_tiles() >= participant_count && !bigger_same_capacity {
            selected = Some(index);
            break;
        }
    }
    let index = selected.unwrap_or(layouts.len() - 1);
    let layout = &layouts[index];
    if width < layout.min_width && index > 0 {
        let smaller_count = layouts[index - 1].max_tiles();
        return select_grid_layout(&layouts[..index], smaller_count, width, height);
    }
    (layout.columns, layout.rows)
}

const CAROUSEL_MIN_TILE_WIDTH: f32 = 140.;
const CAROUSEL_MAX_ROW_HEIGHT: f32 = 93.;
const CAROUSEL_SCROLLBAR_RESERVE: f32 = 14.;
const CAROUSEL_SCROLLBAR_GAP_MIN: f32 = 10.;
const CAROUSEL_ASPECT_RATIO: f32 = 16. / 10.;

fn carousel_tile_width(aside_height: f32) -> f32 {
    (aside_height.max(1.) * CAROUSEL_ASPECT_RATIO).max(CAROUSEL_MIN_TILE_WIDTH)
}

fn carousel_content_width(tile_count: usize, tile_width: f32, gap: f32) -> f32 {
    if tile_count == 0 {
        0.
    } else {
        tile_count as f32 * (tile_width + gap) - gap
    }
}

fn carousel_aside_height(strip_height: f32) -> f32 {
    if strip_height > 0. {
        strip_height
    } else {
        CAROUSEL_MAX_ROW_HEIGHT - 4.
    }
}

fn carousel_overflows(viewport_width: f32, tile_count: usize, aside_height: f32, gap: f32) -> bool {
    viewport_width > 0.
        && carousel_content_width(tile_count, carousel_tile_width(aside_height), gap)
            > viewport_width
}

fn carousel_max_visible_tiles(viewport_width: f32, aside_height: f32) -> usize {
    let target = (aside_height * CAROUSEL_ASPECT_RATIO).max(CAROUSEL_MIN_TILE_WIDTH);
    ((viewport_width / target).floor() as usize).max(1)
}

fn carousel_visible_range(
    total: usize,
    viewport_w: f32,
    tile_step: f32,
    scroll_offset_x: f32,
) -> (usize, usize) {
    if total == 0 || viewport_w <= 0. || tile_step <= 0. {
        return (0, total.min(16));
    }
    let scrolled = (-scroll_offset_x).max(0.);
    let first = (scrolled / tile_step) as usize;
    let visible = (viewport_w / tile_step).ceil() as usize + 1;
    (
        first.saturating_sub(2).min(total),
        (first + visible + 2).min(total),
    )
}

fn member_strip_toggle_pill(
    id: &'static str,
    show_members: bool,
    member_count: usize,
    on_toggle: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(20.))
        .bg(gpui::rgb(0x2b2b2b))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_toggle(cx)
        })
        .child(
            Icon::new(if show_members {
                IconName::ChevronDown
            } else {
                IconName::ChevronUp
            })
            .size(px(20.))
            .text_color(gpui::rgb(0xffffff)),
        )
        .child(
            Icon::new(IconName::Members)
                .size(px(20.))
                .text_color(gpui::rgb(0xffffff)),
        )
        .child(
            div()
                .pl(px(2.))
                .pr(px(6.))
                .text_color(gpui::rgb(0xffffff))
                .child(member_count.to_string()),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_focus_layout<H: CallLayoutHost>(
    locale: &str,
    voice: &Entity<VoiceStore>,
    cells: &[VideoCell],
    focused_idx: usize,
    host: &Entity<H>,
    show_members: bool,
    strip_scroll: &ScrollHandle,
    strip_width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let focused = &cells[focused_idx];

    let (focused_tile, bg_tertiary) = {
        let theme = cx.theme();
        let store = voice.read(cx);
        (
            focus_main_tile(theme, locale, store, voice, focused, cx),
            theme.bg_tertiary,
        )
    };

    let main = div()
        .flex()
        .flex_grow(5.)
        .flex_basis(px(0.))
        .min_h_0()
        .w_full()
        .child(focused_tile);

    let member_count = cells.iter().filter(|c| !c.is_screen).count();
    let toggle_pill = {
        let host = host.clone();
        member_strip_toggle_pill(
            "voice-member-strip-toggle",
            show_members,
            member_count,
            move |cx| host.update(cx, |layout, cx| layout.toggle_voice_member_strip(cx)),
        )
    };

    let container = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .p_2()
        .gap_2()
        .bg(bg_tertiary)
        .child(main);

    let container = if show_members {
        let strip_cells: Vec<&VideoCell> = if focused.is_screen {
            cells.iter().collect()
        } else {
            cells
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != focused_idx)
                .map(|(_, c)| c)
                .collect()
        };

        let strip_bounds = strip_scroll.bounds();
        let mut viewport_w = f32::from(if strip_width > px(0.) {
            strip_width
        } else {
            strip_bounds.size.width
        });
        if viewport_w <= 0. {
            viewport_w = (f32::from(window.viewport_size().width) * 0.55).max(400.);
        }
        let gap = 8.;
        let total = strip_cells.len();
        let strip_h = f32::from(strip_bounds.size.height);
        let aside_h = carousel_aside_height(strip_h);
        let tile_w = carousel_tile_width(aside_h);
        let tile_step = tile_w + gap;
        let content_w = carousel_content_width(total, tile_w, gap);
        let overflows = carousel_overflows(viewport_w, total, aside_h, gap);
        let avatar_size = px((aside_h * 0.6).clamp(24., 80.));
        let (start, end) = if overflows {
            carousel_visible_range(
                total,
                viewport_w,
                tile_step,
                f32::from(strip_scroll.offset().x),
            )
        } else {
            (0, total)
        };
        let lead_spacer =
            (start > 0).then(|| div().flex_none().w(px(start as f32 * tile_step - gap)));
        let trail_spacer = (end < total).then(|| {
            div()
                .flex_none()
                .w(px((total - end) as f32 * tile_step - gap))
        });

        let scrollbar_gap = overflows.then(|| {
            div()
                .id("voice-carousel-scrollbar-gap")
                .flex_1()
                .min_h(px(CAROUSEL_SCROLLBAR_GAP_MIN))
                .w_full()
                .flex()
                .items_center()
                .child(
                    div()
                        .id("voice-carousel-scrollbar")
                        .w_full()
                        .h(px(CAROUSEL_SCROLLBAR_RESERVE))
                        .custom_scrollbars(
                            Scrollbars::always_visible(ScrollAxes::Horizontal)
                                .tracked_scroll_handle(strip_scroll),
                            window,
                            cx,
                        ),
                )
        });

        let theme = cx.theme();
        let strip_tiles = {
            let store = voice.read(cx);
            strip_cells[start..end]
                .iter()
                .copied()
                .map(|c| strip_tile(theme, locale, store, voice, c, tile_w, avatar_size, cx))
                .collect::<Vec<_>>()
        };

        let tiles_row = div()
            .id("voice-carousel")
            .flex()
            .flex_row()
            .flex_none()
            .w(px(content_w))
            .h(px(aside_h))
            .gap(px(gap))
            .when(!overflows, |this| this.justify_center())
            .children(lead_spacer)
            .children(strip_tiles)
            .children(trail_spacer);

        let measure_host = host.clone();
        let carousel = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("voice-carousel-scroll")
                    .w_full()
                    .h(px(aside_h))
                    .overflow_x_scroll()
                    .track_scroll(strip_scroll)
                    .child(tiles_row),
            )
            .children(scrollbar_gap)
            .child(
                canvas(
                    move |bounds, _, cx| {
                        measure_host.update(cx, |layout, cx| {
                            layout.record_voice_strip_width(bounds.size.width, cx)
                        })
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );

        let strip_max_h = if overflows {
            CAROUSEL_MAX_ROW_HEIGHT + CAROUSEL_SCROLLBAR_GAP_MIN + CAROUSEL_SCROLLBAR_RESERVE
        } else {
            CAROUSEL_MAX_ROW_HEIGHT
        };

        let strip = div()
            .relative()
            .flex_grow(1.)
            .flex()
            .flex_col()
            .flex_basis(px(0.))
            .min_h_0()
            .max_h(px(strip_max_h))
            .w_full()
            .child(carousel)
            .child(
                div()
                    .absolute()
                    .top(px(-26.))
                    .left_0()
                    .right_0()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .child(toggle_pill),
            );

        container.child(strip)
    } else {
        container.relative().child(
            div()
                .absolute()
                .bottom(px(8.))
                .left_0()
                .right_0()
                .flex()
                .flex_row()
                .justify_center()
                .child(toggle_pill),
        )
    };

    container.into_any_element()
}

fn participant_menu_trigger(
    voice: &Entity<VoiceStore>,
    identity: String,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let voice = voice.clone();
    move |event: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
        let position = event.position;
        let identity = identity.clone();
        voice.update(cx, |store, cx| {
            store.open_participant_menu(identity, position, cx);
        });
    }
}

fn flower_menu_disabled(cx: &App) -> bool {
    WalletStore::try_global(cx).is_some_and(|wallet| {
        let wallet = wallet.read(cx);
        wallet.is_available() && flower_menu_blocked(wallet.pending_give_flower(), wallet.balance())
    })
}

#[derive(IntoElement)]
struct UserVolumeSlider {
    voice: Entity<VoiceStore>,
    identity: String,
    label: SharedString,
}

impl RenderOnce for UserVolumeSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = SharedString::from(format!("voice-user-volume-{}", self.identity));
        let voice = self.voice;
        let identity = self.identity;
        let state = window.use_keyed_state(key, cx, |_, cx| {
            let current = VoiceStore::user_volume(&identity, cx);
            cx.subscribe_self(move |_, event: &SliderEvent, cx| {
                let SliderEvent::Change(value) = event;
                let pct = value.end().round() as u16;
                let identity = identity.clone();
                voice.update(cx, |store, cx| {
                    store.set_user_volume(identity, pct, cx);
                });
            })
            .detach();
            SliderState::new()
                .min(0.)
                .max(VoiceStore::USER_VOLUME_MAX as f32)
                .step(1.)
                .default_value(current as f32)
        });
        let pct = state.read(cx).value().end().round() as u16;
        let theme = cx.theme();
        let text = theme.tokens.text_theme_primary;
        let secondary = theme.tokens.text_secondary;
        v_flex()
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().text_sm().text_color(text).child(self.label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(secondary)
                            .child(format!("{pct}%")),
                    ),
            )
            .child(Slider::new(&state).horizontal().percentage_positioning())
    }
}

#[allow(clippy::too_many_arguments)]
fn build_participant_menu(
    voice: &Entity<VoiceStore>,
    identity: String,
    name: String,
    can_moderate: bool,
    muted: bool,
    is_local: bool,
    flower_disabled: bool,
    locale: &str,
) -> ContextMenu {
    let dismiss = {
        let voice = voice.clone();
        move |_window: &mut Window, cx: &mut App| {
            voice.update(cx, |store, cx| store.close_participant_menu(cx));
        }
    };

    let mut menu = ContextMenu::new().on_dismiss(dismiss);

    if !is_local {
        menu = menu
            .element(UserVolumeSlider {
                voice: voice.clone(),
                identity: identity.clone(),
                label: mezon_i18n::t(locale, "contextMenu.userVolume").into(),
            })
            .separator();
    }

    if can_moderate {
        if !muted {
            let voice = voice.clone();
            let identity = identity.clone();
            menu = menu.danger_item_icon(
                mezon_i18n::t(locale, "contextMenu.muteMic").to_string(),
                IconName::MicOff,
                move |_window, cx| {
                    let identity = identity.clone();
                    voice.update(cx, |store, cx| store.mute_participant(identity, cx));
                },
            );
        }
        let voice = voice.clone();
        let identity = identity.clone();
        menu = menu
            .danger_item_icon(
                mezon_i18n::t(locale, "contextMenu.member.kick").to_string(),
                IconName::CloseCircle,
                move |_window, cx| {
                    let identity = identity.clone();
                    let name = name.clone();
                    voice.update(cx, |store, cx| store.request_kick(identity, name, cx));
                },
            )
            .separator();
    }

    if !is_local {
        let voice = voice.clone();
        let identity = identity.clone();
        let label = mezon_i18n::t(locale, "contextMenu.giveFlower");
        let locale = locale.to_string();
        menu = menu
            .item_icon(label, IconName::Gift, move |window, cx| {
                let identity = identity.clone();
                let locale = locale.clone();
                let wallet_available = WalletStore::try_global(cx)
                    .map(|wallet| wallet.read(cx).is_available())
                    .unwrap_or(false);
                if !wallet_available {
                    Shell::global(cx).update(cx, |shell, cx| {
                        shell.show_wallet_not_available(
                            mezon_i18n::t(&locale, "message.wallet.notAvailable"),
                            &locale,
                            window,
                            cx,
                        );
                    });
                    return;
                }
                voice.update(cx, |store, cx| store.give_flower(identity, cx));
            })
            .disabled(flower_disabled);
    }

    menu.item_icon(
        mezon_i18n::t(locale, "contextMenu.copyUserId").to_string(),
        IconName::Copy,
        move |_window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(identity.clone()));
        },
    )
}

fn cell_decor(cell: &VideoCell, cx: &App) -> UserDecor {
    if cell.is_screen {
        return UserDecor::default();
    }
    cell.user_id
        .map(|uid| resolve_user_decor(uid, cx))
        .unwrap_or_default()
}

fn focus_main_tile(
    theme: &Theme,
    locale: &str,
    store: &VoiceStore,
    voice: &Entity<VoiceStore>,
    cell: &VideoCell,
    cx: &App,
) -> AnyElement {
    let voice_click = voice.clone();
    let decor = cell_decor(cell, cx);
    let inner = tile_inner(theme, store, cell, px(80.), decor.frame);

    let frame_dims = if cell.is_screen {
        cell.key
            .and_then(|k| store.render_frame(k))
            .map(|f| f.dimensions())
    } else {
        None
    };
    let screen_draw_active = store.screen_draw().is_active;
    let has_annotations = !store.screen_draw().annotations.is_empty();

    div()
        .id(SharedString::from(format!("focus-main-{}", cell.id)))
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_h_0()
        .items_center()
        .justify_center()
        .rounded_lg()
        .overflow_hidden()
        .bg(gpui::rgb(PARTICIPANT_TILE_BG))
        .cursor_pointer()
        .child(inner)
        .children(
            (cell.is_screen && (screen_draw_active || has_annotations))
                .then(|| render_screen_draw_overlay(voice, theme, frame_dims, cx)),
        )
        .children(
            (cell.is_screen && screen_draw_active).then(|| render_draw_toolbox(voice, theme, cx)),
        )
        .child(tile_metadata(locale, cell, "focus-main-pro", decor.pro, cx))
        .children(tile_audience_badge(locale, cell))
        .children(tile_sound_overlay(store, cell))
        .on_mouse_down(
            MouseButton::Right,
            participant_menu_trigger(voice, cell.identity.clone()),
        )
        .on_click(move |_, _, cx| {
            if !voice_click.read(cx).screen_draw().is_active {
                voice_click.update(cx, |store, cx| store.clear_focus(cx));
            }
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn strip_tile(
    theme: &Theme,
    locale: &str,
    store: &VoiceStore,
    voice: &Entity<VoiceStore>,
    cell: &VideoCell,
    tile_width: f32,
    avatar_size: Pixels,
    cx: &App,
) -> AnyElement {
    let voice = voice.clone();
    let id = cell.id.clone();
    let decor = cell_decor(cell, cx);
    let inner = tile_inner(theme, store, cell, avatar_size, decor.frame);
    let border_color = speaking_border_color(cell);

    div()
        .id(SharedString::from(format!("strip-{}", cell.id)))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h_full()
        .w(px(tile_width))
        .rounded_lg()
        .overflow_hidden()
        .bg(gpui::rgb(PARTICIPANT_TILE_BG))
        .cursor_pointer()
        .border(px(SPEAKING_BORDER_WIDTH))
        .border_color(border_color)
        .child(inner)
        .child(tile_metadata(locale, cell, "strip-pro", decor.pro, cx))
        .children(tile_audience_badge(locale, cell))
        .children(tile_sound_overlay(store, cell))
        .on_mouse_down(
            MouseButton::Right,
            participant_menu_trigger(&voice, cell.identity.clone()),
        )
        .on_click(move |_, _, cx| {
            voice.update(cx, |store, cx| store.toggle_focus(id.clone(), cx));
        })
        .into_any_element()
}

fn video_tile(
    theme: &Theme,
    locale: &str,
    store: &VoiceStore,
    voice: &Entity<VoiceStore>,
    cell: &VideoCell,
    avatar_size: Pixels,
    cx: &App,
) -> AnyElement {
    let voice = voice.clone();
    let id = cell.id.clone();
    let decor = cell_decor(cell, cx);
    let inner = tile_inner(theme, store, cell, avatar_size, decor.frame);
    let border_color = speaking_border_color(cell);

    div()
        .id(SharedString::from(format!("tile-{}", cell.id)))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .size_full()
        .rounded_lg()
        .overflow_hidden()
        .bg(gpui::rgb(PARTICIPANT_TILE_BG))
        .cursor_pointer()
        .border(px(SPEAKING_BORDER_WIDTH))
        .border_color(border_color)
        .child(inner)
        .child(tile_metadata(locale, cell, "tile-pro", decor.pro, cx))
        .children(tile_audience_badge(locale, cell))
        .children(tile_sound_overlay(store, cell))
        .on_mouse_down(
            MouseButton::Right,
            participant_menu_trigger(&voice, cell.identity.clone()),
        )
        .on_click(move |_, _, cx| {
            voice.update(cx, |store, cx| store.toggle_focus(id.clone(), cx));
        })
        .into_any_element()
}

fn tile_inner(
    _theme: &Theme,
    store: &VoiceStore,
    cell: &VideoCell,
    avatar_size: Pixels,
    frame: Option<&'static str>,
) -> AnyElement {
    if let Some(key) = cell.key
        && let Some(frame) = store.render_frame(key)
    {
        let fit = if cell.is_screen {
            ObjectFit::Contain
        } else {
            ObjectFit::Cover
        };
        return render_voice_frame(frame, fit);
    }

    if cell.is_screen {
        return Icon::new(IconName::ScreenShare)
            .size(px(48.))
            .selected(false)
            .into_any_element();
    }

    let mut avatar = Avatar::new().size_px(avatar_size);
    if !cell.avatar_url.is_empty() {
        avatar = avatar.src(cell.avatar_url.clone());
    }
    if !cell.avatar_raw.is_empty() {
        avatar = avatar.fallback_src(cell.avatar_raw.clone());
    }
    decorated_avatar_shared_cache(avatar, avatar_size, frame)
}

pub(crate) fn render_voice_frame(frame: VoiceRenderFrame, fit: ObjectFit) -> AnyElement {
    match frame {
        VoiceRenderFrame::Image(image) => img(image).size_full().object_fit(fit).into_any_element(),
        #[cfg(target_os = "macos")]
        VoiceRenderFrame::Surface(surface) => gpui::surface(surface.into_inner())
            .size_full()
            .object_fit(fit)
            .into_any_element(),
    }
}

fn tile_metadata(
    locale: &str,
    cell: &VideoCell,
    badge_prefix: &'static str,
    pro: bool,
    cx: &App,
) -> AnyElement {
    let label = if cell.is_screen {
        mezon_i18n::t(locale, "channelVoice.usernameScreen").replace("{{username}}", &cell.name)
    } else {
        cell.name.clone()
    };
    let pro_badge = (!cell.is_screen)
        .then(|| {
            cell.user_id.and_then(|uid| {
                name_pro_badge(
                    (SharedString::new_static(badge_prefix), uid.0 as usize),
                    pro,
                    locale,
                    cx,
                )
            })
        })
        .flatten();

    div()
        .absolute()
        .left_2()
        .right_2()
        .bottom_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .min_w_0()
                .overflow_hidden()
                .p(px(5.))
                .rounded_md()
                .bg(gpui::rgba(0x00000080))
                .when(cell.muted && !cell.is_screen, |this| {
                    this.child(
                        Icon::new(IconName::MicOff)
                            .size(px(16.))
                            .flex_none()
                            .text_color(gpui::rgba(0xffffff80)),
                    )
                })
                .when(cell.is_screen, |this| {
                    this.child(
                        Icon::new(IconName::ScreenShare)
                            .size(px(16.))
                            .flex_none()
                            .text_color(gpui::rgb(0xffffff)),
                    )
                })
                .child(
                    div()
                        .relative()
                        .min_w_0()
                        .py(px(2.))
                        .text_base()
                        .line_height(px(16.))
                        .text_color(gpui::rgb(0xffffff))
                        .child(div().invisible().whitespace_nowrap().child(label.clone()))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .py(px(2.))
                                .truncate()
                                .child(label),
                        ),
                )
                .when_some(pro_badge, |this, badge| {
                    this.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                }),
        )
        .into_any_element()
}

const PIP_NAME_MAX_LEN: usize = 25;

fn pip_display_name(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= PIP_NAME_MAX_LEN {
        name.to_string()
    } else {
        format!(
            "{}...",
            chars.into_iter().take(PIP_NAME_MAX_LEN).collect::<String>()
        )
    }
}

fn pip_tile_metadata(
    locale: &str,
    cell: &VideoCell,
    badge_prefix: &'static str,
    pro: bool,
    expanded: bool,
    cx: &App,
) -> AnyElement {
    let raw_label = if cell.is_screen {
        mezon_i18n::t(locale, "channelVoice.usernameScreen").replace("{{username}}", &cell.name)
    } else {
        cell.name.clone()
    };
    let label = pip_display_name(&raw_label);
    let pro_badge = (!cell.is_screen)
        .then(|| {
            cell.user_id.and_then(|uid| {
                name_pro_badge(
                    (SharedString::new_static(badge_prefix), uid.0 as usize),
                    pro,
                    locale,
                    cx,
                )
            })
        })
        .flatten();

    let text_size = if expanded { px(13.) } else { px(11.) };

    div()
        .absolute()
        .left_1()
        .right_1()
        .bottom_1()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .p(px(4.))
                .rounded_md()
                .bg(gpui::rgba(0x00000080))
                .when(cell.muted && !cell.is_screen, |this| {
                    this.child(
                        Icon::new(IconName::MicOff)
                            .size(px(14.))
                            .flex_none()
                            .text_color(gpui::rgba(0xffffff80)),
                    )
                })
                .when(cell.is_screen, |this| {
                    this.child(
                        Icon::new(IconName::ScreenShare)
                            .size(px(14.))
                            .flex_none()
                            .text_color(gpui::rgb(0xffffff)),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(text_size)
                        .line_height(px(14.))
                        .text_color(gpui::rgb(0xffffff))
                        .whitespace_nowrap()
                        .child(label),
                )
                .when_some(pro_badge, |this, badge| {
                    this.child(div().ml(px(2.)).flex_shrink_0().child(badge))
                }),
        )
        .into_any_element()
}

fn pip_strip_carousel_metrics(viewport_width: f32, tile_count: usize) -> (f32, f32, bool) {
    const GAP: f32 = 8.;
    let aside_h = CAROUSEL_MAX_ROW_HEIGHT;
    let tile_w = carousel_tile_width(aside_h);
    let overflows = carousel_overflows(viewport_width, tile_count, aside_h, GAP);
    (aside_h, tile_w, overflows)
}

fn tile_audience_badge(locale: &str, cell: &VideoCell) -> Option<AnyElement> {
    if !cell.is_audience || cell.is_screen {
        return None;
    }
    Some(
        div()
            .absolute()
            .top_2()
            .right_2()
            .p(px(5.))
            .rounded_md()
            .bg(gpui::rgba(0x00000080))
            .text_xs()
            .line_height(px(16.))
            .text_color(gpui::rgb(0xffffff))
            .child(mezon_i18n::t(locale, "channelVoice.audience"))
            .into_any_element(),
    )
}

fn tile_sound_overlay(store: &VoiceStore, cell: &VideoCell) -> Option<AnyElement> {
    if !store.is_sound_active(&cell.identity) {
        return None;
    }
    Some(
        div()
            .absolute()
            .top_2()
            .right_2()
            .flex()
            .items_center()
            .justify_center()
            .p(px(6.))
            .rounded_full()
            .bg(gpui::rgb(ACCENT_BLUE))
            .border_1()
            .border_color(gpui::rgba(0xffffff33))
            .shadow_lg()
            .child(
                Icon::new(IconName::Soundboard)
                    .size(px(16.))
                    .text_color(gpui::rgb(0xffffff)),
            )
            .into_any_element(),
    )
}

#[allow(clippy::too_many_arguments)]
/// gg sans gives each digit its own advance — `1` measures 392 units against
/// `0`'s 594 — so a ticking timer re-measured the pill around it on every
/// second. Tabular figures pin all ten to 600, which holds the whole string at
/// one width no matter what the clock reads.
static TABULAR_FIGURES: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])));

#[allow(clippy::too_many_arguments)]
fn control_bar(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    store: &VoiceStore,
    chat: Option<&Entity<ChatLayout>>,
    comment: Option<bool>,
    in_fullscreen: bool,
    viewport_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let mic_enabled = store.mic_enabled();
    let camera_enabled = store.camera_enabled();
    let screen_enabled = store.screen_share_enabled();
    let recording = store.recording_state();
    let is_audience = store.is_audience();
    let ptt_active = store.push_to_talk_active();
    let network_weak = matches!(store.call_status(), VoiceCallStatus::WeakNetwork);
    let show_network_warning = network_weak && !store.network_warning_dismissed();
    let channel_tools = chat.is_some();
    let show_comment_toggle = comment.is_some() && store.connection().connected_channel().is_some();
    let comment_has_hidden =
        store.live_comments_hidden() && store.live_comments(cx).next().is_some();

    let neutral_bg = theme.bg_secondary;
    let neutral_hover = darken(theme.bg_secondary, 0.1);

    let mic_tooltip = media_button_tooltip(
        MediaDevice::Microphone,
        if mic_enabled {
            "channelVoice.turnOffMicrophone"
        } else {
            "channelVoice.turnOnMicrophone"
        },
        locale,
        cx,
    );
    let camera_tooltip = media_button_tooltip(
        MediaDevice::Camera,
        if camera_enabled {
            "channelVoice.turnOffCamera"
        } else {
            "channelVoice.turnOnCamera"
        },
        locale,
        cx,
    );
    let screen_tooltip = mezon_i18n::t(
        locale,
        if screen_enabled {
            "channelVoice.stopScreenShare"
        } else {
            "channelVoice.shareYourScreen"
        },
    );
    let leave_tooltip = mezon_i18n::t(locale, "channelVoice.leave");

    let mic_button = {
        let voice = voice.clone();
        circle_button(
            "voice-mic-btn",
            neutral_bg,
            neutral_hover,
            if mic_enabled {
                IconName::Mic
            } else {
                IconName::MicOff
            },
            theme.text_primary,
        )
        .tooltip(Tooltip::text(mic_tooltip))
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_mic(cx)))
    };

    let camera_button = {
        let voice = voice.clone();
        circle_button(
            "voice-camera-btn",
            neutral_bg,
            neutral_hover,
            if camera_enabled {
                IconName::Video
            } else {
                IconName::VideoOff
            },
            theme.text_primary,
        )
        .tooltip(Tooltip::text(camera_tooltip))
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_camera(cx)))
    };

    let mic_button = device_control(
        mic_button.into_any_element(),
        theme,
        locale,
        voice,
        settings,
        store,
        DeviceMenuKind::Microphone,
        in_fullscreen,
        viewport_size,
        cx,
    );
    let mic_button = div()
        .relative()
        .child(mic_button)
        .children(network_weak_dot(theme, network_weak, cx))
        .children(show_network_warning.then(|| render_network_warning_callout(locale, voice)))
        .into_any_element();
    let camera_button = device_control(
        camera_button.into_any_element(),
        theme,
        locale,
        voice,
        settings,
        store,
        DeviceMenuKind::Camera,
        in_fullscreen,
        viewport_size,
        cx,
    );

    let screen_button = {
        let voice = voice.clone();
        let settings = settings.clone();
        let (bg, hover, color): (Hsla, Hsla, Hsla) = if screen_enabled {
            (
                gpui::rgb(ACCENT_BLUE).into(),
                darken(gpui::rgb(ACCENT_BLUE), 0.1),
                gpui::rgb(0xffffff).into(),
            )
        } else {
            (neutral_bg.into(), neutral_hover, theme.text_primary.into())
        };
        circle_button(
            "voice-screen-btn",
            bg,
            hover,
            if screen_enabled {
                IconName::ScreenShareOff
            } else {
                IconName::ScreenShare
            },
            color,
        )
        .tooltip(Tooltip::text(screen_tooltip))
        .on_click(move |_, window, cx| {
            if screen_enabled {
                voice.update(cx, |store, cx| store.stop_screen_share(cx));
            } else {
                crate::chat::screen_share_modal::start_screen_share_flow(
                    voice.clone(),
                    settings.clone(),
                    window,
                    cx,
                );
            }
        })
    };

    let screen_button = device_control(
        screen_button.into_any_element(),
        theme,
        locale,
        voice,
        settings,
        store,
        DeviceMenuKind::ScreenShare,
        in_fullscreen,
        viewport_size,
        cx,
    );

    let ptt_hint_visible = is_audience
        && !store.ptt_hint_dismissed()
        && store.device_menu() != Some(DeviceMenuKind::Microphone);
    let ptt_button = is_audience.then(|| {
        let (bg, hover, color): (Hsla, Hsla, Hsla) = if ptt_active {
            (
                theme.status_online.into(),
                darken(theme.status_online, 0.12),
                gpui::rgb(0xffffff).into(),
            )
        } else {
            (neutral_bg.into(), neutral_hover, theme.text_primary.into())
        };
        let button = push_to_talk_press(
            circle_button("voice-ptt-btn", bg, hover, IconName::Ptt, color).tooltip(Tooltip::text(
                mezon_i18n::t(locale, "channelVoice.pushToTalk.hold"),
            )),
            voice,
        );
        let button = device_control(
            button.into_any_element(),
            theme,
            locale,
            voice,
            settings,
            store,
            DeviceMenuKind::Microphone,
            in_fullscreen,
            viewport_size,
            cx,
        );
        let callout = if show_network_warning {
            Some(render_network_warning_callout(locale, voice))
        } else {
            ptt_hint_visible.then(|| render_ptt_hint_callout(theme, locale, ptt_active, voice))
        };
        div()
            .relative()
            .child(button)
            .children(network_weak_dot(theme, network_weak, cx))
            .children(callout)
    });

    let leave_button = {
        let voice = voice.clone();
        circle_button(
            "voice-leave-btn",
            gpui::rgb(LEAVE_RED),
            gpui::rgb(LEAVE_RED_HOVER).into(),
            IconName::CallEnd,
            gpui::rgb(0xffffff),
        )
        .tooltip(Tooltip::text(leave_tooltip))
        .on_click(move |_, window, cx| voice.update(cx, |store, cx| store.leave(window, cx)))
    };

    let raise_active = store.is_local_hand_raised();
    let raise_tooltip = mezon_i18n::t(
        locale,
        if raise_active {
            "channelVoice.lowerHand"
        } else {
            "channelVoice.raiseHand"
        },
    );
    let raise_color: Hsla = if raise_active {
        gpui::rgb(RAISE_HAND_GOLD).into()
    } else {
        theme.text_primary.into()
    };
    let raise_hand_button = {
        let voice = voice.clone();
        circle_button(
            "voice-raise-hand-btn",
            neutral_bg,
            neutral_hover,
            IconName::HandRaise,
            raise_color,
        )
        .tooltip(Tooltip::text(raise_tooltip))
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.send_raising_hand(cx)))
    };

    let hosted_breakout = store
        .connection()
        .connected_channel()
        .and_then(|(channel_id, _)| store.hosted_breakout(channel_id))
        .is_some();
    let more_active = hosted_breakout || (show_comment_toggle && store.live_comments_hidden());
    let more_button = chat.map(|chat| {
        let button = VoiceMoreTrigger::new(
            neutral_bg.into(),
            neutral_hover,
            theme.text_primary.into(),
            mezon_i18n::t(locale, "channelVoice.moreOptions"),
            more_active,
            theme.tokens.bg_button_primary,
        );
        let voice = voice.clone();
        let chat_weak = chat.downgrade();
        let locale = locale.to_string();
        PopoverMenu::new("voice-more-popover")
            .anchor(Anchor::BottomLeft)
            .attach(Anchor::TopLeft)
            .offset(point(px(0.), -px(4.)))
            .menu(move |window, cx| {
                Some(cx.new(|cx| {
                    VoiceMorePanel::new(
                        voice.clone(),
                        chat_weak.clone(),
                        locale.clone(),
                        show_comment_toggle,
                        window,
                        cx,
                    )
                }))
            })
            .trigger(button)
    });
    let return_to_main_button = store.breakout_room_id().is_some().then(|| {
        let voice = voice.clone();
        circle_button(
            "voice-breakout-return-btn",
            neutral_bg,
            neutral_hover,
            IconName::ArrowLeftCircle,
            theme.text_primary,
        )
        .tooltip(Tooltip::text(mezon_i18n::t(
            locale,
            "channelVoice.breakout.returnToMain",
        )))
        .on_click(move |_, window, cx| {
            let target = voice.update(cx, |store, cx| store.return_to_main_room(window, cx));
            crate::chat::voice_breakout::open_voice_channel(target, cx);
        })
    });

    let agent_active = store.agent_active();
    let agent_clan_id = store
        .connection()
        .connected_channel()
        .and_then(|(_, clan)| clan.parse::<i64>().ok())
        .map(ClanId);
    let can_manage_agent = store.external_meeting().is_some()
        || agent_clan_id.is_some_and(|clan_id| {
            PermissionStore::try_global(cx).is_some_and(|store| {
                store
                    .read(cx)
                    .check_permission(clan_id, PERMISSION_MANAGE_CHANNEL, cx)
            })
        });
    let agent_hint_visible = can_manage_agent
        && !agent_active
        && !settings.read(cx).agent_hint_dismissed
        && !ptt_hint_visible
        && !show_network_warning
        && store.device_menu().is_none();
    let agent_button = can_manage_agent.then(|| {
        let voice = voice.clone();
        let hint_settings = settings.clone();
        let (bg, hover, color): (Hsla, Hsla, Hsla) = if agent_active {
            (
                gpui::rgb(ACCENT_BLUE).into(),
                darken(gpui::rgb(ACCENT_BLUE), 0.1),
                gpui::rgb(0xffffff).into(),
            )
        } else {
            (neutral_bg.into(), neutral_hover, theme.text_primary.into())
        };
        let agent_tooltip = mezon_i18n::t(
            locale,
            if agent_active {
                "channelVoice.removeAgent"
            } else {
                "channelVoice.addAgent"
            },
        );
        let button = circle_button("voice-agent-btn", bg, hover, IconName::Bot, color)
            .tooltip(Tooltip::text(agent_tooltip))
            .on_click(move |_, _, cx| {
                if !agent_active {
                    dismiss_agent_hint(&hint_settings, cx);
                }
                voice.update(cx, |store, cx| store.toggle_agent(cx));
            });
        div().relative().child(button).children(
            agent_hint_visible.then(|| render_agent_hint_callout(theme, locale, settings)),
        )
    });

    let mut tail = div().flex().flex_row().items_center().gap_1();
    if store.connection().connected_channel().is_some() {
        let pip_active = store.pip_open();
        let pip_color: Hsla = if pip_active {
            gpui::rgb(ACCENT_BLUE).into()
        } else {
            theme.text_secondary.into()
        };
        let pip_button = {
            let voice = voice.clone();
            circle_button(
                "voice-pip-btn",
                gpui::transparent_black(),
                theme.bg_secondary.into(),
                IconName::ExternalLink,
                pip_color,
            )
            .on_click(move |_, _, cx| {
                if pip_active {
                    voice.update(cx, |store, cx| store.close_pip(cx));
                } else if let Some(handle) =
                    crate::chat::screen_share_pip::open_voice_call_pip(voice.clone(), cx)
                {
                    voice.update(cx, |store, cx| store.set_pip(handle, cx));
                }
            })
        };
        tail = tail.child(pip_button);
    }
    if let Some(key) = store.primary_screen_key() {
        let is_fullscreen = store.fullscreen_screen() == Some(key);
        let draw_active = store.desktop_draw().is_some();

        let draw_color: Hsla = if draw_active {
            gpui::rgb(ACCENT_BLUE).into()
        } else {
            theme.text_secondary.into()
        };

        let draw_button = desktop_annotation_supported(store).then(|| {
            let voice = voice.clone();
            circle_button(
                "voice-draw-btn",
                if draw_active {
                    gpui::rgba(0x5865f233).into()
                } else {
                    gpui::transparent_black()
                },
                theme.bg_secondary.into(),
                IconName::Edit,
                draw_color,
            )
            .tooltip(Tooltip::text(if draw_active {
                "Stop Annotating"
            } else {
                "Annotate Your Screen"
            }))
            .on_click(move |_, _, cx| toggle_desktop_annotation(&voice, cx))
        });

        let fs_button = (!store.pip_open()).then(|| {
            let voice = voice.clone();
            circle_button(
                "voice-fullscreen-btn",
                gpui::transparent_black(),
                theme.bg_secondary.into(),
                if is_fullscreen {
                    IconName::FullscreenExit
                } else {
                    IconName::Fullscreen
                },
                theme.text_secondary,
            )
            .on_click(move |_, _, cx| {
                voice.update(cx, |store, cx| store.toggle_fullscreen_screen(key, cx));
            })
        });

        tail = tail.children(draw_button).children(fs_button);
    }

    let right = div()
        .flex()
        .flex_row()
        .flex_1()
        .items_center()
        .justify_end()
        .child(tail);

    let emoji_button = chat.cloned().map(|chat| {
        circle_button(
            "voice-emoji-btn",
            neutral_bg,
            neutral_hover,
            IconName::Emoji,
            theme.text_muted,
        )
        .tooltip(Tooltip::text(mezon_i18n::t(
            locale,
            "channelVoice.reactions",
        )))
        .on_click(move |_, window, cx| {
            chat.update(cx, |layout, cx| {
                layout.toggle_voice_emoji_picker(window, cx)
            });
        })
    });

    let comment_button = comment.and_then(|comment_open| {
        chat.filter(|_| store.connection().connected_channel().is_some())
            .cloned()
            .map(|chat| {
                let (bg, hover, color): (Hsla, Hsla, Hsla) = if comment_open {
                    (
                        gpui::rgb(ACCENT_BLUE).into(),
                        darken(gpui::rgb(ACCENT_BLUE), 0.1),
                        gpui::rgb(0xffffff).into(),
                    )
                } else {
                    (neutral_bg.into(), neutral_hover, theme.text_muted.into())
                };
                circle_button("voice-comment-btn", bg, hover, IconName::MessageIcon, color)
                    .relative()
                    .tooltip(Tooltip::text(mezon_i18n::t(
                        locale,
                        "channelVoice.comment.button",
                    )))
                    .when(comment_has_hidden, |el| {
                        el.child(control_bar_dot(theme.tokens.bg_button_primary))
                    })
                    .on_click(move |_, window, cx| {
                        chat.update(cx, |layout, cx| {
                            layout.toggle_voice_comment_input(window, cx);
                        });
                    })
            })
    });

    let record_badge = matches!(recording, RecordingState::Recording).then(|| {
        let elapsed = store.recording_elapsed().as_secs();
        let stalled = store.recording_stalled();
        let voice = voice.clone();
        div()
            .id("voice-record-badge")
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_1()
            .rounded(px(999.))
            .bg(gpui::rgba(0xc4362b26))
            .border_1()
            .border_color(gpui::rgb(LEAVE_RED))
            .cursor_pointer()
            .hover(|style| style.bg(gpui::rgba(0xc4362b4d)))
            .when(!stalled, |el| {
                el.tooltip(Tooltip::text(mezon_i18n::t(
                    locale,
                    "channelVoice.stopRecording",
                )))
            })
            .on_click(move |_, _, cx| {
                voice.update(cx, |store, cx| {
                    if let Err(error) = store.request_stop_recording(cx) {
                        tracing::warn!("could not stop the call recording: {error}");
                    }
                });
            })
            .child(div().size(px(8.)).rounded_full().bg(gpui::rgb(LEAVE_RED)))
            .child(
                div()
                    .font_features(TABULAR_FIGURES.clone())
                    // Linux shapes text through cosmic-text, which ignores font
                    // features, so keep a floor above the widest the string can
                    // measure (4.64rem) to hold the pill still there too. In
                    // rems, because the window's rem size follows the zoom
                    // level and the old px floor sat below the text either way.
                    .min_w(rems(4.75))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(gpui::rgb(LEAVE_RED))
                    .child(format!(
                        "REC {:02}:{:02}:{:02}",
                        elapsed / 3600,
                        (elapsed % 3600) / 60,
                        elapsed % 60
                    )),
            )
            .when(stalled, |el| {
                el.child(
                    div()
                        .id("voice-record-stalled")
                        .child(
                            Icon::new(IconName::ScreenShareOff)
                                .size(px(16.))
                                .text_color(gpui::rgb(RAISE_HAND_GOLD)),
                        )
                        .tooltip(Tooltip::text(mezon_i18n::t(
                            locale,
                            "channelVoice.recordingVideoStalled",
                        ))),
                )
            })
    });

    let left = div()
        .flex()
        .flex_row()
        .flex_1()
        .items_center()
        .gap_3()
        .children(emoji_button)
        .children(comment_button)
        .when(channel_tools, |left| left.children(record_badge));

    let center = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_3()
        .children(ptt_button)
        .children((!is_audience).then_some(mic_button))
        .children((!is_audience).then_some(camera_button))
        .children((!is_audience).then_some(screen_button))
        .children(agent_button)
        .children(return_to_main_button)
        .when(channel_tools, |center| {
            center.child(raise_hand_button).children(more_button)
        })
        .when(!channel_tools, |center| {
            center.child(
                circle_button(
                    "voice-call-settings-btn",
                    neutral_bg,
                    neutral_hover,
                    IconName::Settings,
                    theme.text_primary,
                )
                .tooltip(Tooltip::text(mezon_i18n::t(locale, "common.settings")))
                .on_click(|_, window, cx| {
                    window.defer(cx, |window, cx| {
                        crate::chat::call_settings_modal::CallSettingsModal::show(window, cx);
                    });
                }),
            )
        })
        .child(leave_button);

    div()
        .relative()
        .children(crate::tour::probe(crate::tour::TourAnchor::VoiceControls))
        .flex()
        .flex_row()
        .items_center()
        .px_4()
        .py_3()
        .bg(theme.bg_tertiary)
        .border_t_1()
        .border_color(theme.border)
        .child(left)
        .child(center)
        .child(right)
        .into_any_element()
}

const PTT_HINT_WIDTH_PX: f32 = 320.;
const PTT_HINT_CARET_PX: f32 = 12.;
const NETWORK_WARNING_WIDTH_PX: f32 = 352.;
const NETWORK_WARNING_BG: u32 = 0xfde8d7;
const NETWORK_WARNING_TEXT: u32 = 0x202124;
const NETWORK_WARNING_ICON: u32 = 0xb45309;

fn render_network_warning_callout(locale: &str, voice: &Entity<VoiceStore>) -> AnyElement {
    let card_bg: Hsla = gpui::rgb(NETWORK_WARNING_BG).into();
    let text_color: Hsla = gpui::rgb(NETWORK_WARNING_TEXT).into();
    let title = mezon_i18n::t(locale, "channelVoice.networkWarning.title");
    let body = mezon_i18n::t(locale, "channelVoice.networkWarning.body");
    let dismiss = voice.clone();
    let callout = div()
        .id("voice-network-warning")
        .occlude()
        .absolute()
        .bottom(px(44. + PTT_HINT_CARET_PX / 2.))
        .left(px(-16.))
        .w(px(NETWORK_WARNING_WIDTH_PX))
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .rounded(px(16.))
                .bg(card_bg)
                .shadow_lg()
                .py_3()
                .pl_4()
                .pr_3()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(32.))
                        .rounded_full()
                        .bg(with_alpha(gpui::rgb(NETWORK_WARNING_ICON), 0.15))
                        .child(
                            Icon::new(IconName::Warning)
                                .size(px(20.))
                                .text_color(gpui::rgb(NETWORK_WARNING_ICON)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .text_left()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_color)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(with_alpha(text_color, 0.75))
                                .child(body),
                        ),
                )
                .child(
                    div()
                        .id("voice-network-warning-close")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(24.))
                        .rounded_full()
                        .cursor_pointer()
                        .hover(|s| s.bg(gpui::rgba(0x0000000d)))
                        .child(
                            Icon::new(IconName::Close)
                                .size(px(16.))
                                .text_color(with_alpha(text_color, 0.7)),
                        )
                        .on_click(move |_, _, cx| {
                            dismiss.update(cx, |store, cx| store.dismiss_network_warning(cx));
                        }),
                ),
        )
        .child(
            svg()
                .ml(px(16. + 22. - PTT_HINT_CARET_PX / 2.))
                .w(px(PTT_HINT_CARET_PX))
                .h(px(PTT_HINT_CARET_PX / 2.))
                .path("icons/caret-down.svg")
                .text_color(card_bg),
        );
    deferred(callout).into_any_element()
}

fn network_weak_dot(theme: &Theme, network_weak: bool, cx: &App) -> Option<gpui::Div> {
    (network_weak && !media_access_missing(MediaDevice::Microphone, cx)).then(|| {
        div()
            .absolute()
            .top(px(-2.))
            .right(px(-2.))
            .size(px(14.))
            .rounded_full()
            .border_2()
            .border_color(theme.bg_tertiary)
            .bg(theme.status_idle)
    })
}

fn render_ptt_hint_callout(
    theme: &Theme,
    locale: &str,
    ptt_active: bool,
    voice: &Entity<VoiceStore>,
) -> AnyElement {
    let accent: Hsla = if ptt_active {
        theme.status_online.into()
    } else {
        gpui::rgb(RAISE_HAND_GOLD).into()
    };
    let title = mezon_i18n::t(
        locale,
        if ptt_active {
            "channelVoice.pushToTalk.holdingSpace"
        } else {
            "channelVoice.pushToTalk.holdSpace"
        },
    );
    let body = mezon_i18n::t(locale, "channelVoice.pushToTalk.hintBody");
    let dismiss = voice.clone();
    render_control_hint_callout(
        ("voice-ptt-hint", "voice-ptt-hint-close"),
        theme,
        (IconName::Ptt, accent),
        title,
        body,
        move |cx| dismiss.update(cx, |store, cx| store.dismiss_ptt_hint(cx)),
    )
}

fn render_agent_hint_callout(
    theme: &Theme,
    locale: &str,
    settings: &Entity<Settings>,
) -> AnyElement {
    let title = mezon_i18n::t(locale, "channelVoice.agentHint.title");
    let body = mezon_i18n::t(locale, "channelVoice.agentHint.body");
    let settings = settings.clone();
    render_control_hint_callout(
        ("voice-agent-hint", "voice-agent-hint-close"),
        theme,
        (IconName::Bot, gpui::rgb(ACCENT_BLUE).into()),
        title,
        body,
        move |cx| dismiss_agent_hint(&settings, cx),
    )
}

fn dismiss_agent_hint(settings: &Entity<Settings>, cx: &mut App) {
    if settings.read(cx).agent_hint_dismissed {
        return;
    }
    settings.update(cx, |settings, cx| {
        settings.agent_hint_dismissed = true;
        cx.notify();
    });
    mezon_store::schedule_settings_save(settings, cx);
}

fn render_control_hint_callout(
    (id, close_id): (&'static str, &'static str),
    theme: &Theme,
    (icon, accent): (IconName, Hsla),
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    on_dismiss: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let card_bg = theme.bg_secondary;
    let callout = div()
        .id(id)
        .occlude()
        .absolute()
        .bottom(px(44.))
        .left(px(-16.))
        .w(px(PTT_HINT_WIDTH_PX))
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .rounded(px(8.))
                .bg(card_bg)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(icon).size(px(18.)).text_color(accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.tokens.text_theme_primary)
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .id(close_id)
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(24.))
                                .rounded_md()
                                .cursor_pointer()
                                .hover(|s| s.bg(gpui::rgba(0xffffff1a)))
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(px(16.))
                                        .text_color(theme.tokens.text_theme_primary),
                                )
                                .on_click(move |_, _, cx| on_dismiss(cx)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.tokens.text_secondary)
                        .child(body.into()),
                ),
        )
        .child(hint_caret(card_bg, theme.border.into()));
    deferred(callout).into_any_element()
}

fn hint_caret(fill: impl Into<Hsla>, outline: Hsla) -> gpui::Div {
    let outer = PTT_HINT_CARET_PX + 2.;
    div()
        .relative()
        .ml(px(16. + 22. - outer / 2.))
        .w(px(outer))
        .h(px(outer / 2.))
        .child(
            svg()
                .absolute()
                .top_0()
                .left_0()
                .w(px(outer))
                .h(px(outer / 2.))
                .path("icons/caret-down.svg")
                .text_color(outline),
        )
        .child(
            svg()
                .absolute()
                .top(px(-1.))
                .left(px(1.))
                .w(px(PTT_HINT_CARET_PX))
                .h(px(PTT_HINT_CARET_PX / 2.))
                .path("icons/caret-down.svg")
                .text_color(fill.into()),
        )
}

fn circle_button(
    id: &'static str,
    bg: impl Into<Hsla>,
    bg_hover: Hsla,
    icon: IconName,
    icon_color: impl Into<Hsla>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(44.))
        .h(px(44.))
        .rounded_full()
        .bg(bg.into())
        .cursor_pointer()
        .hover(move |s| s.bg(bg_hover))
        .child(Icon::new(icon).size(px(20.)).text_color(icon_color.into()))
}

fn control_bar_dot(color: Rgba) -> gpui::Div {
    div()
        .absolute()
        .top(px(1.))
        .right(px(1.))
        .size(px(8.))
        .rounded_full()
        .bg(color)
}

#[derive(IntoElement)]
struct VoiceMoreTrigger {
    open: bool,
    active: bool,
    dot_color: Rgba,
    bg: Hsla,
    bg_hover: Hsla,
    icon_color: Hsla,
    label: SharedString,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl VoiceMoreTrigger {
    fn new(
        bg: Hsla,
        bg_hover: Hsla,
        icon_color: Hsla,
        label: impl Into<SharedString>,
        active: bool,
        dot_color: Rgba,
    ) -> Self {
        Self {
            open: false,
            active,
            dot_color,
            bg,
            bg_hover,
            icon_color,
            label: label.into(),
            on_click: None,
        }
    }
}

impl Toggleable for VoiceMoreTrigger {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }
}

impl Clickable for VoiceMoreTrigger {
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(self, _cursor_style: CursorStyle) -> Self {
        self
    }
}

impl RenderOnce for VoiceMoreTrigger {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut button = circle_button(
            "voice-more-btn",
            if self.open { self.bg_hover } else { self.bg },
            self.bg_hover,
            IconName::More,
            self.icon_color,
        )
        .relative()
        .tooltip(Tooltip::text(self.label))
        .when(self.active, |el| el.child(control_bar_dot(self.dot_color)));
        if let Some(on_click) = self.on_click {
            button = button.on_click(on_click);
        }
        button
    }
}

struct VoiceMorePanel {
    voice: Entity<VoiceStore>,
    chat: WeakEntity<ChatLayout>,
    locale: String,
    show_comment_toggle: bool,
    focus_handle: FocusHandle,
    _voice_subscription: Subscription,
}

impl VoiceMorePanel {
    fn new(
        voice: Entity<VoiceStore>,
        chat: WeakEntity<ChatLayout>,
        locale: String,
        show_comment_toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        cx.on_blur(&focus_handle, window, |_, _, cx| cx.emit(DismissEvent))
            .detach();
        let voice_subscription = cx.observe(&voice, |_, _, cx| cx.notify());
        Self {
            voice,
            chat,
            locale,
            show_comment_toggle,
            focus_handle,
            _voice_subscription: voice_subscription,
        }
    }
}

impl Focusable for VoiceMorePanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for VoiceMorePanel {}

impl Render for VoiceMorePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border_primary = cx.theme().tokens.border_primary;
        let panel_bg = cx.theme().tokens.theme_setting_primary;
        let hover_bg = cx.theme().tokens.bg_item_hover;
        let text_color = cx.theme().tokens.text_theme_message;
        let (can_record, recording, hosted_breakout, can_breakout, comments_hidden, connected) = {
            let store = self.voice.read(cx);
            let hosted = store
                .connection()
                .connected_channel()
                .and_then(|(channel_id, _)| store.hosted_breakout(channel_id))
                .is_some();
            (
                store.can_record(),
                store.recording_state(),
                hosted,
                crate::chat::voice_breakout::can_open_breakout_rooms(store, cx),
                store.live_comments_hidden(),
                store.connection().connected_channel().is_some(),
            )
        };
        let mut menu = div()
            .key_context("menu")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &::menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .flex()
            .flex_col()
            .w(px(220.))
            .p(px(6.))
            .rounded_md()
            .border_1()
            .border_color(border_primary)
            .bg(panel_bg)
            .shadow_lg();
        let divider = || div().h(px(1.)).my(px(4.)).bg(border_primary);
        let action_row = |id: &'static str, icon: IconName, label: &'static str, color: Hsla| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(4.))
                .text_sm()
                .text_color(color)
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .child(Icon::new(icon).size(px(16.)).text_color(color))
                .child(label)
        };
        let chat = self.chat.clone();
        menu = menu.child(
            action_row(
                "voice-more-soundboard",
                IconName::Soundboard,
                mezon_i18n::t(&self.locale, "channelVoice.soundboard"),
                text_color.into(),
            )
            .on_click(cx.listener(move |_, _, window, cx| {
                cx.emit(DismissEvent);
                let chat = chat.clone();
                window.defer(cx, move |window, cx| {
                    let _ = chat.update(cx, |layout, cx| {
                        layout.toggle_voice_sound_picker(window, cx);
                    });
                });
            })),
        );
        if can_record || can_breakout {
            menu = menu.child(divider());
            if can_record {
                let recording_active = matches!(recording, RecordingState::Recording);
                let recording_busy = matches!(
                    recording,
                    RecordingState::Starting | RecordingState::Stopping
                );
                let voice = self.voice.clone();
                menu = menu.child(
                    action_row(
                        "voice-more-record",
                        if recording_active {
                            IconName::Stop
                        } else {
                            IconName::Record
                        },
                        mezon_i18n::t(
                            &self.locale,
                            if recording_active {
                                "channelVoice.stopRecording"
                            } else {
                                "channelVoice.startRecording"
                            },
                        ),
                        if recording_active {
                            gpui::rgb(LEAVE_RED).into()
                        } else {
                            text_color.into()
                        },
                    )
                    .on_click(cx.listener(move |_, _, window, cx| {
                        if recording_busy {
                            return;
                        }
                        let window_id = crate::chat::record_window::record_window_id(window);
                        voice.update(cx, |store, cx| store.toggle_recording(window_id, cx));
                        cx.emit(DismissEvent);
                    })),
                );
            }
            if can_breakout {
                let voice = self.voice.clone();
                menu = menu.child(
                    action_row(
                        "voice-more-breakout",
                        IconName::Breakout,
                        mezon_i18n::t(
                            &self.locale,
                            if hosted_breakout {
                                "channelVoice.breakout.close"
                            } else {
                                "channelVoice.breakout.title"
                            },
                        ),
                        if hosted_breakout {
                            gpui::rgb(ACCENT_BLUE).into()
                        } else {
                            text_color.into()
                        },
                    )
                    .on_click(cx.listener(move |_, _, window, cx| {
                        crate::chat::voice_breakout::BreakoutRoomsModal::show(
                            voice.clone(),
                            window,
                            cx,
                        );
                        cx.emit(DismissEvent);
                    })),
                );
            }
        }
        if self.show_comment_toggle && connected {
            let voice = self.voice.clone();
            menu = menu.child(divider()).child(
                action_row(
                    "voice-more-comments",
                    if comments_hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    },
                    mezon_i18n::t(
                        &self.locale,
                        if comments_hidden {
                            "channelVoice.comment.show"
                        } else {
                            "channelVoice.comment.hide"
                        },
                    ),
                    text_color.into(),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    voice.update(cx, |store, cx| store.toggle_live_comments_hidden(cx));
                    cx.emit(DismissEvent);
                })),
            );
        }
        menu.child(divider()).child(
            action_row(
                "voice-more-settings",
                IconName::Settings,
                mezon_i18n::t(&self.locale, "common.settings"),
                text_color.into(),
            )
            .on_click(cx.listener(|_, _, window, cx| {
                cx.emit(DismissEvent);
                window.defer(cx, |window, cx| {
                    crate::chat::call_settings_modal::CallSettingsModal::show(window, cx);
                });
            })),
        )
    }
}

fn darken(color: impl Into<Hsla>, amount: f32) -> Hsla {
    let mut hsla = color.into();
    hsla.l = (hsla.l - amount).max(0.0);
    hsla
}

fn with_alpha(color: impl Into<Hsla>, alpha: f32) -> Hsla {
    let mut hsla = color.into();
    hsla.a = alpha;
    hsla
}

const DEVICE_RADIO_BLUE: u32 = 0x3b82f6;

#[allow(clippy::too_many_arguments)]
fn device_control(
    button: AnyElement,
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    store: &VoiceStore,
    menu_kind: DeviceMenuKind,
    in_fullscreen: bool,
    viewport_size: gpui::Size<Pixels>,
    cx: &App,
) -> AnyElement {
    let is_vtbg_open = should_render_camera_vtbg_flyout(menu_kind, in_fullscreen, store);
    let is_open = store.device_menu() == Some(menu_kind) || is_vtbg_open;
    let arrow_id = match menu_kind {
        DeviceMenuKind::Microphone => "voice-mic-devices-btn",
        DeviceMenuKind::Camera => "voice-camera-devices-btn",
        DeviceMenuKind::ScreenShare => "voice-screen-mode-btn",
        DeviceMenuKind::VirtualBackground => "voice-vtbg-devices-btn",
    };
    let arrow_hover = theme.bg_hover;
    let trigger_bounds = TriggerBounds::new();
    let arrow = {
        let voice = voice.clone();
        div()
            .id(arrow_id)
            .debug_selector(move || arrow_id.into())
            .absolute()
            .bottom(px(0.))
            .left(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded_full()
            .border_2()
            .border_color(theme.bg_tertiary)
            .bg(theme.bg_secondary)
            .cursor_pointer()
            .hover(move |s| s.bg(arrow_hover))
            .when(is_open, |el| el.child(trigger_bounds.tracker()))
            .child(
                Icon::new(if is_open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size(px(10.))
                .text_color(theme.text_primary),
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                voice.update(cx, |store, cx| {
                    if is_vtbg_open {
                        store.close_device_menu(cx);
                    } else {
                        store.toggle_device_menu(menu_kind, cx);
                    }
                });
            })
    };
    let flyout = if is_vtbg_open {
        Some(virtual_background_flyout(
            theme,
            locale,
            voice,
            store,
            VtbgFlyoutPlacement::AboveControlBar,
            viewport_size,
            trigger_bounds,
        ))
    } else if is_open {
        Some(device_flyout(
            theme,
            locale,
            voice,
            settings,
            store,
            menu_kind,
            trigger_bounds,
            cx,
        ))
    } else {
        None
    };
    let permission_device = match menu_kind {
        DeviceMenuKind::Microphone => Some(MediaDevice::Microphone),
        DeviceMenuKind::Camera => Some(MediaDevice::Camera),
        DeviceMenuKind::ScreenShare | DeviceMenuKind::VirtualBackground => None,
    };
    div()
        .relative()
        .child(button)
        .child(arrow)
        .children(control_bar_permission_badge(theme, permission_device, cx))
        .children(flyout)
        .into_any_element()
}

fn control_bar_permission_badge(
    theme: &Theme,
    device: Option<MediaDevice>,
    cx: &App,
) -> Option<gpui::Div> {
    device
        .filter(|device| media_access_missing(*device, cx))
        .map(|_| {
            media_permission_badge(theme, px(18.), theme.bg_tertiary)
                .top(px(-4.))
                .right(px(-4.))
        })
}

fn media_button_tooltip(
    device: MediaDevice,
    toggle_key: &'static str,
    locale: &str,
    cx: &App,
) -> &'static str {
    if media_access_missing(device, cx) {
        media_access_needed_label(device, locale)
    } else {
        mezon_i18n::t(locale, toggle_key)
    }
}

#[allow(clippy::too_many_arguments)]
fn device_flyout(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    settings: &Entity<Settings>,
    store: &VoiceStore,
    menu_kind: DeviceMenuKind,
    trigger_bounds: TriggerBounds,
    cx: &App,
) -> AnyElement {
    if menu_kind == DeviceMenuKind::ScreenShare {
        return screen_mode_flyout(theme, locale, voice, store, trigger_bounds);
    }
    let kinds: &[DeviceKind] = match menu_kind {
        DeviceMenuKind::Microphone => &[DeviceKind::AudioInput, DeviceKind::AudioOutput],
        DeviceMenuKind::Camera => &[DeviceKind::VideoInput],
        DeviceMenuKind::ScreenShare | DeviceMenuKind::VirtualBackground => &[],
    };
    let settings = settings.read(cx);
    let input_id = settings.input_device_id.clone();
    let output_id = settings.output_device_id.clone();
    let camera_id = settings.camera_device_id.clone();
    let active_for = |kind: DeviceKind| match kind {
        DeviceKind::AudioInput => input_id.clone(),
        DeviceKind::AudioOutput => output_id.clone(),
        DeviceKind::VideoInput => camera_id.clone(),
    };
    let submenu = store.device_submenu();

    let rows = kinds.iter().map(|&kind| {
        let entries = device_entries(kind, store, locale, cx);
        let active_id = active_for(kind);
        let active_name = active_device_name(&entries, &active_id);
        device_row(
            theme,
            locale,
            voice,
            kind,
            active_name,
            submenu == Some(kind),
        )
    });

    let vtbg_shortcut =
        (menu_kind == DeviceMenuKind::Camera && can_open_vtbg_flyout(store)).then(|| {
            let voice = voice.clone();
            let hover_bg = theme.bg_hover;
            div()
                .id("camera-flyout-vtbg-btn")
                .debug_selector(|| "camera-flyout-vtbg-btn".into())
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .rounded(px(6.))
                .bg(theme.bg_secondary)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    voice.update(cx, |store, cx| {
                        store.toggle_device_menu(DeviceMenuKind::VirtualBackground, cx);
                    });
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Sparkles)
                                .size(px(14.))
                                .text_color(theme.text_primary),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.text_primary)
                                .child("Backgrounds & Beauty..."),
                        ),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(12.))
                        .text_color(theme.text_secondary),
                )
        });

    let rows_panel = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .w(px(280.))
        .p_2()
        .rounded_md()
        .bg(theme.tokens.bg_theme_contexify)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .children(rows)
        .children(vtbg_shortcut);

    let list_panel = submenu.filter(|kind| kinds.contains(kind)).map(|kind| {
        let entries = device_entries(kind, store, locale, cx);
        let active_id = active_for(kind);
        device_list_panel(theme, voice, kind, entries, active_id)
    });

    deferred(
        div()
            .id("voice-device-flyout")
            .absolute()
            .bottom(px(56.))
            .left(px(-6.))
            .flex()
            .flex_row()
            .items_end()
            .gap_2()
            .occlude()
            .on_hover({
                let voice = voice.clone();
                move |hovered, _, cx| {
                    if !*hovered {
                        voice.update(cx, |store, cx| store.set_device_submenu(None, cx));
                    }
                }
            })
            .on_mouse_down_out({
                let voice = voice.clone();
                trigger_bounds.dismiss_outside(move |_: &MouseDownEvent, _, cx: &mut App| {
                    voice.update(cx, |store, cx| store.close_device_menu(cx));
                })
            })
            .child(rows_panel)
            .children(list_panel),
    )
    .into_any_element()
}

fn screen_mode_flyout(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    store: &VoiceStore,
    trigger_bounds: TriggerBounds,
) -> AnyElement {
    let active = store.screen_share_mode();
    let rows = [
        (
            ScreenShareMode::Text,
            "voice-screen-mode-text",
            "screenShare.modeText",
            "screenShare.modeTextDescription",
        ),
        (
            ScreenShareMode::Video,
            "voice-screen-mode-video",
            "screenShare.modeVideo",
            "screenShare.modeVideoDescription",
        ),
    ]
    .into_iter()
    .map(|(mode, row_id, title_key, description_key)| {
        screen_mode_row(
            theme,
            voice,
            mode,
            mode == active,
            row_id,
            mezon_i18n::t(locale, title_key),
            mezon_i18n::t(locale, description_key),
        )
    });

    deferred(
        div()
            .id("voice-screen-mode-flyout")
            .absolute()
            .bottom(px(56.))
            .left(px(-6.))
            .occlude()
            .on_mouse_down_out({
                let voice = voice.clone();
                trigger_bounds.dismiss_outside(move |_: &MouseDownEvent, _, cx: &mut App| {
                    voice.update(cx, |store, cx| store.close_device_menu(cx));
                })
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w(px(260.))
                    .p_2()
                    .rounded_md()
                    .bg(theme.tokens.bg_theme_contexify)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .children(rows),
            ),
    )
    .into_any_element()
}

fn screen_mode_row(
    theme: &Theme,
    voice: &Entity<VoiceStore>,
    mode: ScreenShareMode,
    selected: bool,
    row_id: &'static str,
    title: &'static str,
    description: &'static str,
) -> AnyElement {
    let voice = voice.clone();
    let hover_bg = theme.bg_hover;
    let base_bg = if selected {
        theme.bg_hover
    } else {
        theme.bg_secondary
    };
    let accent: Hsla = gpui::rgb(ACCENT_BLUE).into();
    let muted: Hsla = theme.text_muted.into();
    let radio = div()
        .mt(px(3.))
        .flex_none()
        .size(px(16.))
        .rounded_full()
        .border_2()
        .border_color(if selected { accent } else { muted })
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |radio| {
            radio.child(div().size(px(8.)).rounded_full().bg(accent))
        });
    div()
        .id(row_id)
        .flex()
        .flex_row()
        .items_start()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .bg(base_bg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(radio)
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(2.))
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(description),
                ),
        )
        .on_click(move |_, _, cx| {
            voice.update(cx, |store, cx| store.set_screen_share_mode(mode, cx));
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn virtual_background_flyout(
    theme: &Theme,
    _locale: &str,
    voice: &Entity<VoiceStore>,
    store: &VoiceStore,
    placement: VtbgFlyoutPlacement,
    viewport_size: gpui::Size<Pixels>,
    trigger_bounds: TriggerBounds,
) -> AnyElement {
    let current_mode = store.virtual_background().clone();
    let current_beauty = store.beauty().clone();
    let active_filter = current_beauty.effective_filter();
    let accent: Hsla = gpui::rgb(ACCENT_BLUE).into();
    let muted: Hsla = theme.text_muted.into();
    let hover_bg = theme.bg_hover;

    let beauty_pills = mezon_voice::BeautyPresetMode::ALL
        .into_iter()
        .map(|preset| {
            let selected = current_beauty.preset == preset;
            let voice = voice.clone();
            let (pill_bg, pill_border, pill_text): (Hsla, Hsla, Hsla) = if selected {
                (with_alpha(accent, 0.18), accent, accent)
            } else {
                (
                    theme.bg_secondary.into(),
                    theme.border.into(),
                    theme.text_secondary.into(),
                )
            };
            div()
                .id(SharedString::from(format!("beauty-preset-{preset:?}")))
                .px_2()
                .py(px(4.))
                .rounded(px(6.))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    voice.update(cx, |store, cx| {
                        store.set_beauty_preset(preset, cx);
                    });
                })
                .child(
                    div()
                        .text_xs()
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(pill_text)
                        .child(preset.label()),
                )
                .into_any_element()
        });

    let intensity_row = current_beauty.is_active().then(|| {
        let levels: [(f32, &'static str); 4] =
            [(0.50, "50%"), (0.75, "75%"), (1.00, "100%"), (1.25, "125%")];
        let chips = levels.into_iter().map(|(val, label)| {
            let selected = (current_beauty.intensity - val).abs() < 0.08;
            let voice = voice.clone();
            let (chip_bg, chip_border, chip_text): (Hsla, Hsla, Hsla) = if selected {
                (with_alpha(accent, 0.18), accent, accent)
            } else {
                (
                    theme.bg_secondary.into(),
                    theme.border.into(),
                    theme.text_secondary.into(),
                )
            };
            div()
                .id(SharedString::from(format!("beauty-intensity-{label}")))
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .py(px(3.))
                .rounded(px(5.))
                .bg(chip_bg)
                .border_1()
                .border_color(chip_border)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    voice.update(cx, |store, cx| {
                        store.set_beauty_intensity(val, cx);
                    });
                })
                .child(
                    div()
                        .text_xs()
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(chip_text)
                        .child(label),
                )
        });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_1()
            .pt_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child("Strength"),
            )
            .child(div().flex().flex_1().flex_row().gap_1().children(chips))
    });

    let filter_pills = mezon_voice::BeautyFilterMode::ALL
        .into_iter()
        .map(|filter| {
            let selected = active_filter == filter;
            let voice = voice.clone();
            let (pill_bg, pill_border, pill_text): (Hsla, Hsla, Hsla) = if selected {
                (with_alpha(accent, 0.18), accent, accent)
            } else {
                (
                    theme.bg_secondary.into(),
                    theme.border.into(),
                    theme.text_secondary.into(),
                )
            };
            div()
                .id(SharedString::from(format!("beauty-filter-{filter:?}")))
                .px_2()
                .py(px(3.))
                .rounded(px(6.))
                .bg(pill_bg)
                .border_1()
                .border_color(pill_border)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    voice.update(cx, |store, cx| {
                        store.set_beauty_filter(filter, cx);
                    });
                })
                .child(
                    div()
                        .text_xs()
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(pill_text)
                        .child(filter.label()),
                )
                .into_any_element()
        });

    let make_radio = |selected: bool| {
        div()
            .flex_none()
            .size(px(16.))
            .rounded_full()
            .border_2()
            .border_color(if selected { accent } else { muted })
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |radio| {
                radio.child(div().size(px(8.)).rounded_full().bg(accent))
            })
    };

    let options = [
        (mezon_voice::VirtualBackgroundMode::None, "None", None),
        (mezon_voice::VirtualBackgroundMode::Blur, "Blur", None),
        (
            mezon_voice::VirtualBackgroundMode::Bg1,
            "Office 1",
            Some(crate::util::assets::VTBG_BG1),
        ),
        (
            mezon_voice::VirtualBackgroundMode::Bg2,
            "Office 2",
            Some(crate::util::assets::VTBG_BG2),
        ),
        (
            mezon_voice::VirtualBackgroundMode::Bg3,
            "Cafe",
            Some(crate::util::assets::VTBG_BG3),
        ),
        (
            mezon_voice::VirtualBackgroundMode::Bg4,
            "Studio",
            Some(crate::util::assets::VTBG_BG4),
        ),
        (
            mezon_voice::VirtualBackgroundMode::Bg5,
            "Living Room",
            Some(crate::util::assets::VTBG_BG5),
        ),
    ];

    let builtin_rows = options.into_iter().map(|(mode, label, img_path)| {
        let selected = mode == current_mode;
        let voice = voice.clone();
        let base_bg = if selected {
            theme.bg_hover
        } else {
            theme.bg_secondary
        };

        let preview = if let Some(path) = img_path {
            div()
                .w(px(48.))
                .h(px(28.))
                .rounded(px(4.))
                .overflow_hidden()
                .flex_none()
                .border_1()
                .border_color(if selected {
                    accent
                } else {
                    theme.border.into()
                })
                .child(img(path).size_full().object_fit(ObjectFit::Cover))
                .into_any_element()
        } else {
            div()
                .w(px(48.))
                .h(px(28.))
                .rounded(px(4.))
                .flex_none()
                .bg(theme.bg_tertiary)
                .border_1()
                .border_color(if selected {
                    accent
                } else {
                    theme.border.into()
                })
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(if mode.is_blur() {
                        IconName::Sparkles
                    } else {
                        IconName::VideoOff
                    })
                    .size(px(14.))
                    .text_color(if selected {
                        accent
                    } else {
                        theme.text_secondary.into()
                    }),
                )
                .into_any_element()
        };

        let mode_for_click = mode.clone();
        div()
            .id(SharedString::from(format!("vtbg-{:?}", mode)))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .bg(base_bg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                let mode = mode_for_click.clone();
                voice.update(cx, |store, cx| {
                    store.set_virtual_background(mode, cx);
                });
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(preview)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if selected {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .child(label),
                    ),
            )
            .child(make_radio(selected))
            .into_any_element()
    });

    let custom_rows = store
        .custom_virtual_backgrounds()
        .iter()
        .cloned()
        .map(|bg| {
            let selected = current_mode.custom_path() == Some(bg.path.as_path());
            let voice_select = voice.clone();
            let voice_remove = voice.clone();
            let base_bg = if selected {
                theme.bg_hover
            } else {
                theme.bg_secondary
            };
            let bg_id = bg.id.clone();
            let bg_path = bg.path.clone();
            let bg_name = bg.name.clone();
            let remove_hover = theme.bg_tertiary;
            let danger_text = theme.danger_text;

            let preview = div()
                .w(px(48.))
                .h(px(28.))
                .rounded(px(4.))
                .overflow_hidden()
                .flex_none()
                .border_1()
                .border_color(if selected {
                    accent
                } else {
                    theme.border.into()
                })
                .child(img(bg.path).size_full().object_fit(ObjectFit::Cover));

            let remove_btn = div()
                .id(SharedString::from(format!("vtbg-remove-{bg_id}")))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(move |s| s.bg(remove_hover))
                .tooltip(Tooltip::text("Remove"))
                .child(
                    Icon::new(IconName::Trash)
                        .size(px(13.))
                        .text_color(danger_text),
                )
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let id = bg_id.clone();
                    voice_remove.update(cx, |store, cx| {
                        store.remove_custom_virtual_background(&id, cx);
                    });
                });

            div()
                .id(SharedString::from(format!("vtbg-custom-{}", bg.id)))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .bg(base_bg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    let mode = mezon_voice::VirtualBackgroundMode::Custom(bg_path.clone());
                    voice_select.update(cx, |store, cx| {
                        store.set_virtual_background(mode, cx);
                    });
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .child(preview)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if selected {
                                    theme.text_primary
                                } else {
                                    theme.text_secondary
                                })
                                .child(bg_name),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .flex_none()
                        .child(remove_btn)
                        .child(make_radio(selected)),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    let upload_btn = {
        let voice = voice.clone();
        div()
            .id("voice-vtbg-upload-btn")
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .px_3()
            .py(px(7.))
            .rounded(px(6.))
            .bg(theme.bg_secondary)
            .border_1()
            .border_color(theme.border)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Choose background image".into()),
                });
                let voice = voice.clone();
                cx.spawn(async move |cx| {
                    let paths = crate::util::file_dialog::resolve(rx, cx).await;
                    let Some(path) = paths.and_then(|paths| paths.into_iter().next()) else {
                        return;
                    };
                    let imported = cx
                        .background_executor()
                        .spawn(async move { VoiceStore::import_custom_virtual_background(&path) })
                        .await;
                    cx.update(|cx| match imported {
                        Ok(bg) => {
                            voice.update(cx, |store, cx| {
                                store.add_custom_virtual_background(bg, cx);
                            });
                        }
                        Err(err) => {
                            tracing::warn!("custom virtual background upload failed: {err}");
                            if let Some(shell) = Shell::try_global(cx) {
                                shell.update(cx, |shell, cx| shell.error(err, cx));
                            }
                        }
                    });
                })
                .detach();
            })
            .child(
                Icon::new(IconName::UploadImageIcon)
                    .size(px(14.))
                    .text_color(theme.text_primary),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child("Upload Background"),
            )
    };

    let flyout_w = vtbg_flyout_width(f32::from(viewport_size.width));
    let list_max_h = vtbg_flyout_list_max_height(f32::from(viewport_size.height), placement);

    let flyout_card = div()
        .id("voice-vtbg-flyout")
        .debug_selector(|| "voice-vtbg-flyout".into())
        .occlude()
        .on_mouse_down_out({
            let voice = voice.clone();
            trigger_bounds.dismiss_outside(move |_: &MouseDownEvent, _, cx: &mut App| {
                voice.update(cx, |store, cx| store.close_device_menu(cx));
            })
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w(px(flyout_w))
                .p_2()
                .rounded_md()
                .bg(theme.tokens.bg_theme_contexify)
                .border_1()
                .border_color(theme.border)
                .shadow_lg()
                .child(
                    div()
                        .id("voice-vtbg-list")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(list_max_h))
                        .overflow_y_scroll()
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text_secondary)
                                .child("STUDIO BEAUTY"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_1p5()
                                .px_1()
                                .children(beauty_pills),
                        )
                        .children(intensity_row)
                        .child(div().h(px(1.)).my_1().bg(theme.border))
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text_secondary)
                                .child("COLOR FILTER"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_1()
                                .px_1()
                                .children(filter_pills),
                        )
                        .child(div().h(px(1.)).my_1().bg(theme.border))
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text_secondary)
                                .child("VIRTUAL BACKGROUND"),
                        )
                        .children(builtin_rows)
                        .children(custom_rows),
                )
                .child(div().h(px(1.)).my_1().bg(theme.border))
                .child(upload_btn),
        );

    let (anchor_box, corner) = match placement {
        VtbgFlyoutPlacement::BelowHeader => {
            (div().absolute().top(px(36.)).right_0(), Anchor::TopRight)
        }
        VtbgFlyoutPlacement::AboveControlBar => (
            div().absolute().bottom(px(56.)).left(px(-6.)),
            Anchor::BottomLeft,
        ),
    };

    anchor_box
        .child(deferred(
            anchored()
                .anchor(corner)
                .snap_to_window_with_margin(px(VTBG_FLYOUT_VIEWPORT_MARGIN))
                .child(flyout_card),
        ))
        .into_any_element()
}

fn device_row(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    kind: DeviceKind,
    active_name: String,
    expanded: bool,
) -> AnyElement {
    let label = device_kind_label(kind, locale);
    let row_id = match kind {
        DeviceKind::AudioInput => "voice-device-row-input",
        DeviceKind::AudioOutput => "voice-device-row-output",
        DeviceKind::VideoInput => "voice-device-row-camera",
    };
    let base_bg = if expanded {
        theme.bg_hover
    } else {
        theme.bg_secondary
    };
    let hover_bg = theme.bg_hover;
    let voice = voice.clone();
    div()
        .id(row_id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .bg(base_bg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.))
                .child(div().text_sm().text_color(theme.text_primary).child(label))
                .child(
                    div()
                        .mt(px(2.))
                        .text_xs()
                        .truncate()
                        .text_color(theme.text_muted)
                        .child(active_name),
                ),
        )
        .child(
            Icon::new(IconName::ChevronRight)
                .size(px(16.))
                .selected(false),
        )
        .on_hover(move |hovered, _, cx| {
            if *hovered {
                voice.update(cx, |store, cx| store.set_device_submenu(Some(kind), cx));
            }
        })
        .into_any_element()
}

fn device_list_panel(
    theme: &Theme,
    voice: &Entity<VoiceStore>,
    kind: DeviceKind,
    entries: Vec<(Option<String>, String)>,
    active_id: Option<String>,
) -> AnyElement {
    let voice = voice.clone();
    let hover_bg = theme.bg_hover;
    let text_color = theme.text_primary;
    let effective_active = selected_device_id(&entries, active_id.as_deref());
    div()
        .id(SharedString::from(format!(
            "voice-device-list-{}",
            kind_slug(kind)
        )))
        .flex()
        .flex_col()
        .gap(px(2.))
        .min_w(px(280.))
        .max_h(px(320.))
        .overflow_y_scroll()
        .p_1()
        .rounded_md()
        .bg(theme.bg_secondary)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .children(entries.into_iter().map(move |(id, name)| {
            let selected = id == effective_active;
            let row_id = SharedString::from(format!(
                "dev-{}-{}",
                kind_slug(kind),
                id.as_deref().unwrap_or("default")
            ));
            let voice = voice.clone();
            device_option_row(
                row_id,
                name,
                device_radio(theme.tokens.text_secondary, selected),
                text_color,
                hover_bg,
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                match kind {
                    DeviceKind::AudioOutput => mezon_store::set_output_device(id, cx),
                    DeviceKind::AudioInput => {
                        voice.update(cx, |store, cx| store.set_input_device(id, cx))
                    }
                    DeviceKind::VideoInput => {
                        voice.update(cx, |store, cx| store.set_camera_device(id, cx))
                    }
                }
            })
        }))
        .into_any_element()
}

pub(crate) fn selected_device_id(
    entries: &[(Option<String>, String)],
    active_id: Option<&str>,
) -> Option<String> {
    entries
        .iter()
        .find(|(id, _)| id.as_deref() == active_id)
        .and_then(|(id, _)| id.clone())
}

pub(crate) fn device_option_row(
    id: SharedString,
    name: String,
    radio: AnyElement,
    text_color: impl Into<Hsla>,
    hover_bg: impl Into<Hsla>,
) -> Stateful<Div> {
    let hover_bg = hover_bg.into();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .px_3()
        .py_2()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_sm()
                .text_color(text_color.into())
                .child(name),
        )
        .child(radio)
}

pub(crate) fn device_radio(ring: impl Into<Hsla>, selected: bool) -> AnyElement {
    if selected {
        div()
            .flex_shrink_0()
            .size(px(16.))
            .rounded_full()
            .bg(gpui::rgb(DEVICE_RADIO_BLUE))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded_full().bg(gpui::rgb(0xffffff)))
            .into_any_element()
    } else {
        div()
            .flex_shrink_0()
            .size(px(16.))
            .rounded_full()
            .border_2()
            .border_color(ring.into())
            .into_any_element()
    }
}

fn device_entries(
    kind: DeviceKind,
    store: &VoiceStore,
    locale: &str,
    cx: &App,
) -> Vec<(Option<String>, String)> {
    match kind {
        DeviceKind::AudioInput | DeviceKind::AudioOutput => audio_device_entries(kind, locale, cx),
        DeviceKind::VideoInput => {
            let mut entries = vec![(None, system_default_label(locale))];
            for device in store.camera_devices() {
                entries.push((Some(device.id.clone()), device.name.clone()));
            }
            entries
        }
    }
}

pub(crate) fn audio_device_entries(
    kind: DeviceKind,
    locale: &str,
    cx: &App,
) -> Vec<(Option<String>, String)> {
    let mut entries = Vec::new();
    if let Some(audio) = AudioStore::try_global(cx) {
        let audio = audio.read(cx);
        let (devices, default_name) = if matches!(kind, DeviceKind::AudioInput) {
            (&audio.input_devices, &audio.default_input_name)
        } else {
            (&audio.output_devices, &audio.default_output_name)
        };
        let default_label = match default_name {
            Some(name) => format!("Default - {name}"),
            None => system_default_label(locale),
        };
        entries.push((None, default_label));
        for device in devices {
            entries.push((Some(device.id.clone()), device.name.clone()));
        }
    } else {
        entries.push((None, system_default_label(locale)));
    }
    entries
}

fn system_default_label(locale: &str) -> String {
    mezon_i18n::t(locale, "channelVoice.device.systemDefault").to_string()
}

fn device_kind_label(kind: DeviceKind, locale: &str) -> String {
    let key = match kind {
        DeviceKind::AudioInput => "channelVoice.device.inputDevice",
        DeviceKind::AudioOutput => "channelVoice.device.outputDevice",
        DeviceKind::VideoInput => "channelVoice.device.camera",
    };
    mezon_i18n::t(locale, key).to_string()
}

pub(crate) fn active_device_name(
    entries: &[(Option<String>, String)],
    active_id: &Option<String>,
) -> String {
    entries
        .iter()
        .find(|(id, _)| id == active_id)
        .or_else(|| entries.first())
        .map(|(_, name)| name.clone())
        .unwrap_or_default()
}

fn kind_slug(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::AudioInput => "input",
        DeviceKind::AudioOutput => "output",
        DeviceKind::VideoInput => "camera",
    }
}

#[cfg(test)]
mod carousel_tests {
    use super::{
        CAROUSEL_MIN_TILE_WIDTH, carousel_content_width, carousel_overflows, carousel_tile_width,
        carousel_visible_range,
    };

    #[test]
    fn uses_fixed_min_tile_width_like_react() {
        let tile_w = carousel_tile_width(89.);
        assert!(tile_w >= CAROUSEL_MIN_TILE_WIDTH);
        assert!(tile_w > carousel_tile_width(50.));
    }

    #[test]
    fn eleven_participants_overflow_typical_strip_viewport() {
        let tile_w = carousel_tile_width(89.);
        assert!(carousel_overflows(1200., 11, 89., 8.));
        assert!(carousel_content_width(11, tile_w, 8.) > 1200.);
    }

    #[test]
    fn participants_fit_without_scroll_on_wide_viewport() {
        assert!(!carousel_overflows(3000., 11, 89., 8.));
    }

    #[test]
    fn visible_range_windows_large_strip() {
        let tile_step = 148.;
        let (start, end) = carousel_visible_range(100, 600., tile_step, -450.);
        assert!(start < end);
        assert!(end - start < 20);
        assert!(start >= 1);
    }
}

#[cfg(test)]
mod device_menu_tests {
    use super::{active_device_name, selected_device_id};

    fn entries() -> Vec<(Option<String>, String)> {
        vec![
            (None, "System default".to_string()),
            (Some("a".to_string()), "Mic A".to_string()),
            (Some("b".to_string()), "Mic B".to_string()),
        ]
    }

    #[test]
    fn resolves_selected_device_name() {
        assert_eq!(
            active_device_name(&entries(), &Some("b".to_string())),
            "Mic B"
        );
    }

    #[test]
    fn resolves_system_default_when_none() {
        assert_eq!(active_device_name(&entries(), &None), "System default");
    }

    #[test]
    fn falls_back_to_first_when_missing() {
        assert_eq!(
            active_device_name(&entries(), &Some("gone".to_string())),
            "System default"
        );
    }

    #[test]
    fn selects_the_chosen_device() {
        assert_eq!(
            selected_device_id(&entries(), Some("b")),
            Some("b".to_string())
        );
    }

    #[test]
    fn selects_default_when_nothing_was_chosen() {
        assert_eq!(selected_device_id(&entries(), None), None);
    }

    #[test]
    fn selects_default_when_the_chosen_device_is_gone() {
        assert_eq!(selected_device_id(&entries(), Some("gone")), None);
    }
}

fn pip_voice_members<'a>(cx: &'a App, store: &VoiceStore) -> &'a [VoiceMember] {
    let Some((channel_id, clan_id)) = store.connection().connected_channel() else {
        return &[];
    };
    let (Ok(channel_id), Ok(clan_id)) = (channel_id.parse(), clan_id.parse()) else {
        return &[];
    };
    ChannelList::try_global(cx)
        .and_then(|channels| channels.read(cx).channel(clan_id, channel_id))
        .map_or(&[], |channel| channel.voice_members.as_slice())
}

fn pip_participant_identity(
    cx: &App,
    store: &VoiceStore,
    voice_members: &[VoiceMember],
    p: &VoiceParticipant,
) -> (String, String, String) {
    if store.external_meeting().is_some() && !p.is_local {
        return (
            p.metadata_name.clone(),
            guest_avatar_url(cx, &p.metadata_avatar, 320),
            String::new(),
        );
    }
    if let Some((_, clan)) = store.connection().connected_channel()
        && let Ok(clan_id) = clan.parse::<ClanId>()
    {
        return resolve_cell_identity(cx, clan_id, voice_members, p);
    }
    (
        if p.name.is_empty() {
            p.metadata_name.clone()
        } else {
            p.name.clone()
        },
        String::new(),
        String::new(),
    )
}

pub(crate) const PIP_WINDOW_TITLE: &str = "meet.mezon.com";

pub(crate) fn pip_presenter_display(
    cx: &App,
    store: &VoiceStore,
) -> Option<(String, String, String)> {
    let key = store.pip_key()?;
    let p = store
        .participants()
        .iter()
        .find(|p| p.screenshare == Some(key))?;
    Some(pip_participant_identity(
        cx,
        store,
        pip_voice_members(cx, store),
        p,
    ))
}

pub(crate) fn render_pip_presenter_bar(
    theme: &Theme,
    locale: &str,
    cx: &App,
    store: &VoiceStore,
) -> Option<AnyElement> {
    let (name, avatar_url, avatar_raw) = pip_presenter_display(cx, store)?;
    let label = mezon_i18n::t(locale, "channelVoice.pipPresenter").replace("{{name}}", &name);
    let avatar_size = px(28.);
    let mut avatar = Avatar::new().size_px(avatar_size);
    if !avatar_url.is_empty() {
        avatar = avatar.src(avatar_url);
    }
    if !avatar_raw.is_empty() {
        avatar = avatar.fallback_src(avatar_raw);
    }
    Some(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_none()
            .w_full()
            .h(px(36.))
            .px_3()
            .bg(theme.bg_tertiary)
            .border_b_1()
            .border_color(theme.border)
            .child(avatar)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text_primary)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            )
            .into_any_element(),
    )
}

pub(crate) fn build_pip_cards(
    cx: &App,
    store: &VoiceStore,
    visual: &mut VoiceVisualState,
    content_width: Pixels,
) -> Vec<VideoCell> {
    let voice_members = pip_voice_members(cx, store);
    let mut cells = Vec::new();
    for p in store
        .participants()
        .iter()
        .filter(|p| p.screenshare.is_some())
    {
        let (name, avatar, raw) = pip_participant_identity(cx, store, voice_members, p);
        cells.push(VideoCell::screen(p, name, avatar, raw));
    }
    for p in store.participants() {
        let (name, avatar, raw) = pip_participant_identity(cx, store, voice_members, p);
        cells.push(VideoCell::camera(p, name, avatar, raw));
    }
    let target = target_visual_order(&cells, &|id| store.join_rank(id), &|id| {
        store.last_spoke_rank(id)
    });
    let order = stable_visual_order(visual, &target, pip_visible_card_count(content_width));
    let ranks: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(rank, id)| (id.as_str(), rank))
        .collect();
    cells.sort_by_key(|c| ranks.get(c.id.as_str()).copied().unwrap_or(usize::MAX));
    cells
}

fn pip_visible_card_count(content_width: Pixels) -> usize {
    const STRIP_SIDE_PAD: f32 = 16.;
    let strip_width = (f32::from(content_width) - STRIP_SIDE_PAD).max(0.);
    carousel_max_visible_tiles(strip_width, CAROUSEL_MAX_ROW_HEIGHT) + 1
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_pip_pin_layout(
    theme: &Theme,
    locale: &str,
    voice: &Entity<VoiceStore>,
    pinned: String,
    content_width: Pixels,
    content_height: Pixels,
    on_pin: std::rc::Rc<dyn Fn(String, &mut App)>,
    show_members: bool,
    on_toggle_members: std::rc::Rc<dyn Fn(&mut App)>,
    cards: &[VideoCell],
    cx: &App,
) -> AnyElement {
    const PIP_GAP: f32 = 8.;

    let store = voice.read(cx);
    if cards.is_empty() {
        return div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(mezon_i18n::t(locale, "channelVoice.noOneInRoom")),
            )
            .into_any_element();
    }

    let Some(pinned_cell) = cards.iter().find(|c| c.id == pinned) else {
        return div().into_any_element();
    };

    let strip_cells: Vec<&VideoCell> = cards.iter().filter(|c| c.id != pinned).collect();
    let has_strip_cells = !strip_cells.is_empty();
    let show_strip = has_strip_cells && show_members;
    let member_count = cards.iter().filter(|c| !c.is_screen).count();

    const STRIP_GAP: f32 = 8.;
    const STRIP_SIDE_PAD: f32 = 16.;
    let viewport_w = (f32::from(content_width) - STRIP_SIDE_PAD).max(0.);
    let (aside_h, tile_w, strip_overflows) =
        pip_strip_carousel_metrics(viewport_w, strip_cells.len());
    let strip_h = if show_strip { px(aside_h) } else { px(0.) };
    let strip_content_w = carousel_content_width(strip_cells.len(), tile_w, STRIP_GAP);
    let main_h = px((f32::from(content_height)
        - f32::from(strip_h)
        - if show_strip { PIP_GAP } else { 0. })
    .max(aside_h));

    let pinned_card = render_pip_card(
        locale,
        store,
        pinned_cell,
        f32::from(content_width),
        f32::from(main_h),
        on_pin.clone(),
        cx,
    );

    let toggle_pill = has_strip_cells.then(|| {
        member_strip_toggle_pill(
            "pip-member-strip-toggle",
            show_members,
            member_count,
            move |cx| on_toggle_members(cx),
        )
    });
    let pill_row = |pill| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .flex()
            .flex_row()
            .justify_center()
            .child(pill)
    };
    let (strip_pill, pinned_pill) = match toggle_pill {
        Some(pill) if show_strip => (Some(pill_row(pill).top(px(-26.))), None),
        Some(pill) => (None, Some(pill_row(pill).bottom(px(8.)))),
        None => (None, None),
    };

    let strip = show_strip.then(|| {
        let avatar_size = px((aside_h * 0.6).clamp(24., 80.));
        let mut strip_row = div()
            .id("pip-card-strip")
            .flex()
            .flex_row()
            .flex_none()
            .h(px(aside_h))
            .gap(px(STRIP_GAP))
            .w(px(strip_content_w))
            .when(!strip_overflows, |row| row.justify_center());
        for cell in strip_cells {
            strip_row = strip_row.child(render_pip_strip_card(
                locale,
                store,
                cell,
                tile_w,
                aside_h,
                avatar_size,
                on_pin.clone(),
                cx,
            ));
        }
        div()
            .relative()
            .flex()
            .flex_none()
            .w_full()
            .h(strip_h)
            .px_2()
            .child(
                div()
                    .id("pip-card-strip-scroll")
                    .w_full()
                    .h(strip_h)
                    .overflow_x_scroll()
                    .flex()
                    .when(!strip_overflows, |row| row.justify_center())
                    .child(strip_row),
            )
            .children(strip_pill)
    });

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .gap(px(PIP_GAP))
        .child(pinned_card)
        .children(strip)
        .children(pinned_pill)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_pip_strip_card(
    locale: &str,
    store: &VoiceStore,
    cell: &VideoCell,
    width: f32,
    height: f32,
    avatar_size: Pixels,
    on_pin: std::rc::Rc<dyn Fn(String, &mut App)>,
    cx: &App,
) -> AnyElement {
    let decor = cell_decor(cell, cx);
    let inner = pip_tile_inner(store, cell, avatar_size, decor.frame);
    render_pip_card_frame(
        locale, store, cell, width, height, false, decor.pro, false, on_pin, inner, cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_pip_card(
    locale: &str,
    store: &VoiceStore,
    cell: &VideoCell,
    width: f32,
    height: f32,
    on_pin: std::rc::Rc<dyn Fn(String, &mut App)>,
    cx: &App,
) -> AnyElement {
    let decor = cell_decor(cell, cx);
    let avatar = px((height * 0.38).clamp(32.0, 56.0));
    let inner = pip_tile_inner(store, cell, avatar, decor.frame);
    render_pip_card_frame(
        locale, store, cell, width, height, true, decor.pro, true, on_pin, inner, cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_pip_card_frame(
    locale: &str,
    store: &VoiceStore,
    cell: &VideoCell,
    width: f32,
    height: f32,
    expanded: bool,
    pro: bool,
    is_pinned: bool,
    on_pin: std::rc::Rc<dyn Fn(String, &mut App)>,
    inner: AnyElement,
    cx: &App,
) -> AnyElement {
    let border_color = speaking_border_color(cell);
    let group = SharedString::from(format!("pip-card-{}", cell.id));
    let pin_target = cell.id.clone();

    let on_pin_click = on_pin.clone();
    let mut pin_control = div()
        .id(SharedString::from(format!("pip-pin-{}", cell.id)))
        .absolute()
        .top_1()
        .right_1()
        .p_1()
        .rounded_md()
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .cursor_pointer()
        .on_click(move |_, _, cx| on_pin_click(pin_target.clone(), cx))
        .child(
            Icon::new(if is_pinned {
                IconName::Pin
            } else {
                IconName::PinOff
            })
            .size(px(16.))
            .text_color(gpui::rgb(0xffffff)),
        );
    if is_pinned {
        pin_control = pin_control.opacity(1.);
    } else {
        pin_control = pin_control
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.));
    }

    let body = div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(inner);

    div()
        .id(SharedString::from(format!("pip-{}", cell.id)))
        .group(group)
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded_lg()
        .overflow_hidden()
        .bg(gpui::rgb(PARTICIPANT_TILE_BG))
        .border(px(SPEAKING_BORDER_WIDTH))
        .border_color(border_color)
        .child(body)
        .child(pip_tile_metadata(
            locale, cell, "pip-pro", pro, expanded, cx,
        ))
        .children(tile_audience_badge(locale, cell))
        .children(tile_sound_overlay(store, cell))
        .child(pin_control)
        .into_any_element()
}

fn pip_tile_inner(
    store: &VoiceStore,
    cell: &VideoCell,
    avatar_size: Pixels,
    frame: Option<&'static str>,
) -> AnyElement {
    if let Some(key) = cell.key
        && let Some(frame) = store.render_frame(key)
    {
        let fit = if cell.is_screen {
            ObjectFit::Contain
        } else {
            ObjectFit::Cover
        };
        return div()
            .size_full()
            .child(render_voice_frame(frame, fit))
            .into_any_element();
    }

    if cell.is_screen {
        return Icon::new(IconName::ScreenShare)
            .size(px(48.))
            .selected(false)
            .into_any_element();
    }

    let mut avatar = Avatar::new().size_px(avatar_size);
    if !cell.avatar_url.is_empty() {
        avatar = avatar.src(cell.avatar_url.clone());
    }
    if !cell.avatar_raw.is_empty() {
        avatar = avatar.fallback_src(cell.avatar_raw.clone());
    }
    decorated_avatar_shared_cache(avatar, avatar_size, frame)
}

pub(crate) fn render_voice_call_pip_compact_bar(
    theme: &Theme,
    voice: &Entity<VoiceStore>,
    store: &VoiceStore,
) -> AnyElement {
    let mic_enabled = store.mic_enabled();
    let camera_enabled = store.camera_enabled();
    let is_audience = store.is_audience();
    let neutral_bg = theme.bg_secondary;
    let neutral_hover = darken(theme.bg_secondary, 0.1);

    let mic_button = {
        let voice = voice.clone();
        circle_button(
            "pip-mic-btn",
            neutral_bg,
            neutral_hover,
            if mic_enabled {
                IconName::Mic
            } else {
                IconName::MicOff
            },
            theme.text_primary,
        )
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_mic(cx)))
    };

    let camera_button = {
        let voice = voice.clone();
        circle_button(
            "pip-camera-btn",
            neutral_bg,
            neutral_hover,
            if camera_enabled {
                IconName::Video
            } else {
                IconName::VideoOff
            },
            theme.text_primary,
        )
        .on_click(move |_, _, cx| voice.update(cx, |store, cx| store.toggle_camera(cx)))
    };

    let pop_in = {
        circle_button(
            "pip-pop-in-btn",
            neutral_bg,
            neutral_hover,
            IconName::ExternalLink,
            theme.text_secondary,
        )
        .on_click(|_, window, cx| {
            cx.stop_propagation();
            crate::app::voice_call_pip::focus_call_from_pip(window, cx);
        })
    };

    let close = {
        circle_button(
            "pip-bar-close",
            neutral_bg,
            neutral_hover,
            IconName::Close,
            theme.text_primary,
        )
        .on_click(|_, window, cx| {
            cx.stop_propagation();
            window.remove_window();
        })
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .w_full()
        .h(px(48.))
        .px_2()
        .bg(theme.bg_secondary)
        .border_t_1()
        .border_color(theme.border)
        .when(!is_audience, |this| {
            this.child(mic_button).child(camera_button)
        })
        .child(pop_in)
        .child(close)
        .into_any_element()
}

#[cfg(test)]
mod visual_order_tests {
    use super::{
        VideoCell, VoiceParticipant, VoiceVisualState, stable_visual_order, target_visual_order,
    };

    fn device(session_id: &str, is_local: bool, screen: Option<u64>) -> VoiceParticipant {
        VoiceParticipant {
            session_id: session_id.into(),
            identity: "same-account".into(),
            name: "Same user".into(),
            metadata_name: String::new(),
            metadata_avatar: String::new(),
            is_local,
            is_agent: false,
            is_audience: screen.is_none() && !is_local,
            speaking: false,
            muted: true,
            camera: None,
            screenshare: screen,
            quality: mezon_store::NetworkQuality::Unknown,
        }
    }

    fn cells_for(people: &[VoiceParticipant]) -> Vec<VideoCell> {
        let mut cells = Vec::new();
        for p in people {
            cells.push(VideoCell::camera(
                p,
                p.name.clone(),
                String::new(),
                String::new(),
            ));
            if p.screenshare.is_some() {
                cells.push(VideoCell::screen(
                    p,
                    p.name.clone(),
                    String::new(),
                    String::new(),
                ));
            }
        }
        cells
    }

    #[test]
    fn same_account_audience_does_not_destabilize_multiple_screen_shares() {
        let mut people = vec![
            device("local", true, Some(1)),
            device("peer-1", false, Some(2)),
            device("peer-2", false, Some(3)),
        ];
        let mut state = VoiceVisualState::default();
        let rank = |id: &str| match id {
            "local" => 0,
            "peer-1" => 1,
            "peer-2" => 2,
            _ => 3,
        };
        let initial = target_visual_order(&cells_for(&people), &rank, &|_| 0);
        stable_visual_order(&mut state, &initial, 3);
        people.push(device("audience", false, None));
        let mut cells = cells_for(&people);
        let target = target_visual_order(&cells, &rank, &|_| 0);
        assert_eq!(
            target
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            7
        );
        let expected = stable_visual_order(&mut state, &target, 3);
        for _ in 0..20 {
            cells.rotate_left(1);
            let next = target_visual_order(&cells, &rank, &|_| 0);
            assert_eq!(next, target);
            assert_eq!(stable_visual_order(&mut state, &next, 3), expected);
        }
    }

    #[test]
    fn unranked_sessions_have_a_stable_tie_breaker() {
        let mut cells = cells_for(&[
            device("peer-2", false, Some(2)),
            device("peer-1", false, Some(1)),
        ]);
        let expected = target_visual_order(&cells, &|_| usize::MAX, &|_| 0);
        cells.reverse();
        assert_eq!(
            target_visual_order(&cells, &|_| usize::MAX, &|_| 0),
            expected
        );
    }

    #[test]
    fn pip_display_name_truncates_only_beyond_twenty_five_chars() {
        assert_eq!(super::pip_display_name("gia.chuvan"), "gia.chuvan");
        assert_eq!(
            super::pip_display_name("lich.duongthanh"),
            "lich.duongthanh"
        );
        let long = "a".repeat(30);
        let shown = super::pip_display_name(&long);
        assert!(shown.ends_with("..."));
        assert_eq!(shown.chars().count(), 28);
    }

    #[test]
    fn video_cell_parses_numeric_user_id_and_skips_agents_and_guests() {
        let mut human = device("s1", false, None);
        human.identity = "101".into();
        let human_cell = VideoCell::camera(&human, "Alice".into(), String::new(), String::new());
        assert_eq!(human_cell.user_id, Some(mezon_store::UserId(101)));

        let mut agent = device("s2", false, None);
        agent.identity = "101".into();
        agent.is_agent = true;
        let agent_cell = VideoCell::camera(&agent, "Agent".into(), String::new(), String::new());
        assert_eq!(agent_cell.user_id, None);

        let mut guest = device("s3", false, None);
        guest.identity = "guest-abc".into();
        let guest_cell = VideoCell::camera(&guest, "Guest".into(), String::new(), String::new());
        assert_eq!(guest_cell.user_id, None);
    }
}

#[cfg(test)]
mod effects_ui_tests {
    use super::{
        VtbgFlyoutPlacement, voice_header_is_compact, vtbg_flyout_list_max_height,
        vtbg_flyout_width,
    };

    #[test]
    fn vtbg_flyout_dimensions_clamp_for_narrow_and_short_windows() {
        assert_eq!(vtbg_flyout_width(1100.), 316.);
        assert_eq!(vtbg_flyout_width(640.), 316.);
        assert_eq!(vtbg_flyout_width(300.), 284.);
        assert_eq!(vtbg_flyout_width(200.), 184.);

        assert_eq!(
            vtbg_flyout_list_max_height(720., VtbgFlyoutPlacement::BelowHeader),
            460.
        );
        assert_eq!(
            vtbg_flyout_list_max_height(480., VtbgFlyoutPlacement::BelowHeader),
            304.
        );
        assert_eq!(
            vtbg_flyout_list_max_height(720., VtbgFlyoutPlacement::AboveControlBar),
            460.
        );
        assert_eq!(
            vtbg_flyout_list_max_height(480., VtbgFlyoutPlacement::AboveControlBar),
            264.
        );
        assert_eq!(
            vtbg_flyout_list_max_height(200., VtbgFlyoutPlacement::AboveControlBar),
            140.
        );
    }

    #[test]
    fn voice_header_uses_compact_layout_in_narrow_meeting_pane() {
        assert!(!voice_header_is_compact(1100., 0., false));
        assert!(!voice_header_is_compact(1100., 0., true));
        assert!(!voice_header_is_compact(640., 0., false));
        assert!(voice_header_is_compact(640., 0., true));
        assert!(voice_header_is_compact(1100., 400., false));
        assert!(!voice_header_is_compact(640., 500., true));
    }

    #[cfg(debug_assertions)]
    mod visual {
        use std::sync::Arc;

        use gpui::{
            AppContext as _, Context, Entity, Modifiers, MouseButton, Pixels, Point, Render,
            ScrollHandle, Subscription, TestAppContext, VisualTestContext, Window, div, point,
            prelude::*, px, size,
        };
        use mezon_store::{
            AppConfig, AuthState, BadgeService, DeviceMenuKind, Settings, VoiceStore,
        };

        use crate::chat::voice::{
            CallLayoutHost, MEETING_CHAT_PANEL_WIDTH, VoiceVisualState, render_external_meeting,
            render_screen_fullscreen_overlay,
        };
        use crate::theme::ActiveTheme;

        const MEETING_CODE: &str = "MTc2MDQzMjcxOTAwMDAwMDAwMDoxOTc3NTY0MTg3MzY0ODk2NzY4.c2ln";

        struct ExternalMeetingHarness {
            code: String,
            voice: Entity<VoiceStore>,
            settings: Entity<Settings>,
            strip_scroll: ScrollHandle,
            grid_size: gpui::Size<Pixels>,
            pane_width: Pixels,
            show_chat: bool,
            visual: VoiceVisualState,
            _voice_sub: Subscription,
        }

        impl ExternalMeetingHarness {
            fn new(
                voice: Entity<VoiceStore>,
                settings: Entity<Settings>,
                show_chat: bool,
                cx: &mut Context<Self>,
            ) -> Self {
                let voice_sub = cx.observe(&voice, |_, _, cx| cx.notify());
                Self {
                    code: MEETING_CODE.to_string(),
                    voice,
                    settings,
                    strip_scroll: ScrollHandle::new(),
                    grid_size: gpui::Size::default(),
                    pane_width: px(0.),
                    show_chat,
                    visual: VoiceVisualState::default(),
                    _voice_sub: voice_sub,
                }
            }
        }

        impl CallLayoutHost for ExternalMeetingHarness {
            fn record_voice_grid_size(
                &mut self,
                grid_size: gpui::Size<Pixels>,
                cx: &mut Context<Self>,
            ) {
                if self.grid_size != grid_size {
                    self.grid_size = grid_size;
                    cx.notify();
                }
            }

            fn record_voice_pane_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
                if (self.pane_width - width).abs() > px(0.5) {
                    self.pane_width = width;
                    cx.notify();
                }
            }

            fn scroll_voice_grid_page(&mut self, _: f32, _: usize, _: &mut Context<Self>) {}

            fn record_voice_strip_width(&mut self, _: Pixels, _: &mut Context<Self>) {}

            fn toggle_voice_member_strip(&mut self, _: &mut Context<Self>) {}

            fn toggle_voice_chat(&mut self, cx: &mut Context<Self>) {
                self.show_chat = !self.show_chat;
                cx.notify();
            }
        }

        impl Render for ExternalMeetingHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let host = cx.entity();
                let theme = cx.theme().clone();
                let content = render_external_meeting(
                    "en",
                    &self.code,
                    &self.voice,
                    &self.settings,
                    None,
                    None,
                    None,
                    &host,
                    &self.strip_scroll,
                    px(0.),
                    0,
                    self.grid_size,
                    self.pane_width,
                    true,
                    self.show_chat,
                    0,
                    &mut self.visual,
                    window,
                    cx,
                );
                let fullscreen = render_screen_fullscreen_overlay(
                    &theme,
                    "en",
                    &self.voice,
                    &self.settings,
                    self.voice.read(cx),
                    None,
                    window,
                    cx,
                );
                div()
                    .flex()
                    .flex_row()
                    .size_full()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .child(content)
                            .children(fullscreen),
                    )
                    .when(self.show_chat, |row| {
                        row.child(div().flex_none().w(px(MEETING_CHAT_PANEL_WIDTH)).h_full())
                    })
            }
        }

        fn open_meeting_harness_with_host(
            cx: &mut TestAppContext,
            width: f32,
            height: f32,
            show_chat: bool,
            fullscreen_screen: Option<u64>,
        ) -> (
            Entity<VoiceStore>,
            Entity<ExternalMeetingHarness>,
            VisualTestContext,
        ) {
            let (voice, settings) = cx.update(|cx| {
                mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
                AppConfig::init_global(Arc::new(AppConfig::default()), cx);
                let api = Arc::new(mezon_client::AppApi::new(
                    Arc::new(mezon_client::TransportClient::new(String::new())),
                    String::new(),
                ));
                mezon_store::RealtimeDispatch::init(api.clone(), cx);
                mezon_store::ClanMembersStore::init(api.clone(), cx);
                let auth_state = cx.new(|_| {
                    AuthState::Authenticated(mezon_client::Session {
                        user_id: "42".into(),
                        ..Default::default()
                    })
                });
                BadgeService::init(auth_state, cx);
                let voice = VoiceStore::init(api, cx);
                voice.update(cx, |store, cx| {
                    store.simulate_external_meeting(
                        MEETING_CODE.to_string(),
                        true,
                        fullscreen_screen,
                        cx,
                    );
                });
                let settings = cx.new(|_| Settings::default());
                (voice, settings)
            });
            let host_voice = voice.clone();
            let window = cx.open_window(size(px(width), px(height)), |_, cx| {
                ExternalMeetingHarness::new(host_voice, settings, show_chat, cx)
            });
            let harness = window.entity(cx).unwrap();
            let mut visual = VisualTestContext::from_window(window.into(), cx);
            draw(&mut visual);
            (voice, harness, visual)
        }

        fn open_meeting_harness(
            cx: &mut TestAppContext,
            width: f32,
            height: f32,
            show_chat: bool,
            fullscreen_screen: Option<u64>,
        ) -> (Entity<VoiceStore>, VisualTestContext) {
            let (voice, _, visual) =
                open_meeting_harness_with_host(cx, width, height, show_chat, fullscreen_screen);
            (voice, visual)
        }

        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            cx.run_until_parked();
        }

        fn click(cx: &mut VisualTestContext, position: Point<Pixels>) {
            cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
            draw(cx);
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
            draw(cx);
        }

        #[gpui::test]
        fn external_meeting_header_effects_button_toggles_flyout_open_and_closed(
            cx: &mut TestAppContext,
        ) {
            let (voice, mut cx) = open_meeting_harness(cx, 1100., 720., false, None);

            let trigger = cx
                .debug_bounds("voice-header-vtbg-btn")
                .expect("Effects button should render in external meeting header");
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_none());

            // Clicking Effects opens the flyout.
            click(&mut cx, trigger.center());
            assert_eq!(
                voice.read_with(&cx, |store, _| store.device_menu()),
                Some(DeviceMenuKind::VirtualBackground)
            );
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_some());

            // Clicking Effects again closes the flyout instead of bouncing back open.
            click(&mut cx, trigger.center());
            assert_eq!(voice.read_with(&cx, |store, _| store.device_menu()), None);
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_none());

            // Opening again and clicking outside dismisses the flyout.
            click(&mut cx, trigger.center());
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_some());
            click(&mut cx, point(px(24.), px(400.)));
            assert_eq!(voice.read_with(&cx, |store, _| store.device_menu()), None);
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_none());
        }

        #[gpui::test]
        fn external_meeting_fullscreen_opens_vtbg_flyout_from_camera_menu(cx: &mut TestAppContext) {
            let (voice, mut cx) = open_meeting_harness(cx, 1100., 720., false, Some(1));

            // Fullscreen screen share hides the header so it cannot mount a duplicate flyout.
            assert!(cx.debug_bounds("voice-header-vtbg-btn").is_none());

            let camera_arrow = cx
                .debug_bounds("voice-camera-devices-btn")
                .expect("camera device chevron should render in fullscreen control bar");
            click(&mut cx, camera_arrow.center());
            assert_eq!(
                voice.read_with(&cx, |store, _| store.device_menu()),
                Some(DeviceMenuKind::Camera)
            );

            let shortcut = cx
                .debug_bounds("camera-flyout-vtbg-btn")
                .expect("Backgrounds & Beauty shortcut should render in camera flyout");
            click(&mut cx, shortcut.center());
            assert_eq!(
                voice.read_with(&cx, |store, _| store.device_menu()),
                Some(DeviceMenuKind::VirtualBackground)
            );
            assert!(cx.debug_bounds("voice-header-vtbg-btn").is_none());

            let flyout = cx
                .debug_bounds("voice-vtbg-flyout")
                .expect("Effects flyout should open above fullscreen control bar");
            assert!(flyout.left() >= px(0.));
            assert!(flyout.right() <= px(1100.));
            assert!(flyout.top() >= px(0.));
            assert!(flyout.bottom() <= camera_arrow.top());

            // Clicking the camera chevron again closes the fullscreen Effects flyout.
            click(&mut cx, camera_arrow.center());
            assert_eq!(voice.read_with(&cx, |store, _| store.device_menu()), None);
            assert!(cx.debug_bounds("voice-vtbg-flyout").is_none());
        }

        #[gpui::test]
        fn external_meeting_narrow_window_keeps_header_effects_and_flyout_in_bounds(
            cx: &mut TestAppContext,
        ) {
            let (voice, mut cx) = open_meeting_harness(cx, 640., 480., true, None);
            let call_pane_width = px(640. - MEETING_CHAT_PANEL_WIDTH);

            let trigger = cx
                .debug_bounds("voice-header-vtbg-btn")
                .expect("Effects button should stay visible in narrow meeting window");
            assert!(trigger.left() >= px(0.));
            assert!(trigger.right() <= call_pane_width);

            click(&mut cx, trigger.center());
            assert_eq!(
                voice.read_with(&cx, |store, _| store.device_menu()),
                Some(DeviceMenuKind::VirtualBackground)
            );

            let flyout = cx
                .debug_bounds("voice-vtbg-flyout")
                .expect("Effects flyout should render in narrow meeting window");
            assert!(flyout.left() >= px(0.));
            assert!(flyout.right() <= px(640.));
            assert!(flyout.top() >= px(0.));
            assert!(flyout.bottom() <= px(480.));

            click(&mut cx, trigger.center());
            assert_eq!(voice.read_with(&cx, |store, _| store.device_menu()), None);
        }

        #[gpui::test]
        fn in_call_pane_probe_updates_measured_width_across_redraws(cx: &mut TestAppContext) {
            let (_, harness, mut visual) =
                open_meeting_harness_with_host(cx, 720., 480., false, None);
            assert_eq!(harness.read_with(&visual, |h, _| h.pane_width), px(720.));

            visual.update(|_, cx| {
                harness.update(cx, |h, cx| h.toggle_voice_chat(cx));
            });
            draw(&mut visual);
            assert_eq!(
                harness.read_with(&visual, |h, _| h.pane_width),
                px(720. - MEETING_CHAT_PANEL_WIDTH)
            );
            let trigger = visual
                .debug_bounds("voice-header-vtbg-btn")
                .expect("Effects button should render after pane width updates");
            assert!(trigger.right() <= px(720. - MEETING_CHAT_PANEL_WIDTH));
        }
    }
}
