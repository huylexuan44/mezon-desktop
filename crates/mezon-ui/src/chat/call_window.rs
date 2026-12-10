use std::cell::Cell;
use std::pin::pin;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Anchor, App, Bounds, Context, Div, DragMoveEvent, Empty, Entity, EntityId, FontWeight,
    MouseButton, MouseDownEvent, ObjectFit, Pixels, SharedString, Stateful, Subscription, Window,
    anchored, canvas, deferred, div, img, point, prelude::*, px, rgb, rgba,
};
use mezon_store::{
    AccountStore, AudioDeviceInfo, AudioStore, BadgeService, CallPeer, CallPhase, CallStore,
    ChannelId, DirectMessageStore, MediaDevice, MediaFlags, Settings, UserId, VoiceRenderFrame,
};

use crate::app::shell::Shell;
use crate::chat::media_permission_prompt::{
    media_access_missing, media_permission_badge, observe_media_access,
};
use crate::chat::profile_badges::{
    UserDecor, decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_user_decor,
};
use crate::components::primitives::{Avatar, Icon, IconName};
use crate::image_cache::{LruImageCache, shared_avatar_cache, shared_small_avatar_cache};
use crate::router::{Route, Router};
use crate::theme::{ActiveTheme, Theme};

const FRAME_FALLBACK: Duration = Duration::from_millis(200);
const CALL_GREEN: u32 = 0x3ba55d;
const CALL_RED: u32 = 0xda373c;
const TILE_BG: u32 = 0x1e1f22;
const PANEL_HEIGHT_AUDIO: f32 = 200.;
const PANEL_HEIGHT_GRID: f32 = 380.;
const PANEL_HEIGHT_ENLARGED: f32 = 480.;
const PANEL_MIN_HEIGHT_AUDIO: f32 = 156.;
const PANEL_MIN_HEIGHT_VIDEO: f32 = 200.;
const DM_CHAT_MIN_VISIBLE_HEIGHT: f32 = 180.;
const PANEL_CHROME_HEIGHT: f32 = 92.;
const PANEL_RESIZE_HANDLE_HEIGHT: f32 = 12.;
const PANEL_FALLBACK_TOP: f32 = 40.;
const PIP_TILE_WIDTH: f32 = 200.;
const PIP_TILE_HEIGHT: f32 = 112.;
const DEVICE_MENU_ROOT_WIDTH: f32 = 240.;
const DEVICE_MENU_LIST_WIDTH: f32 = 300.;
const DEVICE_MENU_GAP: f32 = 6.;
const DEVICE_MENU_WINDOW_MARGIN: f32 = 8.;
const DEVICE_MENU_LIST_MAX_HEIGHT: f32 = 260.;
const DEVICE_MENU_MIN_BELOW: f32 = 200.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallDeviceKind {
    Input,
    Output,
}

#[derive(Clone)]
struct DragCallPanelResize(EntityId);

impl Render for DragCallPanelResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DeviceMenuPlacement {
    anchor_x: f32,
    anchor_y: f32,
    open_above: bool,
    submenu_left: bool,
    max_list_height: f32,
}

fn default_panel_height(two_tile: bool, enlarged: Option<CallTile>) -> f32 {
    if !two_tile {
        PANEL_HEIGHT_AUDIO
    } else if enlarged.is_some() {
        PANEL_HEIGHT_ENLARGED
    } else {
        PANEL_HEIGHT_GRID
    }
}

fn panel_height_bounds(two_tile: bool, panel_top: f32, viewport_height: f32) -> (f32, f32) {
    let min_h = if two_tile {
        PANEL_MIN_HEIGHT_VIDEO
    } else {
        PANEL_MIN_HEIGHT_AUDIO
    };
    let max_h = (viewport_height - panel_top - DM_CHAT_MIN_VISIBLE_HEIGHT).max(min_h);
    (min_h, max_h)
}

fn resolve_panel_height(
    custom_height: Option<f32>,
    two_tile: bool,
    enlarged: Option<CallTile>,
    panel_top: f32,
    viewport_height: f32,
) -> f32 {
    let (min_h, max_h) = panel_height_bounds(two_tile, panel_top, viewport_height);
    let desired = custom_height.unwrap_or_else(|| default_panel_height(two_tile, enlarged));
    desired.clamp(min_h, max_h)
}

fn compute_device_menu_placement(
    btn_bounds: Bounds<Pixels>,
    viewport: gpui::Size<Pixels>,
) -> DeviceMenuPlacement {
    let vw =
        f32::from(viewport.width).max(DEVICE_MENU_ROOT_WIDTH + 2.0 * DEVICE_MENU_WINDOW_MARGIN);
    let vh = f32::from(viewport.height).max(160.0);

    let (btn_right, btn_top, btn_bottom) = if f32::from(btn_bounds.size.width) > 0.0 {
        (
            f32::from(btn_bounds.right()),
            f32::from(btn_bounds.top()),
            f32::from(btn_bounds.bottom()),
        )
    } else {
        let top = (vh - 52.0) * 0.5;
        ((vw + DEVICE_MENU_ROOT_WIDTH) * 0.5, top, top + 52.0)
    };

    let space_below = (vh - btn_bottom - DEVICE_MENU_GAP - DEVICE_MENU_WINDOW_MARGIN).max(0.0);
    let space_above = (btn_top - DEVICE_MENU_GAP - DEVICE_MENU_WINDOW_MARGIN).max(0.0);
    let open_above = space_below < DEVICE_MENU_MIN_BELOW && space_above > space_below;
    let available_h = if open_above { space_above } else { space_below };
    let viewport_cap = (vh - 2.0 * DEVICE_MENU_WINDOW_MARGIN).max(80.0);
    let max_list_height = available_h.clamp(80.0, DEVICE_MENU_LIST_MAX_HEIGHT.min(viewport_cap));
    let anchor_y = if open_above {
        btn_top - DEVICE_MENU_GAP
    } else {
        btn_bottom + DEVICE_MENU_GAP
    };

    let max_root_left =
        (vw - DEVICE_MENU_ROOT_WIDTH - DEVICE_MENU_WINDOW_MARGIN).max(DEVICE_MENU_WINDOW_MARGIN);
    let root_left =
        (btn_right - DEVICE_MENU_ROOT_WIDTH).clamp(DEVICE_MENU_WINDOW_MARGIN, max_root_left);
    let root_right = root_left + DEVICE_MENU_ROOT_WIDTH;
    let space_right = (vw - root_right - DEVICE_MENU_GAP - DEVICE_MENU_WINDOW_MARGIN).max(0.0);
    let space_left = (root_left - DEVICE_MENU_GAP - DEVICE_MENU_WINDOW_MARGIN).max(0.0);
    let submenu_left = space_right < DEVICE_MENU_LIST_WIDTH && space_left > space_right;
    let anchor_x = if submenu_left { root_right } else { root_left };

    DeviceMenuPlacement {
        anchor_x,
        anchor_y,
        open_above,
        submenu_left,
        max_list_height,
    }
}

