use std::collections::{HashMap, HashSet};

use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, CursorStyle, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, InteractiveElement, IntoElement, ListAlignment, ListState,
    MouseDownEvent, ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled,
    Subscription, UniformListScrollHandle, WeakEntity, Window, div, list, point, prelude::*, px,
    relative, rgb, uniform_list,
};
use mezon_store::activity::{ACTIVITY_TYPE_LIVE, ACTIVITY_TYPE_PLAY, ACTIVITY_TYPE_WORK};
use mezon_store::{
    ActivityEvent, ActivityStore, BadgeService, ChannelId, DirectChannel, DirectEvent, DirectKind,
    DirectMessageStore, DmAvatarPresence, Friend, FriendEvent, FriendState, FriendStore,
    PresenceEvent, PresenceStore, Settings, UserActivity, UserId, current_user_presence,
};
use ui::{Clickable, PopoverMenu, Toggleable};

use crate::app::shell::{FriendRemovalKind, Shell};
use crate::app::window_controls::APP_HEADER_HEIGHT;
use crate::chat::call_actions::{CallTarget, call_user};
use crate::chat::message::{ShareContactModal, share_contact_subject};
use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_user_decor,
};
use crate::components::primitives::{
    Avatar, ContextMenu, Icon, IconName, Input, InputEvent, InputState, Radio, ToastKind,
    context_menu_at,
};
use crate::image_cache::LruImageCache;
use crate::router::{Route, Router, navigate};
use crate::theme::{ActiveTheme, Theme};
use crate::util::imgproxy;
use crate::util::text_utils::normalize_diacritics;

const COLOR_DANGER: u32 = 0xDA373C;
const ROW_HEIGHT: f32 = 64.;
const SECTION_HEADER_HEIGHT: f32 = 44.;
const FRIEND_LIST_OVERDRAW: f32 = 256.;
const ACTIVITY_WIDTH: f32 = 416.;
const AVATAR_SIZE: f32 = 32.;
const MAX_USERNAME_LEN: usize = 40;
/// Horizontal padding of the search bar (`px_3`).
const SEARCH_BAR_PADDING_X: f32 = 12.;
/// Distance from the search bar's right edge to the clear button's right edge.
const SEARCH_CLEAR_INSET: f32 = 48.;
const SEARCH_CLEAR_WIDTH: f32 = 32.;
const SEARCH_BAR_HEIGHT: f32 = 44.;
const SORT_MENU_OFFSET_Y: f32 = 8.;
const RECENT_FRIENDS_LIMIT: usize = 5;
/// The clear button is painted over the input and wins the hit test, so the text
/// region has to stop before it or clicks meant for the caret wipe the query.
const SEARCH_INPUT_PADDING_RIGHT: f32 =
    SEARCH_CLEAR_INSET + SEARCH_CLEAR_WIDTH - SEARCH_BAR_PADDING_X;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FriendsTab {
    All,
    Online,
    Pending,
    Block,
}

impl FriendsTab {
    const ALL: [FriendsTab; 4] = [
        FriendsTab::All,
        FriendsTab::Online,
        FriendsTab::Pending,
        FriendsTab::Block,
    ];

    fn elem_id(self) -> &'static str {
        match self {
            FriendsTab::All => "friend-tab-all",
            FriendsTab::Online => "friend-tab-online",
            FriendsTab::Pending => "friend-tab-pending",
            FriendsTab::Block => "friend-tab-block",
        }
    }

    fn title_key(self) -> &'static str {
        match self {
            FriendsTab::All => "friendsPage.tabs.all",
            FriendsTab::Online => "friendsPage.tabs.online",
            FriendsTab::Pending => "friendsPage.tabs.pending",
            FriendsTab::Block => "friendsPage.tabs.block",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FriendSort {
    RecentInteraction,
    NameAscending,
    NameDescending,
}

impl FriendSort {
    const ALL: [FriendSort; 3] = [
        FriendSort::RecentInteraction,
        FriendSort::NameAscending,
        FriendSort::NameDescending,
    ];

    fn elem_id(self) -> &'static str {
        match self {
            FriendSort::RecentInteraction => "friend-sort-recent",
            FriendSort::NameAscending => "friend-sort-name-asc",
            FriendSort::NameDescending => "friend-sort-name-desc",
        }
    }

    fn radio_id(self) -> &'static str {
        match self {
            FriendSort::RecentInteraction => "friend-sort-recent-radio",
            FriendSort::NameAscending => "friend-sort-name-asc-radio",
            FriendSort::NameDescending => "friend-sort-name-desc-radio",
        }
    }

    fn title_key(self) -> &'static str {
        match self {
            FriendSort::RecentInteraction => "friendsPage.sort.recentInteraction",
            FriendSort::NameAscending => "friendsPage.sort.nameAscending",
            FriendSort::NameDescending => "friendsPage.sort.nameDescending",
        }
    }
}

#[derive(IntoElement)]
struct FriendSortTrigger {
    open: bool,
    label: SharedString,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl FriendSortTrigger {
    fn new(label: SharedString) -> Self {
        Self {
            open: false,
            label,
            on_click: None,
        }
    }
}

impl Toggleable for FriendSortTrigger {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }
}

impl Clickable for FriendSortTrigger {
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(self, _cursor_style: CursorStyle) -> Self {
        self
    }
}

impl RenderOnce for FriendSortTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let trigger = div()
            .id("friend-sort")
            .h(px(SEARCH_BAR_HEIGHT))
            .px_4()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(if self.open {
                theme.tokens.button_theme_primary
            } else {
                theme.tokens.border_primary
            })
            .bg(theme.surfaces.primary)
            .whitespace_nowrap()
            .font_weight(gpui::FontWeight::MEDIUM)
            .cursor_pointer()
            .hover(|s| s.bg(theme.tokens.bg_tertiary))
            .child(Icon::new(IconName::ChevronUpDown).size(px(16.)))
            .child(self.label);
        match self.on_click {
            Some(on_click) => trigger.on_click(on_click),
            None => trigger,
        }
    }
}

struct FriendSortMenu {
    page: WeakEntity<FriendsPage>,
    current: FriendSort,
    locale: String,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl FriendSortMenu {
    fn new(
        page: WeakEntity<FriendsPage>,
        current: FriendSort,
        locale: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let subscriptions =
            vec![cx.on_blur(&focus_handle, window, |_, _, cx| cx.emit(DismissEvent))];
        Self {
            page,
            current,
            locale,
            focus_handle,
            _subscriptions: subscriptions,
        }
    }
}

impl Focusable for FriendSortMenu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for FriendSortMenu {}

impl Render for FriendSortMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id("friend-sort-menu")
            .key_context("menu")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &::menu::Cancel, _, cx| cx.emit(DismissEvent)))
            .on_mouse_down_out(cx.listener(|_, _: &MouseDownEvent, _, cx| cx.emit(DismissEvent)))
            .occlude()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded_lg()
            .border_1()
            .border_color(theme.tokens.border_primary)
            .bg(theme.tokens.bg_theme_contexify)
            .text_color(theme.tokens.text_theme_primary)
            .shadow_lg()
            .children(FriendSort::ALL.into_iter().map(|sort| {
                let selected = self.current == sort;
                div()
                    .id(sort.elem_id())
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .rounded_md()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(theme.tokens.bg_active_button))
                    .hover(|s| s.bg(theme.tokens.bg_tertiary))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        let _ = this.page.update(cx, |page, cx| page.select_sort(sort, cx));
                        cx.emit(DismissEvent);
                    }))
                    .child(mezon_i18n::t(&self.locale, sort.title_key()))
                    .child(Radio::new(sort.radio_id()).selected(selected))
            }))
    }
}

fn name_sort_key(friend: &Friend) -> (String, String) {
    let label = friend.label();
    (normalize_diacritics(label), label.to_lowercase())
}

fn order_friends(friends: &mut [&Friend], sort: FriendSort, dm_peers: &[UserId]) {
    match sort {
        FriendSort::RecentInteraction => {
            let ranks: HashMap<UserId, usize> = dm_peers
                .iter()
                .enumerate()
                .map(|(rank, id)| (*id, rank))
                .collect();
            friends.sort_by_cached_key(|f| {
                let rank = ranks.get(&f.id).copied().unwrap_or(dm_peers.len());
                (rank, name_sort_key(f))
            });
        }
        FriendSort::NameAscending => friends.sort_by_cached_key(|f| name_sort_key(f)),
        FriendSort::NameDescending => {
            friends.sort_by_cached_key(|f| std::cmp::Reverse(name_sort_key(f)))
        }
    }
}

fn shows_recent_section(tab: FriendsTab, sort: FriendSort) -> bool {
    sort == FriendSort::RecentInteraction && matches!(tab, FriendsTab::All | FriendsTab::Online)
}

fn recent_dm_peers(channels: &[DirectChannel]) -> Vec<UserId> {
    let mut seen = HashSet::new();
    channels
        .iter()
        .filter(|c| c.kind == DirectKind::Dm && c.last_sent_timestamp > 0)
        .filter_map(|c| c.peer_user_id)
        .filter(|peer| seen.insert(*peer))
        .collect()
}

fn listed_dm_order(dm_peers: &[UserId], listed: &HashSet<UserId>) -> Vec<UserId> {
    dm_peers
        .iter()
        .copied()
        .filter(|peer| listed.contains(peer))
        .collect()
}

fn follows_dm_order(tab: FriendsTab, sort: FriendSort) -> bool {
    tab != FriendsTab::Pending && sort == FriendSort::RecentInteraction
}

