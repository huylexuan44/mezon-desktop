use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use futures::StreamExt;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, Global, RenderImage, SharedString,
    Subscription, Task, Window,
};
use mezon_audio::{AudioPlayer, DecodedPcm};
use mezon_client::{AppApi, MeetLinkRejected, MezonClient, RealtimeEvent, api_status_from_error};
use mezon_voice::{
    IceServerConfig, MEET_TOKEN_RETRY_LIMIT, MediaDevice, TokenRefresher, VoiceConnectOptions,
    VoiceEvent, VoiceSession,
};
use parking_lot::Mutex;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use mezon_voice::record_wayland_session;
pub use mezon_voice::{
    BeautyFilterMode, BeautyPresetMode, BeautySettings, CameraDeviceInfo, MediaRefusal,
    NetworkQuality, PickedScreen, RemovalCause, ScreenShareKind, ScreenShareListError,
    ScreenShareMode, ScreenShareOption, ScreenSharePreview, SfuRole, VideoFrameData,
    VideoFrameStore, VoiceParticipant, capture_screen_share_preview, list_screen_share_options,
    peek_screen_share_options, request_screen_capture_access, screen_capture_permitted,
    system_screen_share_pick,
};

use crate::AppConfig;
use crate::Settings;
use crate::account::AccountStore;
use crate::clan_members::ClanMembersStore;
use crate::desktop_draw::DesktopDraw;
use crate::direct::DirectMessageStore;
use crate::gifts::{
    FLOWER_DEDUP_WINDOW, FLOWER_RATE_LIMIT, FLOWER_SCENE_TTL, GiveFlowerDeny,
    VoiceInteractiveEventType, build_flower_transfer, can_give_flower, flower_event_from_payload,
    flower_pair_key, flower_price, flower_reaction_token, format_flower_amount,
    is_uncertain_transfer_error, parse_flower_reaction_token, serialize_flower_interactive_params,
};
use crate::ids::{ClanId, UserId};
use crate::login::LoginStore;
use crate::media_permission::MediaPermissionStore;
use crate::realtime::{RealtimeDispatch, RealtimeKind};
use crate::screen_draw::ScreenDrawState;
use crate::users_by_user::UsersByUserStore;
use crate::wallet::{WalletEvent, WalletStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    AudioInput,
    AudioOutput,
    VideoInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceMenuKind {
    Microphone,
    Camera,
    ScreenShare,
    VirtualBackground,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseSuppressionStatus {
    Applying,
    Applied,
    Disabled,
    Error,
}

const NOISE_SUPPRESSION_DEFAULT_ENABLED: bool = true;
const SFU_TOKEN_ROOM_NAME: &str = "0";
const API_NOT_FOUND: u32 = 5;
const API_FAILED_PRECONDITION: u32 = 9;
const EXTERNAL_MEETING_USERNAME_MAX_CHARS: usize = 12;
const MEETING_CHAT_HISTORY_LIMIT: usize = 200;
const MEETING_CHAT_PAYLOAD_MAX_BYTES: usize = 2000;
const MEETING_CHAT_ACK_TIMEOUT: Duration = Duration::from_secs(10);
const LIVE_COMMENT_VISIBLE: Duration = Duration::from_secs(8);
const LIVE_COMMENT_MAX: usize = 4;
const EXTERNAL_MEETING_FALLBACK_USERNAME: &str = "mezon";
const MAX_SFU_RECONNECT_ATTEMPTS: u32 = 4;
const SFU_RECONNECT_HEALTHY_SESSION: Duration = Duration::from_secs(30);
const RAISE_HAND_TTL: Duration = Duration::from_secs(10);
const RECORDING_ANNOUNCE_INTERVAL: Duration = Duration::from_secs(20);
const RECORDING_INDICATOR_TTL: Duration = Duration::from_secs(50);
const REACTION_THROTTLE: Duration = Duration::from_millis(150);
const RECORDING_TICK_INTERVAL: Duration = Duration::from_secs(1);
const SOUND_REACTION_VOLUME: f32 = 0.3;
const SOUND_REACTION_TAIL: Duration = Duration::from_millis(300);
const SOUND_REACTION_THROTTLE: Duration = Duration::from_millis(500);
const SOUND_CACHE_CAP: usize = 8;
const EMOJI_REACTION_RATE_LIMIT: Duration = Duration::from_millis(150);

fn is_duplicate_flower(shown: &mut HashMap<String, Instant>, pair: &str, now: Instant) -> bool {
    shown.retain(|_, shown_at| now.duration_since(*shown_at) < FLOWER_DEDUP_WINDOW);
    shown.contains_key(pair)
}
const EMOJI_REACTION_TAIL: Duration = Duration::from_millis(500);
const MAX_DISPLAYED_REACTIONS: usize = 20;
const NOISE_STATUS_MIN_LOADING: Duration = Duration::from_millis(400);
const NOISE_STATUS_VISIBLE: Duration = Duration::from_millis(1800);
pub const MAX_SOUND_BYTES: u64 = 1024 * 1024;
pub const SOUND_ALLOWED_EXTENSIONS: &[&str] = &["mp3", "wav", "mpeg"];
const KICK_SUPPRESS_TIMEOUT: Duration = Duration::from_secs(5);
const RECONNECT_STALL_TIMEOUT: Duration = Duration::from_secs(40);
const RECONNECT_RETRY_DELAY: Duration = Duration::from_secs(5);
const VOICE_JOIN_SOUND_SILENT_FROM_MEMBERS: usize = 20;
static RAISE_HAND_SOUND: &[u8] = include_bytes!("../assets/audio/raising-hand.mp3");
static JOIN_VOICE_SOUND: &[u8] = include_bytes!("../assets/audio/joincallsound.mp3");
static GIVE_FLOWER_SOUND: &[u8] = include_bytes!("../assets/audio/give-flower.mp3");
static JOIN_REQUEST_SOUND: &[u8] = include_bytes!("../assets/audio/noti-linux.mp3");
const JOIN_REQUEST_SOUND_VOLUME: f32 = 0.5;
const VOICE_JOIN_WAITING_ACTION_REMOVED: i32 = 1;

fn parse_raise_token(token: &str) -> Option<bool> {
    if token.starts_with("raising-up:") {
        Some(true)
    } else if token.starts_with("raising-down:") {
        Some(false)
    } else {
        None
    }
}

#[derive(Clone, PartialEq)]
struct RecordingAnnouncement {
    clan_id: i64,
    channel_id: i64,
    user_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordingParams {
    is_recording: bool,
}

fn recording_params(recording: bool) -> String {
    serde_json::to_string(&RecordingParams {
        is_recording: recording,
    })
    .unwrap_or_default()
}

fn recording_from_params(params: &str) -> Option<bool> {
    serde_json::from_str::<RecordingParams>(params)
        .ok()
        .map(|params| params.is_recording)
}

async fn write_recording_state(
    api: &AppApi,
    announcement: &RecordingAnnouncement,
    recording: bool,
) {
    let Ok(sender_id) = announcement.user_id.parse::<i64>() else {
        return;
    };
    if let Err(e) = api
        .write_voice_interactive_event(
            announcement.clan_id,
            announcement.channel_id,
            sender_id,
            sender_id,
            VoiceInteractiveEventType::Recording as i32,
            recording_params(recording),
        )
        .await
    {
        tracing::warn!("recording state broadcast failed: {e:#}");
    }
}

fn reaction_scatter(seq: u64, salt: u64) -> f32 {
    let h = seq.wrapping_add(salt).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (h >> 40) as f32 / (1u64 << 24) as f32
}

fn current_locale(cx: &App) -> String {
    Settings::try_global(cx)
        .map(|settings| settings.read(cx).language.clone())
        .unwrap_or_default()
}

fn voice_join_error_message(err: &anyhow::Error, locale: &str) -> String {
    if err.downcast_ref::<MeetLinkRejected>().is_some() {
        return mezon_i18n::t(locale, "meeting.linkInvalid").to_string();
    }
    match api_status_from_error(err) {
        Some(status) => mezon_i18n::api_error(locale, status.code).to_string(),
        None => mezon_i18n::t(locale, "channelVoice.joinFailed").to_string(),
    }
}

fn breakout_error_message(err: &anyhow::Error, locale: &str) -> String {
    match api_status_from_error(err) {
        Some(status) => mezon_i18n::api_error(locale, status.code).to_string(),
        None => mezon_i18n::t(locale, "channelVoice.breakout.failed").to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BreakoutSignal {
    Invite(BreakoutInvite),
    Closed,
}

fn breakout_signal_from_event(
    event: &mezon_proto::realtime::SfuBreakoutRoomEvent,
    parent_channel_id: &str,
    in_breakout: bool,
    known_parents: &HashSet<String>,
) -> Option<BreakoutSignal> {
    let rooms: Vec<String> = event
        .self_select_ids
        .iter()
        .filter(|id| **id != 0)
        .map(i64::to_string)
        .collect();
    if !rooms.is_empty() {
        return Some(BreakoutSignal::Invite(BreakoutInvite::Choose { rooms }));
    }
    if event.channel_id == 0 {
        return None;
    }
    let room_id = event.channel_id.to_string();
    if room_id == parent_channel_id {
        return Some(if in_breakout {
            BreakoutSignal::Invite(BreakoutInvite::Return)
        } else {
            BreakoutSignal::Closed
        });
    }
    if event.token.is_empty() || known_parents.contains(&room_id) {
        return None;
    }
    Some(BreakoutSignal::Invite(BreakoutInvite::Assigned { room_id }))
}

fn meet_token_metadata_from_candidates(names: &[&str], avatars: &[&str]) -> String {
    let username = names
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    let avatar = avatars
        .iter()
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
        .unwrap_or_default();
    format!("{username};{avatar}")
}

fn external_meeting_username(cx: &App) -> String {
    let username = AccountStore::try_global(cx)
        .and_then(|account| {
            account
                .read(cx)
                .account
                .as_ref()
                .map(|me| me.username.clone())
        })
        .unwrap_or_default();
    let sanitized: String = username
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .take(EXTERNAL_MEETING_USERNAME_MAX_CHARS)
        .collect();
    if sanitized.is_empty() {
        EXTERNAL_MEETING_FALLBACK_USERNAME.to_owned()
    } else {
        sanitized
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetingChatStatus {
    Sending,
    Sent,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingChatMessage {
    pub seq: u64,
    pub name: SharedString,
    pub avatar: String,
    pub avatar_url: SharedString,
    pub content: SharedString,
    pub timestamp_ms: i64,
    pub is_me: bool,
    pub status: MeetingChatStatus,
    pub received_at: Instant,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct MeetingChatPayload {
    #[serde(default)]
    id: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    timestamp: Option<f64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    avatar: String,
}

fn parse_meeting_chat(raw: &str) -> Option<MeetingChatPayload> {
    let payload: MeetingChatPayload = serde_json::from_str(raw).ok()?;
    (!payload.content.trim().is_empty()).then_some(payload)
}

fn encode_meeting_chat(mut payload: MeetingChatPayload) -> Option<(String, MeetingChatPayload)> {
    loop {
        let encoded = serde_json::to_string(&payload).ok()?;
        if encoded.len() <= MEETING_CHAT_PAYLOAD_MAX_BYTES {
            return Some((encoded, payload));
        }
        let overflow = encoded.len() - MEETING_CHAT_PAYLOAD_MAX_BYTES;
        let keep = payload.content.len().checked_sub(overflow)?;
        let cut = (0..=keep)
            .rev()
            .find(|index| payload.content.is_char_boundary(*index))?;
        if cut == 0 {
            return None;
        }
        payload.content.truncate(cut);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMeeting {
    pub code: String,
    pub room_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakoutRule {
    Automatic = 1,
    Manual = 2,
    SelfSelect = 3,
}

const BREAKOUT_EMPTY_CLOSE_DELAY_SECS: u64 = 20;
const BREAKOUT_INVITE_RESPONSE_SECS: u64 = 180;
const BREAKOUT_AUTO_CLOSE_RETRY_SECS: [u64; 2] = [15, 60];
const BREAKOUT_UNOBSERVED_RECHECK_SECS: u64 = 30;
const API_INVALID_ARGUMENT: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostedBreakout {
    pub breakout_id: i64,
    pub parent_channel_id: String,
    pub rooms: Vec<i64>,
    #[serde(default)]
    pub had_occupants: bool,
    #[serde(default)]
    pub owner_user_id: i64,
    #[serde(default)]
    pub opened_at_unix_secs: u64,
    #[serde(default)]
    pub invitees: Vec<i64>,
    #[serde(default)]
    pub pending_invitees: Vec<i64>,
    #[serde(default)]
    pub clan_id: i64,
    #[serde(skip)]
    closed_signal: bool,
    #[serde(skip)]
    empty_since_unix_secs: Option<u64>,
    #[serde(skip)]
    auto_close_failures: u32,
    #[serde(skip)]
    auto_close_retry_at: u64,
    #[serde(skip)]
    auto_close_gave_up: bool,
}

impl HostedBreakout {
    fn opened(
        breakout_id: i64,
        parent_channel_id: String,
        clan_id: i64,
        rooms: Vec<i64>,
        owner_user_id: i64,
        invitees: Vec<i64>,
        opened_at_unix_secs: u64,
    ) -> Self {
        Self {
            breakout_id,
            parent_channel_id,
            rooms,
            had_occupants: false,
            owner_user_id,
            opened_at_unix_secs,
            pending_invitees: invitees.clone(),
            invitees,
            clan_id,
            closed_signal: false,
            empty_since_unix_secs: None,
            auto_close_failures: 0,
            auto_close_retry_at: 0,
            auto_close_gave_up: false,
        }
    }

    fn note_auto_close_failure(&mut self, permanent: bool, now_unix_secs: u64) {
        self.auto_close_failures += 1;
        let retry_delay = BREAKOUT_AUTO_CLOSE_RETRY_SECS
            .get(self.auto_close_failures as usize - 1)
            .filter(|_| !permanent);
        match retry_delay {
            Some(delay) => self.auto_close_retry_at = now_unix_secs.saturating_add(*delay),
            None => self.auto_close_gave_up = true,
        }
    }
}

#[derive(Debug, Default)]
struct HostedRoomsObservation {
    occupants: HashSet<i64>,
    parent_members: HashSet<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostedBreakoutPlan {
    Keep,
    RecheckAt(u64),
    Close,
}

fn active_voice_member_ids(members: &[crate::VoiceMember]) -> impl Iterator<Item = i64> + '_ {
    members
        .iter()
        .map(|member| member.user_id.0)
        .filter(|&user_id| user_id > 0)
}

fn observe_hosted_rooms(
    hosted: &HostedBreakout,
    list: &crate::ChannelList,
) -> Option<HostedRoomsObservation> {
    if hosted.rooms.is_empty() {
        return None;
    }
    let parent_id = crate::ChannelId(hosted.parent_channel_id.parse::<i64>().ok()?);
    let clan_id = if hosted.clan_id > 0 {
        ClanId(hosted.clan_id)
    } else {
        list.linkable_channel(parent_id)?.clan_id
    };
    if !list.is_clan_extras_loaded(clan_id) || list.categories_for_clan(clan_id).is_empty() {
        return None;
    }
    let members_of = |channel_id: crate::ChannelId| {
        list.channel(clan_id, channel_id)
            .map(|channel| active_voice_member_ids(&channel.voice_members).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let invited: HashSet<i64> = hosted.invitees.iter().copied().collect();
    Some(HostedRoomsObservation {
        occupants: hosted
            .rooms
            .iter()
            .flat_map(|&room_id| members_of(crate::ChannelId(room_id)))
            .filter(|user_id| invited.is_empty() || invited.contains(user_id))
            .collect(),
        parent_members: members_of(parent_id).into_iter().collect(),
    })
}

fn plan_hosted_breakout(
    hosted: &mut HostedBreakout,
    observation: Option<&HostedRoomsObservation>,
    now_unix_secs: u64,
) -> (bool, HostedBreakoutPlan) {
    let Some(observation) = observation else {
        hosted.empty_since_unix_secs = None;
        return (false, HostedBreakoutPlan::Keep);
    };
    let pending_before = hosted.pending_invitees.len();
    hosted
        .pending_invitees
        .retain(|user_id| !observation.occupants.contains(user_id));
    let mut dirty = hosted.pending_invitees.len() != pending_before;
    if !observation.occupants.is_empty() {
        dirty |= !hosted.had_occupants;
        hosted.had_occupants = true;
        hosted.empty_since_unix_secs = None;
        hosted.auto_close_failures = 0;
        hosted.auto_close_retry_at = 0;
        hosted.auto_close_gave_up = false;
        return (dirty, HostedBreakoutPlan::Keep);
    }
    if hosted.auto_close_gave_up {
        return (dirty, HostedBreakoutPlan::Keep);
    }
    let response_deadline = hosted
        .opened_at_unix_secs
        .saturating_add(BREAKOUT_INVITE_RESPONSE_SECS);
    let invitee_waiting = !hosted.had_occupants
        || hosted
            .pending_invitees
            .iter()
            .any(|user_id| observation.parent_members.contains(user_id));
    if invitee_waiting
        && !hosted.closed_signal
        && hosted.opened_at_unix_secs > 0
        && now_unix_secs < response_deadline
    {
        hosted.empty_since_unix_secs = None;
        return (dirty, HostedBreakoutPlan::RecheckAt(response_deadline));
    }
    let empty_since = *hosted.empty_since_unix_secs.get_or_insert(now_unix_secs);
    let close_at = empty_since
        .saturating_add(BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        .max(hosted.auto_close_retry_at);
    if now_unix_secs >= close_at {
        (dirty, HostedBreakoutPlan::Close)
    } else {
        (dirty, HostedBreakoutPlan::RecheckAt(close_at))
    }
}

fn breakout_invitees(
    assignments: &[Vec<i64>],
    participants: &[VoiceParticipant],
    host_user_id: Option<i64>,
) -> Vec<i64> {
    let mut seen = HashSet::new();
    let assigned: Vec<i64> = assignments.iter().flatten().copied().collect();
    let candidates = if assigned.is_empty() {
        participants
            .iter()
            .filter(|participant| !participant.is_local && !participant.is_agent)
            .filter_map(|participant| participant.identity.parse::<i64>().ok())
            .collect()
    } else {
        assigned
    };
    candidates
        .into_iter()
        .filter(|&user_id| user_id > 0 && Some(user_id) != host_user_id)
        .filter(|user_id| seen.insert(*user_id))
        .collect()
}

fn agent_request_channel_id(channel_key: &str, external_meeting: bool) -> Option<i64> {
    if external_meeting {
        Some(0)
    } else {
        channel_key.parse::<i64>().ok()
    }
}

fn participant_rosters_differ(old: &[VoiceParticipant], new: &[VoiceParticipant]) -> bool {
    old.len() != new.len()
        || old.iter().zip(new).any(|(before, after)| {
            before.identity != after.identity
                || before.name != after.name
                || before.metadata_name != after.metadata_name
                || before.is_local != after.is_local
                || before.is_agent != after.is_agent
        })
}

fn breakout_now_secs() -> u64 {
    crate::message_time::unix_now_seconds().max(0) as u64
}

fn current_user_id(cx: &App) -> Option<i64> {
    crate::BadgeService::try_global(cx)
        .and_then(|badges| badges.read(cx).current_user_id(cx))
        .map(|user_id| user_id.0)
        .filter(|&id| id > 0)
}

fn retain_hosted_breakouts_for_user(
    hosted_breakouts: &mut HashMap<String, HostedBreakout>,
    user_id: i64,
) -> bool {
    let before = hosted_breakouts.len();
    hosted_breakouts.retain(|_, hosted| hosted.owner_user_id == user_id);
    hosted_breakouts.len() != before
}

const MAX_CUSTOM_VTBG_BYTES: u64 = 20 * 1024 * 1024;
const MAX_CUSTOM_VTBG_WIDTH: u32 = 1280;
const MAX_CUSTOM_VTBG_HEIGHT: u32 = 720;
const MAX_CUSTOM_VTBG_NAME_CHARS: usize = 32;

fn custom_virtual_backgrounds_dir() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("mezon")
        .join("virtual_backgrounds")
}

fn custom_virtual_background_name(source: &std::path::Path) -> String {
    let raw = source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Custom");
    raw.chars().take(MAX_CUSTOM_VTBG_NAME_CHARS).collect()
}

fn import_custom_virtual_background_into(
    source: &std::path::Path,
    dest_dir: &std::path::Path,
) -> Result<crate::CustomVirtualBackground, String> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    let meta =
        std::fs::metadata(source).map_err(|err| format!("Could not read selected image: {err}"))?;
    if meta.len() == 0 {
        return Err("Selected image file is empty.".into());
    }
    if meta.len() > MAX_CUSTOM_VTBG_BYTES {
        return Err("Background image must be 20 MB or smaller.".into());
    }
    let bytes =
        std::fs::read(source).map_err(|err| format!("Could not read selected image: {err}"))?;
    let img = image::load_from_memory(&bytes).map_err(|_| {
        "Unsupported or invalid image file. Choose a PNG, JPEG, or WebP image.".to_string()
    })?;
    let processed = if img.width() > MAX_CUSTOM_VTBG_WIDTH || img.height() > MAX_CUSTOM_VTBG_HEIGHT
    {
        img.resize(
            MAX_CUSTOM_VTBG_WIDTH,
            MAX_CUSTOM_VTBG_HEIGHT,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };

    std::fs::create_dir_all(dest_dir)
        .map_err(|err| format!("Could not create background storage folder: {err}"))?;

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = format!("bg-{now_ms}-{seq}");
    let dest_path = dest_dir.join(format!("{id}.png"));
    let partial_path = dest_dir.join(format!("{id}.png.part"));

    processed
        .save_with_format(&partial_path, image::ImageFormat::Png)
        .map_err(|err| {
            let _ = std::fs::remove_file(&partial_path);
            format!("Could not save background image: {err}")
        })?;
    std::fs::rename(&partial_path, &dest_path).map_err(|err| {
        let _ = std::fs::remove_file(&partial_path);
        format!("Could not finalize background image: {err}")
    })?;

    Ok(crate::CustomVirtualBackground {
        id,
        name: custom_virtual_background_name(source),
        path: dest_path,
    })
}

fn hosted_breakouts_path(user_id: i64) -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("mezon")
        .join(format!("hosted_breakouts_{user_id}.json"))
}

fn load_hosted_breakouts(user_id: i64) -> HashMap<String, HostedBreakout> {
    if cfg!(test) {
        return HashMap::new();
    }
    let bytes = match std::fs::read(hosted_breakouts_path(user_id)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return HashMap::new(),
        Err(error) => {
            tracing::warn!(%error, "could not read hosted breakout rooms");
            return HashMap::new();
        }
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        tracing::warn!(%error, "saved hosted breakout rooms are unreadable; starting without them");
        HashMap::new()
    })
}

fn save_hosted_breakouts(user_id: i64, hosted: &HashMap<String, HostedBreakout>) {
    if cfg!(test) {
        return;
    }
    let path = hosted_breakouts_path(user_id);
    if hosted.is_empty() {
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not remove saved hosted breakout rooms");
        }
        return;
    }
    if let Err(error) = crate::upload_jobs::write_private(&path, hosted) {
        tracing::warn!(%error, "could not save hosted breakout rooms");
    }
}

enum HostedBreakoutsWrite {
    Replace(i64, HashMap<String, HostedBreakout>),
    Add(i64, String, HostedBreakout),
}

impl HostedBreakoutsWrite {
    fn apply(self) {
        match self {
            Self::Replace(user_id, hosted) => save_hosted_breakouts(user_id, &hosted),
            Self::Add(user_id, parent, hosted) => {
                let mut saved = load_hosted_breakouts(user_id);
                saved.insert(parent, hosted);
                save_hosted_breakouts(user_id, &saved);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakoutInvite {
    Assigned { room_id: String },
    Choose { rooms: Vec<String> },
    Return,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakoutNotice {
    Invited,
    Opened(usize),
    Closed,
    Failed(String),
}

#[derive(Debug, Clone)]
struct BreakoutRoom {
    parent_channel_id: String,
    parent_label: String,
    room_id: String,
}

#[derive(Clone)]
enum MeetTokenSource {
    Channel {
        api: Arc<AppApi>,
        channel_id: String,
    },
    External {
        client: Arc<MezonClient>,
        gw_base: String,
        code: String,
        username: String,
    },
}

impl MeetTokenSource {
    async fn fetch(
        &self,
        metadata: &str,
    ) -> anyhow::Result<mezon_proto::api::GenerateMeetTokenResponse> {
        match self {
            Self::Channel { api, channel_id } => {
                api.generate_meet_token(channel_id, SFU_TOKEN_ROOM_NAME, metadata, None)
                    .await
            }
            Self::External {
                client,
                gw_base,
                code,
                username,
            } => {
                let token = client
                    .generate_meet_token_external(gw_base, code, username, metadata)
                    .await?;
                Ok(mezon_proto::api::GenerateMeetTokenResponse {
                    token,
                    url: String::new(),
                })
            }
        }
    }
}

#[derive(Clone)]
pub enum VoiceRenderFrame {
    Image(Arc<RenderImage>),
    #[cfg(target_os = "macos")]
    Surface(mezon_voice::VideoSurface),
}

impl VoiceRenderFrame {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Image(image) => {
                let s = image.size(0);
                (s.width.0 as u32, s.height.0 as u32)
            }
            #[cfg(target_os = "macos")]
            Self::Surface(surface) => surface.dimensions(),
        }
    }
}

struct CachedRenderFrame {
    seq: u64,
    frame: VoiceRenderFrame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceWaitingUser {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub avatar: String,
    pub create_time_seconds: i64,
}

#[derive(Debug, Clone)]
struct VoiceWaitingJoin {
    channel_id: String,
    clan_id: String,
    channel_label: String,
    role: SfuRole,
    ws_url: String,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceConnection {
    Idle,
    Connecting { channel_id: String, clan_id: String },
    Connected { channel_id: String, clan_id: String },
    Failed { channel_id: String, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceCallStatus {
    Stable,
    WeakNetwork,
    Reconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceModerationError {
    MuteFailed,
    KickFailed,
    AgentFailed,
}

#[derive(Clone, Copy)]
enum ModerationAction {
    Mute,
    Kick,
}

impl ModerationAction {
    fn error(self) -> VoiceModerationError {
        match self {
            ModerationAction::Mute => VoiceModerationError::MuteFailed,
            ModerationAction::Kick => VoiceModerationError::KickFailed,
        }
    }
}

impl VoiceConnection {
    pub fn active_channel_id(&self) -> Option<&str> {
        match self {
            VoiceConnection::Connecting { channel_id, .. }
            | VoiceConnection::Connected { channel_id, .. } => Some(channel_id),
            _ => None,
        }
    }

    pub fn connected_channel(&self) -> Option<(&str, &str)> {
        match self {
            VoiceConnection::Connected {
                channel_id,
                clan_id,
            } => Some((channel_id, clan_id)),
            _ => None,
        }
    }

    pub fn active_channel(&self) -> Option<(&str, &str)> {
        match self {
            VoiceConnection::Connecting {
                channel_id,
                clan_id,
            }
            | VoiceConnection::Connected {
                channel_id,
                clan_id,
            } => Some((channel_id, clan_id)),
            _ => None,
        }
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self, VoiceConnection::Connecting { .. })
    }

    fn mark_connected(&mut self) -> bool {
        let VoiceConnection::Connecting {
            channel_id,
            clan_id,
        } = self
        else {
            return false;
        };
        let channel_id = std::mem::take(channel_id);
        let clan_id = std::mem::take(clan_id);
        *self = VoiceConnection::Connected {
            channel_id,
            clan_id,
        };
        true
    }
}

pub struct VoiceStore {
    api: Arc<AppApi>,
    connection: VoiceConnection,
    call_status: VoiceCallStatus,
    channel_label: String,
    mic_enabled: bool,
    camera_enabled: bool,
    virtual_background: mezon_voice::VirtualBackgroundMode,
    beauty: mezon_voice::BeautySettings,
    custom_virtual_backgrounds: Vec<crate::CustomVirtualBackground>,
    screen_share_enabled: bool,
    noise_suppression_enabled: bool,
    noise_suppression_status: Option<NoiseSuppressionStatus>,
    noise_suppression_started: Option<Instant>,
    noise_suppression_generation: u64,
    focused_tile: Option<String>,
    auto_focused_screen: Option<String>,
    fullscreen_screen: Option<u64>,
    screen_draw: ScreenDrawState,
    screen_draw_editor: Option<(u64, gpui::AnyView)>,
    desktop_draw: Option<Entity<DesktopDraw>>,
    pip: Option<PipWindow>,
    pip_dismissed: bool,
    pip_presentation: Option<u64>,
    tracked_local_screen_share: bool,
    room_name: String,
    participant_menu: Option<(String, gpui::Point<gpui::Pixels>)>,
    pending_kick: Option<(String, String)>,
    pending_removals: HashMap<String, Instant>,
    moderation_error: Option<VoiceModerationError>,
    muted_by_moderator: bool,
    agent_pending: bool,
    participants: Vec<VoiceParticipant>,
    participant_roster_revision: u64,
    join_ranks: Vec<String>,
    speak_ranks: HashMap<String, u64>,
    speak_seq: u64,
    raised_hands: Vec<String>,
    raised_hand_timers: HashMap<String, Task<()>>,
    recording_users: Vec<String>,
    recording_user_timers: HashMap<String, Task<()>>,
    recording_announced: Option<RecordingAnnouncement>,
    _recording_announce: Option<Task<()>>,
    raising_hand_player: Option<AudioPlayer>,
    raising_hand_sound_loading: bool,
    join_voice_player: Option<AudioPlayer>,
    join_voice_sound_loading: bool,
    give_flower_player: Option<AudioPlayer>,
    give_flower_sound_loading: bool,
    join_request_player: Option<AudioPlayer>,
    join_request_sound_loading: bool,
    join_sound_baseline_set: bool,
    awaiting_room_snapshot: bool,
    last_reaction_send: Option<Instant>,
    last_flower_send: Option<Instant>,
    last_flower_effect_at: Option<Instant>,
    shown_flowers: HashMap<String, Instant>,
    flower_seq: u64,
    active_sounds: HashMap<String, ActiveSound>,
    sound_throttle: HashMap<String, Instant>,
    sound_cache: Vec<(String, Arc<DecodedPcm>)>,
    sound_preview: Option<SoundPreview>,
    displayed_reactions: Vec<DisplayedReaction>,
    displayed_flowers: Vec<DisplayedFlower>,
    reaction_seq: u64,
    last_emoji_at: Option<Instant>,
    session: Option<VoiceSession>,
    session_generation: u64,
    reconnect_generation: u64,
    reconnect_token_fetches: u32,
    reconnect_attempts: u32,
    reconnect_healthy_since: Option<Instant>,
    current_sfu_url: String,
    sfu_failover_attempted: bool,
    frame_store: Option<Arc<VideoFrameStore>>,
    camera_devices: Vec<CameraDeviceInfo>,
    device_menu: Option<DeviceMenuKind>,
    device_submenu: Option<DeviceKind>,
    _camera_enum_task: Option<Task<()>>,
    render_cache: Mutex<HashMap<u64, CachedRenderFrame>>,
    pending_texture_drops: Mutex<Vec<Arc<RenderImage>>>,
    pending_texture_replaces: Mutex<Vec<Arc<RenderImage>>>,
    pending_texture_work: AtomicBool,
    external_meeting: Option<(ExternalMeeting, MeetTokenSource)>,
    breakout_room: Option<BreakoutRoom>,
    breakout_invite: Option<(String, BreakoutInvite)>,
    hosted_breakouts: HashMap<String, HostedBreakout>,
    closing_breakouts: HashSet<i64>,
    breakout_recheck: Option<(u64, Task<()>)>,
    hosted_breakouts_save: Option<Task<()>>,
    hosted_breakouts_save_dirty: bool,
    hosted_breakouts_user: Option<i64>,
    hosted_breakouts_ready: bool,
    hosted_breakouts_flush: VecDeque<HostedBreakoutsWrite>,
    _hosted_breakouts_load: Option<Task<()>>,
    breakout_parents: HashSet<String>,
    breakout_pending: bool,
    meeting_chat: Vec<MeetingChatMessage>,
    meeting_chat_seq: u64,
    live_comments_hidden: bool,
    live_comment_expiry_at: Option<Instant>,
    _live_comment_expiry: Option<Task<()>>,
    role: SfuRole,
    ptt_active: bool,
    ptt_held: bool,
    hold_to_talk: bool,
    ptt_hint_dismissed: bool,
    network_warning_dismissed: bool,
    pending_join_role: Option<(String, SfuRole)>,
    join_role_menu_open: bool,
    last_screen_share: Option<(PickedScreen, bool)>,
    screen_share_pending: bool,
    screen_share_mode: ScreenShareMode,
    link_copied: bool,
    recording: RecordingState,
    recording_elapsed: Duration,
    recording_stalled: bool,
    member_strip_visible: bool,
    waiting_join: Option<VoiceWaitingJoin>,
    waiting_users: Vec<VoiceWaitingUser>,
    waiting_reviewing_user: Option<i64>,
    _waiting_review_task: Option<Task<()>>,
    recording_avatars: HashMap<String, RecordingAvatar>,
    #[cfg(debug_assertions)]
    simulated_participants: Vec<VoiceParticipant>,
    _recording_tick: Option<Task<()>>,
    _recording_start: Option<Task<()>>,
    _events_task: Option<Task<()>>,
    _reconnect_watch_task: Option<Task<()>>,
    _link_copied_reset: Option<Task<()>>,
    _app_quit_subscription: Subscription,
    _channel_list_subscription: Option<Subscription>,
    _recording_announcement: Subscription,
}

#[derive(Clone)]
struct VoiceReconnectSnapshot {
    channel_id: String,
    metadata: String,
    clan_id: String,
    ws_url: String,
    input_device_id: Option<String>,
    output_device_id: Option<String>,
    camera_device_id: Option<String>,
    mic_enabled: bool,
    camera_enabled: bool,
    virtual_background: mezon_voice::VirtualBackgroundMode,
    beauty: mezon_voice::BeautySettings,
    screen_share: Option<(PickedScreen, bool)>,
}

struct PipWindow {
    handle: gpui::AnyWindowHandle,
}

struct ActiveSound {
    _player: Option<AudioPlayer>,
    _remove_timer: Option<Task<()>>,
    _fetch_task: Option<Task<()>>,
}

struct SoundPreview {
    url: String,
    _player: Option<AudioPlayer>,
    _end_timer: Option<Task<()>>,
    _fetch_task: Option<Task<()>>,
    _tick_task: Option<Task<()>>,
}

pub struct DisplayedReaction {
    pub seq: u64,
    pub emoji_src: String,
    pub display_name: String,
    pub left: f32,
    pub drift: f32,
    pub duration: Duration,
    _remove_timer: Task<()>,
}

pub struct DisplayedFlower {
    pub key: String,
    pub started_at: Instant,
    pub caption: SharedString,
    _remove_timer: Task<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingState {
    #[default]
    Idle,
    Starting,
    Recording,
    Stopping,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingToast {
    Saved(std::path::PathBuf),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceStoreEvent {
    RecordingFinished(RecordingToast),
    RecordingVideoUnavailable,
    RemovedFromChannel(RemovalCause),
    MediaRefused(MediaRefusal),
    Breakout(BreakoutNotice),
}

impl EventEmitter<VoiceStoreEvent> for VoiceStore {}

pub(crate) fn resolve_clan_member_sender(
    clan_id: ClanId,
    user_id: UserId,
    cx: &App,
) -> Option<(String, String)> {
    let store = ClanMembersStore::try_global(cx)?;
    let member = store.read(cx).member(clan_id, user_id)?;
    let name = member.name();
    if name.is_empty() {
        return None;
    }
    Some((name.to_owned(), member.avatar().to_owned()))
}

struct GlobalVoiceStore(Entity<VoiceStore>);
impl Global for GlobalVoiceStore {}

impl VoiceStore {
    fn display_name_for(&self, participant: &VoiceParticipant, cx: &App) -> String {
        let resolved = self.resolve_reaction_name(&participant.identity, cx);
        if !resolved.is_empty() {
            return resolved;
        }
        if participant.name.chars().all(|c| c.is_ascii_digit()) {
            return String::new();
        }
        participant.name.clone()
    }
}

#[cfg(debug_assertions)]
const SIMULATED_SCREEN_KEY: u64 = u64::MAX - 1;

#[cfg(debug_assertions)]
#[derive(Debug, Clone, Copy)]
pub struct SimulatedCall {
    pub screenshare: bool,
    pub focus: bool,
    pub fullscreen: bool,
    pub member_strip: bool,
}

#[cfg(debug_assertions)]
impl Default for SimulatedCall {
    fn default() -> Self {
        Self {
            screenshare: false,
            focus: false,
            fullscreen: false,
            member_strip: true,
        }
    }
}

const RECORDING_AVATAR_PX: u32 = 256;

const RECORDING_AVATAR_MAX_ATTEMPTS: u8 = 3;

const RECORDING_AVATAR_WARMUP: Duration = Duration::from_millis(1_500);

const RECORDING_AVATAR_WARMUP_STEP: Duration = Duration::from_millis(50);

#[derive(Default)]
struct RecordingAvatar {
    url: String,
    image: Option<Arc<mezon_voice::compose::AvatarImage>>,
    loading: bool,
    attempts: u8,
}

impl RecordingAvatar {
    fn claim(&mut self, url: &str) -> bool {
        if self.url != url {
            *self = Self {
                url: url.to_string(),
                ..Self::default()
            };
        }
        if self.loading || self.image.is_some() || self.attempts >= RECORDING_AVATAR_MAX_ATTEMPTS {
            return false;
        }
        self.loading = true;
        true
    }

    fn settle(&mut self, url: &str, image: Option<Arc<mezon_voice::compose::AvatarImage>>) {
        if self.url != url {
            return;
        }
        self.loading = false;
        match image {
            Some(image) => {
                self.image = Some(image);
                self.attempts = 0;
            }
            None => self.attempts += 1,
        }
    }
}

async fn load_avatar(url: &str) -> Option<Arc<mezon_voice::compose::AvatarImage>> {
    let (bytes, _) = mezon_client::transport_runtime::fetch_bytes(url)
        .await
        .map_err(|error| tracing::warn!("could not fetch a recording avatar: {error}"))
        .ok()?;
    let decoded = image::load_from_memory(&bytes)
        .map_err(|error| tracing::warn!("could not decode a recording avatar: {error}"))
        .ok()?
        .thumbnail(RECORDING_AVATAR_PX, RECORDING_AVATAR_PX)
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    let mut bgra = decoded.into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(mezon_voice::compose::AvatarImage {
        width,
        height,
        bgra,
    }))
}

fn solo_tile_for(
    fullscreen_screen: Option<u64>,
    member_strip_visible: bool,
    focused_tile: Option<&str>,
    participants: &[VoiceParticipant],
) -> Option<String> {
    if let Some(key) = fullscreen_screen {
        return participants
            .iter()
            .find(|p| p.screenshare == Some(key))
            .map(|p| screen_tile_id(&p.session_id));
    }
    if !member_strip_visible {
        return focused_tile.map(str::to_string);
    }
    None
}

fn initial_of(name: &str) -> String {
    name.chars()
        .next()
        .and_then(|c| c.to_uppercase().next())
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".to_string())
}

pub fn screen_tile_id(identity: &str) -> String {
    format!("{identity}\u{1}screen")
}

pub fn camera_tile_id(identity: &str) -> String {
    format!("{identity}\u{1}camera")
}

#[derive(Debug, PartialEq)]
enum ScreenAutoFocus {
    Keep,
    Clear,
    Focus(String),
}

fn default_focus_tile_for(participants: &[VoiceParticipant]) -> Option<String> {
    if let Some(p) = participants.iter().find(|p| p.screenshare.is_some()) {
        return Some(screen_tile_id(&p.session_id));
    }
    if let Some(p) = participants.iter().find(|p| p.camera.is_some()) {
        return Some(camera_tile_id(&p.session_id));
    }
    participants.first().map(|p| camera_tile_id(&p.session_id))
}

fn screen_auto_focus_transition(
    participants: &[VoiceParticipant],
    auto_focused: Option<&str>,
) -> ScreenAutoFocus {
    let auto_still_live = auto_focused.is_some_and(|id| {
        participants
            .iter()
            .any(|p| p.screenshare.is_some() && screen_tile_id(&p.session_id) == id)
    });
    if auto_still_live {
        return ScreenAutoFocus::Keep;
    }
    let next = participants
        .iter()
        .find(|p| p.screenshare.is_some())
        .map(|p| screen_tile_id(&p.session_id));
    match next {
        Some(id) => ScreenAutoFocus::Focus(id),
        None if auto_focused.is_some() => ScreenAutoFocus::Clear,
        None => ScreenAutoFocus::Keep,
    }
}

impl VoiceStore {
    pub fn init(api: Arc<AppApi>, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| Self::new(api, cx));
        cx.set_global(GlobalVoiceStore(entity.clone()));
        entity
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalVoiceStore>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalVoiceStore>().map(|g| g.0.clone())
    }

    fn new(api: Arc<AppApi>, cx: &mut Context<Self>) -> Self {
        Self::register_realtime(cx);
        let app_quit_subscription = cx.on_app_quit(|this, cx| {
            tracing::info!("tearing down voice session before app quit");
            this.teardown(None, cx);
            async {}
        });
        // The channel store announces a channel the server stopped listing
        // for us (refetch after a private flip, removal while we were away).
        let recording_announcement =
            cx.observe_self(|this, cx| this.sync_recording_announcement(cx));
        let channel_list_subscription = crate::ChannelList::try_global(cx).map(|channels| {
            cx.subscribe(&channels, |this, _, event, cx| match event {
                crate::ChannelEvent::AccessLost(channel_id) => {
                    this.leave_lost_channel(&channel_id.to_string(), cx);
                }
                crate::ChannelEvent::VoiceMembersChanged(clan_id)
                | crate::ChannelEvent::ClanChannelsLoaded(clan_id) => {
                    this.sync_hosted_breakouts_in_clan(*clan_id, cx);
                }
                _ => {}
            })
        });
        let (virtual_background, beauty, custom_virtual_backgrounds) =
            crate::Settings::try_global(cx)
                .map(|s| {
                    let settings = s.read(cx);
                    let custom: Vec<crate::CustomVirtualBackground> = settings
                        .custom_virtual_backgrounds
                        .iter()
                        .filter(|bg| cfg!(test) || bg.path.is_file())
                        .cloned()
                        .collect();
                    let mode = match &settings.virtual_background {
                        mezon_voice::VirtualBackgroundMode::Custom(path)
                            if !cfg!(test) && !path.is_file() =>
                        {
                            mezon_voice::VirtualBackgroundMode::None
                        }
                        other => other.clone(),
                    };
                    (mode, settings.beauty.clone(), custom)
                })
                .unwrap_or_default();
        Self {
            api,
            connection: VoiceConnection::Idle,
            call_status: VoiceCallStatus::Stable,
            channel_label: String::new(),
            mic_enabled: false,
            camera_enabled: false,
            virtual_background,
            beauty,
            custom_virtual_backgrounds,
            screen_share_enabled: false,
            noise_suppression_enabled: NOISE_SUPPRESSION_DEFAULT_ENABLED,
            noise_suppression_status: None,
            noise_suppression_started: None,
            noise_suppression_generation: 0,
            focused_tile: None,
            auto_focused_screen: None,
            fullscreen_screen: None,
            screen_draw: ScreenDrawState::default(),
            screen_draw_editor: None,
            desktop_draw: None,
            pip: None,
            pip_dismissed: false,
            pip_presentation: None,
            tracked_local_screen_share: false,
            room_name: String::new(),
            participant_menu: None,
            pending_kick: None,
            pending_removals: HashMap::new(),
            moderation_error: None,
            muted_by_moderator: false,
            agent_pending: false,
            participants: Vec::new(),
            participant_roster_revision: 0,
            join_ranks: Vec::new(),
            speak_ranks: HashMap::new(),
            speak_seq: 0,
            raised_hands: Vec::new(),
            raised_hand_timers: HashMap::new(),
            recording_users: Vec::new(),
            recording_user_timers: HashMap::new(),
            recording_announced: None,
            _recording_announce: None,
            raising_hand_player: None,
            raising_hand_sound_loading: false,
            join_voice_player: None,
            join_voice_sound_loading: false,
            give_flower_player: None,
            give_flower_sound_loading: false,
            join_request_player: None,
            join_request_sound_loading: false,
            join_sound_baseline_set: false,
            awaiting_room_snapshot: false,
            last_reaction_send: None,
            last_flower_send: None,
            last_flower_effect_at: None,
            shown_flowers: HashMap::new(),
            flower_seq: 0,
            active_sounds: HashMap::new(),
            sound_throttle: HashMap::new(),
            sound_cache: Vec::new(),
            sound_preview: None,
            displayed_reactions: Vec::new(),
            displayed_flowers: Vec::new(),
            reaction_seq: 0,
            last_emoji_at: None,
            session: None,
            session_generation: 0,
            reconnect_generation: 0,
            reconnect_token_fetches: 0,
            reconnect_attempts: 0,
            reconnect_healthy_since: None,
            current_sfu_url: String::new(),
            sfu_failover_attempted: false,
            frame_store: None,
            camera_devices: Vec::new(),
            device_menu: None,
            screen_share_mode: ScreenShareMode::default(),
            device_submenu: None,
            _camera_enum_task: None,
            render_cache: Mutex::new(HashMap::new()),
            pending_texture_drops: Mutex::new(Vec::new()),
            pending_texture_replaces: Mutex::new(Vec::new()),
            pending_texture_work: AtomicBool::new(false),
            external_meeting: None,
            breakout_room: None,
            breakout_invite: None,
            hosted_breakouts: HashMap::new(),
            closing_breakouts: HashSet::new(),
            breakout_recheck: None,
            hosted_breakouts_save: None,
            hosted_breakouts_save_dirty: false,
            hosted_breakouts_user: None,
            hosted_breakouts_ready: false,
            hosted_breakouts_flush: VecDeque::new(),
            _hosted_breakouts_load: None,
            breakout_parents: HashSet::new(),
            breakout_pending: false,
            meeting_chat: Vec::new(),
            meeting_chat_seq: 0,
            live_comments_hidden: false,
            live_comment_expiry_at: None,
            _live_comment_expiry: None,
            role: SfuRole::Speaker,
            ptt_active: false,
            ptt_held: false,
            hold_to_talk: false,
            ptt_hint_dismissed: false,
            network_warning_dismissed: false,
            pending_join_role: None,
            join_role_menu_open: false,
            last_screen_share: None,
            screen_share_pending: false,
            link_copied: false,
            recording: RecordingState::Idle,
            recording_elapsed: Duration::ZERO,
            recording_stalled: false,
            member_strip_visible: true,
            waiting_join: None,
            waiting_users: Vec::new(),
            waiting_reviewing_user: None,
            _waiting_review_task: None,
            recording_avatars: HashMap::new(),
            #[cfg(debug_assertions)]
            simulated_participants: Vec::new(),
            _recording_tick: None,
            _recording_start: None,
            _events_task: None,
            _reconnect_watch_task: None,
            _link_copied_reset: None,
            _app_quit_subscription: app_quit_subscription,
            _channel_list_subscription: channel_list_subscription,
            _recording_announcement: recording_announcement,
        }
    }

    fn meet_token_metadata(clan_id: &str, cx: &App) -> String {
        let Some(account_store) = AccountStore::try_global(cx) else {
            return meet_token_metadata_from_candidates(&[], &[]);
        };
        let account = account_store.read(cx);
        let me = account.account.as_ref();
        let clan_id = clan_id.parse::<i64>().ok().map(ClanId);
        let profile = account
            .clan_profile
            .as_ref()
            .filter(|p| Some(p.clan_id) == clan_id);
        let member = clan_id.zip(me).and_then(|(clan_id, me)| {
            ClanMembersStore::try_global(cx)
                .and_then(|store| store.read(cx).member(clan_id, UserId(me.user_id)).cloned())
        });
        meet_token_metadata_from_candidates(
            &[
                profile.map(|p| p.nick_name.as_str()).unwrap_or_default(),
                member
                    .as_ref()
                    .map(|m| m.clan_nick.as_str())
                    .unwrap_or_default(),
                member
                    .as_ref()
                    .map(|m| m.user.display_name.as_str())
                    .unwrap_or_default(),
                me.map(|m| m.display_name.as_str()).unwrap_or_default(),
                member
                    .as_ref()
                    .map(|m| m.user.username.as_str())
                    .unwrap_or_default(),
                me.map(|m| m.username.as_str()).unwrap_or_default(),
            ],
            &[
                profile
                    .and_then(|p| p.avatar_url.as_deref())
                    .unwrap_or_default(),
                member
                    .as_ref()
                    .map(|m| m.clan_avatar.as_str())
                    .unwrap_or_default(),
                member
                    .as_ref()
                    .map(|m| m.user.avatar_url.as_str())
                    .unwrap_or_default(),
                me.and_then(|m| m.avatar_url.as_deref()).unwrap_or_default(),
            ],
        )
    }

    pub fn connection(&self) -> &VoiceConnection {
        &self.connection
    }

    pub fn is_waiting_for(&self, channel_id: &str) -> bool {
        self.waiting_join
            .as_ref()
            .is_some_and(|w| w.channel_id == channel_id)
    }

    pub fn waiting_users(&self) -> &[VoiceWaitingUser] {
        &self.waiting_users
    }

    pub fn waiting_reviewing_user(&self) -> Option<i64> {
        self.waiting_reviewing_user
    }

    pub fn cancel_waiting_join(&mut self, cx: &mut Context<Self>) {
        if self.waiting_join.take().is_some() {
            cx.notify();
        }
    }

    pub fn review_waiting_user(&mut self, user_id: i64, approve: bool, cx: &mut Context<Self>) {
        if self.waiting_reviewing_user.is_some() {
            return;
        }
        let Some(channel_id_str) = self.connection.active_channel_id().map(str::to_owned) else {
            return;
        };
        let Ok(channel_id) = channel_id_str.parse::<i64>() else {
            return;
        };
        self.waiting_reviewing_user = Some(user_id);
        cx.notify();

        let api = self.api.clone();
        self._waiting_review_task = Some(cx.spawn(async move |this, cx| {
            let res = api.review_voice_join(channel_id, user_id, approve).await;
            let _ = this.update(cx, |this, cx| {
                this.waiting_reviewing_user = None;
                match res {
                    Ok(_) => {
                        this.waiting_users.retain(|u| u.user_id != user_id);
                    }
                    Err(err) => {
                        tracing::error!("review_voice_join failed: {err:#}");
                    }
                }
                cx.notify();
            });
        }));
    }

    fn handle_voice_join_waiting(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::VoiceJoinWaiting(ev) = event else {
            return;
        };
        if self.external_meeting.is_some() {
            return;
        }
        let channel_id = ev.channel_id.to_string();
        if self.connection.active_channel_id() != Some(channel_id.as_str()) {
            return;
        }
        let before = self.waiting_users.len();
        self.waiting_users.retain(|u| u.user_id != ev.user_id);
        if ev.action == VOICE_JOIN_WAITING_ACTION_REMOVED {
            if self.waiting_users.len() != before {
                cx.notify();
            }
            return;
        }
        self.waiting_users.push(VoiceWaitingUser {
            user_id: ev.user_id,
            username: ev.username.clone(),
            display_name: ev.display_name.clone(),
            avatar: ev.avatar.clone(),
            create_time_seconds: ev.create_time_seconds,
        });
        self.play_join_request_sound(cx);
        cx.notify();
    }

    fn handle_voice_join_reviewed(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::VoiceJoinReviewed(ev) = event else {
            return;
        };
        let channel_id = ev.channel_id.to_string();
        if self.connection.active_channel_id() == Some(channel_id.as_str()) {
            let before = self.waiting_users.len();
            self.waiting_users.retain(|u| u.user_id != ev.user_id);
            if self.waiting_users.len() != before {
                cx.notify();
            }
        }
        let me = crate::BadgeService::try_global(cx)
            .and_then(|badges| badges.read(cx).current_user_id(cx));
        let is_self = me.is_some_and(|id| id == UserId(ev.user_id));
        if !is_self {
            return;
        }
        let matches_waiting = self
            .waiting_join
            .as_ref()
            .is_some_and(|w| w.channel_id == channel_id);
        if !matches_waiting {
            return;
        }
        let Some(waiting) = self.waiting_join.take() else {
            return;
        };
        if ev.approved && !ev.token.is_empty() {
            self.channel_label = waiting.channel_label;
            self.role = waiting.role;
            self.connection = VoiceConnection::Connecting {
                channel_id: waiting.channel_id.clone(),
                clan_id: waiting.clan_id,
            };
            self.call_status = VoiceCallStatus::Stable;
            self.mic_enabled = false;
            self.replace_participants(Vec::new());
            self.join_ranks.clear();
            self.speak_ranks.clear();
            cx.notify();
            let token = mezon_proto::api::GenerateMeetTokenResponse {
                token: ev.token.clone(),
                url: ev.url.clone(),
            };
            self.start_session(
                waiting.ws_url,
                token,
                waiting.channel_id,
                false,
                waiting.input_device_id,
                waiting.output_device_id,
                waiting.camera_device_id,
                cx,
            );
        } else if !ev.approved {
            let locale = current_locale(cx);
            self.connection = VoiceConnection::Failed {
                channel_id: waiting.channel_id,
                message: mezon_i18n::t(&locale, "channelVoice.waiting.declined").to_string(),
            };
            cx.notify();
        }
    }

    pub fn external_meeting(&self) -> Option<&ExternalMeeting> {
        self.external_meeting.as_ref().map(|(meeting, _)| meeting)
    }

    pub fn meeting_chat(&self) -> &[MeetingChatMessage] {
        &self.meeting_chat
    }

    fn in_channel_call(&self) -> bool {
        self.external_meeting.is_none() && self.connection.connected_channel().is_some()
    }

    pub fn live_comments(&self, cx: &App) -> impl Iterator<Item = &MeetingChatMessage> {
        let slice = if self.in_channel_call() {
            let start = self.meeting_chat.len().saturating_sub(LIVE_COMMENT_MAX);
            &self.meeting_chat[start..]
        } else {
            &[]
        };
        let now = (!slice.is_empty()).then(|| cx.background_executor().now());
        slice.iter().filter(move |message| {
            now.is_some_and(|now| {
                now.saturating_duration_since(message.received_at) < LIVE_COMMENT_VISIBLE
            })
        })
    }

    pub fn live_comments_hidden(&self) -> bool {
        self.live_comments_hidden
    }

    pub fn toggle_live_comments_hidden(&mut self, cx: &mut Context<Self>) {
        self.live_comments_hidden = !self.live_comments_hidden;
        cx.notify();
    }

    fn earliest_live_comment_expiry(&self, now: Instant) -> Option<Instant> {
        if !self.in_channel_call() {
            return None;
        }
        let start = self.meeting_chat.len().saturating_sub(LIVE_COMMENT_MAX);
        self.meeting_chat[start..]
            .iter()
            .filter(|message| {
                now.saturating_duration_since(message.received_at) < LIVE_COMMENT_VISIBLE
            })
            .map(|message| message.received_at + LIVE_COMMENT_VISIBLE)
            .min()
    }

    fn arm_live_comment_expiry(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(deadline) = self.earliest_live_comment_expiry(now) else {
            self._live_comment_expiry = None;
            self.live_comment_expiry_at = None;
            return;
        };
        if self._live_comment_expiry.is_some()
            && self
                .live_comment_expiry_at
                .is_some_and(|pending| pending <= deadline)
        {
            return;
        }
        let wait = deadline.saturating_duration_since(now);
        self.live_comment_expiry_at = Some(deadline);
        self._live_comment_expiry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this._live_comment_expiry = None;
                this.live_comment_expiry_at = None;
                cx.notify();
                this.arm_live_comment_expiry(cx);
            });
        }));
    }

    fn resolve_live_comment_sender(&self, user_id: i64, cx: &App) -> Option<(String, String)> {
        let uid = UserId(user_id);
        if let Some((_, clan)) = self.connection.connected_channel()
            && let Ok(clan_id) = clan.parse::<i64>()
            && let Some(resolved) = resolve_clan_member_sender(ClanId(clan_id), uid, cx)
        {
            return Some(resolved);
        }
        if let Some(store) = UsersByUserStore::try_global(cx)
            && let Some(user) = store.read(cx).user(uid)
        {
            let name = if !user.display_name.is_empty() {
                &user.display_name
            } else {
                &user.username
            };
            if !name.is_empty() {
                return Some((name.to_owned(), user.avatar_url.clone()));
            }
        }
        None
    }

    pub fn send_meeting_chat(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let text = text.trim();
        let in_channel = self.in_channel_call();
        if text.is_empty() || (self.external_meeting.is_none() && !in_channel) {
            return false;
        }
        let (id, name, avatar) = AccountStore::try_global(cx)
            .and_then(|account| {
                account.read(cx).account.as_ref().map(|me| {
                    let name = if me.display_name.trim().is_empty() {
                        me.username.clone()
                    } else {
                        me.display_name.clone()
                    };
                    (
                        me.user_id.to_string(),
                        name,
                        me.avatar_url.clone().unwrap_or_default(),
                    )
                })
            })
            .unwrap_or_default();
        let own_user_id = in_channel
            .then(|| {
                AccountStore::try_global(cx)
                    .and_then(|account| account.read(cx).account.as_ref().map(|me| me.user_id))
            })
            .flatten();
        let timestamp_ms = chrono::Utc::now().timestamp_millis();
        let Some((encoded, mut sent)) = encode_meeting_chat(MeetingChatPayload {
            id,
            content: text.to_owned(),
            timestamp: Some(timestamp_ms as f64),
            name,
            avatar,
        }) else {
            return false;
        };
        if in_channel
            && let Some(uid) = own_user_id.filter(|&id| id > 0)
            && let Some((name, avatar)) = self.resolve_live_comment_sender(uid, cx)
        {
            sent.name = name;
            sent.avatar = avatar;
        }
        let session = self.session.as_ref().filter(|_| {
            matches!(self.connection, VoiceConnection::Connected { .. })
                && self.call_status != VoiceCallStatus::Reconnecting
        });
        let Some(session) = session else {
            self.push_meeting_chat(sent, true, MeetingChatStatus::Failed, cx);
            if in_channel {
                self.arm_live_comment_expiry(cx);
            }
            cx.notify();
            return true;
        };
        session.send_room_message(encoded);
        let seq = self.push_meeting_chat(sent, true, MeetingChatStatus::Sending, cx);
        if in_channel {
            self.arm_live_comment_expiry(cx);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(MEETING_CHAT_ACK_TIMEOUT)
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.settle_meeting_chat(Some(seq), MeetingChatStatus::Failed, cx) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn push_meeting_chat(
        &mut self,
        payload: MeetingChatPayload,
        is_me: bool,
        status: MeetingChatStatus,
        cx: &App,
    ) -> u64 {
        let avatar_url = AppConfig::try_global(cx)
            .map(|config| config.own_media_avatar_url(&payload.avatar, 64))
            .unwrap_or_default();
        self.meeting_chat_seq += 1;
        self.meeting_chat.push(MeetingChatMessage {
            seq: self.meeting_chat_seq,
            name: payload.name.into(),
            avatar: payload.avatar,
            avatar_url: avatar_url.into(),
            content: payload.content.into(),
            timestamp_ms: payload
                .timestamp
                .map(|ms| ms as i64)
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis()),
            is_me,
            status,
            received_at: cx.background_executor().now(),
        });
        let overflow = self
            .meeting_chat
            .len()
            .saturating_sub(MEETING_CHAT_HISTORY_LIMIT);
        self.meeting_chat.drain(..overflow);
        self.meeting_chat_seq
    }

    fn mark_meeting_chat_failed(
        message: &mut MeetingChatMessage,
        refresh_live_comment: bool,
        now: Instant,
    ) -> bool {
        message.status = MeetingChatStatus::Failed;
        if refresh_live_comment && message.is_me {
            message.received_at = now;
            true
        } else {
            false
        }
    }

    fn settle_meeting_chat(
        &mut self,
        seq: Option<u64>,
        status: MeetingChatStatus,
        cx: &mut Context<Self>,
    ) -> bool {
        let refresh = status == MeetingChatStatus::Failed && self.in_channel_call();
        let now = cx.background_executor().now();
        let pending = self.meeting_chat.iter_mut().find(|message| {
            message.status == MeetingChatStatus::Sending && seq.is_none_or(|seq| message.seq == seq)
        });
        let Some(message) = pending else {
            return false;
        };
        let rearm = if status == MeetingChatStatus::Failed {
            Self::mark_meeting_chat_failed(message, refresh, now)
        } else {
            message.status = status;
            false
        };
        if rearm {
            self.arm_live_comment_expiry(cx);
        }
        true
    }

    fn fail_pending_meeting_chat(&mut self, cx: &mut Context<Self>) {
        let refresh = self.in_channel_call();
        let now = cx.background_executor().now();
        let mut rearm = false;
        for message in &mut self.meeting_chat {
            if message.status == MeetingChatStatus::Sending {
                rearm |= Self::mark_meeting_chat_failed(message, refresh, now);
            }
        }
        if rearm {
            self.arm_live_comment_expiry(cx);
        }
    }

    pub fn leave_closed_meeting(&mut self, room_id: &str, cx: &mut Context<Self>) {
        let in_meeting = self
            .external_meeting
            .as_ref()
            .is_some_and(|(meeting, _)| meeting.room_id == room_id);
        if in_meeting {
            self.teardown(None, cx);
            cx.notify();
        }
    }

    fn meet_token_source(&self, channel_id: &str) -> MeetTokenSource {
        match &self.external_meeting {
            Some((meeting, source)) if meeting.room_id == channel_id => source.clone(),
            _ => MeetTokenSource::Channel {
                api: self.api.clone(),
                channel_id: channel_id.to_owned(),
            },
        }
    }

    pub fn call_status(&self) -> VoiceCallStatus {
        self.call_status
    }

    pub fn channel_label(&self) -> &str {
        &self.channel_label
    }

    pub fn participants(&self) -> &[VoiceParticipant] {
        &self.participants
    }

    pub fn participant_roster_revision(&self) -> u64 {
        self.participant_roster_revision
    }

    fn replace_participants(&mut self, list: Vec<VoiceParticipant>) {
        if participant_rosters_differ(&self.participants, &list) {
            self.participant_roster_revision = self.participant_roster_revision.wrapping_add(1);
        }
        self.participants = list;
        self.pip_presentation = next_pip_presentation(self.pip_presentation, &self.participants);
    }

    pub fn join_rank(&self, session_id: &str) -> usize {
        self.join_ranks
            .iter()
            .position(|id| id == session_id)
            .unwrap_or(usize::MAX)
    }

    pub fn last_spoke_rank(&self, session_id: &str) -> u64 {
        self.speak_ranks.get(session_id).copied().unwrap_or(0)
    }

    fn track_visual_ranks(&mut self, list: &[VoiceParticipant]) {
        self.join_ranks
            .retain(|id| list.iter().any(|p| p.session_id == *id));
        for p in list {
            if !self.join_ranks.contains(&p.session_id) {
                self.join_ranks.push(p.session_id.clone());
            }
            let was_speaking = self
                .participants
                .iter()
                .any(|old| old.session_id == p.session_id && old.speaking);
            if p.speaking && !was_speaking {
                self.speak_seq += 1;
                self.speak_ranks
                    .insert(p.session_id.clone(), self.speak_seq);
            }
        }
        self.speak_ranks
            .retain(|id, _| list.iter().any(|p| p.session_id == *id));
    }

    pub fn mic_enabled(&self) -> bool {
        self.mic_enabled
    }

    pub fn camera_enabled(&self) -> bool {
        self.camera_enabled
    }

    pub fn screen_share_mode(&self) -> ScreenShareMode {
        self.screen_share_mode
    }

    pub fn set_screen_share_mode(&mut self, mode: ScreenShareMode, cx: &mut Context<Self>) {
        self.device_menu = None;
        self.device_submenu = None;
        if self.screen_share_mode != mode {
            self.screen_share_mode = mode;
            if let Some(session) = &self.session {
                session.set_screen_share_mode(mode);
            }
        }
        cx.notify();
    }

    pub fn screen_share_enabled(&self) -> bool {
        self.screen_share_enabled
    }

    pub fn noise_suppression_enabled(&self) -> bool {
        self.noise_suppression_enabled
    }

    pub fn noise_suppression_loading(&self) -> bool {
        self.noise_suppression_status == Some(NoiseSuppressionStatus::Applying)
    }

    pub fn noise_suppression_status(&self) -> Option<NoiseSuppressionStatus> {
        self.noise_suppression_status
    }

    pub fn toggle_noise_suppression(&mut self, cx: &mut Context<Self>) {
        if self.noise_suppression_loading() {
            return;
        }
        let Some(session) = &self.session else {
            tracing::warn!("Mezon-NS toggle ignored: voice session is not ready");
            self.noise_suppression_status = Some(NoiseSuppressionStatus::Error);
            self.clear_noise_suppression_status_later(cx);
            cx.notify();
            return;
        };
        self.noise_suppression_enabled = !self.noise_suppression_enabled;
        self.noise_suppression_status = Some(NoiseSuppressionStatus::Applying);
        self.noise_suppression_started = Some(Instant::now());
        self.noise_suppression_generation = self.noise_suppression_generation.wrapping_add(1);
        session.set_noise_suppression(
            self.noise_suppression_enabled,
            self.noise_suppression_generation,
        );
        cx.notify();
    }

    fn finish_noise_suppression(
        &mut self,
        generation: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.noise_suppression_generation {
            return;
        }
        self.noise_suppression_started = None;
        let status = match result {
            Ok(()) => {
                if self.noise_suppression_enabled {
                    NoiseSuppressionStatus::Applied
                } else {
                    NoiseSuppressionStatus::Disabled
                }
            }
            Err(error) => {
                tracing::warn!(generation, "Mezon-NS unavailable: {error}");
                self.noise_suppression_enabled = false;
                self.noise_suppression_generation =
                    self.noise_suppression_generation.wrapping_add(1);
                if let Some(session) = &self.session {
                    session.set_noise_suppression(false, self.noise_suppression_generation);
                }
                NoiseSuppressionStatus::Error
            }
        };
        self.noise_suppression_status = Some(status);
        self.clear_noise_suppression_status_later(cx);
        cx.notify();
    }

    fn clear_noise_suppression_status_later(&self, cx: &mut Context<Self>) {
        let current_generation = self.noise_suppression_generation;
        let status = self.noise_suppression_status;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOISE_STATUS_VISIBLE).await;
            this.update(cx, |this, cx| {
                if this.noise_suppression_generation == current_generation
                    && this.noise_suppression_status == status
                {
                    this.noise_suppression_status = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn frame_store(&self) -> Option<Arc<VideoFrameStore>> {
        self.frame_store.clone()
    }

    pub fn begin_screen_recovery_view(
        &self,
        active: bool,
    ) -> Option<mezon_voice::screen_recovery::ScreenViewGuard> {
        let store = self.frame_store.as_ref()?;
        let priority = self.fullscreen_screen.or_else(|| {
            self.participants
                .iter()
                .find(|p| {
                    self.focused_tile.as_deref() == Some(screen_tile_id(&p.session_id).as_str())
                })
                .and_then(|p| p.screenshare)
        });
        Some(store.screen_views.begin(active, priority))
    }

    pub fn render_frame(&self, key: u64) -> Option<VoiceRenderFrame> {
        let store = self.frame_store.as_ref()?;
        if self.fullscreen_screen.is_none_or(|screen| screen == key) {
            store.screen_views.note_rendered(key);
        }
        let cached_seq = self.render_cache.lock().get(&key).map(|entry| entry.seq);
        let Some(frame) = store.take_new(key, cached_seq) else {
            return self
                .render_cache
                .lock()
                .get(&key)
                .map(|entry| entry.frame.clone());
        };
        let seq = frame.seq;
        #[cfg(target_os = "macos")]
        if let Some(surface) = frame.surface {
            let rendered = VoiceRenderFrame::Surface(surface);
            let previous = self.render_cache.lock().insert(
                key,
                CachedRenderFrame {
                    seq,
                    frame: rendered.clone(),
                },
            );
            if let Some(CachedRenderFrame {
                frame: VoiceRenderFrame::Image(image),
                ..
            }) = previous
            {
                self.pending_texture_drops.lock().push(image);
                self.pending_texture_work.store(true, Ordering::Release);
            }
            return Some(rendered);
        }
        let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
        let weak_store = Arc::downgrade(store);
        let recycler = Arc::new(move |buffer| {
            if let Some(store) = weak_store.upgrade() {
                store.recycle(key, buffer);
            }
        });
        let mut render_image = RenderImage::new_recyclable(image::Frame::new(buffer), recycler);
        #[cfg_attr(not(target_os = "macos"), allow(clippy::bind_instead_of_map))]
        let previous_id = self
            .render_cache
            .lock()
            .get(&key)
            .and_then(|entry| match &entry.frame {
                VoiceRenderFrame::Image(image) => Some(image.id),
                #[cfg(target_os = "macos")]
                VoiceRenderFrame::Surface(_) => None,
            });
        if let Some(id) = previous_id {
            render_image = render_image.with_id(id);
        }
        let image = Arc::new(render_image);
        let rendered = VoiceRenderFrame::Image(image.clone());
        let previous = self.render_cache.lock().insert(
            key,
            CachedRenderFrame {
                seq,
                frame: rendered.clone(),
            },
        );
        if previous_id.is_some() {
            let mut replaces = self.pending_texture_replaces.lock();
            if let Some(existing) = replaces.iter_mut().find(|queued| queued.id == image.id) {
                *existing = image.clone();
            } else {
                replaces.push(image.clone());
            }
            self.pending_texture_work.store(true, Ordering::Release);
        } else if let Some(CachedRenderFrame {
            frame: VoiceRenderFrame::Image(previous),
            ..
        }) = previous
        {
            self.pending_texture_drops.lock().push(previous);
            self.pending_texture_work.store(true, Ordering::Release);
        }
        Some(rendered)
    }

    fn evict_stale_render_cache(&self) {
        let mut cache = self.render_cache.lock();
        if cache.is_empty() {
            return;
        }
        let mut live_keys: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for participant in &self.participants {
            if let Some(key) = participant.camera {
                live_keys.insert(key);
            }
            if let Some(key) = participant.screenshare {
                live_keys.insert(key);
            }
        }
        let mut drops = self.pending_texture_drops.lock();
        let previous_drop_count = drops.len();
        cache.retain(|key, entry| {
            if live_keys.contains(key) {
                true
            } else {
                match &entry.frame {
                    VoiceRenderFrame::Image(image) => drops.push(image.clone()),
                    #[cfg(target_os = "macos")]
                    VoiceRenderFrame::Surface(_) => {}
                }
                false
            }
        });
        if drops.len() != previous_drop_count {
            self.pending_texture_work.store(true, Ordering::Release);
        }
    }

    pub fn flush_texture_drops(&self, mut window: Option<&mut Window>, cx: &mut App) {
        if !self.pending_texture_work.swap(false, Ordering::AcqRel) {
            return;
        }
        let drops: Vec<Arc<RenderImage>> = std::mem::take(&mut *self.pending_texture_drops.lock());
        let dropped: HashSet<_> = drops.iter().map(|image| image.id).collect();
        if !dropped.is_empty() {
            self.pending_texture_replaces
                .lock()
                .retain(|image| !dropped.contains(&image.id));
        }
        for image in drops {
            cx.drop_image(image, window.as_deref_mut());
        }
        if window.is_some() {
            let replaces: Vec<Arc<RenderImage>> =
                std::mem::take(&mut *self.pending_texture_replaces.lock());
            for image in replaces {
                cx.update_render_image(&image, window.as_deref_mut());
            }
        } else if !self.pending_texture_replaces.lock().is_empty() {
            self.pending_texture_work.store(true, Ordering::Release);
        }
    }

    pub fn focused_tile(&self) -> Option<&str> {
        self.focused_tile.as_deref()
    }

    pub fn member_strip_visible(&self) -> bool {
        self.member_strip_visible
    }

    pub fn set_member_strip_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.member_strip_visible == visible {
            return;
        }
        self.member_strip_visible = visible;
        self.publish_recording_scene(cx);
        cx.notify();
    }

    pub fn toggle_member_strip(&mut self, cx: &mut Context<Self>) {
        self.set_member_strip_visible(!self.member_strip_visible, cx);
    }

    pub fn link_copied(&self) -> bool {
        self.link_copied
    }

    pub fn mark_link_copied(&mut self, cx: &mut Context<Self>) {
        self.link_copied = true;
        cx.notify();
        self._link_copied_reset = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            this.update(cx, |this, cx| {
                this.link_copied = false;
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn raised_hands(&self) -> &[String] {
        &self.raised_hands
    }

    fn local_user_id(&self) -> Option<String> {
        self.participants
            .iter()
            .find(|p| p.is_local)
            .map(|p| p.identity.clone())
    }

    pub fn is_local_hand_raised(&self) -> bool {
        self.local_user_id()
            .is_some_and(|id| self.raised_hands.contains(&id))
    }

    fn register_realtime(cx: &mut Context<Self>) {
        let entity = cx.entity();
        RealtimeDispatch::global(cx).update(cx, |dispatch, _| {
            dispatch.on(RealtimeKind::VoiceReaction, &entity, |this, event, cx| {
                this.handle_voice_reaction(event, cx)
            });
            dispatch.on(
                RealtimeKind::VoiceInteractive,
                &entity,
                |this, event, cx| this.handle_voice_interactive(event, cx),
            );
            dispatch.on(
                RealtimeKind::UserChannelRemoved,
                &entity,
                |this, event, cx| this.handle_access_lost(event, cx),
            );
            dispatch.on(RealtimeKind::ChannelDeleted, &entity, |this, event, cx| {
                this.handle_access_lost(event, cx)
            });
            dispatch.on(RealtimeKind::UserClanRemoved, &entity, |this, event, cx| {
                this.handle_clan_access_lost(event, cx)
            });
            dispatch.on(RealtimeKind::SfuBreakoutRoom, &entity, |this, event, cx| {
                this.handle_breakout_room(event, cx)
            });
            dispatch.on(
                RealtimeKind::VoiceJoinWaiting,
                &entity,
                |this, event, cx| this.handle_voice_join_waiting(event, cx),
            );
            dispatch.on(
                RealtimeKind::VoiceJoinReviewed,
                &entity,
                |this, event, cx| this.handle_voice_join_reviewed(event, cx),
            );
        });
    }

    /// Kicked out of (or having left) the clan the call runs in ends the
    /// call too — the room went with the clan.
    fn handle_clan_access_lost(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::UserClanRemoved(e) = event else {
            return;
        };
        let me = crate::BadgeService::try_global(cx)
            .and_then(|badges| badges.read(cx).current_user_id(cx));
        if !crate::event_targets_user(&e.user_ids, me) {
            return;
        }
        let Some((channel_id, clan_id)) = self.active_connection_ids() else {
            return;
        };
        if clan_id != e.clan_id.to_string() {
            return;
        }
        self.leave_lost_channel(&channel_id, cx);
    }

    /// Drop the call when the channel it runs in stops being ours: an admin
    /// removed us from a private voice room, or the room was deleted. The
    /// server only checks membership when it mints the meet token (a one
    /// minute JWT), so a session already inside the room would otherwise
    /// outlive the permission that let it in.
    fn handle_access_lost(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let channel_id = match event {
            RealtimeEvent::UserChannelRemoved(e) => {
                let me = crate::BadgeService::try_global(cx)
                    .and_then(|badges| badges.read(cx).current_user_id(cx));
                if !crate::event_targets_user(&e.user_ids, me) {
                    return;
                }
                e.channel_id
            }
            RealtimeEvent::ChannelDeleted(e) => e.channel_id,
            _ => return,
        };
        self.leave_lost_channel(&channel_id.to_string(), cx);
    }

    /// Tear the session down if it is connecting to or connected in
    /// `channel_id`; a call in any other room is left alone.
    pub fn leave_lost_channel(&mut self, channel_id: &str, cx: &mut Context<Self>) {
        if self.connection.active_channel_id() != Some(channel_id) {
            return;
        }
        tracing::info!(channel_id, "leaving voice: access to the channel was lost");
        self.teardown(None, cx);
        cx.notify();
    }

    pub fn breakout_invite(&self) -> Option<&BreakoutInvite> {
        self.breakout_invite.as_ref().map(|(_, invite)| invite)
    }

    pub fn breakout_room_id(&self) -> Option<&str> {
        self.breakout_room
            .as_ref()
            .map(|room| room.room_id.as_str())
    }

    pub fn hosted_breakout(&self, channel_id: &str) -> Option<&HostedBreakout> {
        self.hosted_breakouts.get(channel_id)
    }

    pub fn breakout_pending(&self) -> bool {
        self.breakout_pending
    }

    fn ensure_hosted_breakouts_owner(&mut self, cx: &mut Context<Self>) {
        let user_id = current_user_id(cx);
        if user_id == self.hosted_breakouts_user {
            return;
        }
        self.reset_hosted_breakouts(cx);
        self.hosted_breakouts_user = user_id;
        self._hosted_breakouts_load = user_id.map(|user_id| {
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_spawn(async move { load_hosted_breakouts(user_id) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.finish_hosted_breakouts_load(user_id, loaded, cx);
                });
            })
        });
    }

    fn reset_hosted_breakouts(&mut self, cx: &mut Context<Self>) {
        let hosted = std::mem::take(&mut self.hosted_breakouts);
        if self.hosted_breakouts_ready
            && self.hosted_breakouts_save_dirty
            && let Some(user_id) = self.hosted_breakouts_user
        {
            self.hosted_breakouts_flush
                .push_back(HostedBreakoutsWrite::Replace(user_id, hosted));
        }
        self.closing_breakouts.clear();
        self.breakout_recheck = None;
        self.hosted_breakouts_user = None;
        self.hosted_breakouts_ready = false;
        self.hosted_breakouts_save_dirty = false;
        self._hosted_breakouts_load = None;
        self.start_hosted_breakouts_writer(cx);
    }

    fn finish_hosted_breakouts_load(
        &mut self,
        user_id: i64,
        mut loaded: HashMap<String, HostedBreakout>,
        cx: &mut Context<Self>,
    ) {
        if self.hosted_breakouts_user != Some(user_id) {
            return;
        }
        for write in &self.hosted_breakouts_flush {
            if let HostedBreakoutsWrite::Add(owner, parent, hosted) = write
                && *owner == user_id
            {
                loaded.insert(parent.clone(), hosted.clone());
            }
        }
        retain_hosted_breakouts_for_user(&mut loaded, user_id);
        loaded.retain(|_, hosted| !hosted.rooms.is_empty());
        for (parent, hosted) in loaded {
            self.hosted_breakouts.entry(parent).or_insert(hosted);
        }
        self.hosted_breakouts_ready = true;
        self.start_hosted_breakouts_writer(cx);
        self.sync_hosted_breakouts(cx);
        cx.notify();
    }

    fn persist_hosted_breakouts(&mut self, cx: &mut Context<Self>) {
        self.hosted_breakouts_save_dirty = true;
        self.start_hosted_breakouts_writer(cx);
    }

    fn next_hosted_breakouts_write(&mut self) -> Option<HostedBreakoutsWrite> {
        if let Some(write) = self.hosted_breakouts_flush.pop_front() {
            return Some(write);
        }
        if !self.hosted_breakouts_ready || !self.hosted_breakouts_save_dirty {
            return None;
        }
        self.hosted_breakouts_save_dirty = false;
        self.hosted_breakouts_user
            .map(|user_id| HostedBreakoutsWrite::Replace(user_id, self.hosted_breakouts.clone()))
    }

    fn save_hosted_breakout_for_signed_out_host(
        &mut self,
        owner_user_id: i64,
        parent: String,
        hosted: HostedBreakout,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(
            breakout_id = hosted.breakout_id,
            "breakout rooms opened after the host signed out; saving them for that account"
        );
        self.hosted_breakouts_flush
            .push_back(HostedBreakoutsWrite::Add(owner_user_id, parent, hosted));
        self.start_hosted_breakouts_writer(cx);
    }

    fn start_hosted_breakouts_writer(&mut self, cx: &mut Context<Self>) {
        let has_work = !self.hosted_breakouts_flush.is_empty()
            || (self.hosted_breakouts_ready && self.hosted_breakouts_save_dirty);
        if !has_work || self.hosted_breakouts_save.is_some() {
            return;
        }
        self.hosted_breakouts_save = Some(cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |this, _| {
                    let next = this.next_hosted_breakouts_write();
                    if next.is_none() {
                        this.hosted_breakouts_save = None;
                    }
                    next
                });
                let Ok(Some(write)) = next else {
                    return;
                };
                cx.background_spawn(async move { write.apply() }).await;
            }
        }));
    }

    fn sync_hosted_breakouts_in_clan(&mut self, clan_id: ClanId, cx: &mut Context<Self>) {
        self.ensure_hosted_breakouts_owner(cx);
        if self
            .hosted_breakouts
            .values()
            .any(|hosted| hosted.clan_id == 0 || hosted.clan_id == clan_id.get())
        {
            self.sync_hosted_breakouts(cx);
        }
    }

    fn sync_hosted_breakouts(&mut self, cx: &mut Context<Self>) {
        self.ensure_hosted_breakouts_owner(cx);
        if self.hosted_breakouts.is_empty() {
            self.breakout_recheck = None;
            return;
        }
        if self.breakout_pending {
            return;
        }
        let Some(channels) = crate::ChannelList::try_global(cx) else {
            return;
        };
        let now = breakout_now_secs();
        let list = channels.read(cx);
        let mut dirty = false;
        let mut recheck_at: Option<u64> = None;
        let mut due = Vec::new();
        let mut unobserved_clans = HashSet::new();
        for (parent, hosted) in self.hosted_breakouts.iter_mut() {
            let observation = observe_hosted_rooms(hosted, list);
            if observation.is_none() && hosted.clan_id > 0 && !hosted.rooms.is_empty() {
                unobserved_clans.insert(ClanId(hosted.clan_id));
                let at = now.saturating_add(BREAKOUT_UNOBSERVED_RECHECK_SECS);
                recheck_at = Some(recheck_at.map_or(at, |earliest| earliest.min(at)));
            }
            let (changed, plan) = plan_hosted_breakout(hosted, observation.as_ref(), now);
            dirty |= changed;
            match plan {
                HostedBreakoutPlan::Keep => {}
                HostedBreakoutPlan::RecheckAt(at) => {
                    recheck_at = Some(recheck_at.map_or(at, |earliest| earliest.min(at)));
                }
                HostedBreakoutPlan::Close => due.push((parent.clone(), hosted.breakout_id)),
            }
        }
        if dirty {
            self.persist_hosted_breakouts(cx);
        }
        if !unobserved_clans.is_empty() {
            channels.update(cx, |list, cx| {
                for clan_id in unobserved_clans {
                    list.load_for_clan(clan_id, cx);
                    drop(list.ensure_clan_joined(clan_id, cx));
                }
            });
        }
        self.schedule_hosted_breakout_recheck(recheck_at, now, cx);
        for (parent, breakout_id) in due {
            self.auto_close_hosted_breakout(parent, breakout_id, cx);
        }
    }

    fn schedule_hosted_breakout_recheck(
        &mut self,
        at: Option<u64>,
        now_unix_secs: u64,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = at else {
            self.breakout_recheck = None;
            return;
        };
        if self
            .breakout_recheck
            .as_ref()
            .is_some_and(|(scheduled, _)| *scheduled == at)
        {
            return;
        }
        let delay = Duration::from_secs(at.saturating_sub(now_unix_secs).max(1));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.breakout_recheck = None;
                this.sync_hosted_breakouts(cx);
            });
        });
        self.breakout_recheck = Some((at, task));
    }

    fn auto_close_hosted_breakout(
        &mut self,
        parent: String,
        breakout_id: i64,
        cx: &mut Context<Self>,
    ) {
        if !self.closing_breakouts.insert(breakout_id) {
            return;
        }
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let result = api.sfu_breakout_merge(breakout_id).await;
            let _ = this.update(cx, |this, cx| {
                this.finish_hosted_breakout_auto_close(&parent, breakout_id, result, cx);
            });
        })
        .detach();
    }

    fn finish_hosted_breakout_auto_close(
        &mut self,
        parent: &str,
        breakout_id: i64,
        result: anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.closing_breakouts.remove(&breakout_id);
        let status = result
            .as_ref()
            .err()
            .and_then(api_status_from_error)
            .map(|status| status.code);
        let Some(hosted) = self
            .hosted_breakouts
            .get_mut(parent)
            .filter(|hosted| hosted.breakout_id == breakout_id)
        else {
            return;
        };
        match result {
            Ok(()) => {
                tracing::info!(
                    breakout_id,
                    "breakout rooms closed after every room emptied"
                );
            }
            Err(_) if status == Some(API_NOT_FOUND) => {
                tracing::info!(
                    breakout_id,
                    "breakout rooms were already closed on the server"
                );
            }
            Err(e) => {
                let permanent = status == Some(API_INVALID_ARGUMENT);
                hosted.note_auto_close_failure(permanent, breakout_now_secs());
                let attempts = hosted.auto_close_failures;
                if hosted.auto_close_gave_up {
                    tracing::warn!(
                        breakout_id,
                        attempts,
                        "giving up closing empty breakout rooms automatically: {e:#}"
                    );
                } else {
                    tracing::warn!(
                        breakout_id,
                        attempts,
                        "closing empty breakout rooms failed, will retry: {e:#}"
                    );
                }
                self.sync_hosted_breakouts(cx);
                return;
            }
        }
        self.hosted_breakouts.remove(parent);
        self.persist_hosted_breakouts(cx);
        self.sync_hosted_breakouts(cx);
        cx.notify();
    }

    fn handle_breakout_room(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::SfuBreakoutRoom(event) = event else {
            return;
        };
        if self.external_meeting.is_some() {
            return;
        }
        let Some(parent) = self.breakout_context_channel() else {
            return;
        };
        let signal = breakout_signal_from_event(
            event,
            &parent,
            self.breakout_room.is_some(),
            &self.breakout_parents,
        );
        match signal {
            Some(BreakoutSignal::Invite(invite)) => {
                self.breakout_parents.insert(parent.clone());
                self.breakout_invite = Some((parent, invite));
                cx.emit(VoiceStoreEvent::Breakout(BreakoutNotice::Invited));
                cx.notify();
            }
            Some(BreakoutSignal::Closed) => {
                if let Some(hosted) = self.hosted_breakouts.get_mut(&parent) {
                    hosted.closed_signal = true;
                    self.sync_hosted_breakouts(cx);
                }
                if self.breakout_invite.take().is_some() {
                    cx.notify();
                }
            }
            None => {}
        }
    }

    pub fn dismiss_breakout_invite(&mut self, cx: &mut Context<Self>) {
        if self.breakout_invite.take().is_some() {
            cx.notify();
        }
    }

    fn breakout_context_channel(&self) -> Option<String> {
        match &self.breakout_room {
            Some(room) => Some(room.parent_channel_id.clone()),
            None => self.connection.active_channel_id().map(str::to_owned),
        }
    }

    pub fn accept_breakout_invite(
        &mut self,
        room_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let (parent, invite) = self.breakout_invite.take()?;
        cx.notify();
        if self.breakout_context_channel().as_deref() != Some(parent.as_str()) {
            return None;
        }
        match invite {
            BreakoutInvite::Assigned { room_id } => {
                self.enter_breakout_room(parent, room_id, window, cx)
            }
            BreakoutInvite::Return => self.leave_breakout_room(window, cx),
            BreakoutInvite::Choose { rooms } => {
                let room_id = room_id.filter(|id| rooms.contains(id))?;
                self.enter_breakout_room(parent, room_id, window, cx)
            }
        }
    }

    pub fn return_to_main_room(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        self.breakout_invite = None;
        self.leave_breakout_room(window, cx)
    }

    fn enter_breakout_room(
        &mut self,
        parent: String,
        room_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let (_, clan_id) = self.active_connection_ids()?;
        let room_label = match (clan_id.parse::<i64>(), room_id.parse::<i64>()) {
            (Ok(clan), Ok(room)) => crate::ChannelList::try_global(cx)
                .and_then(|channels| {
                    channels
                        .read(cx)
                        .channel(ClanId(clan), crate::ChannelId(room))
                        .map(|channel| channel.name.clone())
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        let room = BreakoutRoom {
            parent_channel_id: parent,
            parent_label: self.channel_label.clone(),
            room_id: room_id.clone(),
        };
        self.rejoin(
            room_id.clone(),
            clan_id.clone(),
            room_label,
            Some(room),
            window,
            cx,
        );
        Some((clan_id, room_id))
    }

    fn leave_breakout_room(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, String)> {
        let room = self.breakout_room.clone()?;
        let (_, clan_id) = self.active_connection_ids()?;
        self.rejoin(
            room.parent_channel_id.clone(),
            clan_id.clone(),
            room.parent_label,
            None,
            window,
            cx,
        );
        Some((clan_id, room.parent_channel_id))
    }

    fn rejoin(
        &mut self,
        channel_id: String,
        clan_id: String,
        channel_label: String,
        breakout_room: Option<BreakoutRoom>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let role = self.role;
        let (input_device_id, output_device_id, camera_device_id) =
            Self::configured_voice_devices(cx);
        self.begin_join(
            channel_id,
            clan_id,
            channel_label,
            role,
            None,
            breakout_room,
            input_device_id,
            output_device_id,
            camera_device_id,
            window,
            cx,
        );
    }

    pub fn open_breakout_rooms(
        &mut self,
        room_count: u32,
        rule: BreakoutRule,
        assignments: Vec<Vec<i64>>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_hosted_breakouts_owner(cx);
        if self.breakout_pending || self.breakout_room.is_some() || !self.hosted_breakouts_ready {
            return;
        }
        let Some(owner_user_id) = current_user_id(cx) else {
            return;
        };
        let Some((parent, clan_id)) = self
            .connection
            .connected_channel()
            .map(|(channel_id, clan_id)| (channel_id.to_owned(), clan_id.parse::<i64>()))
        else {
            return;
        };
        if self.hosted_breakouts.contains_key(&parent) {
            return;
        }
        let (Ok(parent_channel_id), Ok(clan_id)) = (parent.parse::<i64>(), clan_id) else {
            return;
        };
        let assignments = if rule == BreakoutRule::SelfSelect {
            Vec::new()
        } else {
            assignments
        };
        let invitees = breakout_invitees(&assignments, &self.participants, Some(owner_user_id));
        let list_participants = assignments
            .into_iter()
            .map(|user_ids| mezon_proto::api::SfuBreakoutParticipant {
                channel_id: 0,
                user_ids,
            })
            .collect();
        let request = mezon_proto::api::SfuBreakoutRoomRequest {
            parent_channel_id,
            room_count: room_count as i32,
            break_rule_type: rule as i32,
            list_participants,
        };
        self.breakout_pending = true;
        cx.notify();
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let result = api.sfu_breakout_room(request).await;
            let _ = this.update(cx, |this, cx| {
                this.breakout_pending = false;
                let still_signed_in = current_user_id(cx) == Some(owner_user_id)
                    && this.hosted_breakouts_user == Some(owner_user_id);
                let notice = match result {
                    Ok(response) if response.list_child_rooms.is_empty() => {
                        tracing::warn!(
                            breakout_id = response.breakout_id,
                            "breakout opened without rooms; not tracking it"
                        );
                        BreakoutNotice::Failed(
                            mezon_i18n::t(&current_locale(cx), "channelVoice.breakout.failed")
                                .to_string(),
                        )
                    }
                    Ok(response) => {
                        let opened = response.list_child_rooms.len();
                        let hosted = HostedBreakout::opened(
                            response.breakout_id,
                            parent.clone(),
                            clan_id,
                            response.list_child_rooms,
                            owner_user_id,
                            invitees,
                            breakout_now_secs(),
                        );
                        if !still_signed_in {
                            this.save_hosted_breakout_for_signed_out_host(
                                owner_user_id,
                                parent,
                                hosted,
                                cx,
                            );
                            cx.notify();
                            return;
                        }
                        this.hosted_breakouts.insert(parent, hosted);
                        this.persist_hosted_breakouts(cx);
                        BreakoutNotice::Opened(opened)
                    }
                    Err(e) => {
                        tracing::warn!("open breakout rooms failed: {e:#}");
                        let locale = current_locale(cx);
                        BreakoutNotice::Failed(
                            if api_status_from_error(&e)
                                .is_some_and(|status| status.code == API_FAILED_PRECONDITION)
                            {
                                mezon_i18n::t(&locale, "channelVoice.breakout.notEnoughRooms")
                                    .to_string()
                            } else {
                                breakout_error_message(&e, &locale)
                            },
                        )
                    }
                };
                this.sync_hosted_breakouts(cx);
                if still_signed_in {
                    cx.emit(VoiceStoreEvent::Breakout(notice));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_breakout_rooms(&mut self, cx: &mut Context<Self>) {
        self.ensure_hosted_breakouts_owner(cx);
        if self.breakout_pending {
            return;
        }
        let Some(owner_user_id) = current_user_id(cx) else {
            return;
        };
        let Some((parent, breakout_id)) = self
            .connection
            .connected_channel()
            .and_then(|(channel_id, _)| self.hosted_breakouts.get(channel_id))
            .map(|hosted| (hosted.parent_channel_id.clone(), hosted.breakout_id))
        else {
            return;
        };
        self.breakout_pending = true;
        cx.notify();
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let result = api.sfu_breakout_merge(breakout_id).await;
            let _ = this.update(cx, |this, cx| {
                this.breakout_pending = false;
                if current_user_id(cx) != Some(owner_user_id) {
                    cx.notify();
                    return;
                }
                let gone = match &result {
                    Ok(()) => true,
                    Err(e) => {
                        api_status_from_error(e).is_some_and(|status| status.code == API_NOT_FOUND)
                    }
                };
                let notice = if gone {
                    if this
                        .hosted_breakouts
                        .get(&parent)
                        .is_some_and(|hosted| hosted.breakout_id == breakout_id)
                    {
                        this.hosted_breakouts.remove(&parent);
                        this.persist_hosted_breakouts(cx);
                    }
                    BreakoutNotice::Closed
                } else {
                    let e = result
                        .err()
                        .unwrap_or_else(|| anyhow::anyhow!("merge failed"));
                    tracing::warn!("close breakout rooms failed: {e:#}");
                    BreakoutNotice::Failed(breakout_error_message(&e, &current_locale(cx)))
                };
                this.sync_hosted_breakouts(cx);
                cx.emit(VoiceStoreEvent::Breakout(notice));
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_voice_interactive(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::VoiceInteractive(event) = event else {
            return;
        };
        if event.event_type == VoiceInteractiveEventType::Gift as i32 {
            let Some((channel_id, _)) = self.connection.connected_channel() else {
                return;
            };
            let Ok(joined_channel) = channel_id.parse::<i64>() else {
                return;
            };
            let Some((giver_id, receiver_id, _, _)) = flower_event_from_payload(
                event.event_type,
                event.sender_id,
                event.receiver_id,
                event.voice_channel_id,
                &event.params,
                joined_channel,
            ) else {
                return;
            };
            self.show_flower_effect(giver_id, receiver_id, cx);
            return;
        }
        if event.event_type == VoiceInteractiveEventType::Recording as i32 {
            self.handle_recording_signal(event, cx);
        }
    }

    fn handle_voice_reaction(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::VoiceReaction(msg) = event else {
            return;
        };
        if self
            .connection
            .active_channel_id()
            .and_then(|c| c.parse::<i64>().ok())
            != Some(msg.channel_id)
        {
            return;
        }
        let Some(token) = msg.emojis.first() else {
            return;
        };
        // Drop stream comments and legacy interactive app launch tokens (v2.1.24 and older)
        // so they do not fall through as broken floating emoji reactions.
        if token.starts_with(crate::stream::STREAM_COMMENT_TOKEN_PREFIX)
            || token.starts_with("app:")
        {
            return;
        }
        if let Some(sound_url) = token.strip_prefix("sound:") {
            self.handle_sound_reaction(msg.sender_id.to_string(), sound_url.to_string(), cx);
            return;
        }
        if let Some(receiver_id) = parse_flower_reaction_token(token) {
            let receiver_id = receiver_id.to_string();
            self.show_flower_effect(msg.sender_id.to_string(), receiver_id, cx);
            return;
        }
        let Some(raise) = parse_raise_token(token) else {
            self.handle_emoji_reaction(msg.sender_id.to_string(), token.clone(), cx);
            return;
        };
        let sender_id = msg.sender_id.to_string();
        if raise {
            self.add_raised_hand(sender_id, cx);
            self.play_raise_sound(cx);
        } else {
            self.remove_raised_hand(&sender_id, cx);
        }
    }

    fn add_raised_hand(&mut self, user_id: String, cx: &mut Context<Self>) {
        let inserted = if self.raised_hands.contains(&user_id) {
            false
        } else {
            self.raised_hands.push(user_id.clone());
            true
        };
        let key = user_id.clone();
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RAISE_HAND_TTL).await;
            this.update(cx, |this, cx| this.remove_raised_hand(&key, cx))
                .ok();
        });
        self.raised_hand_timers.insert(user_id, timer);
        if inserted {
            cx.notify();
        }
    }

    fn remove_raised_hand(&mut self, user_id: &str, cx: &mut Context<Self>) {
        let before = self.raised_hands.len();
        self.raised_hands.retain(|h| h != user_id);
        self.raised_hand_timers.remove(user_id);
        if self.raised_hands.len() != before {
            cx.notify();
        }
    }

    pub fn recording_users(&self) -> &[String] {
        &self.recording_users
    }

    fn add_recording_user(&mut self, user_id: String, cx: &mut Context<Self>) {
        let inserted = if self.recording_users.contains(&user_id) {
            false
        } else {
            self.recording_users.push(user_id.clone());
            true
        };
        let key = user_id.clone();
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(RECORDING_INDICATOR_TTL)
                .await;
            this.update(cx, |this, cx| this.remove_recording_user(&key, cx))
                .ok();
        });
        self.recording_user_timers.insert(user_id, timer);
        if inserted {
            cx.notify();
        }
    }

    fn remove_recording_user(&mut self, user_id: &str, cx: &mut Context<Self>) {
        let before = self.recording_users.len();
        self.recording_users.retain(|id| id != user_id);
        self.recording_user_timers.remove(user_id);
        if self.recording_users.len() != before {
            cx.notify();
        }
    }

    fn prune_recording_users(&mut self, cx: &mut Context<Self>) {
        if self.awaiting_room_snapshot || self.participants.is_empty() {
            return;
        }
        let gone: Vec<String> = self
            .recording_users
            .iter()
            .filter(|id| !self.participants.iter().any(|p| &p.identity == *id))
            .cloned()
            .collect();
        for user_id in gone {
            self.remove_recording_user(&user_id, cx);
        }
    }

    fn handle_recording_signal(
        &mut self,
        event: &mezon_proto::realtime::VoiceInteractiveEvent,
        cx: &mut Context<Self>,
    ) {
        if self
            .connection
            .active_channel_id()
            .and_then(|id| id.parse::<i64>().ok())
            != Some(event.voice_channel_id)
        {
            return;
        }
        let Some(recording) = recording_from_params(&event.params) else {
            return;
        };
        let sender_id = event.sender_id.to_string();
        if !recording {
            self.remove_recording_user(&sender_id, cx);
        } else if self.local_user_id().as_deref() != Some(sender_id.as_str())
            || self.recording_announced.is_some()
        {
            self.add_recording_user(sender_id, cx);
        }
    }

    fn sync_recording_announcement(&mut self, cx: &mut Context<Self>) {
        let wanted = if self.recording == RecordingState::Recording {
            self.connection
                .connected_channel()
                .and_then(|(channel_id, clan_id)| {
                    Some((
                        clan_id.parse::<i64>().ok()?,
                        channel_id.parse::<i64>().ok()?,
                    ))
                })
                .zip(self.local_user_id())
                .map(|((clan_id, channel_id), user_id)| RecordingAnnouncement {
                    clan_id,
                    channel_id,
                    user_id,
                })
        } else {
            None
        };
        if wanted == self.recording_announced {
            return;
        }
        if let Some(stopped) = self.recording_announced.take() {
            self._recording_announce = None;
            self.remove_recording_user(&stopped.user_id, cx);
            let api = self.api.clone();
            cx.spawn(async move |_this, _cx| {
                write_recording_state(&api, &stopped, false).await;
            })
            .detach();
        }
        let Some(started) = wanted else {
            return;
        };
        self.recording_announced = Some(started.clone());
        let api = self.api.clone();
        self._recording_announce = Some(cx.spawn(async move |this, cx| {
            loop {
                let refreshed = this.update(cx, |this, cx| {
                    this.add_recording_user(started.user_id.clone(), cx);
                });
                if refreshed.is_err() {
                    break;
                }
                write_recording_state(&api, &started, true).await;
                cx.background_executor()
                    .timer(RECORDING_ANNOUNCE_INTERVAL)
                    .await;
            }
        }));
    }

    pub fn send_raising_hand(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self
            .connection
            .active_channel_id()
            .and_then(|c| c.parse::<i64>().ok())
        else {
            return;
        };
        let Some(user_id) = self.local_user_id() else {
            return;
        };
        if !self.can_send_reaction() {
            return;
        }
        let raise = !self.raised_hands.contains(&user_id);
        let token = if raise {
            format!("raising-up:{user_id}")
        } else {
            format!("raising-down:{user_id}")
        };
        if raise {
            self.add_raised_hand(user_id, cx);
        } else {
            self.remove_raised_hand(&user_id, cx);
        }
        let api = self.api.clone();
        cx.spawn(async move |_this, _cx| {
            if let Err(e) = api.write_voice_reaction(vec![token], channel_id).await {
                tracing::warn!("write_voice_reaction failed: {e}");
            }
        })
        .detach();
    }

    fn can_send_reaction(&mut self) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_reaction_send
            && now.duration_since(last) < REACTION_THROTTLE
        {
            return false;
        }
        self.last_reaction_send = Some(now);
        true
    }

    fn play_raise_sound(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = &self.raising_hand_player {
            player.play();
            return;
        }
        if self.raising_hand_sound_loading {
            return;
        }
        self.raising_hand_sound_loading = true;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(RAISE_HAND_SOUND.to_vec()) })
                .await;
            this.update(cx, |this, _| {
                this.raising_hand_sound_loading = false;
                let Ok(pcm) = decoded else {
                    return;
                };
                let Ok(player) = AudioPlayer::new() else {
                    return;
                };
                player.set_data(pcm);
                player.play();
                this.raising_hand_player = Some(player);
            })
            .ok();
        })
        .detach();
    }

    fn play_flower_sound(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = &self.give_flower_player {
            player.play();
            return;
        }
        if self.give_flower_sound_loading {
            return;
        }
        self.give_flower_sound_loading = true;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(GIVE_FLOWER_SOUND.to_vec()) })
                .await;
            this.update(cx, |this, _| {
                this.give_flower_sound_loading = false;
                let Ok(pcm) = decoded else {
                    return;
                };
                let Ok(player) = AudioPlayer::new() else {
                    return;
                };
                player.set_data(pcm);
                player.play();
                this.give_flower_player = Some(player);
            })
            .ok();
        })
        .detach();
    }

    fn play_join_request_sound(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = &self.join_request_player {
            player.play();
            return;
        }
        if self.join_request_sound_loading {
            return;
        }
        self.join_request_sound_loading = true;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(JOIN_REQUEST_SOUND.to_vec()) })
                .await;
            this.update(cx, |this, _| {
                this.join_request_sound_loading = false;
                let Ok(pcm) = decoded else {
                    return;
                };
                let Ok(player) = AudioPlayer::new() else {
                    return;
                };
                player.set_data(pcm);
                player.set_volume(JOIN_REQUEST_SOUND_VOLUME);
                player.play();
                this.join_request_player = Some(player);
            })
            .ok();
        })
        .detach();
    }

    fn play_join_sound(&mut self, cx: &mut Context<Self>) {
        if self.participants.len() >= VOICE_JOIN_SOUND_SILENT_FROM_MEMBERS {
            return;
        }
        tracing::info!(
            cached = self.join_voice_player.is_some(),
            "join sound requested"
        );
        if let Some(player) = &self.join_voice_player {
            player.play();
            return;
        }
        if self.join_voice_sound_loading {
            return;
        }
        self.join_voice_sound_loading = true;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(JOIN_VOICE_SOUND.to_vec()) })
                .await;
            this.update(cx, |this, _| {
                this.join_voice_sound_loading = false;
                let Ok(pcm) = decoded else {
                    return;
                };
                let Ok(player) = AudioPlayer::new() else {
                    return;
                };
                player.set_data(pcm);
                player.play();
                this.join_voice_player = Some(player);
            })
            .ok();
        })
        .detach();
    }

    pub fn is_sound_active(&self, user_id: &str) -> bool {
        self.active_sounds.contains_key(user_id)
    }

    fn handle_sound_reaction(
        &mut self,
        user_id: String,
        sound_url: String,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        if self
            .sound_throttle
            .get(&user_id)
            .is_some_and(|last| now.duration_since(*last) < SOUND_REACTION_THROTTLE)
        {
            return;
        }
        self.sound_throttle
            .retain(|_, last| now.duration_since(*last) < SOUND_REACTION_THROTTLE);
        self.sound_throttle.insert(user_id.clone(), now);

        if let Some(pcm) = self
            .sound_cache
            .iter()
            .find(|(url, _)| *url == sound_url)
            .map(|(_, pcm)| pcm.clone())
        {
            self.active_sounds.insert(
                user_id.clone(),
                ActiveSound {
                    _player: None,
                    _remove_timer: None,
                    _fetch_task: None,
                },
            );
            self.attach_sound_playback(&user_id, &pcm, cx);
            cx.notify();
            return;
        }

        let key = user_id.clone();
        let fetch_task = cx.spawn(async move |this, cx| {
            let bytes = match mezon_client::transport_runtime::fetch_bytes(&sound_url).await {
                Ok((bytes, _)) => bytes,
                Err(e) => {
                    tracing::warn!("sound reaction fetch failed: {e}");
                    this.update(cx, |this, cx| this.remove_active_sound(&key, cx))
                        .ok();
                    return;
                }
            };
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(bytes) })
                .await;
            this.update(cx, |this, cx| {
                if !this.active_sounds.contains_key(&key) {
                    return;
                }
                match decoded {
                    Ok(pcm) => {
                        let pcm = Arc::new(pcm);
                        this.cache_sound_pcm(sound_url, pcm.clone());
                        this.attach_sound_playback(&key, &pcm, cx);
                    }
                    Err(e) => {
                        tracing::warn!("sound reaction decode failed: {e}");
                        this.remove_active_sound(&key, cx);
                    }
                }
            })
            .ok();
        });
        self.active_sounds.insert(
            user_id,
            ActiveSound {
                _player: None,
                _remove_timer: None,
                _fetch_task: Some(fetch_task),
            },
        );
        cx.notify();
    }

    fn cache_sound_pcm(&mut self, url: String, pcm: Arc<DecodedPcm>) {
        if self.sound_cache.iter().any(|(u, _)| *u == url) {
            return;
        }
        if self.sound_cache.len() >= SOUND_CACHE_CAP {
            self.sound_cache.remove(0);
        }
        self.sound_cache.push((url, pcm));
    }

    fn attach_sound_playback(
        &mut self,
        user_id: &str,
        pcm: &Arc<DecodedPcm>,
        cx: &mut Context<Self>,
    ) {
        let delay = Duration::try_from_secs_f64(pcm.duration_secs()).unwrap_or(Duration::ZERO)
            + SOUND_REACTION_TAIL;
        let player = AudioPlayer::new().ok().inspect(|player| {
            player.set_volume(SOUND_REACTION_VOLUME);
            player.set_data(DecodedPcm {
                samples: pcm.samples.clone(),
                channels: pcm.channels,
                sample_rate: pcm.sample_rate,
            });
            player.play();
        });
        let key = user_id.to_string();
        let remove_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| this.remove_active_sound(&key, cx))
                .ok();
        });
        if let Some(active) = self.active_sounds.get_mut(user_id) {
            active._player = player;
            active._remove_timer = Some(remove_timer);
        }
    }

    fn remove_active_sound(&mut self, user_id: &str, cx: &mut Context<Self>) {
        if self.active_sounds.remove(user_id).is_some() {
            cx.notify();
        }
    }

    pub fn displayed_reactions(&self) -> &[DisplayedReaction] {
        &self.displayed_reactions
    }

    pub fn displayed_flowers(&self) -> &[DisplayedFlower] {
        &self.displayed_flowers
    }

    pub fn flower_caption(&self) -> Option<&SharedString> {
        self.displayed_flowers.last().map(|flower| &flower.caption)
    }

    fn show_flower_effect(
        &mut self,
        giver_id: String,
        receiver_id: String,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let pair = flower_pair_key(&giver_id, &receiver_id);
        if is_duplicate_flower(&mut self.shown_flowers, &pair, now) {
            return;
        }
        self.shown_flowers.insert(pair.clone(), now);
        self.flower_seq = self.flower_seq.wrapping_add(1);
        let key = format!("{pair}:{}", self.flower_seq);
        let play_sound = self
            .last_flower_effect_at
            .is_none_or(|last| now.duration_since(last) >= FLOWER_RATE_LIMIT);
        if play_sound {
            self.last_flower_effect_at = Some(now);
        }
        self.displayed_flowers.clear();
        let giver_name = self.resolve_flower_name(&giver_id, cx);
        let receiver_name = self.resolve_flower_name(&receiver_id, cx);
        let locale = current_locale(cx);
        let local_is_receiver = self.local_user_id().as_deref() == Some(receiver_id.as_str());
        let label = SharedString::from(if local_is_receiver {
            mezon_i18n::t(&locale, "channelVoice.giveFlowerReceived")
                .replace("{{giver}}", &giver_name)
        } else {
            mezon_i18n::t(&locale, "channelVoice.giveFlowerGiven")
                .replace("{{giver}}", &giver_name)
                .replace("{{receiver}}", &receiver_name)
        });
        let expire_key = key.clone();
        let remove_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLOWER_SCENE_TTL).await;
            this.update(cx, |this, cx| {
                this.displayed_flowers
                    .retain(|flower| flower.key != expire_key);
                cx.notify();
            })
            .ok();
        });
        self.displayed_flowers.push(DisplayedFlower {
            key,
            started_at: Instant::now(),
            caption: label,
            _remove_timer: remove_timer,
        });
        if play_sound {
            self.play_flower_sound(cx);
        }
        cx.notify();
    }

    fn resolve_flower_name(&self, user_id: &str, cx: &App) -> String {
        let clan_id = self
            .connection
            .connected_channel()
            .and_then(|(_, clan)| clan.parse::<i64>().ok())
            .map(ClanId);
        let uid = user_id.parse::<i64>().ok().map(UserId);
        if let (Some(clan_id), Some(uid)) = (clan_id, uid)
            && let Some(store) = ClanMembersStore::try_global(cx)
            && let Some(member) = store.read(cx).member(clan_id, uid)
        {
            let name = member.name();
            if !name.is_empty() {
                return name.to_string();
            }
        }
        if let Some(uid) = uid
            && let Some(store) = UsersByUserStore::try_global(cx)
            && let Some(user) = store.read(cx).user(uid)
        {
            if !user.display_name.is_empty() {
                return user.display_name.clone();
            }
            if !user.username.is_empty() {
                return user.username.clone();
            }
        }
        if let Some(uid) = uid
            && let Some(account) = AccountStore::try_global(cx)
        {
            let account = account.read(cx);
            if account
                .account
                .as_ref()
                .is_some_and(|me| me.user_id == uid.get())
            {
                if let Some(clan_id) = clan_id
                    && let Some(profile) = account.clan_profile.as_ref()
                    && profile.clan_id == clan_id
                    && !profile.nick_name.is_empty()
                {
                    return profile.nick_name.clone();
                }
                if let Some(me) = account.account.as_ref() {
                    if !me.display_name.is_empty() {
                        return me.display_name.clone();
                    }
                    if !me.username.is_empty() {
                        return me.username.clone();
                    }
                }
            }
        }
        self.participants
            .iter()
            .find(|p| p.identity == user_id)
            .map(|p| p.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| user_id.to_string())
    }

    fn handle_emoji_reaction(
        &mut self,
        sender_id: String,
        emoji_id: String,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        if let Some(last) = self.last_emoji_at
            && now.duration_since(last) < EMOJI_REACTION_RATE_LIMIT
        {
            return;
        }
        self.last_emoji_at = Some(now);

        let display_name = self.resolve_reaction_name(&sender_id, cx);
        let emoji_src = AppConfig::try_global(cx)
            .map(|cfg| cfg.emoji_src(&emoji_id))
            .unwrap_or_default();
        self.reaction_seq = self.reaction_seq.wrapping_add(1);
        let seq = self.reaction_seq;
        let left = 0.3 + reaction_scatter(seq, 1) * 0.4;
        let drift = (reaction_scatter(seq, 2) - 0.5) * 0.12;
        let duration = Duration::from_secs_f32(2.5 + reaction_scatter(seq, 3) * 3.5);

        let remove_timer = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(duration + EMOJI_REACTION_TAIL)
                .await;
            this.update(cx, |this, cx| {
                this.displayed_reactions.retain(|r| r.seq != seq);
                cx.notify();
            })
            .ok();
        });

        self.displayed_reactions.push(DisplayedReaction {
            seq,
            emoji_src,
            display_name,
            left,
            drift,
            duration,
            _remove_timer: remove_timer,
        });
        if self.displayed_reactions.len() > MAX_DISPLAYED_REACTIONS {
            self.displayed_reactions.remove(0);
        }
        cx.notify();
    }

    fn resolve_reaction_name(&self, sender_id: &str, cx: &App) -> String {
        let Some((_, clan)) = self.connection.connected_channel() else {
            return String::new();
        };
        let (Ok(clan_id), Ok(uid)) = (clan.parse::<i64>(), sender_id.parse::<i64>()) else {
            return String::new();
        };
        ClanMembersStore::try_global(cx)
            .and_then(|store| {
                store
                    .read(cx)
                    .member(ClanId(clan_id), UserId(uid))
                    .map(|m| m.name().to_string())
            })
            .unwrap_or_default()
    }

    pub fn send_emoji_reaction(&mut self, emoji_id: String, cx: &mut Context<Self>) {
        let Some(channel_id) = self
            .connection
            .active_channel_id()
            .and_then(|c| c.parse::<i64>().ok())
        else {
            return;
        };
        if !self.can_send_reaction() {
            return;
        }
        let api = self.api.clone();
        cx.spawn(async move |_this, _cx| {
            if let Err(e) = api.write_voice_reaction(vec![emoji_id], channel_id).await {
                tracing::warn!("send_emoji_reaction failed: {e}");
            }
        })
        .detach();
    }

    pub fn send_sound_reaction(&mut self, sound_url: String, cx: &mut Context<Self>) {
        let Some(channel_id) = self
            .connection
            .active_channel_id()
            .and_then(|c| c.parse::<i64>().ok())
        else {
            return;
        };
        if !self.can_send_reaction() {
            return;
        }
        let api = self.api.clone();
        cx.spawn(async move |_this, _cx| {
            if let Err(e) = api
                .write_voice_reaction(vec![format!("sound:{sound_url}")], channel_id)
                .await
            {
                tracing::warn!("send_sound_reaction failed: {e}");
            }
        })
        .detach();
    }

    pub fn previewing_sound(&self) -> Option<&str> {
        self.sound_preview.as_ref().map(|p| p.url.as_str())
    }

    pub fn cached_sound_duration(&self, url: &str) -> Option<f64> {
        self.sound_cache
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, pcm)| pcm.duration_secs())
    }

    pub fn sound_preview_timeline(&self, url: &str) -> Option<(f64, f64)> {
        let preview = self.sound_preview.as_ref().filter(|p| p.url == url)?;
        let player = preview._player.as_ref()?;
        Some((player.position_secs(), player.duration_secs()))
    }

    pub fn stop_sound_preview(&mut self, cx: &mut Context<Self>) {
        if self.sound_preview.take().is_some() {
            cx.notify();
        }
    }

    pub fn toggle_sound_preview(&mut self, url: String, cx: &mut Context<Self>) {
        if self.previewing_sound() == Some(url.as_str()) {
            self.stop_sound_preview(cx);
            return;
        }
        if let Some(pcm) = self
            .sound_cache
            .iter()
            .find(|(u, _)| *u == url)
            .map(|(_, pcm)| pcm.clone())
        {
            self.sound_preview = Some(SoundPreview {
                url: url.clone(),
                _player: None,
                _end_timer: None,
                _fetch_task: None,
                _tick_task: None,
            });
            self.start_sound_preview(&url, &pcm, cx);
            cx.notify();
            return;
        }
        let fetch_url = url.clone();
        let fetch_task = cx.spawn(async move |this, cx| {
            let bytes = match mezon_client::transport_runtime::fetch_bytes(&fetch_url).await {
                Ok((bytes, _)) => bytes,
                Err(e) => {
                    tracing::warn!("sound preview fetch failed: {e}");
                    this.update(cx, |this, cx| this.clear_sound_preview(&fetch_url, cx))
                        .ok();
                    return;
                }
            };
            let decoded = cx
                .background_executor()
                .spawn(async move { mezon_audio::decode_audio(bytes) })
                .await;
            this.update(cx, |this, cx| {
                if this.previewing_sound() != Some(fetch_url.as_str()) {
                    return;
                }
                match decoded {
                    Ok(pcm) => {
                        let pcm = Arc::new(pcm);
                        this.cache_sound_pcm(fetch_url.clone(), pcm.clone());
                        this.start_sound_preview(&fetch_url, &pcm, cx);
                    }
                    Err(e) => {
                        tracing::warn!("sound preview decode failed: {e}");
                        this.clear_sound_preview(&fetch_url, cx);
                    }
                }
            })
            .ok();
        });
        self.sound_preview = Some(SoundPreview {
            url,
            _player: None,
            _end_timer: None,
            _fetch_task: Some(fetch_task),
            _tick_task: None,
        });
        cx.notify();
    }

    fn start_sound_preview(&mut self, url: &str, pcm: &Arc<DecodedPcm>, cx: &mut Context<Self>) {
        let delay = Duration::try_from_secs_f64(pcm.duration_secs()).unwrap_or(Duration::ZERO);
        let player = AudioPlayer::new().ok().inspect(|player| {
            player.set_data(DecodedPcm {
                samples: pcm.samples.clone(),
                channels: pcm.channels,
                sample_rate: pcm.sample_rate,
            });
            player.play();
        });
        let key = url.to_string();
        let end_timer = cx.spawn({
            let key = key.clone();
            async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |this, cx| this.clear_sound_preview(&key, cx))
                    .ok();
            }
        });
        if let Some(preview) = self.sound_preview.as_mut().filter(|p| p.url == url) {
            preview._player = player;
            preview._end_timer = Some(end_timer);
            preview._tick_task = Some(Self::spawn_sound_preview_tick(key, cx));
        }
    }

    fn spawn_sound_preview_tick(url: String, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let still_previewing = this
                    .update(cx, |this, cx| {
                        let active = this.previewing_sound() == Some(url.as_str());
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .ok()
                    .unwrap_or(false);
                if !still_previewing {
                    break;
                }
            }
        })
    }

    fn clear_sound_preview(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.previewing_sound() == Some(url) {
            self.sound_preview = None;
            cx.notify();
        }
    }

    fn desired_screen_full_res(&self) -> bool {
        let Some(local) = self.participants.iter().find(|p| p.is_local) else {
            return false;
        };
        let Some(screen_key) = local.screenshare else {
            return false;
        };
        let focused = self
            .focused_tile
            .as_deref()
            .is_some_and(|id| id == screen_tile_id(&local.session_id));
        let fullscreen = self.fullscreen_screen == Some(screen_key);
        let pip = self.pip_key() == Some(screen_key);
        focused || fullscreen || pip
    }

    fn sync_screen_full_res(&self) {
        if let Some(store) = &self.frame_store {
            store.screen_views.set_pip(self.pip_key());
        }
        if let Some(session) = &self.session {
            session.set_screen_full_res(self.desired_screen_full_res());
        }
    }

    fn sync_screen_auto_focus(&mut self) {
        match screen_auto_focus_transition(&self.participants, self.auto_focused_screen.as_deref())
        {
            ScreenAutoFocus::Keep => {}
            ScreenAutoFocus::Clear => {
                self.focused_tile = None;
                self.auto_focused_screen = None;
            }
            ScreenAutoFocus::Focus(id) => {
                self.focused_tile = Some(id.clone());
                self.auto_focused_screen = Some(id);
            }
        }
    }

    pub fn toggle_focus(&mut self, id: String, cx: &mut Context<Self>) {
        if self.focused_tile.as_deref() == Some(id.as_str()) {
            self.focused_tile = None;
        } else {
            self.focused_tile = Some(id);
        }
        self.sync_screen_full_res();
        cx.notify();
    }

    pub fn set_focus(&mut self, id: String, cx: &mut Context<Self>) {
        if self.focused_tile.as_deref() != Some(id.as_str()) {
            self.focused_tile = Some(id);
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn clear_focus(&mut self, cx: &mut Context<Self>) {
        if self.focused_tile.take().is_some() {
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn toggle_layout_view(&mut self, cx: &mut Context<Self>) {
        if self.focused_tile.is_some() {
            self.clear_focus(cx);
        } else if let Some(id) = default_focus_tile_for(&self.participants) {
            self.set_focus(id, cx);
        }
    }

    pub fn fullscreen_screen(&self) -> Option<u64> {
        self.fullscreen_screen
    }

    pub fn pip_open(&self) -> bool {
        self.pip.is_some()
    }

    pub fn pip_dismissed(&self) -> bool {
        self.pip_dismissed
    }

    pub fn pip_key(&self) -> Option<u64> {
        self.pip_open().then_some(self.pip_presentation).flatten()
    }

    pub fn feature_pip_screen(&mut self, tile_id: &str, cx: &mut Context<Self>) {
        let Some(key) = self
            .participants
            .iter()
            .find(|p| screen_tile_id(&p.session_id) == tile_id)
            .and_then(|p| p.screenshare)
        else {
            return;
        };
        if self.pip_presentation != Some(key) {
            self.pip_presentation = Some(key);
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn primary_screen_key(&self) -> Option<u64> {
        self.chosen_screen_key()
            .or_else(|| self.participants.iter().find_map(|p| p.screenshare))
    }

    fn chosen_screen_key(&self) -> Option<u64> {
        chosen_screen(
            self.fullscreen_screen,
            self.focused_tile.as_deref(),
            &self.participants,
        )
    }

    pub fn toggle_fullscreen_screen(&mut self, key: u64, cx: &mut Context<Self>) {
        self.fullscreen_screen = if self.fullscreen_screen == Some(key) {
            None
        } else {
            Some(key)
        };
        self.sync_screen_full_res();
        cx.notify();
    }

    pub fn clear_fullscreen_screen(&mut self, cx: &mut Context<Self>) {
        if self.fullscreen_screen.take().is_some() {
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn screen_draw(&self) -> &ScreenDrawState {
        &self.screen_draw
    }

    pub fn screen_draw_mut(&mut self) -> &mut ScreenDrawState {
        &mut self.screen_draw
    }

    pub fn toggle_screen_draw(&mut self, cx: &mut Context<Self>) {
        let active = !self.screen_draw.is_active;
        self.set_screen_draw_active(active, cx);
    }

    pub fn screen_draw_editor(&self) -> Option<gpui::AnyView> {
        let (id, view) = self.screen_draw_editor.as_ref()?;
        (self.screen_draw.editing_text_id == Some(*id)).then(|| view.clone())
    }

    pub fn set_screen_draw_editor(&mut self, id: u64, view: gpui::AnyView) {
        self.screen_draw_editor = Some((id, view));
    }

    pub fn set_screen_draw_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.screen_draw.set_active(active);
        if !active {
            self.screen_draw_editor = None;
        }
        if active
            && self.fullscreen_screen.is_none()
            && self.focused_tile.is_none()
            && let Some(p) = self.participants.iter().find(|p| p.screenshare.is_some())
        {
            self.focused_tile = Some(screen_tile_id(&p.session_id));
            self.sync_screen_full_res();
        }
        cx.notify();
    }

    pub fn shared_screen(&self) -> Option<&PickedScreen> {
        if !self.screen_share_enabled {
            return None;
        }
        self.last_screen_share.as_ref().map(|(pick, _)| pick)
    }

    pub fn shared_monitor(&self) -> Option<mezon_voice::SharedMonitor> {
        self.frame_store.as_ref()?.shared_monitor()
    }

    pub fn desktop_draw(&self) -> Option<&Entity<DesktopDraw>> {
        self.desktop_draw.as_ref()
    }

    pub fn start_desktop_draw(
        &mut self,
        window_share: bool,
        cx: &mut Context<Self>,
    ) -> Entity<DesktopDraw> {
        self.end_desktop_draw(cx);
        let frame_store = self.frame_store();
        let draw = cx.new(|_| DesktopDraw::new(window_share, frame_store));
        self.desktop_draw = Some(draw.clone());
        cx.notify();
        draw
    }

    pub fn end_desktop_draw(&mut self, cx: &mut Context<Self>) {
        let Some(draw) = self.desktop_draw.take() else {
            return;
        };
        draw.update(cx, |draw, cx| draw.shutdown(cx));
        cx.notify();
    }

    pub fn end_desktop_draw_for(&mut self, draw: &Entity<DesktopDraw>, cx: &mut Context<Self>) {
        if self.desktop_draw.as_ref() == Some(draw) {
            self.end_desktop_draw(cx);
        }
    }

    fn end_desktop_draw_if_unshared(&mut self, cx: &mut Context<Self>) {
        if !self.screen_share_enabled {
            self.end_desktop_draw(cx);
        }
    }

    pub fn set_pip(&mut self, handle: gpui::AnyWindowHandle, cx: &mut Context<Self>) {
        if let Some(prev) = self.pip.take() {
            let _ = prev
                .handle
                .update(cx, |_, window, _| window.remove_window());
        }
        self.pip = Some(PipWindow { handle });
        self.pip_presentation = pip_presentation_on_open(
            self.fullscreen_screen,
            self.focused_tile.as_deref(),
            self.auto_focused_screen.as_deref(),
            &self.participants,
        );
        self.fullscreen_screen = None;
        self.pip_dismissed = false;
        self.sync_screen_full_res();
        cx.notify();
    }

    pub fn close_pip(&mut self, cx: &mut Context<Self>) {
        self.pip_dismissed = true;
        self.remove_pip_window(cx);
    }

    fn remove_pip_window(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.pip.take() {
            let _ = prev
                .handle
                .update(cx, |_, window, _| window.remove_window());
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn on_pip_closed(&mut self, window_id: gpui::WindowId, cx: &mut Context<Self>) {
        if self
            .pip
            .as_ref()
            .is_some_and(|pip| pip.handle.window_id() == window_id)
        {
            self.pip = None;
            self.pip_dismissed = true;
            self.sync_screen_full_res();
            cx.notify();
        }
    }

    pub fn sync_presentation_pip_dismissed(&mut self) {
        apply_local_share_pip_dismissed_sync(
            &mut self.tracked_local_screen_share,
            &mut self.pip_dismissed,
            self.screen_share_enabled,
        );
    }

    pub fn show_pip_full_display_capture_warning(&self) -> bool {
        self.pip_open() && self.pip_would_be_captured()
    }

    pub fn screen_share_starting(&self) -> bool {
        self.screen_share_pending
    }

    pub fn pip_would_be_captured(&self) -> bool {
        cfg!(target_os = "linux")
            && self.screen_share_enabled
            && self
                .last_screen_share
                .as_ref()
                .is_none_or(|(pick, _)| mezon_voice::pick_is_full_display(pick))
    }

    pub fn clear_pip_dismissed(&mut self) {
        self.pip_dismissed = false;
    }

    pub fn participant_menu(&self) -> Option<(&str, gpui::Point<gpui::Pixels>)> {
        self.participant_menu
            .as_ref()
            .map(|(identity, position)| (identity.as_str(), *position))
    }

    pub fn open_participant_menu(
        &mut self,
        identity: String,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.external_meeting.is_some() {
            return;
        }
        self.participant_menu = Some((identity, position));
        cx.notify();
    }

    pub fn close_participant_menu(&mut self, cx: &mut Context<Self>) {
        if self.participant_menu.take().is_some() {
            cx.notify();
        }
    }

    pub const USER_VOLUME_MAX: u16 = 150;
    pub const USER_VOLUME_DEFAULT: u16 = 100;

    pub fn user_volume(identity: &str, cx: &App) -> u16 {
        Settings::try_global(cx)
            .and_then(|settings| settings.read(cx).voice_user_volumes.get(identity).copied())
            .unwrap_or(Self::USER_VOLUME_DEFAULT)
    }

    pub fn set_user_volume(&mut self, identity: String, percent: u16, cx: &mut Context<Self>) {
        let percent = percent.min(Self::USER_VOLUME_MAX);
        let Some(settings) = Settings::try_global(cx) else {
            return;
        };
        let changed = settings.update(cx, |s, _| {
            if percent == Self::USER_VOLUME_DEFAULT {
                s.voice_user_volumes.remove(&identity).is_some()
            } else {
                s.voice_user_volumes.insert(identity, percent) != Some(percent)
            }
        });
        if !changed {
            return;
        }
        crate::schedule_settings_save(&settings, cx);
        if let Some(session) = &self.session {
            session.set_user_volumes(Self::user_volume_gains(cx));
        }
    }

    fn user_volume_gains(cx: &App) -> HashMap<String, f32> {
        let Some(settings) = Settings::try_global(cx) else {
            return HashMap::new();
        };
        settings
            .read(cx)
            .voice_user_volumes
            .iter()
            .map(|(id, &percent)| (id.clone(), percent as f32 / 100.0))
            .collect()
    }

    pub fn take_moderation_error(&mut self) -> Option<VoiceModerationError> {
        self.moderation_error.take()
    }

    pub fn take_muted_by_moderator(&mut self) -> bool {
        std::mem::take(&mut self.muted_by_moderator)
    }

    pub fn mute_participant(&mut self, identity: String, cx: &mut Context<Self>) {
        self.moderate_participant(identity, ModerationAction::Mute, cx);
    }

    pub fn pending_kick(&self) -> Option<(&str, &str)> {
        self.pending_kick
            .as_ref()
            .map(|(identity, name)| (identity.as_str(), name.as_str()))
    }

    pub fn request_kick(&mut self, identity: String, name: String, cx: &mut Context<Self>) {
        self.pending_kick = Some((identity, name));
        cx.notify();
    }

    pub fn give_flower(&mut self, identity: String, cx: &mut Context<Self>) {
        self.close_participant_menu(cx);
        let Some(local_id) = self.local_user_id() else {
            return;
        };
        let Some((channel_id, clan_id)) = self
            .connection
            .connected_channel()
            .map(|(channel, clan)| (channel.to_string(), clan.to_string()))
        else {
            return;
        };
        let receiver_name = self
            .participants
            .iter()
            .find(|p| p.identity == identity)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| identity.clone());
        let Ok(receiver_id) = identity.parse::<UserId>() else {
            return;
        };
        let Ok(receiver_i64) = identity.parse::<i64>() else {
            return;
        };
        let Ok(giver_i64) = local_id.parse::<i64>() else {
            return;
        };
        let Ok(channel_i64) = channel_id.parse::<i64>() else {
            return;
        };
        let Ok(clan_i64) = clan_id.parse::<i64>() else {
            return;
        };

        let wallet = WalletStore::try_global(cx);
        let wallet_available = wallet
            .as_ref()
            .map(|store| store.read(cx).is_available())
            .unwrap_or(false);
        let pending = wallet
            .as_ref()
            .map(|store| store.read(cx).pending_give_flower())
            .unwrap_or(false);
        let balance = wallet
            .as_ref()
            .and_then(|store| store.read(cx).balance().map(str::to_string));
        let locale = current_locale(cx);

        match can_give_flower(
            identity == local_id,
            wallet_available,
            pending,
            self.last_flower_send,
            Instant::now(),
            balance.as_deref(),
        ) {
            Err(
                GiveFlowerDeny::SelfTarget
                | GiveFlowerDeny::Pending
                | GiveFlowerDeny::WalletUnavailable,
            ) => return,
            Err(GiveFlowerDeny::RateLimited) => {
                if let Some(wallet) = wallet {
                    let message =
                        mezon_i18n::t(&locale, "channelVoice.giveFlowerRateLimited").to_string();
                    wallet.update(cx, |_wallet, cx| {
                        cx.emit(WalletEvent::SendFailed { message });
                    });
                }
                return;
            }
            Err(GiveFlowerDeny::Insufficient) => {
                if let Some(wallet) = wallet {
                    let message =
                        mezon_i18n::t(&locale, "channelVoice.giveFlowerInsufficient").to_string();
                    wallet.update(cx, |_wallet, cx| {
                        cx.emit(WalletEvent::SendFailed { message });
                    });
                }
                return;
            }
            Ok(()) => {}
        }

        let Some(wallet) = wallet else {
            return;
        };
        let sender_username = AccountStore::global(cx)
            .read(cx)
            .account
            .as_ref()
            .map(|account| account.username.clone())
            .unwrap_or_default();
        let timestamp = mezon_client::server_now_secs() as i64 * 1000;
        let params = serialize_flower_interactive_params(&identity, timestamp);
        let reaction_token = flower_reaction_token(&identity);
        let gift_channel = channel_id.clone();
        let request = build_flower_transfer(
            local_id.clone(),
            sender_username,
            identity.clone(),
            clan_id,
            channel_id,
        );
        let card_text = format!(
            "{} {}₫ | {}",
            mezon_i18n::t(&locale, "token.tokensSent"),
            format_flower_amount(flower_price()),
            mezon_i18n::t(&locale, "token.giveFlowerAction"),
        );
        let flower_generation = wallet.read(cx).reset_generation();
        self.last_flower_send = Some(Instant::now());
        wallet.update(cx, |store, _| store.set_pending_give_flower(true));
        let task = wallet.update(cx, |store, cx| store.send_transaction(request, cx));
        let wallet_weak = wallet.downgrade();
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            wallet_weak
                .update(cx, |_store, cx| match &result {
                    Ok(_) => cx.emit(WalletEvent::FlowerSent),
                    Err(message) if is_uncertain_transfer_error(message) => {
                        cx.emit(WalletEvent::FlowerUncertain);
                    }
                    Err(message) => cx.emit(WalletEvent::SendFailed {
                        message: message.clone(),
                    }),
                })
                .ok();
            if result.is_ok() {
                this.update(cx, |this, cx| {
                    let current_generation = wallet_weak
                        .upgrade()
                        .map(|store| store.read(cx).reset_generation());
                    if current_generation != Some(flower_generation) {
                        return;
                    }
                    let card = DirectMessageStore::global(cx).update(cx, |store, cx| {
                        store.create_dm_and_send_token_card(
                            receiver_id,
                            receiver_name,
                            card_text,
                            cx,
                        )
                    });
                    cx.spawn(async move |_, _| {
                        if let Err(err) = card.await {
                            tracing::warn!("send flower token card dm failed: {err}");
                        }
                    })
                    .detach();
                    let still_in_room = this
                        .connection
                        .connected_channel()
                        .is_some_and(|(channel, _)| channel == gift_channel);
                    if still_in_room {
                        this.show_flower_effect(local_id, identity, cx);
                    }
                })
                .ok();
                if let Err(error) = api
                    .write_voice_interactive_event(
                        clan_i64,
                        channel_i64,
                        giver_i64,
                        receiver_i64,
                        VoiceInteractiveEventType::Gift as i32,
                        params,
                    )
                    .await
                {
                    tracing::warn!("write_voice_interactive_event failed: {error}");
                }
                if let Err(error) = api
                    .write_voice_reaction(vec![reaction_token], channel_i64)
                    .await
                {
                    tracing::warn!("flower voice reaction failed: {error}");
                }
            }
            wallet_weak
                .update(cx, |store, _| store.set_pending_give_flower(false))
                .ok();
        })
        .detach();
    }

    pub fn cancel_kick(&mut self, cx: &mut Context<Self>) {
        if self.pending_kick.take().is_some() {
            cx.notify();
        }
    }

    pub fn confirm_kick(&mut self, cx: &mut Context<Self>) {
        let Some((identity, _)) = self.pending_kick.take() else {
            return;
        };
        self.pending_removals
            .insert(identity.clone(), Instant::now());
        let before = self.participants.len();
        self.participants.retain(|p| p.identity != identity);
        if self.participants.len() != before {
            self.participant_roster_revision = self.participant_roster_revision.wrapping_add(1);
        }
        cx.notify();
        self.moderate_participant(identity, ModerationAction::Kick, cx);
    }

    pub fn agent_active(&self) -> bool {
        if self.connection.connected_channel().is_none() {
            return false;
        }
        self.participants.iter().any(|p| p.is_agent && !p.is_local)
    }

    pub fn toggle_agent(&mut self, cx: &mut Context<Self>) {
        if self.agent_pending {
            return;
        }
        let Some((channel_key, _clan_id)) = self.connection.connected_channel() else {
            return;
        };
        let Some(channel_id) =
            agent_request_channel_id(channel_key, self.external_meeting.is_some())
        else {
            return;
        };
        if self.room_name.is_empty() {
            return;
        }
        let room_name = self.room_name.clone();
        let on_agent = self.agent_active();
        let api = self.api.clone();
        self.agent_pending = true;
        cx.spawn(async move |this, cx| {
            let result = if on_agent {
                api.disconnect_agent(channel_id, &room_name).await
            } else {
                api.add_agent_to_channel(channel_id, &room_name).await
            };
            if let Err(e) = &result {
                tracing::warn!("toggle agent failed: {e:#}");
            }
            let _ = this.update(cx, |this, cx| {
                this.agent_pending = false;
                if result.is_err() {
                    this.moderation_error = Some(VoiceModerationError::AgentFailed);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn moderate_participant(
        &mut self,
        identity: String,
        action: ModerationAction,
        cx: &mut Context<Self>,
    ) {
        let Some((channel_id, clan_id)) = self.connection.connected_channel() else {
            return;
        };
        if self.room_name.is_empty() {
            return;
        }
        let channel_id = channel_id.to_string();
        let clan_id = clan_id.to_string();
        let api = self.api.clone();
        cx.spawn(async move |this, cx| {
            let result = match action {
                ModerationAction::Mute => {
                    api.mute_participant_mezon_meet(&channel_id, &clan_id, &identity)
                        .await
                }
                ModerationAction::Kick => {
                    api.remove_participant_mezon_meet(&channel_id, &clan_id, &identity)
                        .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                let delivered = match result {
                    Ok(token) => this.deliver_participant_action(token),
                    Err(e) => {
                        tracing::warn!("participant moderation failed: {e:#}");
                        false
                    }
                };
                if delivered {
                    return;
                }
                if matches!(action, ModerationAction::Kick) {
                    this.pending_removals.remove(&identity);
                }
                this.moderation_error = Some(action.error());
                cx.notify();
            });
        })
        .detach();
    }

    fn deliver_participant_action(&self, token: String) -> bool {
        let Some(session) = &self.session else {
            tracing::warn!("participant moderation has no voice session to reach the sfu");
            return false;
        };
        if matches!(self.call_status, VoiceCallStatus::Reconnecting) {
            tracing::warn!("participant moderation skipped while the sfu link is reconnecting");
            return false;
        }
        session.participant_action(token);
        true
    }

    fn prune_screen_targets(&mut self) {
        if let Some(key) = self.fullscreen_screen
            && !self.participants.iter().any(|p| p.screenshare == Some(key))
        {
            self.fullscreen_screen = None;
        }
    }

    pub fn is_connected_to(&self, channel_id: &str) -> bool {
        matches!(self.connection.connected_channel(), Some((id, _)) if id == channel_id)
    }

    pub fn is_active_in(&self, channel_id: &str) -> bool {
        self.connection.active_channel_id() == Some(channel_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn join(
        &mut self,
        channel_id: String,
        clan_id: String,
        channel_label: String,
        role: SfuRole,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
        camera_device_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_active_in(&channel_id) {
            return;
        }
        self.begin_join(
            channel_id,
            clan_id,
            channel_label,
            role,
            None,
            None,
            input_device_id,
            output_device_id,
            camera_device_id,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn join_external_meeting(
        &mut self,
        code: String,
        label: String,
        role: SfuRole,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
        camera_device_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(room_id) = mezon_client::meeting_room_id(&code) else {
            return;
        };
        if self.is_active_in(&room_id) {
            return;
        }
        let signed_in = LoginStore::try_global(cx).is_some_and(|login| {
            matches!(
                login.read(cx).auth_state().read(cx),
                crate::AuthState::Authenticated(_)
            )
        });
        if !signed_in {
            tracing::warn!("external meeting join skipped: not signed in");
            return;
        }
        let Some(client) = LoginStore::try_global(cx).map(|login| login.read(cx).client()) else {
            tracing::warn!("external meeting join skipped: no gateway client");
            return;
        };
        let source = MeetTokenSource::External {
            client,
            gw_base: AppConfig::global(cx).client_base_url(),
            code: code.clone(),
            username: external_meeting_username(cx),
        };
        let meeting = ExternalMeeting {
            code,
            room_id: room_id.clone(),
        };
        self.begin_join(
            room_id,
            String::new(),
            label,
            role,
            Some((meeting, source)),
            None,
            input_device_id,
            output_device_id,
            camera_device_id,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_join(
        &mut self,
        channel_id: String,
        clan_id: String,
        channel_label: String,
        role: SfuRole,
        external_meeting: Option<(ExternalMeeting, MeetTokenSource)>,
        breakout_room: Option<BreakoutRoom>,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
        camera_device_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .waiting_join
            .as_ref()
            .is_some_and(|w| w.channel_id != channel_id)
        {
            self.cancel_waiting_join(cx);
        }
        self.teardown(Some(window), cx);
        self.breakout_parents.retain(|parent| {
            breakout_room
                .as_ref()
                .is_some_and(|room| &room.parent_channel_id == parent)
        });
        self.external_meeting = external_meeting;
        self.breakout_room = breakout_room;
        self.channel_label = channel_label;
        self.role = role;
        self.ptt_held = false;
        self.hold_to_talk = false;
        self.ptt_hint_dismissed = false;
        self.pending_join_role = None;
        self.join_role_menu_open = false;
        self.sfu_failover_attempted = false;

        let ws_url = AppConfig::global(cx).sfu_ws_url.clone();
        if ws_url.is_empty() {
            let locale = current_locale(cx);
            self.connection = VoiceConnection::Failed {
                channel_id,
                message: mezon_i18n::t(&locale, "channelVoice.sfuNotConfigured").to_string(),
            };
            cx.notify();
            return;
        }

        self.connection = VoiceConnection::Connecting {
            channel_id: channel_id.clone(),
            clan_id: clan_id.clone(),
        };
        self.call_status = VoiceCallStatus::Stable;
        self.mic_enabled = false;
        self.replace_participants(Vec::new());
        self.join_ranks.clear();
        self.speak_ranks.clear();
        cx.notify();

        let source = self.meet_token_source(&channel_id);
        let metadata = Self::meet_token_metadata(&clan_id, cx);
        cx.spawn(async move |this, cx| {
            let token = source.fetch(&metadata).await;
            let _ = this.update(cx, |this, cx| match token {
                Ok(token) if token.token.trim().is_empty() => {
                    if this.connection.active_channel_id() != Some(channel_id.as_str()) {
                        return;
                    }
                    let waiting_ws_url = if !token.url.trim().is_empty() {
                        token.url
                    } else {
                        ws_url
                    };
                    this.connection = VoiceConnection::Idle;
                    this.waiting_join = Some(VoiceWaitingJoin {
                        channel_id,
                        clan_id,
                        channel_label: this.channel_label.clone(),
                        role: this.role,
                        ws_url: waiting_ws_url,
                        input_device_id,
                        output_device_id,
                        camera_device_id,
                    });
                    cx.notify();
                }
                Ok(token) => {
                    this.waiting_join = None;
                    this.start_session(
                        ws_url,
                        token,
                        channel_id,
                        false,
                        input_device_id,
                        output_device_id,
                        camera_device_id,
                        cx,
                    );
                }
                Err(e) => {
                    tracing::error!("failed to generate meet token: {e:#}");
                    if this.connection.active_channel_id() != Some(channel_id.as_str()) {
                        return;
                    }
                    let locale = current_locale(cx);
                    this.connection = VoiceConnection::Failed {
                        channel_id,
                        message: voice_join_error_message(&e, &locale),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn start_session(
        &mut self,
        configured_ws_url: String,
        token: mezon_proto::api::GenerateMeetTokenResponse,
        channel_id: String,
        mic_enabled: bool,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
        camera_device_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.connection.active_channel_id() != Some(channel_id.as_str()) {
            return;
        }
        let sfu_from_backend = !token.url.is_empty();
        let ws_url = if sfu_from_backend {
            token.url
        } else {
            configured_ws_url
        };
        tracing::info!(
            channel_id = %channel_id,
            sfu_url = %ws_url,
            sfu_from_backend,
            "voice session starting"
        );

        self.flush_recording(cx);
        self.recording = RecordingState::Idle;
        self.recording_elapsed = Duration::ZERO;
        self.recording_stalled = false;
        self._recording_tick = None;
        self.session_generation = self.session_generation.wrapping_add(1);
        let session_generation = self.session_generation;
        self._events_task = None;
        self.session = None;
        self.awaiting_room_snapshot = true;
        self.current_sfu_url = ws_url.clone();
        let refresh_clan = self
            .active_connection_ids()
            .map(|(_, clan)| clan)
            .unwrap_or_default();
        let (metadata_tx, mut metadata_rx) =
            futures::channel::mpsc::unbounded::<futures::channel::oneshot::Sender<String>>();
        cx.spawn(async move |this, cx| {
            while let Some(reply) = metadata_rx.next().await {
                let Ok(metadata) =
                    this.update(cx, |_, cx| Self::meet_token_metadata(&refresh_clan, cx))
                else {
                    break;
                };
                let _ = reply.send(metadata);
            }
        })
        .detach();
        let refresh_source = self.meet_token_source(&channel_id);
        let options = self.build_connect_options(
            ws_url,
            token.token,
            channel_id,
            mic_enabled,
            input_device_id,
            output_device_id,
            camera_device_id,
            Some(TokenRefresher::new(move || {
                let source = refresh_source.clone();
                let metadata_tx = metadata_tx.clone();
                async move {
                    let (reply, receiver) = futures::channel::oneshot::channel();
                    metadata_tx.unbounded_send(reply).ok()?;
                    let metadata = receiver.await.ok()?;
                    match source.fetch(&metadata).await {
                        Ok(token) => Some(token.token),
                        Err(e) => {
                            tracing::warn!("voice token refresh failed: {e:#}");
                            None
                        }
                    }
                }
            })),
            cx,
        );
        let session = VoiceSession::connect(options);
        let stored_volumes = Self::user_volume_gains(cx);
        if !stored_volumes.is_empty() {
            session.set_user_volumes(stored_volumes);
        }
        self.noise_suppression_generation = self.noise_suppression_generation.wrapping_add(1);
        self.noise_suppression_status = None;
        self.noise_suppression_started = None;
        if self.noise_suppression_enabled {
            self.noise_suppression_status = Some(NoiseSuppressionStatus::Applying);
            self.noise_suppression_started = Some(Instant::now());
            session.set_noise_suppression(true, self.noise_suppression_generation);
        }
        let events = session.events();
        self.frame_store = Some(session.frame_store());
        self.session = Some(session);

        let task = cx.spawn(async move |this, cx| {
            let mut pending: Option<VoiceEvent> = None;
            loop {
                let event = match pending.take() {
                    Some(event) => event,
                    None => match events.recv_async().await {
                        Ok(event) => event,
                        Err(_) => break,
                    },
                };
                let event = if matches!(event, VoiceEvent::Participants(_)) {
                    let mut latest = event;
                    loop {
                        match events.try_recv() {
                            Ok(VoiceEvent::Participants(participants)) => {
                                latest = VoiceEvent::Participants(participants);
                            }
                            Ok(other) => {
                                pending = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    latest
                } else {
                    event
                };
                if this
                    .update(cx, |this, cx| {
                        if this.session_generation == session_generation {
                            this.handle_engine_event(event, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        self._events_task = Some(task);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn build_connect_options(
        &self,
        ws_url: String,
        token: String,
        channel_id: String,
        mic_enabled: bool,
        input_device_id: Option<String>,
        output_device_id: Option<String>,
        camera_device_id: Option<String>,
        refresh_token: Option<TokenRefresher>,
        cx: &App,
    ) -> VoiceConnectOptions {
        let ice_servers = Self::ice_servers(cx);
        let local_user_id = AccountStore::try_global(cx)
            .and_then(|account| {
                account
                    .read(cx)
                    .account
                    .as_ref()
                    .map(|me| me.user_id.to_string())
            })
            .unwrap_or_default();
        VoiceConnectOptions {
            url: ws_url,
            token,
            room: channel_id,
            role: self.role,
            local_user_id,
            mic_enabled,
            input_device_id,
            output_device_id,
            camera_device_id,
            virtual_background: self.virtual_background.clone(),
            beauty: self.beauty.clone(),
            ice_servers,
            refresh_token,
        }
    }

    fn ice_servers(cx: &App) -> Vec<IceServerConfig> {
        let config = AppConfig::global(cx);
        if config.webrtc_ice_servers_url.is_empty() {
            return Vec::new();
        }
        if config.webrtc_ice_servers_url.starts_with("turn")
            && config.webrtc_ice_servers_credential.is_empty()
        {
            tracing::warn!(
                "skipping TURN server {}: missing credential",
                config.webrtc_ice_servers_url
            );
            return Vec::new();
        }
        vec![IceServerConfig {
            urls: vec![config.webrtc_ice_servers_url.clone()],
            username: config.webrtc_ice_servers_username.clone(),
            credential: config.webrtc_ice_servers_credential.clone(),
        }]
    }

    fn active_connection_ids(&self) -> Option<(String, String)> {
        match &self.connection {
            VoiceConnection::Connecting {
                channel_id,
                clan_id,
            }
            | VoiceConnection::Connected {
                channel_id,
                clan_id,
            } => Some((channel_id.clone(), clan_id.clone())),
            VoiceConnection::Idle | VoiceConnection::Failed { .. } => None,
        }
    }

    fn configured_voice_devices(cx: &App) -> (Option<String>, Option<String>, Option<String>) {
        crate::Settings::try_global(cx)
            .map(|settings| {
                let settings = settings.read(cx);
                (
                    settings.input_device_id.clone(),
                    settings.output_device_id.clone(),
                    settings.camera_device_id.clone(),
                )
            })
            .unwrap_or_default()
    }

    fn reconnect_snapshot(&self, cx: &App) -> Option<VoiceReconnectSnapshot> {
        let (channel_id, clan_id) = self.active_connection_ids()?;
        let ws_url = AppConfig::global(cx).sfu_ws_url.clone();
        if ws_url.is_empty() {
            return None;
        }
        let (input_device_id, output_device_id, camera_device_id) =
            Self::configured_voice_devices(cx);
        let screen_share = self
            .screen_share_enabled
            .then(|| self.last_screen_share.clone())
            .flatten();
        if self.screen_share_enabled && screen_share.is_none() {
            tracing::warn!("voice reconnect cannot restore screen share without a saved target");
        }
        Some(VoiceReconnectSnapshot {
            metadata: Self::meet_token_metadata(&clan_id, cx),
            channel_id,
            clan_id,
            ws_url,
            input_device_id,
            output_device_id,
            camera_device_id,
            mic_enabled: self.mic_enabled,
            camera_enabled: self.camera_enabled,
            virtual_background: self.virtual_background.clone(),
            beauty: self.beauty.clone(),
            screen_share,
        })
    }

    fn reconnect_still_pending(&self, generation: u64) -> bool {
        self.reconnect_generation == generation
            && matches!(self.call_status, VoiceCallStatus::Reconnecting)
            && self.connection.active_channel_id().is_some()
    }

    fn arm_reconnect_watchdog(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.reconnect_generation = self.reconnect_generation.wrapping_add(1);
        let generation = self.reconnect_generation;
        self.schedule_reconnect_recovery(generation, delay, cx);
    }

    fn cancel_reconnect_watchdog(&mut self) {
        self.reconnect_generation = self.reconnect_generation.wrapping_add(1);
        self.reconnect_token_fetches = 0;
        self._reconnect_watch_task = None;
    }

    fn schedule_reconnect_recovery(
        &mut self,
        generation: u64,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        self._reconnect_watch_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;

            let snapshot = match this.update(cx, |this, cx| {
                if !this.reconnect_still_pending(generation) {
                    return None;
                }
                if this.reconnect_token_fetches >= MEET_TOKEN_RETRY_LIMIT {
                    tracing::warn!(
                        fetches = this.reconnect_token_fetches,
                        "voice reconnect token retry limit reached; ending the call"
                    );
                    this.teardown(None, cx);
                    cx.notify();
                    return None;
                }
                let snapshot = this.reconnect_snapshot(cx)?;
                this.reconnect_token_fetches += 1;
                let source = this.meet_token_source(&snapshot.channel_id);
                Some((snapshot, source))
            }) {
                Ok(snapshot) => snapshot,
                Err(_) => return,
            };
            let Some((snapshot, source)) = snapshot else {
                return;
            };

            let token = source.fetch(&snapshot.metadata).await;
            let _ = this.update(cx, |this, cx| {
                if !this.reconnect_still_pending(generation) {
                    return;
                }
                match token {
                    Ok(token) => {
                        tracing::info!(
                            "voice reconnect watchdog rebuilding SFU session for channel {}",
                            snapshot.channel_id
                        );
                        this.restart_sfu_session(generation, snapshot, token, cx);
                    }
                    Err(e) => {
                        tracing::warn!("voice reconnect token refresh failed: {e:#}");
                        this.schedule_reconnect_recovery(generation, RECONNECT_RETRY_DELAY, cx);
                    }
                }
            });
        }));
    }

    fn fail_over_to_another_sfu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sfu_failover_attempted {
            return false;
        }
        let Some(snapshot) = self.reconnect_snapshot(cx) else {
            return false;
        };
        let MeetTokenSource::Channel { api, channel_id } =
            self.meet_token_source(&snapshot.channel_id)
        else {
            return false;
        };
        self.sfu_failover_attempted = true;
        let failed_sfu_url = self.current_sfu_url.clone();
        self.cancel_reconnect_watchdog();
        self.clear_session_handles(None, cx);
        self.call_status = VoiceCallStatus::Reconnecting;
        let generation = self.reconnect_generation;
        self._reconnect_watch_task = Some(cx.spawn(async move |this, cx| {
            let token = api
                .generate_meet_token(
                    &channel_id,
                    SFU_TOKEN_ROOM_NAME,
                    &snapshot.metadata,
                    Some(failed_sfu_url.as_str()),
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.reconnect_still_pending(generation) {
                    return;
                }
                match token {
                    Ok(token)
                        if !token.token.is_empty()
                            && !token.url.is_empty()
                            && token.url != failed_sfu_url =>
                    {
                        this.reconnect_attempts = 0;
                        this.restart_sfu_session(generation, snapshot, token, cx);
                    }
                    _ => this.handle_engine_event(
                        VoiceEvent::Disconnected {
                            reason: "reconnect attempts exhausted".into(),
                        },
                        cx,
                    ),
                }
            });
        }));
        true
    }

    fn clear_session_handles(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        tracing::info!(
            status = ?self.call_status,
            generation = self.session_generation,
            had_session = self.session.is_some(),
            "voice session handles cleared"
        );
        self.flush_recording(cx);
        self.recording = RecordingState::Idle;
        self.recording_elapsed = Duration::ZERO;
        self.recording_stalled = false;
        self._recording_tick = None;
        self.session_generation = self.session_generation.wrapping_add(1);
        self._events_task = None;
        self.session = None;
        self.frame_store = None;
        #[cfg_attr(not(target_os = "macos"), allow(clippy::unnecessary_filter_map))]
        let stale: Vec<Arc<RenderImage>> = {
            let mut cache = self.render_cache.lock();
            cache
                .drain()
                .filter_map(|(_, entry)| match entry.frame {
                    VoiceRenderFrame::Image(image) => Some(image),
                    #[cfg(target_os = "macos")]
                    VoiceRenderFrame::Surface(_) => None,
                })
                .collect()
        };
        self.pending_texture_replaces.lock().clear();
        for image in stale {
            cx.drop_image(image, window.as_deref_mut());
        }
        self.flush_texture_drops(window, cx);
    }

    fn restart_sfu_session(
        &mut self,
        generation: u64,
        snapshot: VoiceReconnectSnapshot,
        token: mezon_proto::api::GenerateMeetTokenResponse,
        cx: &mut Context<Self>,
    ) {
        if self.active_connection_ids()
            != Some((snapshot.channel_id.clone(), snapshot.clan_id.clone()))
        {
            return;
        }

        let Some(current) = self.reconnect_snapshot(cx) else {
            return;
        };
        let snapshot = current;
        let mic_enabled = snapshot.mic_enabled
            && !MediaPermissionStore::warn_if_denied_global(MediaDevice::Microphone, cx);
        self.fullscreen_screen = None;
        self.clear_session_handles(None, cx);
        self.call_status = VoiceCallStatus::Reconnecting;
        self.virtual_background = snapshot.virtual_background;
        self.beauty = snapshot.beauty;

        self.start_session(
            snapshot.ws_url,
            token,
            snapshot.channel_id.clone(),
            mic_enabled,
            snapshot.input_device_id,
            snapshot.output_device_id,
            snapshot.camera_device_id,
            cx,
        );
        self.restore_media_after_reconnect(
            mic_enabled,
            snapshot.camera_enabled,
            snapshot.screen_share,
        );
        if self.is_audience()
            && self.ptt_held
            && !mezon_voice::microphone_denied()
            && let Some(session) = &self.session
        {
            session.set_push_to_talk(true);
        }
        if self.reconnect_still_pending(generation) {
            self.schedule_reconnect_recovery(generation, RECONNECT_STALL_TIMEOUT, cx);
        }
        cx.notify();
    }

    fn restore_media_after_reconnect(
        &mut self,
        mic_enabled: bool,
        camera_enabled: bool,
        screen_share: Option<(PickedScreen, bool)>,
    ) {
        self.mic_enabled = mic_enabled;
        self.camera_enabled = camera_enabled;
        self.close_virtual_background_menu_if_camera_off();
        self.screen_share_enabled = screen_share.is_some();
        self.last_screen_share = screen_share.clone();
        self.screen_share_pending = false;

        if let Some(session) = &self.session {
            // start_session already initialized the microphone with this value.
            session.set_camera_enabled(camera_enabled);
            if let Some((pick, share_audio)) = screen_share {
                session.start_screen_share(pick, share_audio, self.screen_share_mode);
            }
        }
    }

    pub fn has_active_video(&self) -> bool {
        self.camera_enabled
            || self.screen_share_enabled
            || self
                .participants
                .iter()
                .any(|p| p.camera.is_some() || p.screenshare.is_some())
    }

    fn handle_engine_event(&mut self, event: VoiceEvent, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Connected { room_name } => {
                self.room_name = room_name;
                self.cancel_reconnect_watchdog();
                self.reconnect_healthy_since = Some(Instant::now());
                if self.connection.mark_connected() {
                    self.play_join_sound(cx);
                }
                self.call_status = VoiceCallStatus::Stable;
            }
            VoiceEvent::RoomSnapshot => {
                self.awaiting_room_snapshot = false;
                self.join_sound_baseline_set = true;
            }
            VoiceEvent::Reconnecting => {
                self.fail_pending_meeting_chat(cx);
                if self
                    .reconnect_healthy_since
                    .is_some_and(|since| since.elapsed() >= SFU_RECONNECT_HEALTHY_SESSION)
                {
                    self.reconnect_attempts = 0;
                }
                self.reconnect_healthy_since = None;
                if self.reconnect_attempts >= MAX_SFU_RECONNECT_ATTEMPTS {
                    self.handle_engine_event(
                        VoiceEvent::Disconnected {
                            reason: "reconnect attempts exhausted".into(),
                        },
                        cx,
                    );
                    return;
                }
                self.reconnect_attempts += 1;
                self.call_status = VoiceCallStatus::Reconnecting;
                self.awaiting_room_snapshot = true;
                self.arm_reconnect_watchdog(RECONNECT_STALL_TIMEOUT, cx);
            }
            VoiceEvent::Reconnected => {
                self.call_status = VoiceCallStatus::Stable;
                self.cancel_reconnect_watchdog();
                self.reconnect_healthy_since = Some(Instant::now());
                if self.connection.mark_connected() {
                    self.play_join_sound(cx);
                }
            }
            VoiceEvent::NetworkWeak => {
                if matches!(self.call_status, VoiceCallStatus::Stable) {
                    self.network_warning_dismissed = false;
                    self.call_status = VoiceCallStatus::WeakNetwork;
                }
            }
            VoiceEvent::NetworkRecovered => {
                if matches!(self.call_status, VoiceCallStatus::WeakNetwork) {
                    self.call_status = VoiceCallStatus::Stable;
                }
            }
            VoiceEvent::RemovedFromChannel { cause, reason } => {
                tracing::info!(?cause, "removed from voice channel: {reason}");
                self.call_status = VoiceCallStatus::Stable;
                self.teardown(None, cx);
                cx.emit(VoiceStoreEvent::RemovedFromChannel(cause));
            }
            VoiceEvent::PushToTalkActive(active) => {
                self.mic_enabled = active;
                self.ptt_active = active;
                cx.notify();
            }
            VoiceEvent::MutedByModerator => {
                self.mic_enabled = false;
                self.muted_by_moderator = true;
            }
            VoiceEvent::MediaRefused(refusal) => {
                match refusal {
                    MediaRefusal::CameraLimit | MediaRefusal::CameraUpdateFailed => {
                        self.set_camera_enabled(false, cx)
                    }
                    MediaRefusal::ScreenShareLimit | MediaRefusal::ScreenShareUpdateFailed => {
                        self.stop_screen_share(cx)
                    }
                }
                cx.emit(VoiceStoreEvent::MediaRefused(refusal));
            }
            VoiceEvent::RoomMessage { message, user_id } => {
                let in_channel = self.in_channel_call();
                if self.external_meeting.is_none() && !in_channel {
                    return;
                }
                let Some(mut payload) = parse_meeting_chat(&message) else {
                    return;
                };
                if in_channel {
                    let Some(uid) = user_id.filter(|&id| id > 0) else {
                        return;
                    };
                    let Some((name, avatar)) = self.resolve_live_comment_sender(uid, cx) else {
                        return;
                    };
                    payload.name = name;
                    payload.avatar = avatar;
                }
                self.push_meeting_chat(payload, false, MeetingChatStatus::Sent, cx);
                if in_channel {
                    self.arm_live_comment_expiry(cx);
                }
            }
            VoiceEvent::RoomMessageSent => {
                self.settle_meeting_chat(None, MeetingChatStatus::Sent, cx);
            }
            VoiceEvent::RoomMessageFailed => {
                self.settle_meeting_chat(None, MeetingChatStatus::Failed, cx);
            }
            VoiceEvent::NoiseSuppressionReady { generation, result } => {
                if generation == self.noise_suppression_generation {
                    let remaining = self
                        .noise_suppression_started
                        .and_then(|started| NOISE_STATUS_MIN_LOADING.checked_sub(started.elapsed()))
                        .unwrap_or_default();
                    if !remaining.is_zero() {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(remaining).await;
                            this.update(cx, |this, cx| {
                                this.finish_noise_suppression(generation, result, cx);
                            })
                            .ok();
                        })
                        .detach();
                    } else {
                        self.finish_noise_suppression(generation, result, cx);
                    }
                }
            }
            VoiceEvent::DeviceResetToDefault { input } => {
                let kind = if input {
                    DeviceKind::AudioInput
                } else {
                    DeviceKind::AudioOutput
                };
                Self::persist_device(kind, None, cx);
                cx.notify();
            }
            VoiceEvent::InputDeviceChangeFailed {
                requested,
                retained,
                error,
            } => {
                tracing::warn!(?requested, ?retained, "microphone change failed: {error}");
                let selected = crate::Settings::try_global(cx)
                    .map(|settings| settings.read(cx).input_device_id.clone());
                if selected == Some(requested) {
                    Self::persist_device(DeviceKind::AudioInput, retained, cx);
                }
            }
            VoiceEvent::Participants(mut list) => {
                if let Some(config) = AppConfig::try_global(cx) {
                    for participant in &mut list {
                        participant.is_agent = config.is_voice_agent(&participant.identity);
                    }
                }
                let refresh_scene = self.recording == RecordingState::Recording;
                if !self.pending_removals.is_empty() {
                    let now = Instant::now();
                    self.pending_removals.retain(|identity, issued_at| {
                        list.iter().any(|p| &p.identity == identity)
                            && now.duration_since(*issued_at) < KICK_SUPPRESS_TIMEOUT
                    });
                    list.retain(|p| !self.pending_removals.contains_key(&p.identity));
                }
                self.apply_simulated_participants(&mut list);
                if self.participants == list {
                    return;
                }
                let settling = self.awaiting_room_snapshot;
                if settling {
                    self.awaiting_room_snapshot = !list.iter().any(|p| !p.is_local);
                }
                let remote_arrived = list.iter().any(|p| {
                    !p.is_local
                        && !p.is_agent
                        && !self
                            .participants
                            .iter()
                            .any(|old| old.identity == p.identity)
                });
                let remote_joined = !settling && self.join_sound_baseline_set && remote_arrived;
                if remote_arrived && !remote_joined {
                    tracing::info!(
                        settling,
                        baseline = self.join_sound_baseline_set,
                        "remote participant arrived; join sound suppressed"
                    );
                }
                self.join_sound_baseline_set = true;
                self.track_visual_ranks(&list);
                self.replace_participants(list);
                self.prune_recording_users(cx);
                if refresh_scene {
                    self.publish_recording_scene(cx);
                }
                if remote_joined {
                    self.play_join_sound(cx);
                }
                if let Some(local) = self.participants.iter().find(|p| p.is_local) {
                    // Participant lists describe an earlier engine state. The
                    // microphone is owned by local controls, PTT grants and
                    // explicit moderator events; a queued list must not undo it.
                    self.camera_enabled = local.camera.is_some();
                    self.screen_share_enabled = local.screenshare.is_some();
                    if self.screen_share_enabled {
                        self.screen_share_pending = false;
                    }
                }
                self.close_virtual_background_menu_if_camera_off();
                self.end_desktop_draw_if_unshared(cx);
                self.sync_screen_auto_focus();
                self.evict_stale_render_cache();
                self.flush_texture_drops(None, cx);
                self.prune_screen_targets();
                self.sync_presentation_pip_dismissed();
                self.sync_screen_full_res();
            }
            VoiceEvent::Disconnected { reason } => {
                if reason == "reconnect attempts exhausted" && self.fail_over_to_another_sfu(cx) {
                    cx.notify();
                    return;
                }
                tracing::info!("voice disconnected: {reason}");
                let was_connected = matches!(&self.connection, VoiceConnection::Connected { .. });
                let unjoined_channel = match &self.connection {
                    VoiceConnection::Connecting { channel_id, .. }
                    | VoiceConnection::Failed { channel_id, .. } => Some(channel_id.clone()),
                    _ => None,
                };
                self.teardown(None, cx);
                if was_connected && reason != "left" {
                    cx.emit(VoiceStoreEvent::RemovedFromChannel(
                        RemovalCause::Disconnected,
                    ));
                }
                if let Some(channel_id) = unjoined_channel {
                    let locale = current_locale(cx);
                    self.connection = VoiceConnection::Failed {
                        channel_id,
                        message: mezon_i18n::t(&locale, "channelVoice.joinFailed").to_string(),
                    };
                }
            }
            VoiceEvent::ScreenShareEnded => {
                self.screen_share_enabled = false;
                self.last_screen_share = None;
                self.sync_presentation_pip_dismissed();
                self.end_desktop_draw(cx);
            }
            VoiceEvent::Error(message) => {
                tracing::warn!("voice error: {message}");
                if message.starts_with("camera:") {
                    self.camera_enabled = false;
                    self.close_virtual_background_menu_if_camera_off();
                    MediaPermissionStore::warn_if_denied_global(MediaDevice::Camera, cx);
                } else if message.starts_with("screen:") {
                    self.screen_share_enabled = false;
                    self.last_screen_share = None;
                    self.screen_share_pending = false;
                    self.sync_presentation_pip_dismissed();
                    self.end_desktop_draw(cx);
                }
            }
        }
        cx.notify();
    }

    pub fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_waiting_join(cx);
        self.teardown(Some(window), cx);
        cx.notify();
    }

    pub fn logout_teardown(&mut self, cx: &mut Context<Self>) {
        self.teardown(None, cx);
        self.reset_hosted_breakouts(cx);
        self.breakout_parents.clear();
        cx.notify();
    }

    pub fn toggle_mic(&mut self, cx: &mut Context<Self>) {
        if self.is_audience() {
            return;
        }
        self.hold_to_talk = false;
        self.set_mic_enabled(!self.mic_enabled, cx);
    }

    pub fn role(&self) -> SfuRole {
        self.role
    }

    pub fn join_role_for(&self, room_id: &str, participant_count: usize) -> SfuRole {
        match &self.pending_join_role {
            Some((picked_room_id, role)) if picked_room_id == room_id => *role,
            _ => SfuRole::default_for_participants(participant_count),
        }
    }

    pub fn join_role_menu_open(&self) -> bool {
        self.join_role_menu_open
    }

    pub fn set_pending_join_role(
        &mut self,
        room_id: String,
        role: SfuRole,
        cx: &mut Context<Self>,
    ) {
        self.pending_join_role = Some((room_id, role));
        self.join_role_menu_open = false;
        cx.notify();
    }

    pub fn toggle_join_role_menu(&mut self, cx: &mut Context<Self>) {
        self.join_role_menu_open = !self.join_role_menu_open;
        cx.notify();
    }

    pub fn close_join_role_menu(&mut self, cx: &mut Context<Self>) {
        if self.join_role_menu_open {
            self.join_role_menu_open = false;
            cx.notify();
        }
    }

    pub fn is_audience(&self) -> bool {
        self.role.is_audience()
    }

    pub fn push_to_talk_active(&self) -> bool {
        self.ptt_active
    }

    pub fn ptt_hint_dismissed(&self) -> bool {
        self.ptt_hint_dismissed
    }

    pub fn dismiss_ptt_hint(&mut self, cx: &mut Context<Self>) {
        if !self.ptt_hint_dismissed {
            self.ptt_hint_dismissed = true;
            cx.notify();
        }
    }

    pub fn network_warning_dismissed(&self) -> bool {
        self.network_warning_dismissed
    }

    pub fn dismiss_network_warning(&mut self, cx: &mut Context<Self>) {
        if !self.network_warning_dismissed {
            self.network_warning_dismissed = true;
            cx.notify();
        }
    }

    pub fn set_push_to_talk(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.ptt_held == active {
            return;
        }
        if !self.is_audience() {
            self.set_hold_to_talk(active, cx);
            return;
        }
        if active && !MediaPermissionStore::ensure_global(MediaDevice::Microphone, |_| {}, cx) {
            return;
        }
        self.ptt_held = active;
        if let Some(session) = &self.session {
            session.set_push_to_talk(active);
        }
        if !active {
            self.ptt_active = false;
            self.mic_enabled = false;
        }
        cx.notify();
    }

    fn set_hold_to_talk(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        self.ptt_held = active;
        if active {
            if self.mic_enabled
                || !MediaPermissionStore::ensure_global(MediaDevice::Microphone, |_| {}, cx)
            {
                return;
            }
            self.apply_mic_enabled(true, cx);
            self.hold_to_talk = true;
        } else if self.hold_to_talk {
            self.hold_to_talk = false;
            self.apply_mic_enabled(false, cx);
        }
    }

    pub fn set_mic_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && !self.media_granted(MediaDevice::Microphone, cx) {
            self.mic_enabled = false;
            cx.notify();
            return;
        }
        self.apply_mic_enabled(enabled, cx);
    }

    fn apply_mic_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.mic_enabled = enabled;
        if let Some(session) = &self.session {
            session.set_mic_enabled(enabled);
        }
        cx.notify();
    }

    pub fn toggle_camera(&mut self, cx: &mut Context<Self>) {
        self.set_camera_enabled(!self.camera_enabled, cx);
    }

    pub fn set_camera_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && !self.media_granted(MediaDevice::Camera, cx) {
            return;
        }
        if !enabled && self.device_menu == Some(DeviceMenuKind::VirtualBackground) {
            self.device_menu = None;
            self.device_submenu = None;
        }
        if let Some(session) = &self.session {
            session.set_camera_enabled(enabled);
        }
        cx.notify();
    }

    pub fn virtual_background(&self) -> &mezon_voice::VirtualBackgroundMode {
        &self.virtual_background
    }

    pub fn beauty(&self) -> &mezon_voice::BeautySettings {
        &self.beauty
    }

    pub fn set_beauty(&mut self, mut beauty: mezon_voice::BeautySettings, cx: &mut Context<Self>) {
        beauty.intensity = beauty.intensity.clamp(0.0, 1.5);
        if self.beauty == beauty {
            return;
        }
        self.beauty = beauty.clone();
        if let Some(session) = &self.session {
            session.set_beauty(beauty.clone());
        }
        if let Some(settings) = crate::Settings::try_global(cx) {
            settings.update(cx, |s, _| {
                s.beauty = beauty;
            });
            crate::schedule_settings_save(&settings, cx);
        }
        cx.notify();
    }

    pub fn set_beauty_preset(
        &mut self,
        preset: mezon_voice::BeautyPresetMode,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.beauty.clone();
        next.preset = preset;
        next.color_filter = None;
        self.set_beauty(next, cx);
    }

    pub fn set_beauty_filter(
        &mut self,
        filter: mezon_voice::BeautyFilterMode,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.beauty.clone();
        next.color_filter = Some(filter);
        self.set_beauty(next, cx);
    }

    pub fn set_beauty_intensity(&mut self, intensity: f32, cx: &mut Context<Self>) {
        let mut next = self.beauty.clone();
        next.intensity = intensity.clamp(0.0, 1.5);
        self.set_beauty(next, cx);
    }

    pub fn custom_virtual_backgrounds(&self) -> &[crate::CustomVirtualBackground] {
        &self.custom_virtual_backgrounds
    }

    pub fn set_virtual_background(
        &mut self,
        mode: mezon_voice::VirtualBackgroundMode,
        cx: &mut Context<Self>,
    ) {
        if self.virtual_background == mode {
            return;
        }
        self.virtual_background = mode.clone();
        if let Some(session) = &self.session {
            session.set_virtual_background(mode.clone());
        }
        if let Some(settings) = crate::Settings::try_global(cx) {
            settings.update(cx, |s, _| {
                s.virtual_background = mode;
            });
            crate::schedule_settings_save(&settings, cx);
        }
        cx.notify();
    }

    pub fn import_custom_virtual_background(
        source: &std::path::Path,
    ) -> Result<crate::CustomVirtualBackground, String> {
        let dir = custom_virtual_backgrounds_dir();
        import_custom_virtual_background_into(source, &dir)
    }

    pub fn add_custom_virtual_background(
        &mut self,
        bg: crate::CustomVirtualBackground,
        cx: &mut Context<Self>,
    ) {
        let path = bg.path.clone();
        self.custom_virtual_backgrounds.push(bg);
        if let Some(settings) = crate::Settings::try_global(cx) {
            let list = self.custom_virtual_backgrounds.clone();
            settings.update(cx, |s, _| {
                s.custom_virtual_backgrounds = list;
            });
            crate::schedule_settings_save(&settings, cx);
        }
        self.set_virtual_background(mezon_voice::VirtualBackgroundMode::Custom(path), cx);
    }

    pub fn remove_custom_virtual_background(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pos) = self
            .custom_virtual_backgrounds
            .iter()
            .position(|bg| bg.id == id)
        else {
            return;
        };
        let removed = self.custom_virtual_backgrounds.remove(pos);
        if let Some(settings) = crate::Settings::try_global(cx) {
            let list = self.custom_virtual_backgrounds.clone();
            settings.update(cx, |s, _| {
                s.custom_virtual_backgrounds = list;
            });
            crate::schedule_settings_save(&settings, cx);
        }
        if self.virtual_background.custom_path() == Some(removed.path.as_path()) {
            self.set_virtual_background(mezon_voice::VirtualBackgroundMode::None, cx);
        } else {
            cx.notify();
        }
        let managed_dir = custom_virtual_backgrounds_dir();
        if removed.path.parent() == Some(managed_dir.as_path()) {
            let path = removed.path;
            cx.background_executor()
                .spawn(async move {
                    if let Err(err) = std::fs::remove_file(&path)
                        && err.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(
                            path = %path.display(),
                            "failed to remove custom virtual background file: {err}"
                        );
                    }
                })
                .detach();
        }
    }

    fn media_granted(&self, device: MediaDevice, cx: &mut Context<Self>) -> bool {
        let this = cx.weak_entity();
        let session_generation = self.session_generation;
        MediaPermissionStore::ensure_global(
            device,
            move |cx| {
                let _ = this.update(cx, |this, cx| {
                    this.enable_after_grant(device, session_generation, cx)
                });
            },
            cx,
        )
    }

    fn enable_after_grant(
        &mut self,
        device: MediaDevice,
        session_generation: u64,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_none() || self.session_generation != session_generation {
            return;
        }
        match device {
            MediaDevice::Microphone if !self.mic_enabled && !self.is_audience() => {
                self.set_mic_enabled(true, cx);
            }
            MediaDevice::Camera if !self.camera_enabled => self.set_camera_enabled(true, cx),
            _ => {}
        }
    }

    pub fn set_input_device(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        Self::persist_device(DeviceKind::AudioInput, device_id.clone(), cx);
        if let Some(session) = &self.session {
            session.set_input_device(device_id.clone());
        }
        if let Some(live) = crate::live::LiveStore::try_global(cx) {
            live.update(cx, |live, cx| live.set_input_device(device_id, cx));
        }
        self.device_menu = None;
        self.device_submenu = None;
        cx.notify();
    }

    pub fn set_output_device(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        Self::persist_device(DeviceKind::AudioOutput, device_id.clone(), cx);
        if let Some(session) = &self.session {
            session.set_output_device(device_id);
        }
        self.device_menu = None;
        self.device_submenu = None;
        cx.notify();
    }

    pub fn set_camera_device(&mut self, device_id: Option<String>, cx: &mut Context<Self>) {
        Self::persist_device(DeviceKind::VideoInput, device_id.clone(), cx);
        if let Some(session) = &self.session {
            session.set_camera_device(device_id.clone());
        }
        if let Some(live) = crate::live::LiveStore::try_global(cx) {
            live.update(cx, |live, cx| live.set_camera_device(device_id, cx));
        }
        self.device_menu = None;
        self.device_submenu = None;
        cx.notify();
    }

    fn persist_device(kind: DeviceKind, device_id: Option<String>, cx: &mut Context<Self>) {
        let Some(settings) = crate::Settings::try_global(cx) else {
            return;
        };
        settings.update(cx, |s, _| match kind {
            DeviceKind::AudioInput => s.input_device_id = device_id,
            DeviceKind::AudioOutput => s.output_device_id = device_id,
            DeviceKind::VideoInput => s.camera_device_id = device_id,
        });
        crate::schedule_settings_save(&settings, cx);
    }

    pub fn device_menu(&self) -> Option<DeviceMenuKind> {
        self.device_menu
    }

    pub fn device_submenu(&self) -> Option<DeviceKind> {
        self.device_submenu
    }

    pub fn camera_devices(&self) -> &[CameraDeviceInfo] {
        &self.camera_devices
    }

    fn close_virtual_background_menu_if_camera_off(&mut self) {
        if (!self.camera_enabled || self.is_audience())
            && self.device_menu == Some(DeviceMenuKind::VirtualBackground)
        {
            self.device_menu = None;
            self.device_submenu = None;
        }
    }

    pub fn toggle_device_menu(&mut self, kind: DeviceMenuKind, cx: &mut Context<Self>) {
        if kind == DeviceMenuKind::VirtualBackground && (!self.camera_enabled || self.is_audience())
        {
            if self.device_menu == Some(DeviceMenuKind::VirtualBackground) {
                self.device_menu = None;
                self.device_submenu = None;
                cx.notify();
            }
            return;
        }
        if self.device_menu == Some(kind) {
            self.device_menu = None;
            self.device_submenu = None;
        } else {
            self.device_menu = Some(kind);
            self.device_submenu = None;
            if kind != DeviceMenuKind::ScreenShare && kind != DeviceMenuKind::VirtualBackground {
                self.refresh_devices(cx);
            }
        }
        cx.notify();
    }

    pub fn close_device_menu(&mut self, cx: &mut Context<Self>) {
        if self.device_menu.is_some() || self.device_submenu.is_some() {
            self.device_menu = None;
            self.device_submenu = None;
            cx.notify();
        }
    }

    pub fn set_device_submenu(&mut self, submenu: Option<DeviceKind>, cx: &mut Context<Self>) {
        if self.device_submenu != submenu {
            self.device_submenu = submenu;
            cx.notify();
        }
    }

    fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        if let Some(audio_store) = crate::AudioStore::try_global(cx) {
            crate::AudioStore::refresh_devices(&audio_store, cx);
        }
        self.refresh_cameras(cx);
    }

    fn refresh_cameras(&mut self, cx: &mut Context<Self>) {
        self._camera_enum_task = Some(cx.spawn(async move |this, cx| {
            let devices = cx
                .background_executor()
                .spawn(async move { mezon_voice::enumerate_cameras() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.camera_devices = devices;
                cx.notify();
            });
        }));
    }

    pub fn start_screen_share(
        &mut self,
        pick: PickedScreen,
        share_audio: bool,
        cx: &mut Context<Self>,
    ) {
        if self.screen_share_enabled {
            return;
        }
        self.last_screen_share = Some((pick.clone(), share_audio));
        self.screen_share_pending = true;
        if let Some(session) = &self.session {
            session.start_screen_share(pick, share_audio, self.screen_share_mode);
        }
        cx.notify();
    }

    pub fn recording_state(&self) -> RecordingState {
        self.recording
    }

    pub fn recording_elapsed(&self) -> Duration {
        self.recording_elapsed
    }

    pub fn recording_stalled(&self) -> bool {
        self.recording_stalled
    }

    pub fn can_record(&self) -> bool {
        self.session.is_some() && mezon_voice::record_supported()
    }

    pub fn toggle_recording(&mut self, window_id: Option<u64>, cx: &mut Context<Self>) {
        match self.recording {
            RecordingState::Idle => self.start_recording(window_id, cx),
            RecordingState::Recording => self.stop_recording(cx),
            // Nothing to do, but a button that looks dead is worth a line in the
            // log — a finalize that never returns lands here every time.
            state => tracing::warn!("ignoring the record button while the recorder is {state:?}"),
        }
    }

    pub fn suggested_recording_path(&self) -> std::path::PathBuf {
        let directory = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        directory.join(format!(
            "mezon-call-{}.{}",
            chrono::Local::now().format("%Y%m%d-%H%M%S"),
            mezon_voice::record_file_extension()
        ))
    }

    pub fn start_recording_at(
        &mut self,
        path: std::path::PathBuf,
        window_id: Option<u64>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.recording != RecordingState::Idle {
            return Err("a recording is already running".into());
        }
        let Some((scene, starter)) = self.session.as_ref().map(|session| {
            (
                Some(session.record_frame_source()),
                session.record_starter(),
            )
        }) else {
            return Err("not in a call".into());
        };
        let _ = window_id;
        self.fetch_missing_avatars(cx);
        self.publish_recording_scene(cx);
        let generation = self.session_generation;
        self.recording = RecordingState::Starting;
        cx.notify();

        self._recording_start = Some(cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + RECORDING_AVATAR_WARMUP;
            while Instant::now() < deadline {
                let loading = this
                    .update(cx, |this, _| this.recording_avatars_loading())
                    .unwrap_or(false);
                if !loading {
                    break;
                }
                cx.background_executor()
                    .timer(RECORDING_AVATAR_WARMUP_STEP)
                    .await;
            }
            let still_starting = this
                .update(cx, |this, cx| {
                    if this.session_generation != generation
                        || this.recording != RecordingState::Starting
                    {
                        return false;
                    }
                    this.publish_recording_scene(cx);
                    true
                })
                .unwrap_or(false);
            if !still_starting {
                return;
            }

            let started = cx
                .background_executor()
                .spawn(async move { starter.start(path, scene) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.session_generation != generation {
                    return;
                }
                match started {
                    Ok(()) => {
                        this.recording = RecordingState::Recording;
                        this.recording_elapsed = Duration::ZERO;
                        this.recording_stalled = false;
                        this.start_recording_tick(cx);
                    }
                    Err(error) => {
                        tracing::error!("could not start the call recording: {error}");
                        this.recording = RecordingState::Idle;
                        cx.emit(VoiceStoreEvent::RecordingFinished(RecordingToast::Failed(
                            error,
                        )));
                    }
                }
                cx.notify();
            });
        }));
        Ok(())
    }

    pub fn request_stop_recording(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.recording != RecordingState::Recording {
            return Err("no recording is running".into());
        }
        self.stop_recording(cx);
        Ok(())
    }

    fn start_recording(&mut self, window_id: Option<u64>, cx: &mut Context<Self>) {
        if self.recording != RecordingState::Idle || self.session.is_none() {
            return;
        }
        let default_path = self.suggested_recording_path();
        let directory = default_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let suggested = default_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some(suggested.as_str()));
        let fallback_directory = directory.clone();
        let fallback_name = suggested.clone();

        self.recording = RecordingState::Starting;
        let generation = self.session_generation;
        cx.notify();

        self._recording_start = Some(cx.spawn(async move |this, cx| {
            let path = match crate::dialog::classify_dialog(receiver.await) {
                crate::dialog::DialogOutcome::Picked(path) => path,
                crate::dialog::DialogOutcome::Cancelled => {
                    tracing::info!("the recording save dialog was cancelled");
                    let _ = this.update(cx, |this, cx| {
                        this.recording = RecordingState::Idle;
                        cx.notify();
                    });
                    return;
                }
                crate::dialog::DialogOutcome::Lost => {
                    tracing::warn!("the recording save dialog went away before answering");
                    let _ = this.update(cx, |this, cx| {
                        this.recording = RecordingState::Idle;
                        cx.notify();
                    });
                    return;
                }
                crate::dialog::DialogOutcome::Unavailable(failure) => {
                    tracing::warn!(
                        "could not ask where to save the recording: {}",
                        failure.reason
                    );
                    // Being asked is the convenience; the recording is the point. Keep
                    // it under the name we suggested so a machine with no working file
                    // dialog can still record.
                    let reserved = cx
                        .background_executor()
                        .spawn(async move {
                            mezon_client::reserve_path_in(&fallback_directory, &fallback_name)
                        })
                        .await;
                    match reserved {
                        Ok(path) => path,
                        Err(error) => {
                            tracing::error!("could not reserve a path for the recording: {error}");
                            let _ = this.update(cx, |this, cx| {
                                let locale = current_locale(cx);
                                this.recording = RecordingState::Idle;
                                cx.emit(VoiceStoreEvent::RecordingFinished(
                                    RecordingToast::Failed(
                                        mezon_i18n::t(&locale, "file.dialogUnavailable")
                                            .to_string(),
                                    ),
                                ));
                                cx.notify();
                            });
                            return;
                        }
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                if this.session_generation != generation {
                    tracing::info!("dropping a save dialog that outlived its call");
                    return;
                }
                this.recording = RecordingState::Idle;
                let _ = this.start_recording_at(path, window_id, cx);
            });
        }));
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording != RecordingState::Recording {
            return;
        }
        let Some(session) = self.session.as_ref().and_then(|s| s.take_recording()) else {
            self.recording = RecordingState::Idle;
            self._recording_tick = None;
            cx.notify();
            return;
        };
        self.recording = RecordingState::Stopping;
        self._recording_tick = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { session.finish() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.recording = RecordingState::Idle;
                this.recording_elapsed = Duration::ZERO;
                this.recording_stalled = false;
                cx.emit(VoiceStoreEvent::RecordingFinished(match result {
                    Ok(path) => RecordingToast::Saved(path),
                    Err(error) => {
                        tracing::error!("could not finish the call recording: {error}");
                        RecordingToast::Failed(error)
                    }
                }));
                cx.notify();
            });
        })
        .detach();
    }

    fn recording_avatars_loading(&self) -> bool {
        self.recording_avatars.values().any(|entry| entry.loading)
    }

    #[cfg(not(debug_assertions))]
    fn apply_simulated_participants(&self, _list: &mut Vec<VoiceParticipant>) {}

    #[cfg(debug_assertions)]
    fn apply_simulated_participants(&self, list: &mut Vec<VoiceParticipant>) {
        for fake in &self.simulated_participants {
            if !list.iter().any(|p| p.identity == fake.identity) {
                list.push(fake.clone());
            }
        }
    }

    #[cfg(debug_assertions)]
    pub fn simulate_participants(&mut self, count: usize, cx: &mut Context<Self>) -> usize {
        self.simulate_call(count, &SimulatedCall::default(), cx)
    }

    #[cfg(debug_assertions)]
    pub fn simulate_call(
        &mut self,
        count: usize,
        options: &SimulatedCall,
        cx: &mut Context<Self>,
    ) -> usize {
        let previous: Vec<String> = self
            .simulated_participants
            .iter()
            .map(|p| p.identity.clone())
            .collect();
        self.simulated_participants.clear();

        if count > 0 {
            let taken: HashSet<String> = self
                .participants
                .iter()
                .filter(|p| !previous.contains(&p.identity))
                .map(|p| p.identity.clone())
                .collect();
            let clan_id = self
                .connection
                .connected_channel()
                .and_then(|(_, clan)| clan.parse::<i64>().ok());
            let mut pool: Vec<(String, String)> = Vec::new();
            if let Some(clan_id) = clan_id
                && let Some(store) = ClanMembersStore::try_global(cx)
            {
                for member in store.read(cx).members(ClanId(clan_id)) {
                    let identity = member.id().0.to_string();
                    if taken.contains(&identity) {
                        continue;
                    }
                    pool.push((identity, member.name().to_string()));
                    if pool.len() == count {
                        break;
                    }
                }
            }
            for index in pool.len()..count {
                pool.push((
                    format!("9000000000000000{index:03}"),
                    format!("test.user{index}"),
                ));
            }

            self.simulated_participants = pool
                .into_iter()
                .enumerate()
                .map(|(index, (identity, name))| VoiceParticipant {
                    session_id: identity.clone(),
                    screenshare: (index == 0 && options.screenshare)
                        .then_some(SIMULATED_SCREEN_KEY),
                    identity,
                    name,
                    metadata_name: String::new(),
                    metadata_avatar: String::new(),
                    is_local: false,
                    is_agent: false,
                    is_audience: false,
                    speaking: index == 0,
                    muted: index % 3 == 2,
                    camera: None,
                    quality: NetworkQuality::Excellent,
                })
                .collect();
        }

        let mut list = self.participants.clone();
        list.retain(|p| !previous.contains(&p.identity));
        self.apply_simulated_participants(&mut list);
        self.track_visual_ranks(&list);
        self.replace_participants(list);

        let screen_owner = self
            .simulated_participants
            .first()
            .filter(|_| options.screenshare)
            .map(|p| p.session_id.clone());
        self.focused_tile = match (&screen_owner, options.focus) {
            (Some(identity), true) => Some(screen_tile_id(identity)),
            _ => None,
        };
        self.fullscreen_screen =
            (options.fullscreen && screen_owner.is_some()).then_some(SIMULATED_SCREEN_KEY);
        self.member_strip_visible = options.member_strip;

        self.fetch_missing_avatars(cx);
        self.publish_recording_scene(cx);
        cx.notify();
        self.simulated_participants.len()
    }

    #[cfg(debug_assertions)]
    pub fn simulate_external_meeting(
        &mut self,
        code: String,
        camera_enabled: bool,
        fullscreen_screen: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let room_id = mezon_client::meeting_room_id(&code).unwrap_or_else(|| code.clone());
        self.external_meeting = Some((
            ExternalMeeting {
                code,
                room_id: room_id.clone(),
            },
            MeetTokenSource::Channel {
                api: self.api.clone(),
                channel_id: room_id.clone(),
            },
        ));
        self.connection = VoiceConnection::Connected {
            channel_id: room_id,
            clan_id: String::new(),
        };
        self.role = SfuRole::Speaker;
        self.camera_enabled = camera_enabled;
        self.fullscreen_screen = fullscreen_screen;
        self.device_menu = None;
        self.device_submenu = None;
        cx.notify();
    }

    fn fetch_missing_avatars(&mut self, cx: &mut Context<Self>) {
        let Some((_, clan)) = self.connection.connected_channel() else {
            return;
        };
        let Ok(clan_id) = clan.parse::<i64>() else {
            return;
        };
        let members = ClanMembersStore::try_global(cx);
        let mut wanted: Vec<(String, String)> = Vec::new();
        for participant in &self.participants {
            let Ok(uid) = participant.identity.parse::<i64>() else {
                continue;
            };
            let Some(source) = members.as_ref().and_then(|store| {
                store
                    .read(cx)
                    .member(ClanId(clan_id), UserId(uid))
                    .map(|m| m.avatar().to_string())
            }) else {
                continue;
            };
            if source.is_empty() {
                continue;
            }
            let url = AppConfig::try_global(cx)
                .map(|cfg| {
                    cfg.imgproxy_url(&source, RECORDING_AVATAR_PX, RECORDING_AVATAR_PX, "fit")
                })
                .unwrap_or(source);
            if self
                .recording_avatars
                .entry(participant.identity.clone())
                .or_default()
                .claim(&url)
            {
                wanted.push((participant.identity.clone(), url));
            }
        }

        for (identity, url) in wanted {
            cx.spawn(async move |this, cx| {
                let fetch_url = url.clone();
                let decoded = cx
                    .background_executor()
                    .spawn(async move { load_avatar(&fetch_url).await })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let Some(entry) = this.recording_avatars.get_mut(&identity) else {
                        return;
                    };
                    entry.settle(&url, decoded);
                    this.publish_recording_scene(cx);
                });
            })
            .detach();
        }
    }

    fn solo_recording_tile(&self) -> Option<String> {
        solo_tile_for(
            self.fullscreen_screen,
            self.member_strip_visible,
            self.focused_tile.as_deref(),
            &self.participants,
        )
    }

    fn fullscreen_recording_tile(&self) -> Option<String> {
        let key = self.fullscreen_screen?;
        self.participants
            .iter()
            .find(|p| p.screenshare == Some(key))
            .map(|p| screen_tile_id(&p.session_id))
    }

    fn publish_recording_scene(&self, cx: &App) {
        let Some(session) = &self.session else {
            return;
        };
        let focused = self.focused_tile();
        let solo = self.solo_recording_tile();
        let fullscreen = self.fullscreen_recording_tile();
        let mut tiles = Vec::new();
        for participant in &self.participants {
            let label = self.display_name_for(participant, cx);
            let avatar = self
                .recording_avatars
                .get(&participant.identity)
                .and_then(|entry| entry.image.clone());
            if let Some(key) = participant.screenshare {
                let id = screen_tile_id(&participant.session_id);
                let solo_tile = solo.as_deref() == Some(id.as_str());
                if solo.is_none() || solo_tile {
                    let is_fullscreen = fullscreen.as_deref() == Some(id.as_str());
                    let label = if is_fullscreen {
                        String::new()
                    } else {
                        label.clone()
                    };
                    tiles.push(mezon_voice::compose::SceneTile {
                        focused: solo_tile || focused == Some(id.as_str()),
                        fullscreen: is_fullscreen,
                        key: id,
                        initial: initial_of(&label),
                        label,
                        avatar: avatar.clone(),
                        frame_key: Some(key),
                        is_screen_share: true,
                        speaking: false,
                        muted: participant.muted,
                    });
                }
            }
            let id = camera_tile_id(&participant.session_id);
            let solo_tile = solo.as_deref() == Some(id.as_str());
            if solo.is_some() && !solo_tile {
                continue;
            }
            tiles.push(mezon_voice::compose::SceneTile {
                focused: solo_tile || focused == Some(id.as_str()),
                fullscreen: false,
                key: id,
                initial: initial_of(&label),
                label,
                avatar,
                frame_key: participant.camera,
                is_screen_share: false,
                speaking: participant.speaking,
                muted: participant.muted,
            });
        }
        session.record_scene().set(tiles);
    }

    fn start_recording_tick(&mut self, cx: &mut Context<Self>) {
        self._recording_tick = Some(cx.spawn(async move |this, cx| {
            let mut reported_video_gap = false;
            loop {
                cx.background_executor()
                    .timer(RECORDING_TICK_INTERVAL)
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let Some(stats) = this.session.as_ref().and_then(|s| s.recording_stats())
                        else {
                            return false;
                        };
                        if this.recording != RecordingState::Recording {
                            return false;
                        }
                        if !reported_video_gap
                            && this
                                .session
                                .as_ref()
                                .is_some_and(|s| s.recording_video_unavailable())
                        {
                            reported_video_gap = true;
                            cx.emit(VoiceStoreEvent::RecordingVideoUnavailable);
                        }
                        if this
                            .session
                            .as_ref()
                            .is_some_and(|session| session.recording_failed())
                        {
                            tracing::error!("the call recorder failed mid-recording; stopping");
                            this.stop_recording(cx);
                            return false;
                        }
                        this.fetch_missing_avatars(cx);
                        this.publish_recording_scene(cx);
                        if this.recording_elapsed != stats.elapsed
                            || this.recording_stalled != stats.video_stalled
                        {
                            this.recording_elapsed = stats.elapsed;
                            this.recording_stalled = stats.video_stalled;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
        }));
    }

    fn flush_recording(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref().and_then(|s| s.take_recording()) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { session.finish() })
                .await;
            let _ = this.update(cx, |_this, cx| {
                cx.emit(VoiceStoreEvent::RecordingFinished(match result {
                    Ok(path) => RecordingToast::Saved(path),
                    Err(error) => {
                        tracing::error!("could not finish the call recording on leave: {error}");
                        RecordingToast::Failed(error)
                    }
                }));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn stop_screen_share(&mut self, cx: &mut Context<Self>) {
        self.screen_share_pending = false;
        if !self.screen_share_enabled {
            return;
        }
        self.last_screen_share = None;
        self.end_desktop_draw(cx);
        if let Some(session) = &self.session {
            session.stop_screen_share();
        }
        cx.notify();
    }

    fn teardown(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.cancel_reconnect_watchdog();
        self.reconnect_attempts = 0;
        self.reconnect_healthy_since = None;
        self.remove_pip_window(cx);
        self.pip_dismissed = false;
        self.tracked_local_screen_share = false;
        self.fullscreen_screen = None;
        self.screen_draw = ScreenDrawState::default();
        self.screen_draw_editor = None;
        self.end_desktop_draw(cx);
        self.member_strip_visible = true;
        self.clear_session_handles(window, cx);
        self.connection = VoiceConnection::Idle;
        self.external_meeting = None;
        self.breakout_room = None;
        self.breakout_invite = None;
        self.meeting_chat.clear();
        self.live_comments_hidden = false;
        self.live_comment_expiry_at = None;
        self._live_comment_expiry = None;
        self.call_status = VoiceCallStatus::Stable;
        self.channel_label.clear();
        self.mic_enabled = false;
        self.hold_to_talk = false;
        self.ptt_held = false;
        self.camera_enabled = false;
        self.screen_share_enabled = false;
        self.noise_suppression_enabled = NOISE_SUPPRESSION_DEFAULT_ENABLED;
        self.noise_suppression_status = None;
        self.noise_suppression_started = None;
        self.noise_suppression_generation = self.noise_suppression_generation.wrapping_add(1);
        self.focused_tile = None;
        self.auto_focused_screen = None;
        self.room_name.clear();
        self.device_menu = None;
        self.device_submenu = None;
        self.participant_menu = None;
        self.pending_kick = None;
        self.pending_removals.clear();
        self.moderation_error = None;
        self.waiting_users.clear();
        self.waiting_reviewing_user = None;
        self._waiting_review_task = None;
        self.agent_pending = false;
        self.replace_participants(Vec::new());
        self.join_ranks.clear();
        self.speak_ranks.clear();
        self.raised_hands.clear();
        self.raised_hand_timers.clear();
        self.recording_users.clear();
        self.recording_user_timers.clear();
        self.active_sounds.clear();
        self.sound_throttle.clear();
        self.sound_cache.clear();
        self.sound_preview = None;
        self.raising_hand_player = None;
        self.raising_hand_sound_loading = false;
        self.join_voice_player = None;
        self.join_voice_sound_loading = false;
        self.give_flower_player = None;
        self.give_flower_sound_loading = false;
        self.join_request_player = None;
        self.join_request_sound_loading = false;
        self.join_sound_baseline_set = false;
        self.displayed_reactions.clear();
        self.displayed_flowers.clear();
        self.last_emoji_at = None;
        self.last_flower_send = None;
        self.last_flower_effect_at = None;
        self.shown_flowers.clear();
        self.flower_seq = 0;
        self.last_screen_share = None;
        self.screen_share_pending = false;
        self.link_copied = false;
        self.recording = RecordingState::Idle;
        self.recording_elapsed = Duration::ZERO;
        self.recording_stalled = false;
        self._recording_tick = None;
        self._link_copied_reset = None;
    }
}

pub fn validate_sound_file(path: &Path, max_bytes: u64) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !SOUND_ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return Err("unsupported_type".into());
    }
    let len = std::fs::metadata(path)
        .map_err(|_| "invalid_file".to_string())?
        .len();
    if len == 0 {
        return Err("empty".into());
    }
    if len > max_bytes {
        return Err("size_limit".into());
    }
    let data = std::fs::read(path).map_err(|_| "invalid_file".to_string())?;
    let mime =
        mezon_audio::sniff_sound_mime(&data).ok_or_else(|| "unsupported_type".to_string())?;
    let ext_matches = match ext.as_str() {
        "wav" => mime == "audio/wav",
        "mp3" | "mpeg" => mime == "audio/mpeg",
        _ => false,
    };
    if !ext_matches {
        return Err("unsupported_type".into());
    }
    Ok(())
}

pub async fn upload_sound_file(
    api: &AppApi,
    path: &Path,
    max_bytes: u64,
) -> Result<(i64, String), String> {
    let path_buf = path.to_path_buf();
    let max = max_bytes;
    let data = mezon_client::transport_runtime::handle()
        .spawn_blocking(move || {
            validate_sound_file(&path_buf, max)?;
            std::fs::read(&path_buf).map_err(|_| "invalid_file".to_string())
        })
        .await
        .map_err(|e| e.to_string())??;

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3")
        .to_ascii_lowercase();
    let filetype = match ext.as_str() {
        "wav" => "audio/wav",
        "mp3" | "mpeg" => "audio/mpeg",
        _ => return Err("unsupported_type".into()),
    };
    let id = crate::emoji::generate_snowflake_id();
    api.upload_emoticon("sounds", id, &ext, filetype, data)
        .await
        .map_err(|e| e.to_string())
}

pub async fn upload_sound_bytes(
    api: &AppApi,
    data: Vec<u8>,
    extension: &str,
    max_bytes: u64,
) -> Result<(i64, String), String> {
    let filetype = validate_sound_bytes(&data, extension, max_bytes)?;
    let extension = extension.to_ascii_lowercase();
    let id = crate::emoji::generate_snowflake_id();
    api.upload_emoticon("sounds", id, &extension, filetype, data)
        .await
        .map_err(|e| e.to_string())
}

fn validate_sound_bytes(
    data: &[u8],
    extension: &str,
    max_bytes: u64,
) -> Result<&'static str, String> {
    if data.is_empty() {
        return Err("empty".into());
    }
    if data.len() as u64 > max_bytes {
        return Err("size_limit".into());
    }
    let extension = extension.to_ascii_lowercase();
    let mime = mezon_audio::sniff_sound_mime(data).ok_or_else(|| "unsupported_type".to_string())?;
    let filetype = match extension.as_str() {
        "wav" if mime == "audio/wav" => "audio/wav",
        "mp3" | "mpeg" if mime == "audio/mpeg" => "audio/mpeg",
        _ => return Err("unsupported_type".into()),
    };
    Ok(filetype)
}

fn chosen_screen(
    fullscreen: Option<u64>,
    focused_tile: Option<&str>,
    participants: &[VoiceParticipant],
) -> Option<u64> {
    if fullscreen.is_some() {
        return fullscreen;
    }
    let focused = focused_tile?;
    participants
        .iter()
        .find(|p| p.screenshare.is_some() && screen_tile_id(&p.session_id) == focused)
        .and_then(|p| p.screenshare)
}

fn pip_presentation_on_open(
    fullscreen: Option<u64>,
    focused_tile: Option<&str>,
    auto_focused_screen: Option<&str>,
    participants: &[VoiceParticipant],
) -> Option<u64> {
    let my_share_auto_focused = |focused: &str| {
        auto_focused_screen == Some(focused)
            && participants.iter().any(|p| {
                p.is_local && p.screenshare.is_some() && screen_tile_id(&p.session_id) == focused
            })
    };
    let picked_focus = focused_tile.filter(|focused| !my_share_auto_focused(focused));
    next_pip_presentation(
        chosen_screen(fullscreen, picked_focus, participants),
        participants,
    )
}

fn next_pip_presentation(current: Option<u64>, participants: &[VoiceParticipant]) -> Option<u64> {
    let share_of = |local: bool| {
        participants
            .iter()
            .filter(move |p| p.is_local == local)
            .find_map(|p| p.screenshare)
    };
    current
        .filter(|key| participants.iter().any(|p| p.screenshare == Some(*key)))
        .or_else(|| share_of(false))
        .or_else(|| share_of(true))
}

fn apply_local_share_pip_dismissed_sync(
    tracked_local_screen_share: &mut bool,
    pip_dismissed: &mut bool,
    sharing: bool,
) {
    if *tracked_local_screen_share != sharing {
        *pip_dismissed = false;
    }
    *tracked_local_screen_share = sharing;
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::parse_raise_token;
    use super::{
        BREAKOUT_AUTO_CLOSE_RETRY_SECS, BREAKOUT_EMPTY_CLOSE_DELAY_SECS,
        BREAKOUT_INVITE_RESPONSE_SECS, BreakoutInvite, BreakoutSignal, HostedBreakout,
        HostedBreakoutPlan, HostedRoomsObservation, agent_request_channel_id, breakout_invitees,
        breakout_signal_from_event, plan_hosted_breakout, retain_hosted_breakouts_for_user,
    };
    use super::{
        FLOWER_DEDUP_WINDOW, MAX_SOUND_BYTES, RECORDING_AVATAR_MAX_ATTEMPTS, RecordingAvatar,
        VoiceConnection, flower_pair_key, is_duplicate_flower, solo_tile_for, validate_sound_bytes,
        validate_sound_file, voice_join_error_message,
    };
    use gpui::RenderImage;
    use mezon_voice::VoiceEvent;
    use parking_lot::Mutex;

    fn breakout_event(
        channel_id: i64,
        token: &str,
        self_select_ids: Vec<i64>,
    ) -> mezon_proto::realtime::SfuBreakoutRoomEvent {
        mezon_proto::realtime::SfuBreakoutRoomEvent {
            channel_id,
            token: token.into(),
            self_select_ids,
        }
    }

    fn signal(
        channel_id: i64,
        token: &str,
        self_select_ids: Vec<i64>,
        in_breakout: bool,
        known_parents: &[&str],
    ) -> Option<BreakoutSignal> {
        let known: HashSet<String> = known_parents.iter().map(|id| id.to_string()).collect();
        breakout_signal_from_event(
            &breakout_event(channel_id, token, self_select_ids),
            "1",
            in_breakout,
            &known,
        )
    }

    #[test]
    fn breakout_event_assigns_a_room_with_its_token() {
        assert_eq!(
            signal(7, "jwt", vec![], false, &[]),
            Some(BreakoutSignal::Invite(BreakoutInvite::Assigned {
                room_id: "7".into(),
            }))
        );
        assert_eq!(signal(7, "", vec![], false, &[]), None);
    }

    #[test]
    fn breakout_event_for_the_parent_channel_returns_or_closes() {
        assert_eq!(
            signal(1, "jwt", vec![], true, &[]),
            Some(BreakoutSignal::Invite(BreakoutInvite::Return))
        );
        assert_eq!(
            signal(1, "", vec![], false, &[]),
            Some(BreakoutSignal::Closed)
        );
    }

    #[test]
    fn breakout_event_for_another_breakout_parent_is_not_an_assignment() {
        assert_eq!(signal(9, "jwt", vec![], false, &["9"]), None);
        assert_eq!(signal(9, "jwt", vec![], true, &["9"]), None);
    }

    #[test]
    fn breakout_event_with_rooms_to_pick_lists_them() {
        assert_eq!(
            signal(0, "", vec![5, 0, 6], false, &[]),
            Some(BreakoutSignal::Invite(BreakoutInvite::Choose {
                rooms: vec!["5".into(), "6".into()],
            }))
        );
        assert_eq!(signal(0, "", vec![0], false, &[]), None);
    }

    fn hosted(opened_at: u64, pending: Vec<i64>) -> HostedBreakout {
        HostedBreakout::opened(
            9001,
            "100".to_string(),
            50,
            vec![201, 202],
            1,
            pending,
            opened_at,
        )
    }

    fn observed(occupants: &[i64], parent_members: &[i64]) -> HostedRoomsObservation {
        HostedRoomsObservation {
            occupants: occupants.iter().copied().collect(),
            parent_members: parent_members.iter().copied().collect(),
        }
    }

    fn remote(identity: &str) -> crate::VoiceParticipant {
        crate::VoiceParticipant {
            session_id: identity.to_string(),
            identity: identity.to_string(),
            name: identity.to_string(),
            metadata_name: String::new(),
            metadata_avatar: String::new(),
            is_local: false,
            is_agent: false,
            is_audience: false,
            speaking: false,
            muted: false,
            camera: None,
            screenshare: None,
            quality: crate::NetworkQuality::Unknown,
        }
    }

    #[test]
    fn hosted_breakout_waits_for_invitees_before_closing_empty_rooms() {
        let mut session = hosted(1000, vec![11, 12]);

        assert_eq!(
            plan_hosted_breakout(&mut session, None, 1005),
            (false, HostedBreakoutPlan::Keep)
        );

        let (dirty, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[11], &[12])), 1010);
        assert!(dirty);
        assert_eq!(plan, HostedBreakoutPlan::Keep);
        assert!(session.had_occupants);
        assert_eq!(session.pending_invitees, vec![12]);

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[11, 12])), 1020);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1000 + BREAKOUT_INVITE_RESPONSE_SECS)
        );

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[11])), 1030);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1030 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );
    }

    #[test]
    fn hosted_breakout_closes_only_after_rooms_stay_empty() {
        let mut session = hosted(1000, vec![11]);
        plan_hosted_breakout(&mut session, Some(&observed(&[11], &[])), 1010);

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[11])), 1020);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1020 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[11], &[])), 1025);
        assert_eq!(plan, HostedBreakoutPlan::Keep);

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[11])), 1030);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1030 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );
        let (_, plan) = plan_hosted_breakout(
            &mut session,
            Some(&observed(&[], &[11])),
            1030 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS,
        );
        assert_eq!(plan, HostedBreakoutPlan::Close);
    }

    #[test]
    fn hosted_breakout_nobody_joined_is_kept_for_the_invite_window() {
        let mut session = hosted(1000, vec![11]);

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[])), 1061);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1000 + BREAKOUT_INVITE_RESPONSE_SECS)
        );
        assert!(session.empty_since_unix_secs.is_none());

        let after_window = 1000 + BREAKOUT_INVITE_RESPONSE_SECS;
        let (_, plan) =
            plan_hosted_breakout(&mut session, Some(&observed(&[], &[11])), after_window);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(after_window + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );
    }

    #[test]
    fn hosted_breakout_auto_close_retries_are_capped() {
        let mut session = hosted(1000, Vec::new());
        session.had_occupants = true;
        let empty = observed(&[], &[]);
        plan_hosted_breakout(&mut session, Some(&empty), 2000);

        let close_at = 2000 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS;
        assert_eq!(
            plan_hosted_breakout(&mut session, Some(&empty), close_at).1,
            HostedBreakoutPlan::Close
        );

        for delay in BREAKOUT_AUTO_CLOSE_RETRY_SECS {
            session.note_auto_close_failure(false, close_at);
            assert!(!session.auto_close_gave_up);
            assert_eq!(
                plan_hosted_breakout(&mut session, Some(&empty), close_at).1,
                HostedBreakoutPlan::RecheckAt(close_at + delay)
            );
            assert_eq!(
                plan_hosted_breakout(&mut session, Some(&empty), close_at + delay).1,
                HostedBreakoutPlan::Close
            );
        }
        session.note_auto_close_failure(false, close_at);
        assert!(session.auto_close_gave_up);
        assert_eq!(
            plan_hosted_breakout(&mut session, Some(&empty), close_at + 3600).1,
            HostedBreakoutPlan::Keep
        );

        assert_eq!(
            plan_hosted_breakout(&mut session, Some(&observed(&[11], &[])), close_at + 3600).1,
            HostedBreakoutPlan::Keep
        );
        assert_eq!(session.auto_close_failures, 0);
        assert!(!session.auto_close_gave_up);

        let mut denied = hosted(1000, Vec::new());
        denied.note_auto_close_failure(true, 2000);
        assert!(denied.auto_close_gave_up);
    }

    #[test]
    fn hosted_breakout_restarts_the_empty_grace_after_losing_sight_of_rooms() {
        let mut session = hosted(1000, Vec::new());
        session.had_occupants = true;
        let empty = observed(&[], &[]);
        plan_hosted_breakout(&mut session, Some(&empty), 2000);
        assert_eq!(session.empty_since_unix_secs, Some(2000));

        assert_eq!(
            plan_hosted_breakout(&mut session, None, 2010),
            (false, HostedBreakoutPlan::Keep)
        );
        assert_eq!(session.empty_since_unix_secs, None);

        assert_eq!(
            plan_hosted_breakout(&mut session, Some(&empty), 2100).1,
            HostedBreakoutPlan::RecheckAt(2100 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );
    }

    #[test]
    fn hosted_breakout_closed_signal_skips_the_invite_window() {
        let mut session = hosted(1000, vec![11]);
        session.closed_signal = true;

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[], &[11])), 1010);
        assert_eq!(
            plan,
            HostedBreakoutPlan::RecheckAt(1010 + BREAKOUT_EMPTY_CLOSE_DELAY_SECS)
        );

        let (_, plan) = plan_hosted_breakout(&mut session, Some(&observed(&[12], &[11])), 1020);
        assert_eq!(plan, HostedBreakoutPlan::Keep);
    }

    #[test]
    fn breakout_invitees_come_from_assignments_or_remote_participants() {
        let mut agent = remote("4");
        agent.is_agent = true;
        let mut local = remote("1");
        local.is_local = true;
        let participants = vec![local, remote("2"), remote("3"), agent, remote("2")];

        assert_eq!(
            breakout_invitees(&[vec![3, 1], vec![], vec![3, 5]], &participants, Some(1)),
            vec![3, 5]
        );
        assert_eq!(
            breakout_invitees(&[vec![], vec![]], &participants, Some(1)),
            vec![2, 3]
        );
        assert_eq!(breakout_invitees(&[], &participants, Some(1)), vec![2, 3]);
    }

    #[test]
    fn agent_request_channel_id_uses_zero_for_external_meetings() {
        assert_eq!(agent_request_channel_id("123", false), Some(123));
        assert_eq!(agent_request_channel_id("meeting-room-key", false), None);
        assert_eq!(agent_request_channel_id("anything", true), Some(0));
    }

    #[test]
    fn hosted_breakout_persistence_round_trip_and_user_isolation() {
        let ownerless_json =
            r#"{"100":{"breakout_id":42,"parent_channel_id":"100","rooms":[201,202]}}"#;
        let mut ownerless: HashMap<String, HostedBreakout> =
            serde_json::from_str(ownerless_json).unwrap();
        assert_eq!(ownerless["100"].breakout_id, 42);
        assert_eq!(ownerless["100"].owner_user_id, 0);
        assert_eq!(ownerless["100"].clan_id, 0);
        assert!(ownerless["100"].pending_invitees.is_empty());
        assert!(retain_hosted_breakouts_for_user(&mut ownerless, 777));
        assert!(ownerless.is_empty());

        let mut updated = HashMap::from([(
            "100".to_string(),
            HostedBreakout::opened(
                42,
                "100".to_string(),
                50,
                vec![201, 202],
                777,
                Vec::new(),
                0,
            ),
        )]);
        assert!(!retain_hosted_breakouts_for_user(&mut updated, 777));
        let entry = updated.get_mut("100").unwrap();
        entry.had_occupants = true;
        entry.opened_at_unix_secs = 1700000000;
        entry.pending_invitees = vec![5];
        entry.empty_since_unix_secs = Some(1700000100);
        entry.closed_signal = true;
        entry.note_auto_close_failure(false, 1700000100);

        let dumped = serde_json::to_string(&updated).unwrap();
        let mut reloaded: HashMap<String, HostedBreakout> = serde_json::from_str(&dumped).unwrap();
        assert_eq!(reloaded["100"].breakout_id, 42);
        assert_eq!(reloaded["100"].rooms, vec![201, 202]);
        assert!(reloaded["100"].had_occupants);
        assert_eq!(reloaded["100"].owner_user_id, 777);
        assert_eq!(reloaded["100"].opened_at_unix_secs, 1700000000);
        assert_eq!(reloaded["100"].pending_invitees, vec![5]);
        assert_eq!(reloaded["100"].clan_id, 50);
        assert_eq!(reloaded["100"].empty_since_unix_secs, None);
        assert!(!reloaded["100"].closed_signal);
        assert_eq!(reloaded["100"].auto_close_failures, 0);

        assert!(!retain_hosted_breakouts_for_user(&mut reloaded, 777));
        assert_eq!(reloaded.len(), 1);
        assert!(retain_hosted_breakouts_for_user(&mut reloaded, 888));
        assert!(reloaded.is_empty());
    }

    #[test]
    fn processed_sound_bytes_enforce_type_and_size() {
        let wav = b"RIFF\0\0\0\0WAVE";
        assert_eq!(validate_sound_bytes(wav, "wav", 12), Ok("audio/wav"));
        assert_eq!(
            validate_sound_bytes(wav, "mp3", 12),
            Err("unsupported_type".into())
        );
        assert_eq!(
            validate_sound_bytes(wav, "wav", 11),
            Err("size_limit".into())
        );
        assert_eq!(validate_sound_bytes(&[], "wav", 12), Err("empty".into()));
    }

    #[test]
    fn an_open_member_strip_records_everyone() {
        let people = [
            voice_participant("1", Some(7)),
            voice_participant("2", None),
        ];
        assert_eq!(
            solo_tile_for(None, true, Some(&screen_tile_id("1")), &people),
            None
        );
    }

    const ME: i64 = 77;

    fn init_voice_store(cx: &mut gpui::App) -> gpui::Entity<super::VoiceStore> {
        use gpui::AppContext as _;
        let api = Arc::new(mezon_client::AppApi::new(
            Arc::new(mezon_client::TransportClient::new(String::new())),
            String::new(),
        ));
        crate::realtime::RealtimeDispatch::init(api.clone(), cx);
        let auth_state = cx.new(|_| {
            crate::AuthState::Authenticated(mezon_client::Session {
                user_id: ME.to_string(),
                ..Default::default()
            })
        });
        crate::badge::BadgeService::init(auth_state, cx);
        super::VoiceStore::init(api, cx)
    }

    fn connected(channel_id: &str) -> VoiceConnection {
        VoiceConnection::Connected {
            channel_id: channel_id.into(),
            clan_id: "1".into(),
        }
    }

    fn removed(channel_id: i64, user_ids: Vec<i64>) -> mezon_client::RealtimeEvent {
        mezon_client::RealtimeEvent::UserChannelRemoved(mezon_proto::realtime::UserChannelRemoved {
            channel_id,
            user_ids,
            channel_type: 10,
            ..Default::default()
        })
    }

    fn deleted(channel_id: i64) -> mezon_client::RealtimeEvent {
        mezon_client::RealtimeEvent::ChannelDeleted(mezon_proto::realtime::ChannelDeletedEvent {
            clan_id: 1,
            channel_id,
            ..Default::default()
        })
    }

    fn recording_event(
        channel_id: i64,
        sender_id: i64,
        recording: bool,
    ) -> mezon_client::RealtimeEvent {
        mezon_client::RealtimeEvent::VoiceInteractive(
            mezon_proto::realtime::VoiceInteractiveEvent {
                clan_id: 1,
                voice_channel_id: channel_id,
                sender_id,
                receiver_id: sender_id,
                event_type: crate::gifts::VoiceInteractiveEventType::Recording as i32,
                params: super::recording_params(recording),
            },
        )
    }

    #[test]
    fn recording_params_round_trip() {
        assert_eq!(super::recording_params(true), r#"{"isRecording":true}"#);
        assert_eq!(
            super::recording_from_params(&super::recording_params(true)),
            Some(true)
        );
        assert_eq!(
            super::recording_from_params(&super::recording_params(false)),
            Some(false)
        );
        assert_eq!(super::recording_from_params(""), None);
        assert_eq!(super::recording_from_params("userId=8"), None);
    }

    fn meeting(voice: &super::VoiceStore) -> (super::ExternalMeeting, super::MeetTokenSource) {
        (
            super::ExternalMeeting {
                code: "code".to_owned(),
                room_id: "5".to_owned(),
            },
            super::MeetTokenSource::Channel {
                api: voice.api.clone(),
                channel_id: "5".to_owned(),
            },
        )
    }

    fn web_chat(content: &str) -> String {
        format!(
            r#"{{"id":"42","content":"{content}","timestamp":1760432719000,"name":"webtest","avatar":""}}"#
        )
    }

    #[test]
    fn a_web_meeting_chat_payload_is_read_as_is() {
        let payload = super::parse_meeting_chat(&web_chat("xin chào")).unwrap();
        assert_eq!(payload.content, "xin chào");
        assert_eq!(payload.name, "webtest");
        assert_eq!(payload.timestamp, Some(1_760_432_719_000.0));
        assert!(super::parse_meeting_chat(&web_chat("  ")).is_none());
        assert!(super::parse_meeting_chat("not json").is_none());
    }

    #[test]
    fn a_long_meeting_chat_is_cut_to_fit_the_sfu_frame_on_a_char_boundary() {
        let (encoded, sent) = super::encode_meeting_chat(super::MeetingChatPayload {
            id: "42".to_owned(),
            content: "ạ".repeat(3000),
            timestamp: Some(1.0),
            name: "me".to_owned(),
            avatar: String::new(),
        })
        .unwrap();
        assert!(encoded.len() <= super::MEETING_CHAT_PAYLOAD_MAX_BYTES);
        assert!(sent.content.chars().all(|c| c == 'ạ'));
        assert_eq!(
            super::parse_meeting_chat(&encoded).unwrap().content,
            sent.content
        );
    }

    fn statuses(voice: &super::VoiceStore) -> Vec<super::MeetingChatStatus> {
        voice
            .meeting_chat()
            .iter()
            .map(|message| message.status)
            .collect()
    }

    #[gpui::test]
    fn meeting_chat_delivery_follows_the_sfu_acks_in_order(cx: &mut gpui::TestAppContext) {
        use super::MeetingChatStatus::{Failed, Sending, Sent};
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.external_meeting = Some(meeting(voice));
                let payload = || super::parse_meeting_chat(&web_chat("hi")).unwrap();
                voice.push_meeting_chat(payload(), true, Sending, cx);
                voice.push_meeting_chat(payload(), true, Sending, cx);
                voice.push_meeting_chat(payload(), false, Sent, cx);

                voice.handle_engine_event(VoiceEvent::RoomMessageSent, cx);
                assert_eq!(statuses(voice), [Sent, Sending, Sent]);

                voice.handle_engine_event(VoiceEvent::RoomMessageFailed, cx);
                assert_eq!(statuses(voice), [Sent, Failed, Sent]);

                voice.push_meeting_chat(payload(), true, Sending, cx);
                voice.fail_pending_meeting_chat(cx);
                assert_eq!(statuses(voice), [Sent, Failed, Sent, Failed]);
            });
        });
    }

    fn local_echo(screenshare: Option<u64>) -> VoiceEvent {
        VoiceEvent::Participants(vec![VoiceParticipant {
            session_id: "s1".into(),
            identity: ME.to_string(),
            name: "Me".into(),
            metadata_name: String::new(),
            metadata_avatar: String::new(),
            is_local: true,
            is_audience: false,
            is_agent: false,
            muted: false,
            speaking: false,
            camera: None,
            screenshare,
            quality: mezon_voice::NetworkQuality::Good,
        }])
    }

    #[gpui::test]
    fn picking_a_share_source_ends_however_the_share_ends(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.screen_share_pending = true;
                assert!(voice.screen_share_starting());
                voice.handle_engine_event(local_echo(Some(5)), cx);
                assert!(!voice.screen_share_starting());
                voice.handle_engine_event(local_echo(None), cx);
                assert!(!voice.screen_share_starting());

                voice.screen_share_pending = true;
                voice.handle_engine_event(VoiceEvent::Error("screen: cancelled".into()), cx);
                assert!(!voice.screen_share_starting());

                voice.screen_share_pending = true;
                voice.stop_screen_share(cx);
                assert!(!voice.screen_share_starting());
            });
        });
    }

    #[gpui::test]
    fn a_meeting_chat_sent_without_a_live_call_is_marked_failed_at_once(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                assert!(!voice.send_meeting_chat("hello", cx));

                voice.external_meeting = Some(meeting(voice));
                assert!(!voice.send_meeting_chat("   ", cx));
                assert!(voice.send_meeting_chat("hello", cx));
                assert_eq!(statuses(voice), [super::MeetingChatStatus::Failed]);
                assert_eq!(voice.meeting_chat()[0].content, "hello");
                assert!(voice.meeting_chat()[0].is_me);
            });
        });
    }

    #[gpui::test]
    fn meeting_chat_is_kept_only_inside_an_external_meeting(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat("ignored"),
                        user_id: None,
                    },
                    cx,
                );
                assert!(voice.meeting_chat().is_empty());

                voice.external_meeting = Some(meeting(voice));
                for index in 0..super::MEETING_CHAT_HISTORY_LIMIT + 5 {
                    voice.handle_engine_event(
                        VoiceEvent::RoomMessage {
                            message: web_chat(&index.to_string()),
                            user_id: None,
                        },
                        cx,
                    );
                }
                let chat = voice.meeting_chat();
                assert_eq!(chat.len(), super::MEETING_CHAT_HISTORY_LIMIT);
                assert_eq!(chat[0].content, "5");
                assert!(chat.iter().all(|message| !message.is_me));
                assert!(chat.windows(2).all(|pair| pair[0].seq < pair[1].seq));

                voice.teardown(None, cx);
                assert!(voice.meeting_chat().is_empty());
            });
        });
    }

    fn web_chat_from(name: &str, avatar: &str, content: &str) -> String {
        format!(
            r#"{{"id":"42","content":"{content}","timestamp":1760432719000,"name":"{name}","avatar":"{avatar}"}}"#
        )
    }

    fn seed_live_comment_stores(api: Arc<mezon_client::AppApi>, cx: &mut gpui::App) {
        let members = crate::clan_members::ClanMembersStore::init(api.clone(), cx);
        members.update(cx, |store, _| {
            store.seed_members_for_test(
                crate::ids::ClanId(1),
                vec![crate::clan_members::ClanMember {
                    user: crate::clan_members::User {
                        id: crate::ids::UserId(42),
                        username: "alice".to_owned(),
                        display_name: "Alice".to_owned(),
                        avatar_url: "https://cdn/alice-user.png".to_owned(),
                        ..Default::default()
                    },
                    clan_nick: "Real Alice".to_owned(),
                    clan_avatar: "https://cdn/alice.png".to_owned(),
                    ..Default::default()
                }],
            );
        });
        let users = crate::users_by_user::UsersByUserStore::init(api, cx);
        users.update(cx, |store, cx| {
            store.apply_user_profile(
                crate::clan_members::User {
                    id: crate::ids::UserId(43),
                    username: "bob".to_owned(),
                    display_name: "Bob Display".to_owned(),
                    avatar_url: "https://cdn/bob.png".to_owned(),
                    ..Default::default()
                },
                cx,
            );
        });
    }

    #[gpui::test]
    fn channel_call_live_comment_uses_clan_member_identity_and_ignores_spoofed_payload(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            let api = voice.read(cx).api.clone();
            seed_live_comment_stores(api, cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "https://evil/x.png", "hello"),
                        user_id: Some(42),
                    },
                    cx,
                );
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "https://evil/y.png", "from bob"),
                        user_id: Some(43),
                    },
                    cx,
                );
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("fallback", "https://cdn/fb.png", "from unknown"),
                        user_id: Some(44),
                    },
                    cx,
                );

                let chat = voice.meeting_chat();
                assert_eq!(chat.len(), 2);
                assert_eq!(chat[0].name, "Real Alice");
                assert_eq!(chat[0].avatar, "https://cdn/alice.png");
                assert_eq!(chat[0].content, "hello");
                assert!(!chat[0].is_me);
                assert_eq!(chat[0].status, super::MeetingChatStatus::Sent);
                assert_eq!(chat[1].name, "Bob Display");
                assert_eq!(chat[1].avatar, "https://cdn/bob.png");
                assert!(voice._live_comment_expiry.is_some());
            });
        });
    }

    #[gpui::test]
    fn channel_call_live_comment_without_user_id_or_zero_is_dropped(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "", "no id"),
                        user_id: None,
                    },
                    cx,
                );
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "", "zero id"),
                        user_id: Some(0),
                    },
                    cx,
                );
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "", "negative id"),
                        user_id: Some(-5),
                    },
                    cx,
                );
                assert!(voice.meeting_chat().is_empty());
                assert!(voice._live_comment_expiry.is_none());
            });
        });
    }

    #[gpui::test]
    fn external_meeting_chat_keeps_payload_name_and_idle_drops_comments(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            let api = voice.read(cx).api.clone();
            seed_live_comment_stores(api, cx);
            voice.update(cx, |voice, cx| {
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("spoof", "", "idle"),
                        user_id: Some(42),
                    },
                    cx,
                );
                assert!(voice.meeting_chat().is_empty());

                voice.external_meeting = Some(meeting(voice));
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat_from("webtest", "https://cdn/w.png", "hi"),
                        user_id: Some(42),
                    },
                    cx,
                );
                assert_eq!(voice.meeting_chat().len(), 1);
                assert_eq!(voice.meeting_chat()[0].name, "webtest");
                assert_eq!(voice.meeting_chat()[0].avatar, "https://cdn/w.png");
                assert!(voice.live_comments(cx).next().is_none());
                assert!(voice._live_comment_expiry.is_none());
            });
        });
    }

    #[gpui::test]
    fn live_comments_returns_at_most_four_unexpired_in_channel_call_only(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            let api = voice.read(cx).api.clone();
            seed_live_comment_stores(api, cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                for index in 0..6 {
                    voice.handle_engine_event(
                        VoiceEvent::RoomMessage {
                            message: web_chat(&index.to_string()),
                            user_id: Some(42),
                        },
                        cx,
                    );
                }
                let contents: Vec<&str> = voice
                    .live_comments(cx)
                    .map(|comment| comment.content.as_str())
                    .collect();
                assert_eq!(contents, ["2", "3", "4", "5"]);

                let expired_at = cx.background_executor().now()
                    - super::LIVE_COMMENT_VISIBLE
                    - Duration::from_secs(1);
                voice.meeting_chat[2].received_at = expired_at;
                voice.meeting_chat[3].received_at = expired_at;
                let contents: Vec<&str> = voice
                    .live_comments(cx)
                    .map(|comment| comment.content.as_str())
                    .collect();
                assert_eq!(contents, ["4", "5"]);

                assert!(voice.send_meeting_chat("mine", cx));
                let contents: Vec<&str> = voice
                    .live_comments(cx)
                    .map(|comment| comment.content.as_str())
                    .collect();
                assert_eq!(contents, ["4", "5", "mine"]);
                assert!(voice._live_comment_expiry.is_some());

                voice.external_meeting = Some(meeting(voice));
                assert!(voice.live_comments(cx).next().is_none());

                voice.external_meeting = None;
                voice.connection = VoiceConnection::Idle;
                assert!(voice.live_comments(cx).next().is_none());
            });
        });
    }

    #[gpui::test]
    fn teardown_clears_live_comments_and_expiry_task(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            let api = voice.read(cx).api.clone();
            seed_live_comment_stores(api, cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                voice.handle_engine_event(
                    VoiceEvent::RoomMessage {
                        message: web_chat("hello"),
                        user_id: Some(42),
                    },
                    cx,
                );
                assert!(!voice.meeting_chat().is_empty());
                assert_eq!(voice.live_comments(cx).count(), 1);
                assert!(voice._live_comment_expiry.is_some());

                voice.teardown(None, cx);
                assert!(voice.meeting_chat().is_empty());
                assert!(voice.live_comments(cx).next().is_none());
                assert!(voice._live_comment_expiry.is_none());
            });
        });
    }

    #[gpui::test]
    fn live_comments_hidden_toggles_and_resets_on_teardown(cx: &mut gpui::TestAppContext) {
        let voice = cx.update(init_voice_store);
        let observed = std::rc::Rc::new(std::cell::Cell::new(false));
        let observer = observed.clone();
        let _subscription = cx.update(|cx| cx.observe(&voice, move |_, _| observer.set(true)));

        voice.update(cx, |voice, cx| {
            assert!(!voice.live_comments_hidden());
            voice.toggle_live_comments_hidden(cx);
            assert!(voice.live_comments_hidden());
        });
        cx.run_until_parked();
        assert!(observed.replace(false));

        voice.update(cx, |voice, cx| {
            voice.toggle_live_comments_hidden(cx);
            assert!(!voice.live_comments_hidden());
            voice.toggle_live_comments_hidden(cx);
            assert!(voice.live_comments_hidden());
        });
        cx.run_until_parked();
        assert!(observed.replace(false));

        voice.update(cx, |voice, cx| {
            voice.teardown(None, cx);
            assert!(!voice.live_comments_hidden());
        });
    }

    #[gpui::test]
    fn own_channel_call_live_comment_uses_clan_member_identity(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            let api = voice.read(cx).api.clone();
            let account = crate::account::AccountStore::init(api.clone(), cx);
            account.update(cx, |account, _| {
                account.account = Some(crate::account::UserAccount {
                    user_id: 42,
                    username: "alice".to_owned(),
                    display_name: "Account Alice".to_owned(),
                    avatar_url: Some("https://cdn/account-alice.png".to_owned()),
                    ..Default::default()
                });
            });
            seed_live_comment_stores(api, cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                assert!(voice.send_meeting_chat("from me", cx));
                assert_eq!(voice.meeting_chat().len(), 1);
                assert_eq!(voice.meeting_chat()[0].name, "Real Alice");
                assert_eq!(voice.meeting_chat()[0].avatar, "https://cdn/alice.png");
                assert_eq!(voice.meeting_chat()[0].content, "from me");
                assert!(voice.meeting_chat()[0].is_me);
                assert!(voice._live_comment_expiry.is_some());

                voice.external_meeting = Some(meeting(voice));
                assert!(voice.send_meeting_chat("in meeting", cx));
                assert_eq!(voice.meeting_chat().len(), 2);
                assert_eq!(voice.meeting_chat()[1].name, "Account Alice");
                assert_eq!(
                    voice.meeting_chat()[1].avatar,
                    "https://cdn/account-alice.png"
                );
            });
        });
    }

    #[gpui::test]
    fn failed_own_channel_call_comment_refreshes_live_comment_visibility(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::MeetingChatStatus::{Failed, Sending};
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                let expired_at = cx.background_executor().now()
                    - super::LIVE_COMMENT_VISIBLE
                    - Duration::from_secs(1);
                let payload = |text: &str| super::parse_meeting_chat(&web_chat(text)).unwrap();

                let seq = voice.push_meeting_chat(payload("timed out"), true, Sending, cx);
                voice.meeting_chat[0].received_at = expired_at;
                voice._live_comment_expiry = None;
                assert!(voice.live_comments(cx).next().is_none());

                assert!(voice.settle_meeting_chat(Some(seq), Failed, cx));
                let live: Vec<_> = voice.live_comments(cx).collect();
                assert_eq!(live.len(), 1);
                assert_eq!(live[0].content, "timed out");
                assert_eq!(live[0].status, Failed);
                assert!(voice._live_comment_expiry.is_some());

                voice.push_meeting_chat(payload("rejected"), true, Sending, cx);
                voice.meeting_chat[1].received_at = expired_at;
                voice._live_comment_expiry = None;
                voice.handle_engine_event(VoiceEvent::RoomMessageFailed, cx);
                assert!(
                    voice
                        .live_comments(cx)
                        .any(|comment| comment.content == "rejected" && comment.status == Failed)
                );
                assert!(voice._live_comment_expiry.is_some());

                voice.push_meeting_chat(payload("reconnecting"), true, Sending, cx);
                voice.meeting_chat[2].received_at = expired_at;
                voice._live_comment_expiry = None;
                voice.fail_pending_meeting_chat(cx);
                assert!(voice.live_comments(cx).any(|comment| {
                    comment.content == "reconnecting" && comment.status == Failed
                }));
                assert!(voice._live_comment_expiry.is_some());

                voice.external_meeting = Some(meeting(voice));
                voice._live_comment_expiry = None;
                let meeting_seq = voice.push_meeting_chat(payload("meeting"), true, Sending, cx);
                voice.meeting_chat[3].received_at = expired_at;
                assert!(voice.settle_meeting_chat(Some(meeting_seq), Failed, cx));
                assert_eq!(voice.meeting_chat[3].status, Failed);
                assert_eq!(voice.meeting_chat[3].received_at, expired_at);
                assert!(voice._live_comment_expiry.is_none());
            });
        });
    }

    #[gpui::test]
    fn live_comment_expiry_notifies_for_earliest_comment_and_rearms(cx: &mut gpui::TestAppContext) {
        let voice = cx.update(init_voice_store);
        let notifies = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let counter = notifies.clone();
        let _sub = cx.update(|cx| {
            let api = voice.read(cx).api.clone();
            seed_live_comment_stores(api, cx);
            cx.observe(&voice, move |_, _| counter.set(counter.get() + 1))
        });

        voice.update(cx, |voice, cx| {
            voice.connection = connected("5");
            voice.handle_engine_event(
                VoiceEvent::RoomMessage {
                    message: web_chat("first"),
                    user_id: Some(42),
                },
                cx,
            );
            voice.meeting_chat[0].received_at =
                cx.background_executor().now() - Duration::from_millis(7500);
            voice._live_comment_expiry = None;
            voice.live_comment_expiry_at = None;
            voice.arm_live_comment_expiry(cx);
            voice.handle_engine_event(
                VoiceEvent::RoomMessage {
                    message: web_chat("second"),
                    user_id: Some(42),
                },
                cx,
            );
            cx.notify();
        });
        cx.run_until_parked();
        notifies.set(0);

        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();

        assert_eq!(notifies.get(), 1);
        voice.read_with(cx, |voice, cx| {
            let contents: Vec<&str> = voice
                .live_comments(cx)
                .map(|comment| comment.content.as_str())
                .collect();
            assert_eq!(contents, ["second"]);
            assert!(voice._live_comment_expiry.is_some());
        });
    }

    #[gpui::test]
    fn voice_reaction_ignores_comment_tokens(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                voice.handle_voice_reaction(
                    &mezon_client::RealtimeEvent::VoiceReaction(
                        mezon_proto::realtime::VoiceReactionSend {
                            emojis: vec![format!(
                                "{}not an emoji",
                                crate::stream::STREAM_COMMENT_TOKEN_PREFIX
                            )],
                            channel_id: 5,
                            sender_id: 42,
                            media_type: 0,
                        },
                    ),
                    cx,
                );
                assert!(voice.displayed_reactions().is_empty());

                voice.handle_voice_reaction(
                    &mezon_client::RealtimeEvent::VoiceReaction(
                        mezon_proto::realtime::VoiceReactionSend {
                            emojis: vec!["🔥".into()],
                            channel_id: 5,
                            sender_id: 42,
                            media_type: 0,
                        },
                    ),
                    cx,
                );
                assert_eq!(voice.displayed_reactions().len(), 1);
            });
        });
    }

    #[gpui::test]
    fn voice_reaction_ignores_legacy_app_tokens(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                for token in ["app:quiz", "app:blackboard", "app:interactive", "app:"] {
                    voice.handle_voice_reaction(
                        &mezon_client::RealtimeEvent::VoiceReaction(
                            mezon_proto::realtime::VoiceReactionSend {
                                emojis: vec![token.into()],
                                channel_id: 5,
                                sender_id: 42,
                                media_type: 0,
                            },
                        ),
                        cx,
                    );
                }
                assert!(voice.displayed_reactions().is_empty());

                voice.handle_voice_reaction(
                    &mezon_client::RealtimeEvent::VoiceReaction(
                        mezon_proto::realtime::VoiceReactionSend {
                            emojis: vec!["🔥".into()],
                            channel_id: 5,
                            sender_id: 42,
                            media_type: 0,
                        },
                    ),
                    cx,
                );
                assert_eq!(voice.displayed_reactions().len(), 1);
            });
        });
    }

    fn join_waiting_event(
        channel_id: i64,
        user_id: i64,
        action: i32,
    ) -> mezon_client::RealtimeEvent {
        mezon_client::RealtimeEvent::VoiceJoinWaiting(
            mezon_proto::realtime::VoiceJoinWaitingEvent {
                clan_id: 1,
                channel_id,
                user_id,
                username: format!("user{user_id}"),
                action,
                ..Default::default()
            },
        )
    }

    fn waiting_ids(voice: &super::VoiceStore) -> Vec<i64> {
        voice.waiting_users().iter().map(|u| u.user_id).collect()
    }

    #[gpui::test]
    fn a_join_request_for_the_room_rings_and_a_withdrawn_one_does_not(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");

                voice.handle_voice_join_waiting(&join_waiting_event(6, 9, 0), cx);
                assert!(voice.waiting_users().is_empty(), "another room");
                assert!(
                    !voice.join_request_sound_loading,
                    "another room stays silent"
                );

                voice.handle_voice_join_waiting(&join_waiting_event(5, 9, 1), cx);
                assert!(voice.waiting_users().is_empty());
                assert!(
                    !voice.join_request_sound_loading,
                    "a withdrawn request stays silent"
                );

                voice.handle_voice_join_waiting(&join_waiting_event(5, 9, 0), cx);
                assert_eq!(waiting_ids(voice), [9]);
                assert!(voice.join_request_sound_loading, "a new request rings");

                voice.handle_voice_join_waiting(&join_waiting_event(5, 7, 0), cx);
                voice.handle_voice_join_waiting(&join_waiting_event(5, 9, 1), cx);
                assert_eq!(
                    waiting_ids(voice),
                    [7],
                    "the withdrawn request leaves the list"
                );
            });
        });
    }

    #[test]
    fn the_join_request_chime_decodes() {
        let pcm = mezon_audio::decode_audio(super::JOIN_REQUEST_SOUND.to_vec())
            .expect("the bundled join request chime decodes");
        assert!(pcm.duration_secs() > 1.5, "{}", pcm.duration_secs());
    }

    #[gpui::test]
    fn a_join_request_outside_a_call_stays_silent(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.handle_voice_join_waiting(&join_waiting_event(5, 9, 0), cx);
                assert!(voice.waiting_users().is_empty());
                assert!(!voice.join_request_sound_loading);
            });
        });
    }

    #[gpui::test]
    fn someone_recording_the_room_shows_until_they_stop(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                let mut me = voice_participant(&ME.to_string(), None);
                me.is_local = true;
                voice.participants = vec![me, voice_participant("8", None)];

                voice.handle_voice_interactive(&recording_event(5, 8, true), cx);
                assert_eq!(voice.recording_users(), ["8".to_string()]);

                voice.handle_voice_interactive(&recording_event(6, 9, true), cx);
                assert_eq!(voice.recording_users(), ["8".to_string()], "another room");

                voice.handle_voice_interactive(&recording_event(5, ME, true), cx);
                assert_eq!(
                    voice.recording_users(),
                    ["8".to_string()],
                    "a late echo of our own recording, which has stopped"
                );

                voice.handle_voice_interactive(&recording_event(5, 8, false), cx);
                assert!(voice.recording_users().is_empty());
            });
        });
    }

    #[gpui::test]
    fn a_recorder_who_leaves_the_room_stops_showing(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");
                voice.participants = vec![voice_participant("8", None)];
                voice.handle_voice_interactive(&recording_event(5, 8, true), cx);
                assert_eq!(voice.recording_users(), ["8".to_string()]);

                voice.participants = vec![voice_participant("9", None)];
                voice.prune_recording_users(cx);
                assert!(voice.recording_users().is_empty());
            });
        });
    }

    #[cfg(target_os = "macos")]
    fn picked_screen() -> super::PickedScreen {
        super::PickedScreen::Target(scap::Target::Window(scap::Window {
            id: 1,
            title: String::new(),
            raw_handle: 1,
        }))
    }

    #[cfg(target_os = "linux")]
    fn picked_screen() -> super::PickedScreen {
        super::PickedScreen::LinuxPortal
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn screen_share_ended_by_the_os_is_not_restored_on_reconnect(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.screen_share_enabled = true;
                voice.last_screen_share = Some((picked_screen(), false));
                voice.handle_engine_event(VoiceEvent::ScreenShareEnded, cx);
                assert!(!voice.screen_share_enabled);
                assert!(voice.last_screen_share.is_none());
            });
        });
    }

    /// Losing the channel the call runs in ends the call; anything about
    /// another channel, or about another user, leaves it alone.
    #[gpui::test]
    fn losing_the_channel_of_the_active_call_hangs_up(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let voice = init_voice_store(cx);
            voice.update(cx, |voice, cx| {
                voice.connection = connected("5");

                voice.handle_access_lost(&removed(5, vec![8, 9]), cx);
                assert_eq!(voice.connection, connected("5"), "someone else was removed");

                voice.handle_access_lost(&removed(6, vec![ME]), cx);
                assert_eq!(
                    voice.connection,
                    connected("5"),
                    "removed from another channel"
                );

                voice.handle_access_lost(&deleted(6), cx);
                assert_eq!(
                    voice.connection,
                    connected("5"),
                    "another channel was deleted"
                );

                voice.handle_access_lost(&removed(5, vec![8, ME]), cx);
                assert_eq!(
                    voice.connection,
                    VoiceConnection::Idle,
                    "removed from our room"
                );

                voice.connection = connected("5");
                voice.handle_access_lost(&deleted(5), cx);
                assert_eq!(
                    voice.connection,
                    VoiceConnection::Idle,
                    "our room was deleted"
                );

                voice.leave_lost_channel("5", cx);
                assert_eq!(voice.connection, VoiceConnection::Idle, "idle stays idle");

                let kicked = |clan_id: i64, user_ids: Vec<i64>| {
                    mezon_client::RealtimeEvent::UserClanRemoved(
                        mezon_proto::realtime::UserClanRemoved { clan_id, user_ids },
                    )
                };
                voice.connection = connected("5");
                voice.handle_clan_access_lost(&kicked(2, vec![ME]), cx);
                assert_eq!(voice.connection, connected("5"), "kicked from another clan");
                voice.handle_clan_access_lost(&kicked(1, vec![8]), cx);
                assert_eq!(voice.connection, connected("5"), "someone else was kicked");
                voice.handle_clan_access_lost(&kicked(1, vec![ME]), cx);
                assert_eq!(
                    voice.connection,
                    VoiceConnection::Idle,
                    "kicked from our clan"
                );
            });
        });
    }

    /// The channel list announcing a lost channel must reach the voice store
    /// through its subscription, not only through the realtime handlers.
    #[gpui::test]
    fn a_channel_dropped_by_a_refetch_hangs_up_through_the_subscription(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        let (voice, channels) = cx.update(|cx| {
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let auth_state = cx.new(|_| {
                crate::AuthState::Authenticated(mezon_client::Session {
                    user_id: ME.to_string(),
                    ..Default::default()
                })
            });
            crate::badge::BadgeService::init(auth_state, cx);
            crate::clan::ClanList::init(api.clone(), cx);
            let channels = crate::ChannelList::init(api.clone(), cx);
            let voice = super::VoiceStore::init(api, cx);
            voice.update(cx, |voice, _| voice.connection = connected("2"));
            channels.update(cx, |channels, cx| {
                channels.apply_clan_structure(
                    crate::ids::ClanId(1),
                    crate::channel::test_support::two_channels(),
                    None,
                    cx,
                );
                channels.apply_clan_structure(
                    crate::ids::ClanId(1),
                    crate::channel::test_support::one_channel(),
                    None,
                    cx,
                );
            });
            (voice, channels)
        });
        cx.update(|cx| {
            assert_eq!(
                voice.read(cx).connection,
                VoiceConnection::Idle,
                "channel 2 vanished from the listing while we were in it"
            );
        });
        drop(channels);
    }

    #[test]
    fn a_closed_member_strip_records_only_the_focused_tile() {
        let people = [
            voice_participant("1", Some(7)),
            voice_participant("2", None),
        ];
        assert_eq!(
            solo_tile_for(None, false, Some(&screen_tile_id("1")), &people),
            Some(screen_tile_id("1"))
        );
        assert_eq!(
            solo_tile_for(None, false, Some(&camera_tile_id("2")), &people),
            Some(camera_tile_id("2"))
        );
    }

    #[test]
    fn a_closed_strip_with_nothing_focused_still_records_the_grid() {
        let people = [voice_participant("1", None)];
        assert_eq!(solo_tile_for(None, false, None, &people), None);
    }

    #[test]
    fn a_fullscreen_share_records_only_that_share() {
        let people = [
            voice_participant("1", Some(7)),
            voice_participant("2", None),
        ];
        assert_eq!(
            solo_tile_for(Some(7), true, Some(&camera_tile_id("2")), &people),
            Some(screen_tile_id("1"))
        );
    }

    #[test]
    fn a_fullscreen_key_whose_sharer_left_records_nothing_extra() {
        let people = [voice_participant("2", None)];
        assert_eq!(solo_tile_for(Some(7), true, None, &people), None);
    }

    fn avatar_pixel() -> Arc<mezon_voice::compose::AvatarImage> {
        Arc::new(mezon_voice::compose::AvatarImage {
            width: 1,
            height: 1,
            bgra: vec![0, 0, 0, 255],
        })
    }

    #[test]
    fn a_loaded_avatar_is_not_fetched_again() {
        let mut slot = RecordingAvatar::default();
        assert!(slot.claim("https://cdn/a.png"));
        slot.settle("https://cdn/a.png", Some(avatar_pixel()));
        assert!(!slot.claim("https://cdn/a.png"));
    }

    #[test]
    fn a_changed_avatar_drops_the_picture_it_replaces() {
        let mut slot = RecordingAvatar::default();
        assert!(slot.claim("https://cdn/old.png"));
        slot.settle("https://cdn/old.png", Some(avatar_pixel()));

        assert!(slot.claim("https://cdn/new.png"));
        assert!(
            slot.image.is_none(),
            "the recording must not keep drawing the old avatar"
        );
    }

    #[test]
    fn a_fetch_that_lands_after_the_avatar_changed_is_ignored() {
        let mut slot = RecordingAvatar::default();
        assert!(slot.claim("https://cdn/old.png"));
        assert!(slot.claim("https://cdn/new.png"));

        slot.settle("https://cdn/old.png", Some(avatar_pixel()));
        assert!(slot.image.is_none());
        assert!(slot.loading, "the newer fetch is still in flight");
    }

    #[test]
    fn a_failed_fetch_retries_a_bounded_number_of_times() {
        let mut slot = RecordingAvatar::default();
        for _ in 0..RECORDING_AVATAR_MAX_ATTEMPTS {
            assert!(slot.claim("https://cdn/a.png"));
            slot.settle("https://cdn/a.png", None);
        }
        assert!(
            !slot.claim("https://cdn/a.png"),
            "a URL that keeps failing must stop hitting the CDN every tick"
        );
        assert!(
            slot.claim("https://cdn/b.png"),
            "a new URL starts over from a clean slot"
        );
    }

    #[test]
    fn a_recovered_fetch_clears_the_failure_count() {
        let mut slot = RecordingAvatar::default();
        assert!(slot.claim("https://cdn/a.png"));
        slot.settle("https://cdn/a.png", None);
        assert!(slot.claim("https://cdn/a.png"));
        slot.settle("https://cdn/a.png", Some(avatar_pixel()));
        assert_eq!(slot.attempts, 0);
    }

    #[test]
    fn validate_sound_file_rejects_mismatched_extension() {
        let dir = std::env::temp_dir().join(format!("mezon-sound-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav_path = dir.join("fake.mp3");
        let mut wav = vec![0u8; 44];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        std::fs::write(&wav_path, wav).unwrap();
        assert_eq!(
            validate_sound_file(&wav_path, MAX_SOUND_BYTES).unwrap_err(),
            "unsupported_type"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_sound_file_accepts_wav() {
        let dir = std::env::temp_dir().join(format!("mezon-sound-wav-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let wav_path = dir.join("tone.wav");
        let mut wav = vec![0u8; 44];
        wav[0..4].copy_from_slice(b"RIFF");
        wav[8..12].copy_from_slice(b"WAVE");
        std::fs::write(&wav_path, wav).unwrap();
        assert!(validate_sound_file(&wav_path, MAX_SOUND_BYTES).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_sound_file_accepts_mp3_with_id3_tag() {
        let dir = std::env::temp_dir().join(format!("mezon-sound-id3-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mp3_path = dir.join("tagged.mp3");
        let mut bytes = vec![0u8; 128];
        bytes[0..3].copy_from_slice(b"ID3");
        bytes[6..10].copy_from_slice(&[0, 0, 0, 100]);
        bytes[110..112].copy_from_slice(&[0xFF, 0xFB]);
        std::fs::write(&mp3_path, bytes).unwrap();
        assert!(validate_sound_file(&mp3_path, MAX_SOUND_BYTES).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_sound_file_accepts_mp3_with_padding_after_the_id3_tag() {
        let dir = std::env::temp_dir().join(format!("mezon-sound-pad-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mp3_path = dir.join("padded.mp3");
        let mut bytes = vec![0u8; 30];
        bytes[0..4].copy_from_slice(b"ID3\x03");
        bytes[9] = 20;
        bytes.extend_from_slice(&[0u8; 600]);
        for _ in 0..3 {
            let mut frame = vec![0u8; 417];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            bytes.extend_from_slice(&frame);
        }
        std::fs::write(&mp3_path, bytes).unwrap();
        assert!(validate_sound_file(&mp3_path, MAX_SOUND_BYTES).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::{
        ScreenAutoFocus, camera_tile_id, default_focus_tile_for, screen_auto_focus_transition,
        screen_tile_id,
    };
    use crate::{NetworkQuality, VoiceParticipant};

    fn voice_participant(identity: &str, screenshare: Option<u64>) -> VoiceParticipant {
        VoiceParticipant {
            session_id: identity.to_string(),
            identity: identity.to_string(),
            name: identity.to_string(),
            metadata_name: String::new(),
            metadata_avatar: String::new(),
            is_local: false,
            is_agent: false,
            is_audience: false,
            speaking: false,
            muted: false,
            camera: None,
            screenshare,
            quality: NetworkQuality::Unknown,
        }
    }

    #[test]
    fn the_popped_out_share_stays_until_it_ends() {
        let both = [
            voice_participant("a", Some(1)),
            voice_participant("b", Some(2)),
        ];
        assert_eq!(super::next_pip_presentation(None, &both), Some(1));
        assert_eq!(super::next_pip_presentation(Some(2), &both), Some(2));
        assert_eq!(super::next_pip_presentation(Some(3), &both), Some(1));
        assert_eq!(super::next_pip_presentation(Some(2), &[]), None);
    }

    #[test]
    fn the_popped_out_share_is_my_own_screen_only_when_nobody_else_shares() {
        let mut own = voice_participant("me", Some(7));
        own.is_local = true;
        let remote = voice_participant("b", Some(2));
        assert_eq!(super::next_pip_presentation(None, &[own.clone()]), Some(7));
        assert_eq!(
            super::next_pip_presentation(None, &[own.clone(), remote.clone()]),
            Some(2)
        );
        assert_eq!(
            super::next_pip_presentation(Some(7), &[own, remote]),
            Some(7)
        );
    }

    struct PipOpenCase {
        participants: Vec<VoiceParticipant>,
        auto_focused: Option<String>,
    }

    impl PipOpenCase {
        fn new() -> Self {
            let mut me = voice_participant("me", None);
            me.is_local = true;
            Self {
                participants: vec![
                    voice_participant("a", None),
                    me,
                    voice_participant("b", None),
                ],
                auto_focused: None,
            }
        }

        fn shares(mut self, identity: &str, key: u64) -> Self {
            if let Some(p) = self
                .participants
                .iter_mut()
                .find(|p| p.identity == identity)
            {
                p.screenshare = Some(key);
            }
            match super::screen_auto_focus_transition(
                &self.participants,
                self.auto_focused.as_deref(),
            ) {
                ScreenAutoFocus::Keep => {}
                ScreenAutoFocus::Clear => self.auto_focused = None,
                ScreenAutoFocus::Focus(id) => self.auto_focused = Some(id),
            }
            self
        }

        fn tile_of(&self, identity: &str) -> String {
            let p = self
                .participants
                .iter()
                .find(|p| p.identity == identity)
                .expect("participant in case");
            screen_tile_id(&p.session_id)
        }

        fn open_on_auto_focus(&self) -> Option<u64> {
            super::pip_presentation_on_open(
                None,
                self.auto_focused.as_deref(),
                self.auto_focused.as_deref(),
                &self.participants,
            )
        }

        fn open_after_picking(&self, identity: &str) -> Option<u64> {
            let picked = self.tile_of(identity);
            super::pip_presentation_on_open(
                None,
                Some(&picked),
                self.auto_focused.as_deref(),
                &self.participants,
            )
        }
    }

    const MY_SCREEN: u64 = 7;
    const A_SCREEN: u64 = 1;
    const B_SCREEN: u64 = 2;

    #[test]
    fn pip_opens_on_the_share_the_call_shows_unless_that_is_my_own_auto_focused_screen() {
        let i_shared_first = PipOpenCase::new()
            .shares("me", MY_SCREEN)
            .shares("b", B_SCREEN);
        assert_eq!(i_shared_first.open_on_auto_focus(), Some(B_SCREEN));

        let b_shared_first = PipOpenCase::new()
            .shares("b", B_SCREEN)
            .shares("a", A_SCREEN);
        assert_eq!(b_shared_first.open_on_auto_focus(), Some(B_SCREEN));

        let b_then_me = PipOpenCase::new()
            .shares("b", B_SCREEN)
            .shares("me", MY_SCREEN);
        assert_eq!(b_then_me.open_on_auto_focus(), Some(B_SCREEN));

        let only_me = PipOpenCase::new().shares("me", MY_SCREEN);
        assert_eq!(only_me.open_on_auto_focus(), Some(MY_SCREEN));
    }

    #[test]
    fn a_screen_i_pick_in_the_call_is_the_one_the_pip_opens_on() {
        let everyone = PipOpenCase::new()
            .shares("b", B_SCREEN)
            .shares("me", MY_SCREEN)
            .shares("a", A_SCREEN);
        assert_eq!(everyone.open_after_picking("me"), Some(MY_SCREEN));
        assert_eq!(everyone.open_after_picking("a"), Some(A_SCREEN));
        assert_eq!(
            super::pip_presentation_on_open(
                Some(MY_SCREEN),
                None,
                everyone.auto_focused.as_deref(),
                &everyone.participants,
            ),
            Some(MY_SCREEN)
        );
    }

    #[test]
    fn with_nothing_focused_the_pip_prefers_someone_elses_share() {
        let case = PipOpenCase::new()
            .shares("me", MY_SCREEN)
            .shares("b", B_SCREEN);
        assert_eq!(
            super::pip_presentation_on_open(
                None,
                None,
                case.auto_focused.as_deref(),
                &case.participants,
            ),
            Some(B_SCREEN)
        );
    }

    #[test]
    fn focus_tracks_the_device_when_one_account_shares_twice() {
        let mut first = voice_participant("same-account", Some(11));
        first.session_id = "device-1".into();
        let mut second = voice_participant("same-account", Some(22));
        second.session_id = "device-2".into();
        let focused = screen_tile_id(&first.session_id);
        let participants = vec![second.clone(), first];
        assert_eq!(
            screen_auto_focus_transition(&participants, Some(&focused)),
            ScreenAutoFocus::Keep
        );
        assert_eq!(
            super::solo_tile_for(Some(22), true, None, &participants),
            Some(screen_tile_id(&second.session_id))
        );
        assert_eq!(
            screen_auto_focus_transition(&[second.clone()], Some(&focused)),
            ScreenAutoFocus::Focus(screen_tile_id(&second.session_id))
        );
    }

    #[test]
    fn auto_focuses_first_screen_share() {
        let participants = vec![
            voice_participant("a", None),
            voice_participant("b", Some(1)),
            voice_participant("c", Some(2)),
        ];
        assert_eq!(
            screen_auto_focus_transition(&participants, None),
            ScreenAutoFocus::Focus(screen_tile_id("b"))
        );
    }

    #[test]
    fn keeps_state_while_auto_focused_share_lives() {
        let participants = vec![voice_participant("b", Some(1))];
        let auto = screen_tile_id("b");
        assert_eq!(
            screen_auto_focus_transition(&participants, Some(&auto)),
            ScreenAutoFocus::Keep
        );
    }

    #[test]
    fn does_not_steal_focus_for_second_share() {
        let participants = vec![
            voice_participant("b", Some(1)),
            voice_participant("c", Some(2)),
        ];
        let auto = screen_tile_id("b");
        assert_eq!(
            screen_auto_focus_transition(&participants, Some(&auto)),
            ScreenAutoFocus::Keep
        );
    }

    #[test]
    fn clears_focus_when_auto_focused_share_ends() {
        let participants = vec![voice_participant("b", None)];
        let auto = screen_tile_id("b");
        assert_eq!(
            screen_auto_focus_transition(&participants, Some(&auto)),
            ScreenAutoFocus::Clear
        );
    }

    #[test]
    fn moves_focus_to_remaining_share_when_auto_focused_share_ends() {
        let participants = vec![
            voice_participant("b", None),
            voice_participant("c", Some(2)),
        ];
        let auto = screen_tile_id("b");
        assert_eq!(
            screen_auto_focus_transition(&participants, Some(&auto)),
            ScreenAutoFocus::Focus(screen_tile_id("c"))
        );
    }

    #[test]
    fn stays_idle_without_screen_shares() {
        let participants = vec![voice_participant("a", None)];
        assert_eq!(
            screen_auto_focus_transition(&participants, None),
            ScreenAutoFocus::Keep
        );
    }

    #[test]
    fn layout_toggle_prefers_screen_share() {
        let participants = vec![
            voice_participant("a", None),
            voice_participant("b", Some(1)),
        ];
        assert_eq!(
            default_focus_tile_for(&participants),
            Some(screen_tile_id("b"))
        );
    }

    #[test]
    fn layout_toggle_prefers_camera_with_video() {
        let mut a = voice_participant("a", None);
        a.camera = Some(1);
        let participants = vec![a, voice_participant("b", None)];
        assert_eq!(
            default_focus_tile_for(&participants),
            Some(camera_tile_id("a"))
        );
    }

    #[test]
    fn layout_toggle_falls_back_to_first_participant() {
        let participants = vec![voice_participant("a", None), voice_participant("b", None)];
        assert_eq!(
            default_focus_tile_for(&participants),
            Some(camera_tile_id("a"))
        );
    }

    #[test]
    fn active_channel_id_only_tracks_connecting_and_connected() {
        assert_eq!(
            VoiceConnection::Connecting {
                channel_id: "a".into(),
                clan_id: "1".into(),
            }
            .active_channel_id(),
            Some("a")
        );
        assert_eq!(
            VoiceConnection::Connected {
                channel_id: "a".into(),
                clan_id: "1".into(),
            }
            .active_channel_id(),
            Some("a")
        );
        assert_eq!(
            VoiceConnection::Failed {
                channel_id: "a".into(),
                message: "boom".into(),
            }
            .active_channel_id(),
            None
        );
        assert_eq!(VoiceConnection::Idle.active_channel_id(), None);
    }

    #[test]
    fn mark_connected_only_promotes_a_pending_connection() {
        let mut connection = VoiceConnection::Connecting {
            channel_id: "a".into(),
            clan_id: "1".into(),
        };
        assert!(connection.mark_connected());
        assert_eq!(
            connection,
            VoiceConnection::Connected {
                channel_id: "a".into(),
                clan_id: "1".into(),
            }
        );
        assert!(!connection.mark_connected());
        assert_eq!(connection.connected_channel(), Some(("a", "1")));

        let mut idle = VoiceConnection::Idle;
        assert!(!idle.mark_connected());
        assert_eq!(idle, VoiceConnection::Idle);

        let mut failed = VoiceConnection::Failed {
            channel_id: "a".into(),
            message: "boom".into(),
        };
        assert!(!failed.mark_connected());
        assert_eq!(failed.active_channel_id(), None);
    }

    #[test]
    fn a_call_still_connecting_already_has_its_channel() {
        let mut connection = VoiceConnection::Connecting {
            channel_id: "a".into(),
            clan_id: "1".into(),
        };
        assert_eq!(connection.active_channel(), Some(("a", "1")));
        assert!(connection.is_connecting());
        assert_eq!(connection.connected_channel(), None);

        assert!(connection.mark_connected());
        assert_eq!(connection.active_channel(), Some(("a", "1")));
        assert!(!connection.is_connecting());

        let failed = VoiceConnection::Failed {
            channel_id: "a".into(),
            message: "boom".into(),
        };
        assert_eq!(failed.active_channel(), None);
        assert!(!failed.is_connecting());
        assert_eq!(VoiceConnection::Idle.active_channel(), None);
    }

    #[test]
    fn voice_join_error_maps_typed_api_status_and_generic() {
        let permission_denied: anyhow::Error = mezon_client::ApiStatusError { code: 7 }.into();
        assert_eq!(
            voice_join_error_message(&permission_denied, "en"),
            mezon_i18n::api_error("en", 7)
        );
        assert_eq!(
            voice_join_error_message(&anyhow::anyhow!("empty body (code=0)"), "en"),
            mezon_i18n::t("en", "channelVoice.joinFailed")
        );
        assert_eq!(
            voice_join_error_message(&anyhow::anyhow!("invalid_token"), "en"),
            mezon_i18n::t("en", "channelVoice.joinFailed")
        );
    }

    #[test]
    fn parse_raise_token_classifies_prefixes() {
        assert_eq!(parse_raise_token("raising-up:123"), Some(true));
        assert_eq!(parse_raise_token("raising-down:123"), Some(false));
        assert_eq!(parse_raise_token("sound:https://x.mp3"), None);
        assert_eq!(parse_raise_token(":smile:"), None);
        assert_eq!(parse_raise_token(""), None);
    }

    #[test]
    fn the_second_copy_of_one_flower_is_dropped_but_a_later_one_is_not() {
        let mut shown = HashMap::new();
        let now = Instant::now();
        let pair = flower_pair_key("10", "20");
        assert!(!is_duplicate_flower(&mut shown, &pair, now));
        shown.insert(pair.clone(), now);

        let reaction_arrives = now + Duration::from_millis(30);
        assert!(is_duplicate_flower(&mut shown, &pair, reaction_arrives));
        assert!(!is_duplicate_flower(
            &mut shown,
            &flower_pair_key("10", "21"),
            reaction_arrives
        ));

        let window_passed = now + FLOWER_DEDUP_WINDOW + Duration::from_millis(1);
        assert!(!is_duplicate_flower(&mut shown, &pair, window_passed));
        assert!(shown.is_empty());
    }

    #[test]
    fn recyclable_render_image_returns_owned_pixels() {
        let returned = Arc::new(Mutex::new(Vec::new()));
        let sink = returned.clone();
        let recycler = Arc::new(move |pixels| sink.lock().push(pixels));
        let buffer = image::RgbaImage::from_raw(2, 2, vec![7; 16]).expect("rgba");
        let image = RenderImage::new_recyclable(image::Frame::new(buffer), recycler);
        drop(image);
        assert_eq!(returned.lock().as_slice(), &[vec![7; 16]]);
    }

    #[gpui::test]
    fn virtual_background_menu_requires_active_camera_and_closes_when_camera_turns_off(
        cx: &mut gpui::TestAppContext,
    ) {
        let voice = cx.update(init_voice_store);

        // Camera off -> cannot open VirtualBackground menu
        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.role = super::SfuRole::Speaker;
                store.camera_enabled = false;
                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(store.device_menu(), None);
            });
        });

        // Audience -> cannot open VirtualBackground menu even if camera_enabled is true
        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.role = super::SfuRole::Audience;
                store.camera_enabled = true;
                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(store.device_menu(), None);
            });
        });

        // Speaker with camera on -> opens, and turning camera off clears it
        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.role = super::SfuRole::Speaker;
                store.camera_enabled = true;
                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(
                    store.device_menu(),
                    Some(super::DeviceMenuKind::VirtualBackground)
                );

                store.set_camera_enabled(false, cx);
                assert_eq!(store.device_menu(), None);
            });
        });

        // Participants event turning local camera off also clears VirtualBackground menu
        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.camera_enabled = true;
                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(
                    store.device_menu(),
                    Some(super::DeviceMenuKind::VirtualBackground)
                );

                store.handle_engine_event(
                    VoiceEvent::Participants(vec![VoiceParticipant {
                        session_id: "s1".into(),
                        identity: ME.to_string(),
                        name: "Me".into(),
                        metadata_name: String::new(),
                        metadata_avatar: String::new(),
                        is_local: true,
                        is_audience: false,
                        is_agent: false,
                        muted: false,
                        speaking: false,
                        camera: None,
                        screenshare: None,
                        quality: mezon_voice::NetworkQuality::Good,
                    }]),
                    cx,
                );
                assert!(!store.camera_enabled());
                assert_eq!(store.device_menu(), None);
            });
        });
    }

    #[gpui::test]
    fn custom_virtual_background_import_select_and_remove(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!(
            "mezon_custom_vtbg_store_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");

        let src_path = dir.join("My Cool Office.png");
        let mut src_img = image::RgbaImage::new(32, 18);
        for px in src_img.pixels_mut() {
            *px = image::Rgba([40, 120, 220, 255]);
        }
        src_img.save(&src_path).expect("save source png");

        let invalid_path = dir.join("not_an_image.txt");
        std::fs::write(&invalid_path, b"plain text").expect("write invalid file");
        assert!(super::import_custom_virtual_background_into(&invalid_path, &dir).is_err());

        let imported =
            super::import_custom_virtual_background_into(&src_path, &dir).expect("import png");
        assert_eq!(imported.name, "My Cool Office");
        assert!(imported.path.is_file());

        let voice = cx.update(init_voice_store);
        let imported_id = imported.id.clone();
        let imported_path = imported.path.clone();

        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.add_custom_virtual_background(imported, cx);
                assert_eq!(store.custom_virtual_backgrounds().len(), 1);
                assert_eq!(
                    store.virtual_background(),
                    &mezon_voice::VirtualBackgroundMode::Custom(imported_path.clone())
                );

                store.remove_custom_virtual_background(&imported_id, cx);
                assert!(store.custom_virtual_backgrounds().is_empty());
                assert_eq!(
                    store.virtual_background(),
                    &mezon_voice::VirtualBackgroundMode::None
                );
            });
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn starting_my_share_forgets_a_closed_pip() {
        let mut tracked = false;
        let mut dismissed = true;
        super::apply_local_share_pip_dismissed_sync(&mut tracked, &mut dismissed, true);
        assert!(!dismissed);
        assert!(tracked);
    }

    #[test]
    fn a_pip_closed_during_my_share_stays_closed_until_it_ends() {
        let mut tracked = true;
        let mut dismissed = true;
        super::apply_local_share_pip_dismissed_sync(&mut tracked, &mut dismissed, true);
        assert!(dismissed);
        super::apply_local_share_pip_dismissed_sync(&mut tracked, &mut dismissed, false);
        assert!(!dismissed);
        assert!(!tracked);
    }

    #[test]
    fn a_pip_closed_without_my_share_stays_closed() {
        let mut tracked = false;
        let mut dismissed = true;
        super::apply_local_share_pip_dismissed_sync(&mut tracked, &mut dismissed, false);
        assert!(dismissed);
    }

    #[gpui::test]
    fn beauty_settings_preset_filter_and_intensity_update_store(cx: &mut gpui::TestAppContext) {
        let voice = cx.update(init_voice_store);
        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                assert!(!store.beauty().is_active());

                store.set_beauty_preset(mezon_voice::BeautyPresetMode::GlassSkin, cx);
                assert_eq!(
                    store.beauty().preset,
                    mezon_voice::BeautyPresetMode::GlassSkin
                );
                assert_eq!(store.beauty().color_filter, None);
                assert!(store.beauty().is_active());

                store.set_beauty_filter(mezon_voice::BeautyFilterMode::RosePeach, cx);
                assert_eq!(
                    store.beauty().color_filter,
                    Some(mezon_voice::BeautyFilterMode::RosePeach)
                );

                store.set_beauty_intensity(1.25, cx);
                assert!((store.beauty().intensity - 1.25).abs() < 1e-5);

                store.set_beauty_preset(mezon_voice::BeautyPresetMode::Off, cx);
                assert!(!store.beauty().is_active());
            });
        });
    }

    #[gpui::test]
    fn external_meeting_matte_connect_options_menu_and_reconnect_follow_voice_store(
        cx: &mut gpui::TestAppContext,
    ) {
        let voice = cx.update(|cx| {
            crate::AppConfig::init_global(Arc::new(crate::AppConfig::default()), cx);
            init_voice_store(cx)
        });

        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.external_meeting = Some(meeting(store));
                store.connection = VoiceConnection::Connected {
                    channel_id: "5".into(),
                    clan_id: String::new(),
                };
                store.role = super::SfuRole::Speaker;
                store.camera_enabled = true;

                store.set_virtual_background(mezon_voice::VirtualBackgroundMode::Bg2, cx);
                store.set_beauty_preset(mezon_voice::BeautyPresetMode::GlassSkin, cx);
                store.set_beauty_filter(mezon_voice::BeautyFilterMode::RosePeach, cx);
                store.set_beauty_intensity(1.25, cx);

                assert!(store.external_meeting().is_some());
                assert_eq!(
                    store.virtual_background(),
                    &mezon_voice::VirtualBackgroundMode::Bg2
                );
                assert_eq!(
                    store.beauty().preset,
                    mezon_voice::BeautyPresetMode::GlassSkin
                );
                assert_eq!(
                    store.beauty().color_filter,
                    Some(mezon_voice::BeautyFilterMode::RosePeach)
                );
                assert!((store.beauty().intensity - 1.25).abs() < 1e-5);

                let connect = store.build_connect_options(
                    "wss://sfu.test/ws".into(),
                    "jwt".into(),
                    "5".into(),
                    false,
                    None,
                    None,
                    None,
                    None,
                    cx,
                );
                assert_eq!(
                    connect.virtual_background,
                    mezon_voice::VirtualBackgroundMode::Bg2
                );
                assert_eq!(connect.beauty, *store.beauty());

                let snapshot = store
                    .reconnect_snapshot(cx)
                    .expect("external meeting reconnect snapshot");
                assert_eq!(
                    snapshot.virtual_background,
                    mezon_voice::VirtualBackgroundMode::Bg2
                );
                assert_eq!(snapshot.beauty, *store.beauty());
                assert!(snapshot.camera_enabled);

                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(
                    store.device_menu(),
                    Some(super::DeviceMenuKind::VirtualBackground)
                );

                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(store.device_menu(), None);

                store.toggle_device_menu(super::DeviceMenuKind::VirtualBackground, cx);
                assert_eq!(
                    store.device_menu(),
                    Some(super::DeviceMenuKind::VirtualBackground)
                );
                store.set_camera_enabled(false, cx);
                assert_eq!(store.device_menu(), None);
            });
        });
    }

    #[gpui::test]
    fn switching_from_voice_channel_to_external_meeting_preserves_matte_settings(
        cx: &mut gpui::TestAppContext,
    ) {
        let voice = cx.update(|cx| {
            crate::AppConfig::init_global(Arc::new(crate::AppConfig::default()), cx);
            init_voice_store(cx)
        });

        cx.update(|cx| {
            voice.update(cx, |store, cx| {
                store.connection = connected("100");
                store.role = super::SfuRole::Speaker;
                store.camera_enabled = true;
                store.set_virtual_background(mezon_voice::VirtualBackgroundMode::Blur, cx);
                store.set_beauty_preset(mezon_voice::BeautyPresetMode::Natural, cx);
                store.set_beauty_filter(mezon_voice::BeautyFilterMode::GoldenHour, cx);
                store.set_beauty_intensity(0.75, cx);
                let expected_beauty = store.beauty().clone();

                // Leaving a voice channel (as begin_join does before joining an external meeting)
                // must keep the user's selected Mezon Matte settings.
                store.teardown(None, cx);
                assert!(store.external_meeting().is_none());
                assert_eq!(
                    store.virtual_background(),
                    &mezon_voice::VirtualBackgroundMode::Blur
                );
                assert_eq!(store.beauty(), &expected_beauty);

                store.external_meeting = Some(meeting(store));
                store.connection = VoiceConnection::Connected {
                    channel_id: "5".into(),
                    clan_id: String::new(),
                };
                let connect = store.build_connect_options(
                    "wss://sfu.test/ws".into(),
                    "jwt".into(),
                    "5".into(),
                    false,
                    None,
                    None,
                    None,
                    None,
                    cx,
                );
                assert_eq!(
                    connect.virtual_background,
                    mezon_voice::VirtualBackgroundMode::Blur
                );
                assert_eq!(connect.beauty, expected_beauty);
            });
        });
    }
}