fn device_entries(
    devices: &[AudioDeviceInfo],
    default_name: Option<&str>,
    system_default: &str,
) -> Vec<(Option<String>, String)> {
    let default_label = match default_name {
        Some(name) if !name.is_empty() => format!("Default - {name}"),
        _ => system_default.to_string(),
    };
    let mut entries = Vec::with_capacity(devices.len() + 1);
    entries.push((None, default_label));
    for device in devices {
        entries.push((Some(device.id.clone()), device.name.clone()));
    }
    entries
}

fn effective_device_id(
    entries: &[(Option<String>, String)],
    selected: Option<&str>,
) -> Option<String> {
    selected.and_then(|target| {
        entries
            .iter()
            .find(|(id, _)| id.as_deref() == Some(target))
            .and_then(|(id, _)| id.clone())
    })
}

fn active_device_label(entries: &[(Option<String>, String)], effective_id: Option<&str>) -> String {
    entries
        .iter()
        .find(|(id, _)| id.as_deref() == effective_id)
        .or_else(|| entries.first())
        .map(|(_, name)| name.clone())
        .unwrap_or_default()
}

fn pip_dimensions(stage_height: f32) -> (f32, f32) {
    let height = (stage_height * 0.34).clamp(60.0, PIP_TILE_HEIGHT);
    let width = (height * (PIP_TILE_WIDTH / PIP_TILE_HEIGHT)).round();
    (width, height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallTile {
    Remote,
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileLayout {
    Grid,
    Main,
    Pip,
}

fn tile_layout(enlarged: Option<CallTile>, tile: CallTile) -> TileLayout {
    match enlarged {
        None => TileLayout::Grid,
        Some(active) if active == tile => TileLayout::Main,
        Some(_) => TileLayout::Pip,
    }
}

fn toggle_enlarged(current: Option<CallTile>, clicked: CallTile) -> Option<CallTile> {
    if current == Some(clicked) {
        None
    } else {
        Some(clicked)
    }
}

fn two_tile_layout(store: &CallStore) -> bool {
    store.local_flags().cam_on || store.remote_flags().cam_on
}

pub fn call_panel_active_for_dm(channel_id: i64, cx: &App) -> bool {
    let store = CallStore::global(cx).read(cx);
    !matches!(store.phase(), CallPhase::Idle)
        && store
            .peer()
            .is_some_and(|peer| peer.channel_id == channel_id)
}

fn viewing_call_dm(peer_channel: i64, cx: &App) -> bool {
    matches!(
        Router::global(cx).read(cx).route(),
        Route::DirectMessage { direct_id, .. } if direct_id.get() == peer_channel
    )
}

fn dm_message_type(channel_id: i64, cx: &App) -> String {
    DirectMessageStore::global(cx)
        .read(cx)
        .find(ChannelId(channel_id))
        .map(|dm| dm.kind.channel_type().to_string())
        .unwrap_or_else(|| "3".into())
}

fn current_user_id(cx: &App) -> Option<UserId> {
    if let Some(account_store) = AccountStore::try_global(cx)
        && let Some(account) = account_store.read(cx).account.as_ref()
        && account.user_id > 0
    {
        return Some(UserId(account.user_id));
    }
    BadgeService::try_global(cx).and_then(|badge| badge.read(cx).current_user_id(cx))
}

pub struct CallOverlay {
    call: Entity<CallStore>,
    peer_user_id: Option<UserId>,
    avatar_image_cache: Entity<LruImageCache>,
    _decor_subs: Vec<Subscription>,
}

impl CallOverlay {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let call = CallStore::global(cx);
        let incoming_peer = |store: &CallStore| {
            matches!(store.phase(), CallPhase::Incoming)
                .then(|| store.peer().map(|peer| UserId(peer.user_id)))
                .flatten()
        };
        let peer_user_id = incoming_peer(call.read(cx));
        cx.observe(&call, move |this, call, cx| {
            this.peer_user_id = incoming_peer(call.read(cx));
            if call.update(cx, |store, _| store.take_mic_unavailable()) {
                let locale = Settings::try_global(cx)
                    .map(|s| s.read(cx).language.clone())
                    .unwrap_or_else(|| "en".to_string());
                let msg = mezon_i18n::t(&locale, "channelVoice.mediaPermission.micUnavailable")
                    .to_string();
                Shell::global(cx).update(cx, |shell, cx| shell.error(msg, cx));
            }
            cx.notify();
        })
        .detach();
        cx.observe(&Router::global(cx), |_, _, cx| cx.notify())
            .detach();
        let decor_subs =
            subscribe_user_decor(cx, |this, matches| this.peer_user_id.is_some_and(matches));
        Self {
            call,
            peer_user_id,
            avatar_image_cache: shared_avatar_cache(cx),
            _decor_subs: decor_subs,
        }
    }
}

impl Render for CallOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.call
            .update(cx, |store, cx| store.flush_texture_drops(Some(window), cx));
        let (phase, peer) = {
            let store = self.call.read(cx);
            (store.phase(), store.peer().cloned())
        };
        let Some(peer) = peer else {
            return div().into_any_element();
        };
        if !matches!(phase, CallPhase::Incoming) || viewing_call_dm(peer.channel_id, cx) {
            return div().into_any_element();
        }
        let name = display_name(&peer);
        let avatar = peer.avatar.clone();
        let peer_id = UserId(peer.user_id);
        let decor = resolve_user_decor(peer_id, cx);
        let call = self.call.clone();
        let (card_bg, title_color, subtitle_color) = {
            let theme = cx.theme();
            (theme.bg_secondary, theme.text_primary, theme.text_secondary)
        };
        let locale = Settings::try_global(cx)
            .map(|s| s.read(cx).language.clone())
            .unwrap_or_default();
        let incoming_label = mezon_i18n::t(&locale, "message.callLog.incomingCall").to_string();
        let pro_badge = name_pro_badge(
            ("call-incoming-pro", peer.user_id as usize),
            decor.pro,
            &locale,
            cx,
        );

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x000000cc))
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_4()
                    .w(px(280.))
                    .p_6()
                    .rounded_xl()
                    .bg(card_bg)
                    .child(avatar_element(
                        avatar.as_deref(),
                        px(96.),
                        decor.frame,
                        self.avatar_image_cache.clone(),
                    ))
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(title_color)
                                    .text_xl()
                                    .child(name),
                            )
                            .when_some(pro_badge, |row, badge| {
                                row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                            }),
                    )
                    .child(div().text_color(subtitle_color).child(incoming_label))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_5()
                            .mt_2()
                            .child(circle_button(
                                "call-decline",
                                IconName::CallEnd,
                                CALL_RED,
                                px(56.),
                                {
                                    let call = call.clone();
                                    move |cx: &mut App| {
                                        call.update(cx, |store, cx| store.decline(cx));
                                    }
                                },
                            ))
                            .child(circle_button(
                                "call-accept-audio",
                                IconName::Call,
                                CALL_GREEN,
                                px(56.),
                                {
                                    let call = call.clone();
                                    move |cx: &mut App| {
                                        call.update(cx, |store, cx| store.accept(false, cx));
                                    }
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}

pub struct CallPanelView {
    call: Entity<CallStore>,
    peer_user_id: Option<UserId>,
    local_user_id: Option<UserId>,
    avatar_image_cache: Entity<LruImageCache>,
    small_avatar_image_cache: Entity<LruImageCache>,
    input_devices: Vec<AudioDeviceInfo>,
    output_devices: Vec<AudioDeviceInfo>,
    default_input: Option<String>,
    default_output: Option<String>,
    device_menu_open: bool,
    device_submenu: Option<CallDeviceKind>,
    enlarged: Option<CallTile>,
    custom_video_height: Option<f32>,
    custom_audio_height: Option<f32>,
    resize_drag: Option<(f32, f32)>,
    panel_bounds: Rc<Cell<Bounds<Pixels>>>,
    settings_btn_bounds: Rc<Cell<Bounds<Pixels>>>,
    _frame_pump: Option<gpui::Task<()>>,
    _audio_sub: Option<Subscription>,
    _decor_subs: Vec<Subscription>,
}

impl CallPanelView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let call = CallStore::global(cx);
        let peer_user_id = call.read(cx).peer().map(|peer| UserId(peer.user_id));
        let local_user_id = current_user_id(cx);
        cx.observe(&call, |this, call, cx| {
            this.peer_user_id = call.read(cx).peer().map(|peer| UserId(peer.user_id));
            this.local_user_id = current_user_id(cx);
            let (active, two_tile) = {
                let store = call.read(cx);
                (
                    !matches!(store.phase(), CallPhase::Idle),
                    two_tile_layout(store),
                )
            };
            if !active {
                this.enlarged = None;
                this.device_menu_open = false;
                this.device_submenu = None;
                this.custom_video_height = None;
                this.custom_audio_height = None;
                this.resize_drag = None;
            } else if !two_tile {
                this.enlarged = None;
            }
            if active {
                if this._frame_pump.is_none() {
                    this.start_frame_pump(cx);
                }
            } else {
                this._frame_pump = None;
            }
            cx.notify();
        })
        .detach();
        cx.observe(&Router::global(cx), |_, _, cx| cx.notify())
            .detach();
        if let Some(media_access) = observe_media_access(cx) {
            media_access.detach();
        }
        let mut audio_sub = None;
        let (input_devices, output_devices, default_input, default_output) =
            if let Some(audio) = AudioStore::try_global(cx) {
                audio_sub = Some(cx.observe(&audio, |this, store, cx| {
                    let store = store.read(cx);
                    this.input_devices = store.input_devices.clone();
                    this.output_devices = store.output_devices.clone();
                    this.default_input = store.default_input_name.clone();
                    this.default_output = store.default_output_name.clone();
                    cx.notify();
                }));
                AudioStore::ensure_devices(&audio, cx);
                let store = audio.read(cx);
                (
                    store.input_devices.clone(),
                    store.output_devices.clone(),
                    store.default_input_name.clone(),
                    store.default_output_name.clone(),
                )
            } else {
                (Vec::new(), Vec::new(), None, None)
            };
        let decor_subs = subscribe_user_decor(cx, |this, matches| {
            this.peer_user_id.is_some_and(&matches) || this.local_user_id.is_some_and(&matches)
        });
        let mut this = Self {
            call,
            peer_user_id,
            local_user_id,
            avatar_image_cache: shared_avatar_cache(cx),
            small_avatar_image_cache: shared_small_avatar_cache(cx),
            input_devices,
            output_devices,
            default_input,
            default_output,
            device_menu_open: false,
            device_submenu: None,
            enlarged: None,
            custom_video_height: None,
            custom_audio_height: None,
            resize_drag: None,
            panel_bounds: Rc::new(Cell::new(Bounds::default())),
            settings_btn_bounds: Rc::new(Cell::new(Bounds::default())),
            _frame_pump: None,
            _audio_sub: audio_sub,
            _decor_subs: decor_subs,
        };
        if !matches!(this.call.read(cx).phase(), CallPhase::Idle) {
            this.start_frame_pump(cx);
        }
        this
    }

    fn start_frame_pump(&mut self, cx: &mut Context<Self>) {
        self._frame_pump = Some(cx.spawn(async move |this, cx| {
            let mut last_seq = 0u64;
            loop {
                let store = match this.update(cx, |this, cx| this.call.read(cx).frame_store()) {
                    Ok(store) => store,
                    Err(_) => break,
                };
                let Some(store) = store else {
                    cx.background_executor().timer(FRAME_FALLBACK).await;
                    continue;
                };
                {
                    let mut rx = store.frame_watch();
                    let changed = pin!(rx.changed());
                    let fallback = pin!(cx.background_executor().timer(FRAME_FALLBACK));
                    let _ = futures::future::select(changed, fallback).await;
                }
                let seq = store.publish_seq();
                if seq != last_seq {
                    last_seq = seq;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }
        }));
    }

    fn render_panel(
        &self,
        surface: gpui::Rgba,
        border: gpui::Rgba,
        phase: CallPhase,
        peer: CallPeer,
        local: MediaFlags,
        remote: MediaFlags,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let name = display_name(&peer);
        let avatar = peer.avatar.clone();
        let self_avatar = self.call.read(cx).self_avatar().to_string();
        let two_tile = local.cam_on || remote.cam_on;

        let (remote_frame, self_frame) = if two_tile {
            let remote_key = self.call.read(cx).remote_frame_key();
            let self_key = self.call.read(cx).self_frame_key();
            let remote_frame = remote
                .cam_on
                .then(|| self.call.read(cx).render_frame(remote_key))
                .flatten();
            let self_frame = local
                .cam_on
                .then(|| self.call.read(cx).render_frame(self_key))
                .flatten();
            (remote_frame, self_frame)
        } else {
            (None, None)
        };
        self.call
            .update(cx, |store, cx| store.flush_texture_drops(Some(window), cx));

        let self_avatar_opt = (!self_avatar.is_empty()).then_some(self_avatar.as_str());
        let enlarged = if two_tile { self.enlarged } else { None };
        let measured_bounds = self.panel_bounds.get();
        let panel_top = if f32::from(measured_bounds.size.height) > 0.0 {
            f32::from(measured_bounds.top())
        } else {
            PANEL_FALLBACK_TOP
        };
        let viewport_height = f32::from(window.viewport_size().height);
        let custom_height = if two_tile {
            self.custom_video_height
        } else {
            self.custom_audio_height
        };
        let panel_height = resolve_panel_height(
            custom_height,
            two_tile,
            enlarged,
            panel_top,
            viewport_height,
        );
        let stage_height = (panel_height - PANEL_CHROME_HEIGHT).max(60.0);
        let peer_decor = resolve_user_decor(UserId(peer.user_id), cx);
        let local_decor = current_user_id(cx)
            .map(|id| resolve_user_decor(id, cx))
            .unwrap_or_default();

        let content = if two_tile {
            let locale = Settings::try_global(cx)
                .map(|s| s.read(cx).language.clone())
                .unwrap_or_default();
            let you_label = mezon_i18n::t(&locale, "message.directMessage.you");
            let remote_tile = video_tile(
                cx.entity(),
                CallTile::Remote,
                remote_frame,
                &name,
                avatar.as_deref(),
                peer_decor,
                remote.mic_on,
                tile_layout(enlarged, CallTile::Remote),
                stage_height,
                &locale,
                &self.avatar_image_cache,
                &self.small_avatar_image_cache,
                cx,
            );
            let local_tile = video_tile(
                cx.entity(),
                CallTile::Local,
                self_frame,
                you_label,
                self_avatar_opt,
                local_decor,
                local.mic_on,
                tile_layout(enlarged, CallTile::Local),
                stage_height,
                &locale,
                &self.avatar_image_cache,
                &self.small_avatar_image_cache,
                cx,
            );
            let stage = div().w_full().flex_1().min_h(px(0.));
            match enlarged {
                None => stage
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(remote_tile)
                    .child(local_tile),
                Some(CallTile::Remote) => stage.relative().child(remote_tile).child(local_tile),
                Some(CallTile::Local) => stage.relative().child(local_tile).child(remote_tile),
            }
        } else {
            let audio_avatar_size = (stage_height - 16.0).clamp(44.0, 72.0);
            div()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .items_center()
                .justify_center()
                .child(avatar_element(
                    avatar.as_deref(),
                    px(audio_avatar_size),
                    peer_decor.frame,
                    self.avatar_image_cache.clone(),
                ))
                .when(
                    !remote.mic_on && matches!(phase, CallPhase::Connected),
                    |el| {
                        el.child(
                            div()
                                .absolute()
                                .bottom_2()
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::MicOff)
                                        .size(px(20.))
                                        .text_color(rgb(0xffffff)),
                                ),
                        )
                    },
                )
        };

        let controls = self.render_controls(phase, local, surface, window, cx);
        let resize_handle = self.render_resize_handle(two_tile, panel_height, cx);
        let panel_bounds = self.panel_bounds.clone();

        div()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .flex_none()
            .h(px(panel_height))
            .border_b_1()
            .border_color(border)
            .bg(surface)
            .child(
                canvas(
                    move |bounds, _, _| panel_bounds.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.))
                    .pt_3()
                    .px_3()
                    .pb_1()
                    .gap_3()
                    .child(content)
                    .child(controls),
            )
            .child(resize_handle)
            .into_any_element()
    }

    fn render_resize_handle(
        &self,
        two_tile: bool,
        current_height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let entity_id = cx.entity_id();
        let theme = cx.theme();
        let grip_color = theme.text_muted;
        let grip_hover_color = theme.brand;
        let bar_hover_bg = theme.bg_hover;

        div()
            .id("call-panel-resize-handle")
            .group("call-panel-resize")
            .flex()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(PANEL_RESIZE_HANDLE_HEIGHT))
            .flex_none()
            .cursor_row_resize()
            .hover(move |s| s.bg(bar_hover_bg))
            .child(
                div()
                    .w(px(36.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(grip_color)
                    .opacity(0.45)
                    .group_hover("call-panel-resize", move |s| {
                        s.bg(grip_hover_color).opacity(1.0)
                    }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let closed_menu = this.device_menu_open || this.device_submenu.is_some();
                    this.device_menu_open = false;
                    this.device_submenu = None;
                    if event.click_count >= 2 {
                        if two_tile {
                            this.custom_video_height = None;
                        } else {
                            this.custom_audio_height = None;
                        }
                        this.resize_drag = None;
                        cx.notify();
                        return;
                    }
                    this.resize_drag = Some((f32::from(event.position.y), current_height));
                    if closed_menu {
                        cx.notify();
                    }
                }),
            )
            .on_drag(DragCallPanelResize(entity_id), |drag, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| drag.clone())
            })
            .on_drag_move(cx.listener(
                move |this, event: &DragMoveEvent<DragCallPanelResize>, window, cx| {
                    if event.drag(cx).0 != entity_id {
                        return;
                    }
                    let measured = this.panel_bounds.get();
                    let panel_top = if f32::from(measured.size.height) > 0.0 {
                        f32::from(measured.top())
                    } else {
                        PANEL_FALLBACK_TOP
                    };
                    let viewport_h = f32::from(window.viewport_size().height);
                    let mouse_y = f32::from(event.event.position.y);
                    let desired = match this.resize_drag {
                        Some((start_y, start_h)) => start_h + (mouse_y - start_y),
                        None => mouse_y - panel_top,
                    };
                    let (min_h, max_h) = panel_height_bounds(two_tile, panel_top, viewport_h);
                    let clamped = desired.clamp(min_h, max_h);
                    if two_tile {
                        this.custom_video_height = Some(clamped);
                    } else {
                        this.custom_audio_height = Some(clamped);
                    }
                    cx.notify();
                },
            ))
            .into_any_element()
    }

    fn render_controls(
        &self,
        phase: CallPhase,
        local: MediaFlags,
        surface: gpui::Rgba,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let call = self.call.clone();
        let row = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_3()
            .w_full()
            .flex_none();
        if matches!(phase, CallPhase::Incoming) {
            row.child(circle_button(
                "call-panel-accept-video",
                IconName::Video,
                CALL_GREEN,
                px(52.),
                {
                    let call = call.clone();
                    move |cx: &mut App| {
                        call.update(cx, |store, cx| store.accept(true, cx));
                    }
                },
            ))
            .child(circle_button(
                "call-panel-accept-audio",
                IconName::Call,
                CALL_GREEN,
                px(52.),
                {
                    let call = call.clone();
                    move |cx: &mut App| {
                        call.update(cx, |store, cx| store.accept(false, cx));
                    }
                },
            ))
            .child(circle_button(
                "call-panel-decline",
                IconName::CallEnd,
                CALL_RED,
                px(52.),
                {
                    let call = call.clone();
                    move |cx: &mut App| {
                        call.update(cx, |store, cx| store.decline(cx));
                    }
                },
            ))
            .into_any_element()
        } else {
            row.child(with_permission_badge(
                circle_button(
                    "call-panel-camera",
                    if local.cam_on {
                        IconName::Video
                    } else {
                        IconName::VideoOff
                    },
                    if local.cam_on { CALL_GREEN } else { 0x4e5058 },
                    px(52.),
                    {
                        let call = call.clone();
                        move |cx: &mut App| {
                            call.update(cx, |store, cx| store.toggle_camera(cx));
                        }
                    },
                ),
                MediaDevice::Camera,
                surface,
                cx,
            ))
            .child(with_permission_badge(
                circle_button(
                    "call-panel-mic",
                    if local.mic_on {
                        IconName::Mic
                    } else {
                        IconName::MicOff
                    },
                    if local.mic_on { 0x4e5058 } else { CALL_RED },
                    px(52.),
                    {
                        let call = call.clone();
                        move |cx: &mut App| {
                            call.update(cx, |store, cx| store.toggle_mic(cx));
                        }
                    },
                ),
                MediaDevice::Microphone,
                surface,
                cx,
            ))
            .child(self.render_settings_button(window, cx))
            .child(circle_button(
                "call-panel-hangup",
                IconName::CallEnd,
                CALL_RED,
                px(52.),
                {
                    let call = call.clone();
                    move |cx: &mut App| {
                        call.update(cx, |store, cx| store.hangup(cx));
                    }
                },
            ))
            .into_any_element()
        }
    }

    fn render_settings_button(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        let btn_bounds = self.settings_btn_bounds.clone();
        div()
            .relative()
            .child(
                canvas(move |bounds, _, _| btn_bounds.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(circle_button(
                "call-panel-settings",
                IconName::Settings,
                if self.device_menu_open {
                    0x6d6f78
                } else {
                    0x4e5058
                },
                px(52.),
                {
                    let view = view.clone();
                    move |cx: &mut App| {
                        let opening = view.update(cx, |this, cx| {
                            this.device_menu_open = !this.device_menu_open;
                            this.device_submenu = None;
                            cx.notify();
                            this.device_menu_open
                        });
                        if opening && let Some(audio) = AudioStore::try_global(cx) {
                            AudioStore::refresh_devices(&audio, cx);
                        }
                    }
                },
            ))
            .when(self.device_menu_open, |el| {
                el.child(deferred(self.render_device_menu(window, cx)))
            })
            .into_any_element()
    }

    fn render_device_menu(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let locale = Settings::try_global(cx)
            .map(|s| s.read(cx).language.clone())
            .unwrap_or_else(|| "en".to_string());
        let system_default =
            mezon_i18n::t(&locale, "channelVoice.device.systemDefault").to_string();
        let input_title = mezon_i18n::t(&locale, "channelVoice.device.inputDevice").to_string();
        let output_title = mezon_i18n::t(&locale, "channelVoice.device.outputDevice").to_string();

        let (selected_in, selected_out) = {
            let store = self.call.read(cx);
            (
                store.selected_input().map(|s| s.to_string()),
                store.selected_output().map(|s| s.to_string()),
            )
        };
        let input_entries = device_entries(
            &self.input_devices,
            self.default_input.as_deref(),
            &system_default,
        );
        let output_entries = device_entries(
            &self.output_devices,
            self.default_output.as_deref(),
            &system_default,
        );
        let effective_in = effective_device_id(&input_entries, selected_in.as_deref());
        let effective_out = effective_device_id(&output_entries, selected_out.as_deref());
        let active_in_label = active_device_label(&input_entries, effective_in.as_deref());
        let active_out_label = active_device_label(&output_entries, effective_out.as_deref());

        let placement =
            compute_device_menu_placement(self.settings_btn_bounds.get(), window.viewport_size());
        let theme = cx.theme();
        let menu_bg = theme.tokens.bg_theme_contexify;
        let row_bg = theme.bg_secondary;
        let hover_bg = theme.bg_hover;
        let border = theme.border;
        let text_primary = theme.text_primary;
        let text_muted = theme.text_muted;
        let brand = theme.brand;

        let root_panel = div()
            .w(px(DEVICE_MENU_ROOT_WIDTH))
            .p_1p5()
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded_lg()
            .bg(menu_bg)
            .border_1()
            .border_color(border)
            .shadow_lg()
            .child(self.device_category_row(
                CallDeviceKind::Input,
                input_title,
                active_in_label,
                self.device_submenu == Some(CallDeviceKind::Input),
                row_bg,
                hover_bg,
                text_primary,
                text_muted,
                cx,
            ))
            .child(self.device_category_row(
                CallDeviceKind::Output,
                output_title,
                active_out_label,
                self.device_submenu == Some(CallDeviceKind::Output),
                row_bg,
                hover_bg,
                text_primary,
                text_muted,
                cx,
            ));

        let submenu_panel = self.device_submenu.map(|kind| {
            let (entries, active_id) = match kind {
                CallDeviceKind::Input => (input_entries, effective_in),
                CallDeviceKind::Output => (output_entries, effective_out),
            };
            self.render_device_list_panel(
                kind,
                entries,
                active_id,
                placement.max_list_height,
                menu_bg,
                hover_bg,
                border,
                text_primary,
                brand,
                cx,
            )
        });

        let anchor = match (placement.open_above, placement.submenu_left) {
            (false, false) => Anchor::TopLeft,
            (false, true) => Anchor::TopRight,
            (true, false) => Anchor::BottomLeft,
            (true, true) => Anchor::BottomRight,
        };
        let view = cx.entity();
        let btn_bounds = self.settings_btn_bounds.clone();

        let flyout = div()
            .id("call-device-flyout")
            .flex()
            .flex_row()
            .gap(px(DEVICE_MENU_GAP))
            .when(placement.open_above, |el| el.items_end())
            .when(!placement.open_above, |el| el.items_start())
            .occlude()
            .on_hover({
                let view = view.clone();
                move |hovered, _, cx| {
                    if !*hovered {
                        view.update(cx, |this, cx| {
                            if this.device_submenu.is_some() {
                                this.device_submenu = None;
                                cx.notify();
                            }
                        });
                    }
                }
            })
            .on_mouse_down_out(move |event: &MouseDownEvent, _, cx| {
                if btn_bounds.get().contains(&event.position) {
                    return;
                }
                view.update(cx, |this, cx| {
                    this.device_menu_open = false;
                    this.device_submenu = None;
                    cx.notify();
                });
            });

        let flyout = if placement.submenu_left {
            flyout.children(submenu_panel).child(root_panel)
        } else {
            flyout.child(root_panel).children(submenu_panel)
        };

        anchored()
            .position(point(px(placement.anchor_x), px(placement.anchor_y)))
            .anchor(anchor)
            .snap_to_window_with_margin(px(DEVICE_MENU_WINDOW_MARGIN))
            .child(flyout)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn device_category_row(
        &self,
        kind: CallDeviceKind,
        title: String,
        active_name: String,
        expanded: bool,
        row_bg: gpui::Rgba,
        hover_bg: gpui::Rgba,
        text_primary: gpui::Rgba,
        text_muted: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = cx.entity();
        let row_id = match kind {
            CallDeviceKind::Input => "call-device-category-input",
            CallDeviceKind::Output => "call-device-category-output",
        };
        let base_bg = if expanded { hover_bg } else { row_bg };
        div()
            .id(row_id)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .w_full()
            .px_2p5()
            .py_2()
            .rounded_md()
            .bg(base_bg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(px(2.))
                            .text_xs()
                            .truncate()
                            .text_color(text_muted)
                            .child(active_name),
                    ),
            )
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(px(16.))
                    .flex_none()
                    .text_color(text_muted),
            )
            .on_hover({
                let view = view.clone();
                move |hovered, _, cx| {
                    if *hovered {
                        view.update(cx, |this, cx| {
                            if this.device_submenu != Some(kind) {
                                this.device_submenu = Some(kind);
                                cx.notify();
                            }
                        });
                    }
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view.update(cx, |this, cx| {
                    if this.device_submenu != Some(kind) {
                        this.device_submenu = Some(kind);
                        cx.notify();
                    }
                });
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_device_list_panel(
        &self,
        kind: CallDeviceKind,
        entries: Vec<(Option<String>, String)>,
        active_id: Option<String>,
        max_height: f32,
        menu_bg: gpui::Rgba,
        hover_bg: gpui::Rgba,
        border: gpui::Rgba,
        text_primary: gpui::Rgba,
        brand: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let list_id = match kind {
            CallDeviceKind::Input => "call-device-list-input",
            CallDeviceKind::Output => "call-device-list-output",
        };
        let is_input = matches!(kind, CallDeviceKind::Input);
        div()
            .id(list_id)
            .flex()
            .flex_col()
            .gap(px(2.))
            .w(px(DEVICE_MENU_LIST_WIDTH))
            .max_h(px(max_height))
            .overflow_y_scroll()
            .p_1()
            .rounded_lg()
            .bg(menu_bg)
            .border_1()
            .border_color(border)
            .shadow_lg()
            .children(entries.into_iter().map(|(id, label)| {
                let selected = id == active_id;
                self.device_row(
                    id,
                    label,
                    selected,
                    is_input,
                    hover_bg,
                    text_primary,
                    brand,
                    cx,
                )
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn device_row(
        &self,
        id: Option<String>,
        label: String,
        selected: bool,
        is_input: bool,
        hover_bg: gpui::Rgba,
        text_primary: gpui::Rgba,
        brand: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let view = cx.entity();
        let row_id = SharedString::from(format!(
            "call-dev-{}-{}",
            if is_input { "in" } else { "out" },
            id.as_deref().unwrap_or("default")
        ));
        div()
            .id(row_id)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .w_full()
            .px_2p5()
            .py_1p5()
            .rounded_md()
            .when(selected, |el| el.bg(hover_bg))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .whitespace_normal()
                    .text_sm()
                    .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                    .text_color(text_primary)
                    .child(label),
            )
            .when(selected, |el| {
                el.child(
                    Icon::new(IconName::Check)
                        .size(px(16.))
                        .flex_none()
                        .text_color(brand),
                )
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let id = id.clone();
                if is_input {
                    mezon_store::set_input_device(id, cx);
                } else {
                    mezon_store::set_output_device(id, cx);
                }
                view.update(cx, |this, cx| {
                    this.device_menu_open = false;
                    this.device_submenu = None;
                    cx.notify();
                });
            })
            .into_any_element()
    }
}

impl Render for CallPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = cx.theme().bg_secondary;
        let border = cx.theme().border;
        let (phase, peer, local, remote) = {
            let store = self.call.read(cx);
            (
                store.phase(),
                store.peer().cloned(),
                store.local_flags(),
                store.remote_flags(),
            )
        };
        let Some(peer) = peer else {
            return div().into_any_element();
        };
        if matches!(phase, CallPhase::Idle) || !viewing_call_dm(peer.channel_id, cx) {
            return div().into_any_element();
        }
        self.render_panel(surface, border, phase, peer, local, remote, window, cx)
    }
}

pub fn render_call_mini_bar(theme: &Theme, cx: &App) -> Option<gpui::AnyElement> {
    let call = CallStore::global(cx);
    let store = call.read(cx);
    let phase = store.phase();
    if !matches!(
        phase,
        CallPhase::Outgoing | CallPhase::Connecting | CallPhase::Connected
    ) {
        return None;
    }
    let peer = store.peer()?.clone();
    let connected = matches!(phase, CallPhase::Connected);
    let status = if connected {
        "Call Connected"
    } else {
        "Calling…"
    };
    let name = display_name(&peer);
    let name = if name.chars().count() > 30 {
        format!("{}...", name.chars().take(30).collect::<String>())
    } else {
        name
    };
    let channel_id = peer.channel_id;
    let peer_decor = resolve_user_decor(UserId(peer.user_id), cx);
    let locale = Settings::try_global(cx)
        .map(|s| s.read(cx).language.clone())
        .unwrap_or_default();
    let pro_badge = name_pro_badge(
        ("call-mini-pro", peer.user_id as usize),
        peer_decor.pro,
        &locale,
        cx,
    );
    let hover_color = theme.text_primary;
    let call_hangup = call.clone();

    Some(
        div()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .border_b_2()
            .border_color(theme.tokens.border_primary)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .max_w(px(200.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Icon::new(IconName::Call)
                                            .size(px(16.))
                                            .text_color(rgb(CALL_GREEN)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(rgb(CALL_GREEN))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(status),
                                    ),
                            )
                            .child(
                                div()
                                    .id("call-mini-jump")
                                    .cursor_pointer()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .hover(move |s| s.text_color(hover_color))
                                    .child(div().min_w_0().truncate().child(name))
                                    .when_some(pro_badge, |row, badge| {
                                        row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                                    })
                                    .on_click(move |_, _, cx| {
                                        let message_type = dm_message_type(channel_id, cx);
                                        crate::router::navigate(
                                            cx,
                                            Route::DirectMessage {
                                                direct_id: ChannelId(channel_id),
                                                message_type,
                                            },
                                        );
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("call-mini-hangup")
                            .cursor_pointer()
                            .p_1()
                            .rounded_md()
                            .hover(|s| s.bg(rgba(0x5e5e5e66)))
                            .child(Icon::new(IconName::CallEnd).size(px(20.)).selected(false))
                            .on_click(move |_, _, cx| {
                                call_hangup.update(cx, |store, cx| store.hangup(cx));
                            }),
                    ),
            )
            .into_any_element(),
    )
}

fn display_name(peer: &CallPeer) -> String {
    if peer.name.is_empty() {
        "Unknown".to_string()
    } else {
        peer.name.clone()
    }
}

fn avatar_element(
    avatar: Option<&str>,
    size: Pixels,
    frame: Option<&'static str>,
    image_cache: Entity<LruImageCache>,
) -> gpui::AnyElement {
    let mut element = Avatar::new().size_px(size).image_cache(image_cache.clone());
    if let Some(url) = avatar
        && !url.is_empty()
    {
        element = element.src(url.to_string());
    }
    decorate_avatar(element, size, frame, image_cache)
}

fn frame_element(
    frame: Option<VoiceRenderFrame>,
    avatar: Option<&str>,
    avatar_size: Pixels,
    avatar_frame: Option<&'static str>,
    image_cache: Entity<LruImageCache>,
    fit: ObjectFit,
) -> gpui::AnyElement {
    match frame {
        Some(VoiceRenderFrame::Image(image)) => {
            img(image).size_full().object_fit(fit).into_any_element()
        }
        #[cfg(target_os = "macos")]
        Some(VoiceRenderFrame::Surface(surface)) => gpui::surface(surface.into_inner())
            .size_full()
            .object_fit(fit)
            .into_any_element(),
        _ => avatar_element(avatar, avatar_size, avatar_frame, image_cache),
    }
}

#[allow(clippy::too_many_arguments)]
fn video_tile(
    view: Entity<CallPanelView>,
    tile: CallTile,
    frame: Option<VoiceRenderFrame>,
    label: &str,
    avatar: Option<&str>,
    decor: UserDecor,
    mic_on: bool,
    layout: TileLayout,
    stage_height: f32,
    locale: &str,
    avatar_cache: &Entity<LruImageCache>,
    small_avatar_cache: &Entity<LruImageCache>,
    cx: &App,
) -> gpui::AnyElement {
    let (id, group) = match tile {
        CallTile::Remote => ("call-tile-remote", "call-tile-remote-group"),
        CallTile::Local => ("call-tile-local", "call-tile-local-group"),
    };
    let grid_tile_max_width = (stage_height * (16.0 / 9.0)).max(200.0);
    let (pip_width, pip_height) = pip_dimensions(stage_height);
    let (avatar_size, fit, label_max_width) = match layout {
        TileLayout::Grid => (
            px((stage_height * 0.42).clamp(36.0, 80.0)),
            ObjectFit::Cover,
            px((grid_tile_max_width - 32.0).max(80.0)),
        ),
        TileLayout::Main => (
            px((stage_height * 0.38).clamp(44.0, 112.0)),
            ObjectFit::Contain,
            px(480.),
        ),
        TileLayout::Pip => (
            px((pip_height * 0.4).clamp(24.0, 40.0)),
            ObjectFit::Cover,
            px((pip_width - 24.0).max(60.0)),
        ),
    };
    let image_cache = if avatar_size <= px(40.) {
        small_avatar_cache.clone()
    } else {
        avatar_cache.clone()
    };
    let pro_badge = name_pro_badge(
        (
            "call-tile-pro",
            match tile {
                CallTile::Remote => 0usize,
                CallTile::Local => 1usize,
            },
        ),
        decor.pro,
        locale,
        cx,
    );
    let hint_icon = if layout == TileLayout::Main {
        IconName::FullscreenExit
    } else {
        IconName::Fullscreen
    };
    let tile_box = div()
        .id(id)
        .group(group)
        .flex()
        .items_center()
        .justify_center()
        .rounded_xl()
        .overflow_hidden()
        .bg(rgb(TILE_BG))
        .border_1()
        .border_color(rgba(0xffffff1a))
        .cursor_pointer()
        .hover(|s| s.border_color(rgba(0xffffff66)))
        .occlude()
        .on_click(move |_, _, cx| {
            view.update(cx, |this, cx| {
                this.enlarged = toggle_enlarged(this.enlarged, tile);
                cx.notify();
            });
        });
    let pip_inset = if stage_height < 180.0 {
        px(6.)
    } else {
        px(12.)
    };
    let tile_box = match layout {
        TileLayout::Grid => tile_box
            .relative()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .max_w(px(grid_tile_max_width))
            .h_full(),
        TileLayout::Main => tile_box.absolute().inset_0().size_full(),
        TileLayout::Pip => tile_box
            .absolute()
            .top(pip_inset)
            .right(pip_inset)
            .w(px(pip_width))
            .h(px(pip_height))
            .shadow_lg(),
    };
    tile_box
        .child(frame_element(
            frame,
            avatar,
            avatar_size,
            decor.frame,
            image_cache,
            fit,
        ))
        .child(
            div()
                .absolute()
                .bottom_2()
                .left_2()
                .flex()
                .items_center()
                .gap_1()
                .max_w(label_max_width)
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgba(0x00000099))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(0xffffff))
                .when(!mic_on, |el| {
                    el.child(
                        Icon::new(IconName::MicOff)
                            .size(px(16.))
                            .text_color(rgb(0xffffff)),
                    )
                })
                .child(div().min_w_0().truncate().child(label.to_string()))
                .when_some(pro_badge, |el, badge| {
                    el.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                }),
        )
        .when(layout != TileLayout::Pip, |el| {
            el.child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .p_1()
                    .rounded_md()
                    .bg(rgba(0x00000099))
                    .opacity(0.)
                    .group_hover(group, |s| s.opacity(1.))
                    .child(Icon::new(hint_icon).size(px(16.)).text_color(rgb(0xffffff))),
            )
        })
        .into_any_element()
}

fn with_permission_badge(
    button: Stateful<Div>,
    device: MediaDevice,
    ring: gpui::Rgba,
    cx: &App,
) -> Div {
    let badge = media_access_missing(device, cx).then(|| {
        media_permission_badge(cx.theme(), px(18.), ring)
            .top(px(-2.))
            .right(px(-2.))
    });
    div().relative().child(button).children(badge)
}

fn circle_button(
    id: &'static str,
    icon: IconName,
    bg: u32,
    size: Pixels,
    on_click: impl Fn(&mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(size)
        .h(size)
        .rounded_full()
        .bg(rgb(bg))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .occlude()
        .child(Icon::new(icon).size(px(22.)).text_color(rgb(0xffffff)))
        .on_click(move |_, _, cx| on_click(cx))
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    #[test]
    fn clicking_a_tile_enlarges_it_and_clicking_again_restores_the_grid() {
        assert_eq!(
            toggle_enlarged(None, CallTile::Remote),
            Some(CallTile::Remote)
        );
        assert_eq!(
            toggle_enlarged(Some(CallTile::Remote), CallTile::Remote),
            None
        );
    }

    #[test]
    fn clicking_the_pip_tile_swaps_which_tile_is_enlarged() {
        assert_eq!(
            toggle_enlarged(Some(CallTile::Remote), CallTile::Local),
            Some(CallTile::Local)
        );
    }

    #[test]
    fn tile_layout_follows_the_enlarged_tile() {
        assert_eq!(tile_layout(None, CallTile::Local), TileLayout::Grid);
        assert_eq!(
            tile_layout(Some(CallTile::Local), CallTile::Local),
            TileLayout::Main
        );
        assert_eq!(
            tile_layout(Some(CallTile::Local), CallTile::Remote),
            TileLayout::Pip
        );
    }

    #[test]
    fn device_menu_opens_below_and_right_when_space_allows() {
        let btn = Bounds::new(point(px(680.), px(344.)), size(px(52.), px(52.)));
        let placement = compute_device_menu_placement(btn, size(px(1280.), px(800.)));
        assert!(!placement.open_above);
        assert!(!placement.submenu_left);
        assert_eq!(placement.anchor_y, 396. + DEVICE_MENU_GAP);
        assert_eq!(placement.anchor_x, 732. - DEVICE_MENU_ROOT_WIDTH);
        assert_eq!(placement.max_list_height, DEVICE_MENU_LIST_MAX_HEIGHT);
    }

    #[test]
    fn device_menu_flips_above_when_button_is_near_window_bottom() {
        let btn = Bounds::new(point(px(680.), px(620.)), size(px(52.), px(52.)));
        let placement = compute_device_menu_placement(btn, size(px(1280.), px(720.)));
        assert!(placement.open_above);
        assert_eq!(placement.anchor_y, 620. - DEVICE_MENU_GAP);
        assert!(placement.max_list_height <= DEVICE_MENU_LIST_MAX_HEIGHT);
    }

    #[test]
    fn device_menu_flips_submenu_left_when_near_right_edge() {
        let btn = Bounds::new(point(px(560.), px(240.)), size(px(52.), px(52.)));
        let placement = compute_device_menu_placement(btn, size(px(700.), px(600.)));
        assert!(placement.submenu_left);
        assert_eq!(placement.anchor_x, 612.);
    }

    #[test]
    fn device_entries_and_active_label_handle_default_and_disconnected_devices() {
        let devices = vec![
            AudioDeviceInfo {
                id: "mic-1".into(),
                name: "USB Mic".into(),
            },
            AudioDeviceInfo {
                id: "mic-2".into(),
                name: "Headset Mic".into(),
            },
        ];
        let entries = device_entries(&devices, Some("Built-in Mic"), "System default");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0], (None, "Default - Built-in Mic".to_string()));

        let eff_selected = effective_device_id(&entries, Some("mic-2"));
        assert_eq!(eff_selected.as_deref(), Some("mic-2"));
        assert_eq!(
            active_device_label(&entries, eff_selected.as_deref()),
            "Headset Mic"
        );

        // Missing device falls back to system default entry.
        let eff_missing = effective_device_id(&entries, Some("unplugged"));
        assert_eq!(eff_missing, None);
        assert_eq!(
            active_device_label(&entries, eff_missing.as_deref()),
            "Default - Built-in Mic"
        );
    }

    #[test]
    fn panel_height_clamps_to_keep_dm_messages_visible() {
        // Default heights on a tall window.
        assert_eq!(
            resolve_panel_height(None, false, None, 40., 900.),
            PANEL_HEIGHT_AUDIO
        );
        assert_eq!(
            resolve_panel_height(None, true, None, 40., 900.),
            PANEL_HEIGHT_GRID
        );
        assert_eq!(
            resolve_panel_height(None, true, Some(CallTile::Remote), 40., 900.),
            PANEL_HEIGHT_ENLARGED
        );

        // Short window clamps enlarged default so DM chat remains visible.
        let short = resolve_panel_height(None, true, Some(CallTile::Remote), 40., 600.);
        assert_eq!(short, 600. - 40. - DM_CHAT_MIN_VISIBLE_HEIGHT);

        // User-dragged heights are respected within min/max bounds.
        assert_eq!(
            resolve_panel_height(Some(240.), true, Some(CallTile::Remote), 40., 900.),
            240.
        );
        assert_eq!(
            resolve_panel_height(Some(50.), true, None, 40., 900.),
            PANEL_MIN_HEIGHT_VIDEO
        );
        assert_eq!(
            resolve_panel_height(Some(1200.), true, None, 40., 900.),
            900. - 40. - DM_CHAT_MIN_VISIBLE_HEIGHT
        );
    }

    #[test]
    fn pip_dimensions_shrink_proportionally_for_compact_stages() {
        assert_eq!(pip_dimensions(392.), (PIP_TILE_WIDTH, PIP_TILE_HEIGHT));
        let (compact_w, compact_h) = pip_dimensions(112.);
        assert_eq!(compact_h, 60.);
        assert!(compact_w < PIP_TILE_WIDTH);
    }
}