fn recent_friend_ids(
    recently_added: &[UserId],
    dm_peers: &[UserId],
    listed: impl Fn(UserId) -> bool,
) -> Vec<UserId> {
    let mut recent = Vec::with_capacity(RECENT_FRIENDS_LIMIT);
    for &id in recently_added.iter().chain(dm_peers) {
        if recent.len() == RECENT_FRIENDS_LIMIT {
            break;
        }
        if listed(id) && !recent.contains(&id) {
            recent.push(id);
        }
    }
    recent
}

fn move_to_front<'a>(friends: &mut Vec<&'a Friend>, ids: &[UserId]) -> usize {
    let mut front: Vec<&'a Friend> = ids
        .iter()
        .filter_map(|id| friends.iter().find(|f| f.id == *id).copied())
        .collect();
    let count = front.len();
    friends.retain(|f| !ids.contains(&f.id));
    front.append(friends);
    *friends = front;
    count
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListEntry {
    RecentHeader,
    OtherHeader,
    Row(usize),
}

fn list_len(recent_count: usize, row_count: usize) -> usize {
    if recent_count == 0 {
        row_count
    } else if row_count > recent_count {
        row_count + 2
    } else {
        row_count + 1
    }
}

fn list_entry(ix: usize, recent_count: usize, row_count: usize) -> Option<ListEntry> {
    if ix >= list_len(recent_count, row_count) {
        return None;
    }
    if recent_count == 0 {
        return Some(ListEntry::Row(ix));
    }
    match ix {
        0 => Some(ListEntry::RecentHeader),
        ix if ix <= recent_count => Some(ListEntry::Row(ix - 1)),
        ix if ix == recent_count + 1 => Some(ListEntry::OtherHeader),
        ix => Some(ListEntry::Row(ix - 2)),
    }
}

struct FriendRow {
    id: UserId,
    group_name: SharedString,
    label: SharedString,
    username: SharedString,
    avatar_src: SharedString,
    avatar_raw: SharedString,
    online: bool,
    presence: DmAvatarPresence,
    user_status: SharedString,
    state: FriendState,
}

/// A row of the right-hand activity sidebar — either a group heading ("ACTIVITY - WORK - N") or a
/// single user's activity (avatar + name + one-line description), mirroring React's flat
/// separator-plus-items list.
enum ActivityRow {
    Header(SharedString),
    Item {
        user_id: UserId,
        label: SharedString,
        description: SharedString,
        avatar_src: SharedString,
        avatar_raw: SharedString,
    },
}

fn friends_page_contains_user(
    rows: &[FriendRow],
    activity_rows: &[ActivityRow],
    matches: impl Fn(UserId) -> bool,
) -> bool {
    rows.iter().any(|row| matches(row.id))
        || activity_rows.iter().any(|row| match row {
            ActivityRow::Item { user_id, .. } => matches(*user_id),
            ActivityRow::Header(_) => false,
        })
}

/// The activity groups, in render order, each with its `activity_type` and i18n heading key —
/// matches React `ActivitiesType` (1 = Work, 2 = Live, 3 = Play).
const ACTIVITY_SECTIONS: [(i32, &str); 3] = [
    (ACTIVITY_TYPE_WORK, "friendsPage.activity.coding"),
    (ACTIVITY_TYPE_LIVE, "friendsPage.activity.music"),
    (ACTIVITY_TYPE_PLAY, "friendsPage.activity.gaming"),
];

pub struct FriendsPage {
    settings: Entity<Settings>,
    selected_tab: FriendsTab,
    add_friend_open: bool,
    search: Option<Entity<InputState>>,
    add_input: Option<Entity<InputState>>,
    add_error: Option<SharedString>,
    rows: Vec<FriendRow>,
    activity_rows: Vec<ActivityRow>,
    pending_count: usize,
    list_header: SharedString,
    recent_count: usize,
    dm_order: Vec<UserId>,
    recent_header: SharedString,
    other_header: SharedString,
    list_state: ListState,
    activity_scroll: UniformListScrollHandle,
    avatar_cache: Entity<LruImageCache>,
    open_menu: Option<(UserId, Point<Pixels>)>,
    sort: FriendSort,
    cached_locale: SharedString,
    _subs: Vec<Subscription>,
}

impl FriendsPage {
    pub fn new(settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        let avatar_cache = cx.new(|cx| {
            LruImageCache::avatar_thumbnail_small(
                "friends-page",
                512,
                16 * 1024 * 1024,
                4 * 1024 * 1024,
                cx,
            )
        });

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe(&FriendStore::global(cx), |this, _, event, cx| match event {
                FriendEvent::Changed => {
                    if on_friends_route(cx) {
                        this.rebuild(cx);
                    }
                }
                FriendEvent::AddSucceeded => {
                    this.toast(ToastKind::Success, "friends.toast.sendAddFriendSuccess", cx);
                }
                FriendEvent::AddAlreadySent => {
                    this.toast(
                        ToastKind::Info,
                        "friends.toast.friendRequestAlreadySent",
                        cx,
                    );
                }
                FriendEvent::AcceptSucceeded => {
                    this.toast(
                        ToastKind::Success,
                        "friends.toast.acceptAddFriendSuccess",
                        cx,
                    );
                }
                FriendEvent::AddFailed => {
                    this.toast(ToastKind::Error, "friends.toast.sendAddFriendFail", cx);
                }
                FriendEvent::AddingChanged => cx.notify(),
                FriendEvent::BlockSucceeded => {
                    this.toast(
                        ToastKind::Success,
                        "friendsPage.toast.userBlockedSuccess",
                        cx,
                    );
                }
                FriendEvent::BlockFailed => {
                    this.toast(ToastKind::Error, "friendsPage.toast.userBlockedFailed", cx);
                }
                FriendEvent::UnblockSucceeded => {
                    this.toast(
                        ToastKind::Success,
                        "friendsPage.toast.userUnblockedSuccess",
                        cx,
                    );
                }
                FriendEvent::UnblockFailed => {
                    this.toast(
                        ToastKind::Error,
                        "friendsPage.toast.userUnblockedFailed",
                        cx,
                    );
                }
                FriendEvent::FollowerChecked { .. } => {}
            }),
        );
        subs.push(cx.subscribe(
            &PresenceStore::global(cx),
            |this, _, event, cx| match event {
                PresenceEvent::ChannelPresenceChanged { .. } | PresenceEvent::StatusChanged => {
                    if on_friends_route(cx) {
                        this.apply_presence(cx);
                    }
                }
                PresenceEvent::TypingChanged { .. } => {}
            },
        ));
        subs.push(cx.subscribe(
            &ActivityStore::global(cx),
            |this, _, event, cx| match event {
                ActivityEvent::Changed => {
                    if on_friends_route(cx) {
                        this.rebuild_activity_rows(cx);
                    }
                }
            },
        ));
        subs.push(
            cx.subscribe(&DirectMessageStore::global(cx), |this, _, event, cx| {
                if !on_friends_route(cx) {
                    return;
                }
                match *event {
                    DirectEvent::Changed { channel_id: None } => {
                        this.rebuild_activity_rows(cx);
                        this.rebuild_friend_rows(cx);
                    }
                    DirectEvent::Changed {
                        channel_id: Some(channel_id),
                    } => {
                        if this.friend_dm_moved(channel_id, cx) {
                            this.rebuild_friend_rows(cx);
                        }
                    }
                    DirectEvent::Removed { .. } => this.rebuild_friend_rows(cx),
                }
            }),
        );
        subs.push(cx.observe(&Router::global(cx), |this, _, cx| {
            if on_friends_route(cx) {
                FriendStore::global(cx).update(cx, |store, cx| store.ensure_loaded(cx));
                ActivityStore::global(cx).update(cx, |store, cx| store.ensure_loaded(cx));
                this.rebuild(cx);
            } else {
                this.clear_transient_state(cx);
            }
        }));
        subs.push(cx.observe(&settings, |this, settings, cx| {
            let locale = SharedString::from(settings.read(cx).language.clone());
            if locale != this.cached_locale {
                this.cached_locale = locale;
                this.rebuild(cx);
                cx.notify();
            }
        }));
        subs.extend(subscribe_user_decor(cx, |this, matches| {
            friends_page_contains_user(&this.rows, &this.activity_rows, matches)
        }));

        FriendStore::global(cx).update(cx, |store, cx| store.ensure_loaded(cx));
        ActivityStore::global(cx).update(cx, |store, cx| store.ensure_loaded(cx));

        let initial_locale = settings.read(cx).language.clone();
        let mut this = Self {
            settings,
            selected_tab: FriendsTab::All,
            add_friend_open: false,
            search: None,
            add_input: None,
            add_error: None,
            rows: Vec::new(),
            activity_rows: Vec::new(),
            pending_count: 0,
            list_header: SharedString::default(),
            recent_count: 0,
            dm_order: Vec::new(),
            recent_header: SharedString::default(),
            other_header: SharedString::default(),
            list_state: ListState::new(0, ListAlignment::Top, px(FRIEND_LIST_OVERDRAW))
                .suppress_hover_while_scrolling(),
            activity_scroll: UniformListScrollHandle::new(),
            avatar_cache,
            open_menu: None,
            sort: FriendSort::RecentInteraction,
            cached_locale: SharedString::from(initial_locale),
            _subs: subs,
        };
        this.rebuild(cx);
        this
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let locale = self.settings.read(cx).language.clone();
            let placeholder = mezon_i18n::t(&locale, "friendsPage.search").to_string();
            let search = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .embedded(true)
            });
            self._subs
                .push(cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.rebuild_friend_rows(cx);
                    }
                }));
            self.search = Some(search);
        }
        if self.add_input.is_none() {
            let locale = self.settings.read(cx).language.clone();
            let placeholder =
                mezon_i18n::t(&locale, "friendsPage.addFriendModal.placeholder").to_string();
            let add_input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .embedded(true)
                    .validate(|value, _| value.chars().count() <= MAX_USERNAME_LEN)
            });
            self._subs.push(cx.subscribe(
                &add_input,
                |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.revalidate_add_input(cx),
                    InputEvent::PressEnter => this.submit_add_friend(cx),
                },
            ));
            self.add_input = Some(add_input);
        }
    }

    fn search_has_text(&self, cx: &App) -> bool {
        self.search
            .as_ref()
            .is_some_and(|s| !s.read(cx).value().is_empty())
    }

    fn search_text(&self, cx: &App) -> String {
        self.search
            .as_ref()
            .map(|s| s.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn current_user_id(cx: &App) -> UserId {
        BadgeService::try_global(cx)
            .and_then(|b| b.read(cx).current_user_id(cx))
            .unwrap_or(UserId(0))
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rebuild_friend_rows(cx);
        self.rebuild_activity_rows(cx);
    }

    fn rebuild_activity_rows(&mut self, cx: &mut Context<Self>) {
        let store = FriendStore::global(cx);
        let dms = DirectMessageStore::global(cx);
        let locale = self.settings.read(cx).language.clone();
        self.activity_rows = build_activity_rows(
            &locale,
            store.read(cx),
            dms.read(cx).channels(),
            ActivityStore::global(cx),
            cx,
        );
        cx.notify();
    }

    fn apply_presence(&mut self, cx: &mut Context<Self>) {
        if self.selected_tab == FriendsTab::Online {
            self.rebuild_friend_rows(cx);
            return;
        }
        let store = PresenceStore::global(cx);
        let presence = store.read(cx);
        let mut changed = false;
        let own_presence = current_user_presence(cx);
        for row in &mut self.rows {
            let online = presence.is_online(row.id);
            if row.online != online {
                row.online = online;
                changed = true;
            }
            let badge = presence.member_presence(row.id, own_presence);
            if row.presence != badge {
                row.presence = badge;
                changed = true;
            }
            let status = presence.user_status(row.id).unwrap_or("");
            if row.user_status.as_ref() != status {
                row.user_status = SharedString::from(status.to_string());
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn rebuild_friend_rows(&mut self, cx: &mut Context<Self>) {
        let store = FriendStore::global(cx);
        let presence = PresenceStore::global(cx);
        let me = Self::current_user_id(cx);
        let tab = self.selected_tab;
        let search = self.search_text(cx).to_lowercase();
        let locale = self.settings.read(cx).language.clone();

        let friends = store.read(cx);
        let presence = presence.read(cx);
        let pending = friends.pending_incoming_count();

        let mut filtered: Vec<&Friend> = friends
            .friends()
            .iter()
            .filter(|f| match tab {
                FriendsTab::All => f.state == FriendState::Friend,
                FriendsTab::Online => f.state == FriendState::Friend && presence.is_online(f.id),
                FriendsTab::Pending => {
                    f.state == FriendState::InviteSent || f.state == FriendState::InviteReceived
                }
                FriendsTab::Block => f.state == FriendState::Blocked && f.source_id == me,
            })
            .filter(|f| {
                search.is_empty()
                    || f.username.to_lowercase().contains(&search)
                    || f.display_name.to_lowercase().contains(&search)
            })
            .collect();

        let dm_peers = recent_dm_peers(DirectMessageStore::global(cx).read(cx).channels());
        let mut recent_count = 0;
        if tab == FriendsTab::Pending {
            filtered.sort_by_key(|f| std::cmp::Reverse(pending_rank(f.state)));
        } else {
            order_friends(&mut filtered, self.sort, &dm_peers);
            if shows_recent_section(tab, self.sort) {
                let recent = recent_friend_ids(friends.recently_added(), &dm_peers, |id| {
                    filtered.iter().any(|f| f.id == id)
                });
                recent_count = move_to_front(&mut filtered, &recent);
            }
        }

        let own_presence = current_user_presence(cx);
        self.rows = filtered
            .into_iter()
            .map(|f| FriendRow {
                id: f.id,
                group_name: SharedString::from(format!("friend-row-{}", f.id)),
                label: SharedString::from(f.label().to_string()),
                username: SharedString::from(f.username.clone()),
                avatar_src: SharedString::from(imgproxy::avatar_url(cx, &f.avatar_url)),
                avatar_raw: SharedString::from(f.avatar_url.clone()),
                online: presence.is_online(f.id),
                presence: presence.member_presence(f.id, own_presence),
                user_status: SharedString::from(
                    presence.user_status(f.id).unwrap_or("").to_string(),
                ),
                state: f.state,
            })
            .collect();

        self.pending_count = pending;
        self.recent_count = recent_count;
        self.dm_order = listed_dm_order(&dm_peers, &self.listed_ids());
        let scroll_top = self.list_state.logical_scroll_top();
        self.list_state.splice(
            0..self.list_state.item_count(),
            list_len(recent_count, self.rows.len()),
        );
        self.list_state.scroll_to(scroll_top);
        self.recent_header = SharedString::from(
            mezon_i18n::t(&locale, "friendsPage.sections.recent").to_uppercase(),
        );
        self.other_header = SharedString::from(
            mezon_i18n::t(&locale, "friendsPage.sections.otherFriends").to_uppercase(),
        );
        self.list_header = SharedString::from(format!(
            "{} - {}",
            mezon_i18n::t(&locale, tab.title_key()).to_uppercase(),
            self.rows.len()
        ));
        cx.notify();
    }

    fn clear_transient_state(&mut self, cx: &mut Context<Self>) {
        let had_state =
            self.open_menu.is_some() || self.add_friend_open || self.add_error.is_some();
        self.open_menu = None;
        self.add_friend_open = false;
        self.add_error = None;
        if let Some(search) = self.search.clone() {
            search.update(cx, |input, cx| input.clear(cx));
        }
        if had_state {
            cx.notify();
        }
    }

    fn listed_ids(&self) -> HashSet<UserId> {
        self.rows.iter().map(|row| row.id).collect()
    }

    fn friend_dm_moved(&self, channel_id: ChannelId, cx: &App) -> bool {
        if !follows_dm_order(self.selected_tab, self.sort) {
            return false;
        }
        let dms = DirectMessageStore::global(cx).read(cx);
        let Some(peer) = dms
            .find(channel_id)
            .filter(|channel| channel.kind == DirectKind::Dm)
            .and_then(|channel| channel.peer_user_id)
        else {
            return false;
        };
        let listed = self.listed_ids();
        listed.contains(&peer)
            && listed_dm_order(&recent_dm_peers(dms.channels()), &listed) != self.dm_order
    }

    fn select_sort(&mut self, sort: FriendSort, cx: &mut Context<Self>) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        self.rebuild_friend_rows(cx);
    }

    fn select_tab(&mut self, tab: FriendsTab, cx: &mut Context<Self>) {
        self.selected_tab = tab;
        self.add_friend_open = false;
        self.rebuild_friend_rows(cx);
    }

    fn submit_add_friend(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.add_input.clone() else {
            return;
        };
        let raw = input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let value: String = raw.chars().take(MAX_USERNAME_LEN).collect();
        if !is_valid_username(&value) {
            self.set_add_error("friendsPage.addFriendModal.invalidInput", cx);
            return;
        }

        let store = FriendStore::global(cx);
        if store.read(cx).is_blocked_by_me(&value, cx) {
            self.set_add_error("friendsPage.addFriendModal.blockedUser", cx);
            return;
        }

        let lower = value.to_lowercase();
        let existing = store
            .read(cx)
            .friends()
            .iter()
            .find(|f| f.username.to_lowercase() == lower)
            .map(|f| (f.id, f.state, f.source_id));

        if let Some((id, state, source_id)) = existing {
            match state {
                FriendState::InviteReceived => {
                    store.update(cx, |s, cx| s.accept_friend(id, cx));
                    self.clear_add_field(cx);
                }
                FriendState::InviteSent => {
                    self.set_add_error("friendsPage.addFriendModal.waitAccept", cx);
                }
                FriendState::Friend => {
                    self.set_add_error("friendsPage.addFriendModal.alreadyFriends", cx);
                }
                FriendState::Blocked if source_id == Self::current_user_id(cx) => {
                    self.set_add_error("friendsPage.addFriendModal.blockedUser", cx);
                }
                FriendState::Blocked => {
                    self.set_add_error("friends.toast.sendAddFriendFail", cx);
                }
            }
            return;
        }

        store.update(cx, |s, cx| s.add_friend_by_username(value, cx));
        self.clear_add_field(cx);
    }

    fn revalidate_add_input(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.add_input.clone() else {
            return;
        };
        let value = input.read(cx).value().trim().to_string();
        let key = if value.is_empty() {
            None
        } else if !is_valid_username(&value) {
            Some("friendsPage.addFriendModal.invalidInput")
        } else if FriendStore::global(cx)
            .read(cx)
            .is_blocked_by_me(&value, cx)
        {
            Some("friendsPage.addFriendModal.blockedUser")
        } else {
            None
        };
        let next = key.map(|key| {
            SharedString::from(mezon_i18n::t(&self.settings.read(cx).language, key).to_string())
        });
        if self.add_error != next {
            self.add_error = next;
            cx.notify();
        }
    }

    fn can_submit_add_friend(&self, cx: &App) -> bool {
        let Some(input) = self.add_input.as_ref() else {
            return false;
        };
        !input.read(cx).value().trim().is_empty()
            && self.add_error.is_none()
            && !FriendStore::global(cx).read(cx).is_adding()
    }

    fn friend_label(&self, user_id: UserId) -> SharedString {
        self.rows
            .iter()
            .find(|row| row.id == user_id)
            .map(|row| row.label.clone())
            .unwrap_or_default()
    }

    fn toast(&self, kind: ToastKind, key: &'static str, cx: &mut Context<Self>) {
        let message =
            SharedString::from(mezon_i18n::t(&self.settings.read(cx).language, key).to_string());
        Shell::global(cx).update(cx, |shell, cx| shell.toast(kind, message, cx));
    }

    fn set_add_error(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.add_error = Some(SharedString::from(
            mezon_i18n::t(&self.settings.read(cx).language, key).to_string(),
        ));
        cx.notify();
    }

    fn clear_add_field(&mut self, cx: &mut Context<Self>) {
        self.add_error = None;
        if let Some(input) = self.add_input.clone() {
            input.update(cx, |input, cx| input.clear(cx));
        }
        cx.notify();
    }
}

fn on_friends_route(cx: &App) -> bool {
    matches!(
        Router::global(cx).read(cx).route(),
        Route::Friends | Route::Direct
    )
}

fn empty_state_key(tab: FriendsTab, has_text: bool) -> &'static str {
    match (tab, has_text) {
        (FriendsTab::All, false) => "friendsPage.statusTapListFriends.all",
        (FriendsTab::Online, false) => "friendsPage.statusTapListFriends.online",
        (FriendsTab::Pending, false) => "friendsPage.statusTapListFriends.pending",
        (FriendsTab::Block, false) => "friendsPage.statusTapListFriends.block",
        (FriendsTab::All, true) => "friendsPage.statusTapSearchFriends.all",
        (FriendsTab::Online, true) => "friendsPage.statusTapSearchFriends.online",
        (FriendsTab::Pending, true) => "friendsPage.statusTapSearchFriends.pending",
        (FriendsTab::Block, true) => "friendsPage.statusTapSearchFriends.block",
    }
}

fn pending_rank(state: FriendState) -> u8 {
    match state {
        FriendState::InviteReceived => 2,
        FriendState::InviteSent => 1,
        _ => 0,
    }
}

/// Build the activity-sidebar rows: for each group (Work/Live/Play) a heading plus one row per
/// known user currently in that activity. Mirrors React `ActivityList` — activities are filtered to
/// the friend and DM-peer set, grouped by `activity_type`, and every group heading renders (with its
/// count) even when empty.
fn build_activity_rows(
    locale: &str,
    friends: &FriendStore,
    dms: &[DirectChannel],
    activities: Entity<ActivityStore>,
    cx: &App,
) -> Vec<ActivityRow> {
    let activities = activities.read(cx);
    let by_id = activity_users(friends.friends(), dms);
    let mut rows = Vec::new();
    for (activity_type, key) in ACTIVITY_SECTIONS {
        let group: Vec<(&UserActivity, &ActivityUser)> = activities
            .activities()
            .iter()
            .filter(|a| a.activity_type == activity_type && a.user_id != UserId(0))
            .filter_map(|a| by_id.get(&a.user_id).map(|user| (a, user)))
            .collect();
        rows.push(ActivityRow::Header(SharedString::from(format!(
            "{} - {}",
            mezon_i18n::t(locale, key).to_uppercase(),
            group.len()
        ))));
        for (a, user) in group {
            let description = activity_row_subtitle(a, locale);
            rows.push(ActivityRow::Item {
                user_id: a.user_id,
                label: SharedString::from(user.label.to_string()),
                description: SharedString::from(description),
                avatar_src: SharedString::from(imgproxy::avatar_url(cx, user.avatar_url)),
                avatar_raw: SharedString::from(user.avatar_url.to_string()),
            });
        }
    }
    rows
}

#[derive(Debug, PartialEq)]
struct ActivityUser<'a> {
    label: &'a str,
    avatar_url: &'a str,
}

fn activity_users<'a>(
    friends: &'a [Friend],
    dms: &'a [DirectChannel],
) -> HashMap<UserId, ActivityUser<'a>> {
    let mut users: HashMap<UserId, ActivityUser<'a>> = friends
        .iter()
        .map(|f| {
            let user = ActivityUser {
                label: f.label(),
                avatar_url: &f.avatar_url,
            };
            (f.id, user)
        })
        .collect();
    for dm in dms {
        let Some(peer) = dm.peer_user_id else {
            continue;
        };
        users.entry(peer).or_insert(ActivityUser {
            label: if dm.label.is_empty() {
                &dm.peer_username
            } else {
                &dm.label
            },
            avatar_url: &dm.avatar,
        });
    }
    users
}

fn activity_row_subtitle(activity: &UserActivity, locale: &str) -> String {
    if !activity.activity_description.is_empty() {
        return activity.activity_description.clone();
    }
    let kind_key = match activity.activity_type {
        ACTIVITY_TYPE_WORK => "friendsPage.activity.codingStatus",
        ACTIVITY_TYPE_LIVE => "friendsPage.activity.musicStatus",
        ACTIVITY_TYPE_PLAY => "friendsPage.activity.gamingStatus",
        _ => return activity.activity_name.clone(),
    };
    let kind_label = mezon_i18n::t(locale, kind_key);
    if activity.activity_name.is_empty() {
        kind_label.to_string()
    } else {
        format!("{kind_label} · {}", activity.activity_name)
    }
}

fn is_valid_username(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || ('+'..='_').contains(&c))
}

fn open_remove_friend_modal(
    user_id: UserId,
    username: SharedString,
    kind: FriendRemovalKind,
    locale: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    Shell::global(cx).update(cx, |shell, cx| {
        shell.confirm_remove_friend(user_id, &username, kind, &locale, window, cx);
    });
}

fn friend_call_target(user_id: UserId, cx: &App) -> Option<CallTarget> {
    let friend = FriendStore::try_global(cx)?;
    let friend = friend.read(cx).friend(user_id)?;
    Some(CallTarget {
        user: user_id,
        label: friend.label().into(),
        avatar: friend.avatar_url.clone().into(),
        username: friend.username.clone().into(),
    })
}

pub(crate) fn open_dm_with_user(user: UserId, error_message: SharedString, cx: &mut App) {
    let Some(store) = DirectMessageStore::try_global(cx) else {
        return;
    };
    let task = store.update(cx, |store, cx| {
        store.create_dm_with_user(user, String::new(), String::new(), String::new(), cx)
    });
    cx.spawn(async move |cx| match task.await {
        Ok((channel_id, channel_type)) => {
            cx.update(|cx| {
                navigate(
                    cx,
                    Route::DirectMessage {
                        direct_id: channel_id,
                        message_type: channel_type.to_string(),
                    },
                );
            });
        }
        Err(err) => {
            tracing::warn!("create DM from friends page failed: {err}");
            cx.update(|cx| {
                let message = dm_open_failure_message(&err, error_message, cx);
                Shell::global(cx).update(cx, move |shell, cx| shell.error(message, cx));
            });
        }
    })
    .detach();
}

pub(crate) fn open_created_dm_if_route_unchanged(
    channel_id: ChannelId,
    channel_type: i32,
    origin: &Route,
    cx: &mut App,
) {
    if Router::global(cx).read(cx).route() == *origin {
        navigate(
            cx,
            Route::DirectMessage {
                direct_id: channel_id,
                message_type: channel_type.to_string(),
            },
        );
    }
}

pub(crate) fn dm_open_failure_message(
    err: &anyhow::Error,
    fallback: impl Into<SharedString>,
    cx: &App,
) -> SharedString {
    if mezon_store::is_new_dm_denied(err) {
        let locale = Settings::try_global(cx)
            .map(|settings| settings.read(cx).language.clone())
            .unwrap_or_else(|| "en".to_string());
        mezon_i18n::t(&locale, "setting.chat.onlyFriendsDm.denied")
            .to_string()
            .into()
    } else {
        fallback.into()
    }
}

pub(crate) fn toast_send_failed(message: impl Into<SharedString>, cx: &mut App) {
    if let Some(shell) = Shell::try_global(cx) {
        shell.update(cx, |shell, cx| shell.error(message, cx));
    }
}

impl Render for FriendsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();

        div()
            .relative()
            .children(crate::tour::probe(crate::tour::TourAnchor::FriendsPage))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .size_full()
            .bg(theme.surfaces.secondary.ramp())
            .child(self.render_header(&theme, &locale, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_main(&theme, &locale, cx))
                    .child(self.render_activity(&theme, &locale, cx)),
            )
            .when_some(self.open_menu, |el, (user_id, pos)| {
                el.child(context_menu_at(
                    pos,
                    self.build_friend_menu(user_id, &locale, cx),
                ))
            })
    }
}

impl FriendsPage {
    fn render_header(
        &self,
        theme: &Theme,
        locale: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pending = self.pending_count;
        let selected = self.selected_tab;
        let add_open = self.add_friend_open;

        let tabs =
            div()
                .flex()
                .flex_row()
                .gap_4()
                .pr_4()
                .children(FriendsTab::ALL.into_iter().map(|tab| {
                    let is_active = selected == tab && !add_open;
                    let title = mezon_i18n::t(locale, tab.title_key());
                    let show_badge = tab == FriendsTab::Pending && pending != 0;
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .id(tab.elem_id())
                                .px_3()
                                .py(px(6.))
                                .rounded_lg()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.tokens.text_theme_primary)
                                .border_b_1()
                                .border_color(theme.tokens.border_primary)
                                .cursor_pointer()
                                .when(show_badge, |el| el.pr(px(30.)))
                                .when(is_active, |el| {
                                    el.bg(theme.tokens.bg_active_button)
                                        .text_color(theme.tokens.text_secondary)
                                })
                                .when(!is_active, |el| {
                                    el.hover(|s| {
                                        s.bg(theme.tokens.bg_tertiary)
                                            .text_color(theme.tokens.text_secondary)
                                    })
                                })
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.select_tab(tab, cx);
                                }))
                                .child(title),
                        )
                        .when(show_badge, |el| {
                            el.child(
                                crate::sidebar::friend_request_badge(pending, px(11.))
                                    .absolute()
                                    .top(px(2.))
                                    .right(px(12.)),
                            )
                        })
                }));

        let add_button = div()
            .id("friend-add")
            .relative()
            .children(crate::tour::probe(crate::tour::TourAnchor::AddFriendButton))
            .px_2()
            .py(px(6.))
            .rounded_lg()
            .whitespace_nowrap()
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(add_open, |el| {
                el.bg(theme.tokens.bg_button_add_friend_active)
                    .text_color(theme.tokens.text_button_add_friend_active)
                    .cursor_default()
            })
            .when(!add_open, |el| {
                el.bg(theme.tokens.button_theme_primary)
                    .text_color(gpui::white())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.tokens.bg_button_primary_hover))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.add_friend_open = true;
                        cx.notify();
                    }))
            })
            .child(mezon_i18n::t(locale, "friendsPage.addFriend"));

        div()
            .flex()
            .items_center()
            .justify_start()
            .h(px(APP_HEADER_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(theme.tokens.border_primary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_center()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.tokens.text_secondary)
                            .child(Icon::new(IconName::Friends).size(px(20.)).flex_none())
                            .child(mezon_i18n::t(locale, "friendsPage.friends")),
                    )
                    .child(
                        div()
                            .size(px(4.))
                            .rounded_full()
                            .bg(theme.tokens.text_theme_primary),
                    )
                    .child(tabs)
                    .child(add_button),
            )
    }

    fn render_main(&self, theme: &Theme, locale: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let main = div()
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .bg(theme.surfaces.secondary.ramp());

        if self.add_friend_open {
            main.child(self.render_add_friend(theme, locale, cx))
        } else {
            main.child(self.render_search(theme, cx))
                .child(self.render_list(theme, locale, cx))
        }
    }

    fn render_sort(&self, cx: &Context<Self>) -> impl IntoElement {
        let locale = self.settings.read(cx).language.clone();
        let label =
            SharedString::from(mezon_i18n::t(&locale, "friendsPage.sort.title").to_string());
        let page = cx.entity().downgrade();
        let current = self.sort;
        PopoverMenu::new("friend-sort-popover")
            .anchor(Anchor::TopRight)
            .attach(Anchor::BottomRight)
            .offset(point(px(0.), px(SORT_MENU_OFFSET_Y)))
            .menu(move |window, cx| {
                let page = page.clone();
                let locale = locale.clone();
                Some(cx.new(|cx| FriendSortMenu::new(page, current, locale, window, cx)))
            })
            .trigger(FriendSortTrigger::new(label))
    }

    fn render_search(&self, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let has_text = self.search_has_text(cx);

        let mut search_field = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(SEARCH_BAR_HEIGHT))
            .rounded_lg()
            .border_1()
            .border_color(theme.tokens.border_primary)
            .bg(theme.surfaces.primary)
            .flex()
            .items_center()
            .px(px(SEARCH_BAR_PADDING_X));
        if let Some(search) = self.search.as_ref() {
            search_field = search_field.child(
                Input::new(search)
                    .w_full()
                    .pr(px(SEARCH_INPUT_PADDING_RIGHT))
                    .text_size(px(16.))
                    .text_color(theme.tokens.text_theme_primary),
            );
        }
        search_field = search_field
            .when(has_text, |el| {
                el.child(
                    div()
                        .id("friend-search-clear")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(SEARCH_CLEAR_INSET))
                        .w(px(SEARCH_CLEAR_WIDTH))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(25.))
                        .text_color(theme.tokens.text_theme_primary)
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(COLOR_DANGER)))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            if let Some(search) = this.search.clone() {
                                search.update(cx, |input, cx| input.clear(cx));
                            }
                            this.rebuild_friend_rows(cx);
                        }))
                        .child("×"),
                )
            })
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(20.))
                    .flex()
                    .items_center()
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(16.))
                            .text_color(theme.tokens.text_theme_primary),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .px_8()
            .pt_6()
            .text_color(theme.tokens.text_theme_primary)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .mb_6()
                    .child(search_field)
                    .when(self.selected_tab != FriendsTab::Pending, |el| {
                        el.child(self.render_sort(cx))
                    }),
            )
            .child(
                div()
                    .px(px(14.))
                    .mb_4()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(self.list_header.clone()),
            )
    }

    fn render_list(&self, theme: &Theme, locale: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let container = div().flex().flex_1().min_h_0().px_8().pb_4().w_full();

        if self.rows.is_empty() {
            let has_text = self.search_has_text(cx);
            let key = empty_state_key(self.selected_tab, has_text);
            return container.child(
                div()
                    .flex()
                    .w_full()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .h_full()
                    .text_color(theme.tokens.text_theme_primary)
                    .child(
                        div()
                            .w_2_3()
                            .flex()
                            .justify_center()
                            .text_center()
                            .mb(px(120.))
                            .child(mezon_i18n::t(locale, key).to_string()),
                    ),
            );
        }

        let entity = cx.entity();
        let theme = cx.theme().clone();
        let avatar_cache = self.avatar_cache.clone();
        let locale = SharedString::from(locale.to_string());
        let list = list(self.list_state.clone(), move |ix, _window, cx| {
            let page = entity.read(cx);
            let rows = &page.rows;
            match list_entry(ix, page.recent_count, rows.len()) {
                Some(ListEntry::RecentHeader) => {
                    render_section_header(&theme, page.recent_header.clone())
                }
                Some(ListEntry::OtherHeader) => {
                    render_section_header(&theme, page.other_header.clone())
                }
                Some(ListEntry::Row(row_ix)) => match rows.get(row_ix) {
                    Some(row) => {
                        render_friend_row(&theme, row, &avatar_cache, entity.clone(), &locale, cx)
                    }
                    None => div().into_any_element(),
                },
                None => div().into_any_element(),
            }
        })
        .flex_1()
        .min_h_0();

        container.child(list)
    }

    fn render_activity(
        &self,
        theme: &Theme,
        locale: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entity = cx.entity();
        let avatar_cache = self.avatar_cache.clone();
        let count = self.activity_rows.len();
        let bg = theme.surfaces.active_friend_list.ramp();
        let row_theme = cx.theme().clone();
        let locale = SharedString::from(locale.to_string());
        let list = uniform_list("friends-activity-list", count, move |range, _window, cx| {
            let rows = &entity.read(cx).activity_rows;
            range
                .map(|ix| match rows.get(ix) {
                    Some(row) => {
                        render_activity_row(&row_theme, row, ix, &avatar_cache, &locale, cx)
                    }
                    None => div().into_any_element(),
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.activity_scroll)
        .flex_1()
        .min_h_0();

        div()
            .flex()
            .flex_col()
            .w(px(ACTIVITY_WIDTH))
            .max_w(relative(0.4))
            .h_full()
            .flex_shrink_0()
            .bg(bg)
            .child(list)
    }

    fn build_friend_menu(&self, user_id: UserId, locale: &str, cx: &Context<Self>) -> ContextMenu {
        let t = |key: &'static str| mezon_i18n::t(locale, key).to_string();
        let panel = cx.entity().downgrade();
        let dismiss = {
            let panel = panel.clone();
            move |_window: &mut Window, cx: &mut App| {
                if let Some(p) = panel.upgrade() {
                    p.update(cx, |this, cx| {
                        this.open_menu = None;
                        cx.notify();
                    });
                }
            }
        };
        let call_friend = |video: bool| {
            let settings = self.settings.clone();
            move |_window: &mut Window, cx: &mut App| {
                let locale = settings.read(cx).language.clone();
                let Some(target) = friend_call_target(user_id, cx) else {
                    return;
                };
                let error =
                    SharedString::from(mezon_i18n::t(&locale, "shareContact.card.callError"));
                call_user(target, video, error, cx);
            }
        };

        let confirm_remove = {
            let username = self.friend_label(user_id);
            let locale = SharedString::from(locale.to_string());
            move |window: &mut Window, cx: &mut App| {
                open_remove_friend_modal(
                    user_id,
                    username.clone(),
                    FriendRemovalKind::RemoveFriend,
                    locale.clone(),
                    window,
                    cx,
                );
            }
        };

        ContextMenu::new()
            .on_dismiss(dismiss)
            .item(
                t("friendsPage.friendMenu.startVideoCall"),
                call_friend(true),
            )
            .item(
                t("friendsPage.friendMenu.startVoiceCall"),
                call_friend(false),
            )
            .item(t("contextMenu.member.shareContact"), {
                let panel = panel.clone();
                let settings = self.settings.clone();
                move |window, cx| {
                    let Some(friend) = FriendStore::global(cx).read(cx).friend(user_id) else {
                        return;
                    };
                    let contact = share_contact_subject(user_id, &friend.display_name, None, cx);
                    let locale = settings.read(cx).language.clone().into();
                    ShareContactModal::open(contact, locale, window, cx);
                    if let Some(p) = panel.upgrade() {
                        p.update(cx, |this, cx| {
                            this.open_menu = None;
                            cx.notify();
                        });
                    }
                }
            })
            .danger_item(t("friendsPage.friendMenu.removeFriend"), confirm_remove)
            .danger_item(t("friendsPage.friendMenu.block"), move |_window, cx| {
                FriendStore::global(cx).update(cx, |s, cx| s.block_friend(user_id, cx));
            })
    }

    fn render_add_friend(
        &self,
        theme: &Theme,
        locale: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let has_error = self.add_error.is_some();
        let mut input_wrap = div()
            .relative()
            .w_full()
            .mb_2()
            .mt_1()
            .rounded_lg()
            .bg(theme.tokens.bg_input_secondary)
            .flex()
            .items_center()
            .py_3()
            .px_3()
            .when(has_error, |el| {
                el.border_1().border_color(rgb(COLOR_DANGER))
            });
        if let Some(add_input) = self.add_input.as_ref() {
            input_wrap = input_wrap.child(
                Input::new(add_input)
                    .w_full()
                    .pr(px(140.))
                    .text_size(px(16.))
                    .text_color(theme.tokens.text_theme_primary),
            );
        }
        let can_submit = self.can_submit_add_friend(cx);
        input_wrap = input_wrap.child(
            div()
                .id("friend-add-send")
                .absolute()
                .right(px(8.))
                .px_2()
                .py(px(5.))
                .min_w(px(130.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_lg()
                .text_size(px(14.))
                .bg(theme.tokens.button_theme_primary)
                .text_color(gpui::white())
                .map(|el| {
                    if can_submit {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme.tokens.bg_button_primary_hover))
                            .on_click(
                                cx.listener(|this, _, _window, cx| this.submit_add_friend(cx)),
                            )
                    } else {
                        el.cursor_not_allowed().opacity(0.5)
                    }
                })
                .child(mezon_i18n::t(locale, "friendsPage.addFriendModal.sendRequest").to_string()),
        );

        div()
            .p_8()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.tokens.border_primary)
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.tokens.text_secondary)
                            .child(
                                mezon_i18n::t(locale, "friendsPage.addFriendModal.title")
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(theme.tokens.text_theme_primary)
                            .child(
                                mezon_i18n::t(locale, "friendsPage.addFriendModal.description")
                                    .to_string(),
                            ),
                    )
                    .child(input_wrap)
                    .when_some(self.add_error.clone(), |el, err| {
                        el.child(
                            div()
                                .text_size(px(14.))
                                .pb_5()
                                .text_color(rgb(COLOR_DANGER))
                                .child(err),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(28.))
                    .pt_8()
                    .child(
                        div().text_color(theme.tokens.text_theme_primary).child(
                            mezon_i18n::t(locale, "friendsPage.addFriendModal.waitingMessage")
                                .to_string(),
                        ),
                    ),
            )
    }
}

fn render_section_header(theme: &Theme, label: SharedString) -> AnyElement {
    div()
        .h(px(SECTION_HEADER_HEIGHT))
        .w_full()
        .flex()
        .items_end()
        .px(px(14.))
        .pb_2()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(theme.tokens.text_secondary)
        .child(label)
        .into_any_element()
}

fn render_friend_row(
    theme: &Theme,
    row: &FriendRow,
    avatar_cache: &Entity<LruImageCache>,
    entity: Entity<FriendsPage>,
    locale: &str,
    cx: &App,
) -> gpui::AnyElement {
    let id = row.id;
    let state = row.state;
    let decor = resolve_user_decor(id, cx);

    let mut avatar = Avatar::new()
        .size_px(px(AVATAR_SIZE))
        .image_cache(avatar_cache.clone());
    if !row.avatar_src.is_empty() {
        avatar = avatar.src(row.avatar_src.clone());
        if !row.avatar_raw.is_empty() && row.avatar_raw != row.avatar_src {
            avatar = avatar.fallback_src(row.avatar_raw.clone());
        }
    } else if !row.avatar_raw.is_empty() {
        avatar = avatar.src(row.avatar_raw.clone());
    }
    let avatar = decorate_avatar(avatar, px(AVATAR_SIZE), decor.frame, avatar_cache.clone());

    let presence_badge: Option<AnyElement> = match row.presence {
        DmAvatarPresence::None => None,
        DmAvatarPresence::Idle => Some(
            div()
                .absolute()
                .bottom(px(-1.))
                .right(px(-1.))
                .size(px(10.))
                .child(
                    Icon::new(IconName::Moon)
                        .size(px(16.))
                        .with_transformation(gpui::Transformation::rotate(gpui::radians(
                            -std::f32::consts::FRAC_PI_2,
                        )))
                        .text_color(
                            crate::util::user_status::presence_badge_color(DmAvatarPresence::Idle)
                                .unwrap_or(theme.status_idle),
                        ),
                )
                .into_any_element(),
        ),
        DmAvatarPresence::Online | DmAvatarPresence::Dnd => Some(
            div()
                .absolute()
                .bottom(px(-1.))
                .right(px(-1.))
                .size(px(10.))
                .rounded_full()
                .border_2()
                .border_color(theme.tokens.bg_secondary)
                .bg(crate::util::user_status::presence_badge_color(row.presence)
                    .unwrap_or(theme.status_online))
                .into_any_element(),
        ),
    };
    let avatar_slot = div()
        .relative()
        .flex_shrink_0()
        .size(px(AVATAR_SIZE))
        .child(avatar)
        .children(presence_badge);

    let group_name = row.group_name.clone();
    let pro_badge = name_pro_badge(("friend-row-pro", id.get() as usize), decor.pro, locale, cx);
    let mut name_line = div()
        .flex()
        .items_center()
        .gap_1()
        .text_size(px(16.))
        .text_color(theme.tokens.text_theme_primary)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .min_w_0()
                .child(div().min_w_0().truncate().child(row.label.clone()))
                .when_some(pro_badge, |el, badge| {
                    el.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                }),
        );
    if !row.username.is_empty() {
        name_line = name_line.child(
            div()
                .id(("friend-username", id.get() as usize))
                .invisible()
                .group_hover(group_name.clone(), |s| s.visible())
                .hover(|s| s.text_color(theme.tokens.text_secondary))
                .child(row.username.clone()),
        );
    }

    let mut name_col = div().flex().flex_col().min_w_0().flex_1().child(name_line);
    if !row.user_status.is_empty() {
        let mut status_color = theme.tokens.text_theme_primary;
        status_color.a *= 0.6;
        name_col = name_col.child(
            div()
                .text_size(px(11.))
                .text_color(status_color)
                .truncate()
                .child(row.user_status.clone()),
        );
    }

    let profile = div()
        .flex()
        .flex_1()
        .min_w_0()
        .pr_2()
        .items_center()
        .gap_3()
        .child(avatar_slot)
        .child(name_col);

    let actions = render_row_actions(theme, id, state, entity.clone(), locale, row.label.clone());

    let clickable_open_dm = !matches!(state, FriendState::InviteSent | FriendState::InviteReceived);

    let inner = div()
        .id(("friend-open", id.get() as usize))
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_between()
        .h_full()
        .px_3()
        .rounded_lg()
        .cursor_pointer()
        .hover(|s| s.bg(theme.tokens.bg_item_hover))
        .child(profile)
        .child(actions)
        .when(clickable_open_dm, |el| {
            let err = SharedString::from(mezon_i18n::t(locale, "shareContact.card.messageError"));
            el.on_click(move |_, _window, cx| {
                open_dm_with_user(id, err.clone(), cx);
            })
        });

    div()
        .group(group_name)
        .flex()
        .items_center()
        .h(px(ROW_HEIGHT))
        .w_full()
        .border_t_1()
        .border_color(theme.tokens.border_primary)
        .text_color(theme.tokens.text_theme_primary)
        .child(inner)
        .into_any_element()
}

fn render_activity_row(
    theme: &Theme,
    row: &ActivityRow,
    ix: usize,
    avatar_cache: &Entity<LruImageCache>,
    locale: &str,
    cx: &App,
) -> gpui::AnyElement {
    match row {
        ActivityRow::Header(title) => div()
            .flex()
            .items_center()
            .w_full()
            .px_4()
            .h(px(48.))
            .truncate()
            .text_size(px(14.))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(theme.tokens.text_theme_primary)
            .child(title.clone())
            .into_any_element(),
        ActivityRow::Item {
            user_id,
            label,
            description,
            avatar_src,
            avatar_raw,
        } => {
            let decor = resolve_user_decor(*user_id, cx);
            let mut avatar = Avatar::new()
                .size_px(px(AVATAR_SIZE))
                .image_cache(avatar_cache.clone());
            if !avatar_src.is_empty() {
                avatar = avatar.src(avatar_src.clone());
                if !avatar_raw.is_empty() && avatar_raw != avatar_src {
                    avatar = avatar.fallback_src(avatar_raw.clone());
                }
            } else if !avatar_raw.is_empty() {
                avatar = avatar.src(avatar_raw.clone());
            }
            let avatar =
                decorate_avatar(avatar, px(AVATAR_SIZE), decor.frame, avatar_cache.clone());
            let pro_badge = name_pro_badge(("activity-row-pro", ix), decor.pro, locale, cx);

            let mut desc_color = theme.tokens.text_theme_primary;
            desc_color.a *= 0.6;

            div()
                .flex()
                .items_center()
                .w_full()
                .gap(px(9.))
                .px_4()
                .h(px(48.))
                .overflow_hidden()
                .child(div().flex_shrink_0().size(px(AVATAR_SIZE)).child(avatar))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(16.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.tokens.text_theme_primary)
                                        .truncate()
                                        .child(label.clone()),
                                )
                                .when_some(pro_badge, |el, badge| {
                                    el.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                                }),
                        )
                        .when(!description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(desc_color)
                                    .truncate()
                                    .child(description.clone()),
                            )
                        }),
                )
                .into_any_element()
        }
    }
}

fn render_row_actions(
    theme: &Theme,
    id: UserId,
    state: FriendState,
    entity: Entity<FriendsPage>,
    locale: &str,
    label: SharedString,
) -> gpui::AnyElement {
    let locale_owned = SharedString::from(locale.to_string());
    match state {
        FriendState::Friend => div()
            .flex()
            .items_center()
            .gap_3()
            .flex_shrink_0()
            .child(
                round_chat_button(("friend-chat", id.get() as usize), theme).on_click({
                    let err =
                        SharedString::from(mezon_i18n::t(locale, "shareContact.card.messageError"));
                    move |_, _window, cx| {
                        open_dm_with_user(id, err.clone(), cx);
                    }
                }),
            )
            .child(
                round_button(
                    ("friend-more", id.get() as usize),
                    IconName::MoreVertical,
                    theme,
                )
                .on_click({
                    let entity = entity.clone();
                    move |event: &ClickEvent, _window, cx| {
                        let pos = event.position();
                        entity.update(cx, |this, cx| {
                            this.open_menu = Some((id, pos));
                            cx.notify();
                        });
                    }
                }),
            )
            .into_any_element(),
        FriendState::InviteSent => div()
            .flex()
            .items_center()
            .gap_3()
            .flex_shrink_0()
            .child(
                circle_button(("friend-cancel", id.get() as usize), "✕", theme).on_click(
                    move |_, window, cx| {
                        open_remove_friend_modal(
                            id,
                            label.clone(),
                            FriendRemovalKind::CancelRequest,
                            locale_owned.clone(),
                            window,
                            cx,
                        );
                    },
                ),
            )
            .into_any_element(),
        FriendState::InviteReceived => div()
            .flex()
            .items_center()
            .gap_3()
            .flex_shrink_0()
            .child(
                circle_button(("friend-accept", id.get() as usize), "✓", theme).on_click(
                    move |_, _window, cx| {
                        FriendStore::global(cx).update(cx, |s, cx| s.accept_friend(id, cx));
                    },
                ),
            )
            .child(
                circle_button(("friend-reject", id.get() as usize), "✕", theme).on_click(
                    move |_, window, cx| {
                        open_remove_friend_modal(
                            id,
                            label.clone(),
                            FriendRemovalKind::RejectRequest,
                            locale_owned.clone(),
                            window,
                            cx,
                        );
                    },
                ),
            )
            .into_any_element(),
        FriendState::Blocked => div()
            .flex()
            .items_center()
            .gap_3()
            .flex_shrink_0()
            .child(
                div()
                    .id(("friend-unblock", id.get() as usize))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_2()
                    .rounded(px(6.))
                    .text_size(px(14.))
                    .bg(theme.tokens.bg_tertiary)
                    .text_color(theme.tokens.text_secondary)
                    .cursor_pointer()
                    .occlude()
                    .hover(|s| s.bg(theme.surfaces.primary))
                    .on_click(move |_, _window, cx| {
                        FriendStore::global(cx).update(cx, |s, cx| s.unblock_friend(id, cx));
                    })
                    .child(mezon_i18n::t(locale, "friendsPage.friendMenu.unblock").to_string()),
            )
            .into_any_element(),
    }
}

fn round_button(
    id: impl Into<gpui::ElementId>,
    icon: IconName,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .p_2()
        .rounded_full()
        .cursor_pointer()
        .occlude()
        .hover(|s| s.bg(theme.tokens.bg_secondary_button_hover))
        .child(
            Icon::new(icon)
                .size_4()
                .text_color(theme.tokens.text_theme_primary),
        )
}

fn round_chat_button(id: impl Into<gpui::ElementId>, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .p_2()
        .rounded_full()
        .cursor_pointer()
        .occlude()
        .hover(|s| s.bg(theme.tokens.bg_secondary_button_hover))
        .child(crate::chat::voice::chat_toggle_icon(
            theme.tokens.text_theme_primary,
            px(16.),
        ))
}

fn circle_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.))
        .rounded_full()
        .text_color(theme.tokens.text_theme_primary)
        .cursor_pointer()
        .occlude()
        .hover(|s| s.bg(theme.tokens.bg_secondary_button_hover))
        .child(glyph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mezon_store::DirectKind;

    fn activity(kind: i32, name: &str, description: &str) -> UserActivity {
        UserActivity {
            user_id: UserId(1),
            activity_type: kind,
            activity_name: name.to_string(),
            activity_description: description.to_string(),
        }
    }

    #[test]
    fn subtitle_prefers_description_over_name() {
        let a = activity(ACTIVITY_TYPE_WORK, "Code", "Editing friends_page.rs");
        assert_eq!(activity_row_subtitle(&a, "en"), "Editing friends_page.rs");
    }

    #[test]
    fn subtitle_prefixes_the_name_with_the_kind_label() {
        for (kind, expected) in [
            (ACTIVITY_TYPE_WORK, "Coding · Code"),
            (ACTIVITY_TYPE_LIVE, "Music · Code"),
            (ACTIVITY_TYPE_PLAY, "Gaming · Code"),
        ] {
            let a = activity(kind, "Code", "");
            assert_eq!(activity_row_subtitle(&a, "en"), expected);
        }
    }

    #[test]
    fn subtitle_is_just_the_kind_label_when_the_name_is_empty() {
        let a = activity(ACTIVITY_TYPE_WORK, "", "");
        assert_eq!(activity_row_subtitle(&a, "en"), "Coding");
    }

    #[test]
    fn subtitle_falls_back_to_the_bare_name_for_an_unknown_kind() {
        let a = activity(99, "Code", "");
        assert_eq!(activity_row_subtitle(&a, "en"), "Code");
    }

    fn friend(id: i64, display_name: &str) -> Friend {
        Friend {
            id: UserId(id),
            username: format!("user{id}"),
            display_name: display_name.to_string(),
            avatar_url: format!("friend{id}.png"),
            state: FriendState::Friend,
            source_id: UserId(0),
        }
    }

    fn ordered_ids(sort: FriendSort) -> Vec<i64> {
        let api_order = [
            friend(3, "Charlie"),
            friend(1, "Delta"),
            friend(4, "bravo"),
            friend(2, "alpha"),
        ];
        let mut list: Vec<&Friend> = api_order.iter().collect();
        order_friends(&mut list, sort, &[UserId(4), UserId(99), UserId(3)]);
        list.iter().map(|f| f.id.0).collect()
    }

    #[test]
    fn recent_interaction_follows_the_dm_order_then_names() {
        assert_eq!(ordered_ids(FriendSort::RecentInteraction), vec![4, 3, 2, 1]);
    }

    #[test]
    fn name_sort_places_accented_names_next_to_their_base_letter() {
        let all = [
            friend(1, "Zed"),
            friend(2, "Đức"),
            friend(3, "Ánh"),
            friend(4, "Eve"),
            friend(5, "Bình"),
            friend(6, "Anh"),
        ];
        let mut list: Vec<&Friend> = all.iter().collect();
        order_friends(&mut list, FriendSort::NameAscending, &[]);
        let ascending: Vec<i64> = list.iter().map(|f| f.id.0).collect();
        assert_eq!(ascending, vec![6, 3, 5, 2, 4, 1]);

        order_friends(&mut list, FriendSort::NameDescending, &[]);
        let descending: Vec<i64> = list.iter().map(|f| f.id.0).collect();
        assert_eq!(descending, vec![1, 4, 2, 5, 3, 6]);
    }

    #[test]
    fn name_ascending_sorts_a_to_z_ignoring_case() {
        assert_eq!(ordered_ids(FriendSort::NameAscending), vec![2, 4, 3, 1]);
    }

    #[test]
    fn name_descending_sorts_z_to_a_ignoring_case() {
        assert_eq!(ordered_ids(FriendSort::NameDescending), vec![1, 3, 4, 2]);
    }

    #[test]
    fn name_sort_uses_the_username_when_the_display_name_is_empty() {
        let all = [friend(7, "zed"), friend(8, "")];
        let mut list: Vec<&Friend> = all.iter().collect();
        order_friends(&mut list, FriendSort::NameAscending, &[]);
        assert_eq!(list.iter().map(|f| f.id.0).collect::<Vec<_>>(), vec![8, 7]);
    }

    #[test]
    fn ordering_an_empty_list_is_a_no_op() {
        for sort in FriendSort::ALL {
            let mut list: Vec<&Friend> = Vec::new();
            order_friends(&mut list, sort, &[]);
            assert!(list.is_empty());
        }
    }

    #[test]
    fn every_sort_option_has_a_unique_id_and_an_english_title() {
        let mut ids = std::collections::HashSet::new();
        for sort in FriendSort::ALL {
            assert!(ids.insert(sort.elem_id()));
            assert!(ids.insert(sort.radio_id()));
            assert_ne!(mezon_i18n::t("en", sort.title_key()), sort.title_key());
        }
    }

    #[test]
    fn recent_section_only_shows_for_recent_sort_on_all_and_online() {
        assert!(shows_recent_section(
            FriendsTab::All,
            FriendSort::RecentInteraction
        ));
        assert!(shows_recent_section(
            FriendsTab::Online,
            FriendSort::RecentInteraction
        ));
        assert!(!shows_recent_section(
            FriendsTab::Pending,
            FriendSort::RecentInteraction
        ));
        assert!(!shows_recent_section(
            FriendsTab::Block,
            FriendSort::RecentInteraction
        ));
        assert!(!shows_recent_section(
            FriendsTab::All,
            FriendSort::NameAscending
        ));
    }

    #[test]
    fn recent_dm_peers_keeps_one_to_one_order_and_drops_groups_and_duplicates() {
        let dms = [
            messaged(conversation(10, DirectKind::Dm, Some(5), "e")),
            messaged(conversation(11, DirectKind::Group, Some(6), "group")),
            messaged(conversation(12, DirectKind::Dm, None, "no peer")),
            messaged(conversation(13, DirectKind::Dm, Some(7), "g")),
            messaged(conversation(14, DirectKind::Dm, Some(5), "e again")),
        ];
        assert_eq!(recent_dm_peers(&dms), vec![UserId(5), UserId(7)]);
    }

    #[test]
    fn recent_dm_peers_skip_conversations_without_messages() {
        let dms = [
            conversation(10, DirectKind::Dm, Some(5), "opened only"),
            messaged(conversation(11, DirectKind::Dm, Some(6), "chatted")),
        ];
        assert_eq!(recent_dm_peers(&dms), vec![UserId(6)]);
    }

    fn messaged(mut channel: DirectChannel) -> DirectChannel {
        channel.last_sent_timestamp = 1;
        channel
    }

    #[test]
    fn dm_order_only_changes_when_a_listed_friend_moves() {
        let listed = HashSet::from([UserId(1), UserId(2)]);
        let order = |peers: &[i64]| {
            let peers: Vec<UserId> = peers.iter().copied().map(UserId).collect();
            listed_dm_order(&peers, &listed)
        };
        let before = order(&[1, 2, 9]);
        assert_eq!(before, vec![UserId(1), UserId(2)]);
        assert_eq!(order(&[9, 1, 2]), before);
        assert_ne!(order(&[2, 1, 9]), before);
    }

    #[test]
    fn only_the_recent_sort_outside_pending_follows_the_dm_order() {
        assert!(follows_dm_order(
            FriendsTab::All,
            FriendSort::RecentInteraction
        ));
        assert!(!follows_dm_order(
            FriendsTab::Pending,
            FriendSort::RecentInteraction
        ));
        assert!(!follows_dm_order(
            FriendsTab::All,
            FriendSort::NameAscending
        ));
    }

    #[test]
    fn recent_friends_put_new_friends_first_then_dm_peers_capped_at_five() {
        let added = [UserId(9)];
        let dm_peers: Vec<UserId> = (1..=8).map(UserId).collect();
        let recent = recent_friend_ids(&added, &dm_peers, |_| true);
        assert_eq!(
            recent,
            vec![UserId(9), UserId(1), UserId(2), UserId(3), UserId(4)]
        );
    }

    #[test]
    fn recent_friends_skip_people_missing_from_the_list_and_duplicates() {
        let added = [UserId(2), UserId(42)];
        let dm_peers = [UserId(42), UserId(2), UserId(3), UserId(4)];
        let recent = recent_friend_ids(&added, &dm_peers, |id| id != UserId(42));
        assert_eq!(recent, vec![UserId(2), UserId(3), UserId(4)]);
    }

    #[test]
    fn move_to_front_puts_recent_first_and_keeps_the_rest_in_order() {
        let ordered = [
            friend(1, "a"),
            friend(2, "b"),
            friend(3, "c"),
            friend(4, "d"),
        ];
        let mut list: Vec<&Friend> = ordered.iter().collect();
        let count = move_to_front(&mut list, &[UserId(3), UserId(1)]);
        assert_eq!(count, 2);
        assert_eq!(
            list.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![3, 1, 2, 4]
        );
    }

    #[test]
    fn list_without_recent_section_is_just_the_rows() {
        assert_eq!(list_len(0, 3), 3);
        assert_eq!(list_entry(0, 0, 3), Some(ListEntry::Row(0)));
        assert_eq!(list_entry(2, 0, 3), Some(ListEntry::Row(2)));
        assert_eq!(list_entry(3, 0, 3), None);
    }

    #[test]
    fn list_with_recent_and_other_friends_has_two_headers() {
        assert_eq!(list_len(2, 5), 7);
        assert_eq!(list_entry(0, 2, 5), Some(ListEntry::RecentHeader));
        assert_eq!(list_entry(1, 2, 5), Some(ListEntry::Row(0)));
        assert_eq!(list_entry(2, 2, 5), Some(ListEntry::Row(1)));
        assert_eq!(list_entry(3, 2, 5), Some(ListEntry::OtherHeader));
        assert_eq!(list_entry(4, 2, 5), Some(ListEntry::Row(2)));
        assert_eq!(list_entry(6, 2, 5), Some(ListEntry::Row(4)));
        assert_eq!(list_entry(7, 2, 5), None);
    }

    #[test]
    fn list_with_only_recent_friends_has_no_other_header() {
        assert_eq!(list_len(2, 2), 3);
        assert_eq!(list_entry(0, 2, 2), Some(ListEntry::RecentHeader));
        assert_eq!(list_entry(2, 2, 2), Some(ListEntry::Row(1)));
        assert_eq!(list_entry(3, 2, 2), None);
    }

    #[test]
    fn section_titles_have_english_translations() {
        for key in [
            "friendsPage.sections.recent",
            "friendsPage.sections.otherFriends",
        ] {
            assert_ne!(mezon_i18n::t("en", key), key);
        }
    }

    fn conversation(id: i64, kind: DirectKind, peer: Option<i64>, label: &str) -> DirectChannel {
        DirectChannel {
            id: ChannelId(id),
            label: label.to_string(),
            kind,
            avatar: format!("dm{id}.png"),
            peer_user_id: peer.map(UserId),
            peer_username: format!("peer{id}"),
            creator_id: None,
            online: false,
            member_count: 0,
            unread_count: 0,
            last_sent_timestamp: 0,
            last_seen_timestamp: 0,
            create_time_seconds: 0,
        }
    }

    #[test]
    fn activity_users_include_dm_peers_who_are_not_friends() {
        let friends = [friend(1, "Friend")];
        let dms = [conversation(10, DirectKind::Dm, Some(2), "Stranger")];
        let users = activity_users(&friends, &dms);
        assert_eq!(
            users.get(&UserId(1)),
            Some(&ActivityUser {
                label: "Friend",
                avatar_url: "friend1.png",
            })
        );
        assert_eq!(
            users.get(&UserId(2)),
            Some(&ActivityUser {
                label: "Stranger",
                avatar_url: "dm10.png",
            })
        );
    }

    #[test]
    fn activity_users_keep_the_friend_profile_for_a_friend_with_a_dm() {
        let friends = [friend(1, "Friend")];
        let dms = [conversation(10, DirectKind::Dm, Some(1), "Other")];
        let users = activity_users(&friends, &dms);
        assert_eq!(users.len(), 1);
        assert_eq!(users.get(&UserId(1)).map(|u| u.label), Some("Friend"));
    }

    #[test]
    fn activity_users_skip_groups_and_fall_back_to_the_peer_username() {
        let dms = [
            conversation(10, DirectKind::Group, None, "Team"),
            conversation(11, DirectKind::Dm, Some(3), ""),
        ];
        let users = activity_users(&[], &dms);
        assert_eq!(users.len(), 1);
        assert_eq!(users.get(&UserId(3)).map(|u| u.label), Some("peer11"));
    }

    #[test]
    fn friends_page_contains_user_matches_friend_and_activity_rows() {
        let rows = vec![FriendRow {
            id: UserId(11),
            group_name: SharedString::default(),
            label: SharedString::default(),
            username: SharedString::default(),
            avatar_src: SharedString::default(),
            avatar_raw: SharedString::default(),
            online: false,
            presence: DmAvatarPresence::None,
            user_status: SharedString::default(),
            state: FriendState::Friend,
        }];
        let activity_rows = vec![
            ActivityRow::Header("WORK - 1".into()),
            ActivityRow::Item {
                user_id: UserId(22),
                label: SharedString::default(),
                description: SharedString::default(),
                avatar_src: SharedString::default(),
                avatar_raw: SharedString::default(),
            },
        ];
        assert!(friends_page_contains_user(&rows, &activity_rows, |id| id == UserId(11)));
        assert!(friends_page_contains_user(&rows, &activity_rows, |id| id == UserId(22)));
        assert!(!friends_page_contains_user(&rows, &activity_rows, |id| id == UserId(33)));
        assert!(!friends_page_contains_user(&rows, &activity_rows, |_| {
            false
        }));
    }
}
