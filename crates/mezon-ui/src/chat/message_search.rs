use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use chrono::Local;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, Global, HighlightStyle, Hsla,
    ListAlignment, ListOffset, ListSizingBehavior, ListState, MouseButton, MouseDownEvent,
    ObjectFit, Render, SharedString, StyledText, Subscription, Transformation, UnderlineStyle,
    WeakEntity, Window, deferred, div, img, list, prelude::*, px, radians, uniform_list,
};
use mezon_store::{
    ChannelId, ChannelList, ChannelType, ClanId, MentionSearchStore, MessageId, MessageSearchStore,
    MessageSpan, MessagesStore, RichClick, RichLayout, RichRunKind, SearchDropdownMode, SearchHit,
    SearchHitFile, SearchPageToken, UserId, autocomplete_needle, build_rich_layout,
    has_filter_options, resolve_search_hit_ogp, search_content_highlight_terms,
    search_dropdown_mode, search_page_count, search_page_numbers, should_show_search_dropdown,
};
use ui::ScrollAxes;
use ui::Scrollbars;
use ui::WithScrollbar;

use crate::chat::inbox::render_message_head;
use crate::chat::layout::ChatLayout;
use crate::chat::member_list::{
    MentionMemberRaw, mention_member_from_clan_member, mention_member_pool,
    mention_remote_search_scope,
};
use crate::chat::mention_input::{
    filter_members_for_search, highlight_word_ranges, rank_members_for_search_trigger,
};
use crate::chat::message::{
    RichRunPalette, code_block_copy_overlay, format_message_time, hidden_hashtag_label,
    inline_code_chip, interactive_link_text, open_message_link, render_ogp_preview,
    render_poll_card_readonly, rich_run_highlight_with_link_underline,
};
use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_user_decor,
};
use crate::chat::role_style::message_sender_color;
use crate::components::primitives::{Icon, IconName, Input, InputState, Sizable, Size, Spinner};
use crate::image_cache::{
    LruImageCache, MESSAGE_ENTRY_MAX_BYTES, MESSAGE_IMAGE_CACHE_BYTES, MESSAGE_IMAGE_CACHE_CAPACITY,
};
use crate::router::{Route, Router, navigate};
use crate::theme::{ActiveTheme, Theme};

pub const MESSAGE_SEARCH_PANEL_WIDTH: f32 = 420.;
// Derived, not chosen: the channel header packs `| inbox search` flush to the right edge,
// so this width is what lands the divider exactly on the member list's left border —
// MEMBER_LIST_WIDTH (245) less the header's 16px right padding, the 4px gap before the
// search bar, the 32px inbox button, and the divider's own 8px gap and 1px rule.
pub const SEARCH_BAR_WIDTH_COLLAPSED: f32 =
    crate::chat::member_list::MEMBER_LIST_WIDTH - 16. - 4. - 32. - 8. - 1.;
pub const SEARCH_BAR_WIDTH_EXPANDED: f32 = 320.;
pub const SEARCH_OPTIONS_WIDTH: f32 = 400.;
const SEARCH_OPTIONS_MAX_HEIGHT: f32 = 500.;
const PLAIN_MEMBER_SUGGESTION_LIMIT: usize = 3;
const SEARCH_OPTIONS_DEBUG_SELECTOR: &str = "message-search-options";

const SEARCH_PREFIX_OPTIONS: &[&str] = &[">", "~", "&"];

const KEY_CONTEXT: &str = "MessageSearchPanel";
const SEARCH_DROPDOWN_KEY_CONTEXT: &str = "MessageSearchDropdown";
const SEARCH_LIST_OVERDRAW: f32 = 200.;

struct GlobalChatLayout(WeakEntity<ChatLayout>);
impl Global for GlobalChatLayout {}

pub(crate) fn register_chat_layout(layout: WeakEntity<ChatLayout>, cx: &mut App) {
    cx.set_global(GlobalChatLayout(layout));
}

pub fn should_show_message_search_dropdown(query: &str) -> bool {
    should_show_search_dropdown(query)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchDropdownItem {
    Prefix(&'static str),
    Member {
        trigger: char,
        display: String,
        user_id: String,
    },
    Has {
        value: String,
    },
}

type RemoteSearchRequest = (ClanId, Option<ChannelId>, String);

#[derive(Default)]
pub(crate) struct SearchSuggestions {
    items: Rc<Vec<SearchDropdownItem>>,
    remote_request: Option<RemoteSearchRequest>,
}

impl SearchSuggestions {
    pub(crate) fn items(&self) -> Rc<Vec<SearchDropdownItem>> {
        self.items.clone()
    }

    pub(crate) fn refresh(&mut self, owner: u64, query: Option<&str>, cx: &mut App) -> bool {
        let Some(query) = query else {
            self.end_remote_search(owner, cx);
            return self.replace_items(Vec::new());
        };
        let mode = search_dropdown_mode(query);
        let needle = autocomplete_needle(query);
        let remote = match remote_search_request(mode, &needle, mention_remote_search_scope(cx)) {
            Some(request) => self.remote_members(owner, request, cx),
            None => {
                self.end_remote_search(owner, cx);
                Vec::new()
            }
        };
        let pool = if search_mode_lists_members(mode) {
            mention_member_pool(cx)
        } else {
            Vec::new()
        };
        self.replace_items(search_dropdown_items_from_pool(
            mode, &needle, pool, &remote,
        ))
    }

    fn replace_items(&mut self, items: Vec<SearchDropdownItem>) -> bool {
        if *self.items == items {
            return false;
        }
        self.items = Rc::new(items);
        true
    }

    fn remote_members(
        &mut self,
        owner: u64,
        request: RemoteSearchRequest,
        cx: &mut App,
    ) -> Vec<MentionMemberRaw> {
        let Some(store) = MentionSearchStore::try_global(cx) else {
            return Vec::new();
        };
        if self.remote_request.as_ref() != Some(&request) {
            let (clan_id, channel_id, text) = request.clone();
            store.update(cx, |store, cx| {
                store.search(owner, clan_id, channel_id, &text, cx)
            });
            self.remote_request = Some(request);
        }
        let Some((clan_id, channel_id, text)) = self.remote_request.as_ref() else {
            return Vec::new();
        };
        store
            .read(cx)
            .results(*clan_id, *channel_id, text)
            .map(|(_, _, hits)| hits.iter().map(mention_member_from_clan_member).collect())
            .unwrap_or_default()
    }

    fn end_remote_search(&mut self, owner: u64, cx: &mut App) {
        if self.remote_request.take().is_some()
            && let Some(store) = MentionSearchStore::try_global(cx)
        {
            store.update(cx, |store, cx| store.end_session(owner, cx));
        }
    }
}

fn search_mode_lists_members(mode: SearchDropdownMode) -> bool {
    matches!(
        mode,
        SearchDropdownMode::FromUser
            | SearchDropdownMode::Mentions
            | SearchDropdownMode::PlainMembers
    )
}

fn remote_search_request(
    mode: SearchDropdownMode,
    needle: &str,
    scope: Option<(ClanId, Option<ChannelId>)>,
) -> Option<RemoteSearchRequest> {
    let trigger_mode = matches!(
        mode,
        SearchDropdownMode::FromUser | SearchDropdownMode::Mentions
    );
    let needle = needle.trim();
    if !trigger_mode || needle.is_empty() {
        return None;
    }
    scope.map(|(clan_id, channel_id)| (clan_id, channel_id, needle.to_string()))
}

fn merge_remote_members(
    mut pool: Vec<MentionMemberRaw>,
    remote: &[MentionMemberRaw],
) -> Vec<MentionMemberRaw> {
    let mut known: HashSet<String> = pool.iter().map(|member| member.user_id.clone()).collect();
    pool.extend(
        remote
            .iter()
            .filter(|member| known.insert(member.user_id.clone()))
            .cloned(),
    );
    pool
}

fn search_dropdown_items_from_pool(
    mode: SearchDropdownMode,
    needle: &str,
    pool: Vec<MentionMemberRaw>,
    remote: &[MentionMemberRaw],
) -> Vec<SearchDropdownItem> {
    match mode {
        SearchDropdownMode::Options => SEARCH_PREFIX_OPTIONS
            .iter()
            .copied()
            .map(SearchDropdownItem::Prefix)
            .collect(),
        SearchDropdownMode::FromUser
        | SearchDropdownMode::PlainMembers
        | SearchDropdownMode::Mentions => {
            let trigger = if mode == SearchDropdownMode::Mentions {
                '~'
            } else {
                '>'
            };
            let pool = if mode == SearchDropdownMode::PlainMembers {
                pool
            } else {
                merge_remote_members(pool, remote)
            };
            let members = if mode == SearchDropdownMode::PlainMembers {
                filter_members_for_search(&pool, needle, PLAIN_MEMBER_SUGGESTION_LIMIT)
            } else {
                rank_members_for_search_trigger(&pool, needle)
            };
            members
                .into_iter()
                .map(|member| SearchDropdownItem::Member {
                    trigger,
                    display: member.display.clone(),
                    user_id: member.user_id.clone(),
                })
                .collect()
        }
        SearchDropdownMode::Has => filtered_has_values(needle)
            .into_iter()
            .map(|value| SearchDropdownItem::Has { value })
            .collect(),
        SearchDropdownMode::Hidden => Vec::new(),
    }
}

pub fn apply_search_dropdown_item(
    layout: &mut ChatLayout,
    item: &SearchDropdownItem,
    window: &mut Window,
    cx: &mut Context<ChatLayout>,
) {
    match item {
        SearchDropdownItem::Prefix(prefix) => {
            layout.insert_search_option_prefix(prefix, window, cx);
        }
        SearchDropdownItem::Member {
            trigger,
            display,
            user_id,
            ..
        } => {
            layout.insert_search_filter_markup(*trigger, display, user_id, window, cx);
        }
        SearchDropdownItem::Has { value } => {
            layout.insert_search_filter_markup('&', value, value, window, cx);
        }
    }
}

pub fn activate_search_dropdown_item(
    item: &SearchDropdownItem,
    layout: WeakEntity<ChatLayout>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(layout) = layout.upgrade() else {
        return;
    };
    layout.update(cx, |layout, cx| {
        apply_search_dropdown_item(layout, item, window, cx);
    });
}

#[derive(Clone)]
struct SearchListRow {
    channel_label: Option<SharedString>,
    show_group_header: bool,
    hit: SearchHit,
}

pub struct MessageSearchPanel {
    focus_handle: FocusHandle,
    layout: WeakEntity<ChatLayout>,
    channel_id: ChannelId,
    clan_id: ClanId,
    is_direct: bool,
    locale: SharedString,
    list_state: ListState,
    last_results_page: i32,
    avatar_image_cache: Entity<LruImageCache>,
    attachment_image_cache: Entity<LruImageCache>,
    ogp_image_cache: Entity<LruImageCache>,
    cached_rows: Rc<Vec<SearchListRow>>,
    cached_highlights: Rc<Vec<String>>,
    rows_cache_fp: Option<(u64, u64, i32)>,
    observed_store_fp: Option<(u64, u64, i32)>,
    _subs: [Subscription; 1],
    _members_sub: Option<Subscription>,
    _cdn_access_sub: Option<Subscription>,
    _decor_subs: Vec<Subscription>,
}

impl Focusable for MessageSearchPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MessageSearchPanel {
    pub fn new(
        layout: WeakEntity<ChatLayout>,
        channel_id: ChannelId,
        clan_id: ClanId,
        is_direct: bool,
        locale: SharedString,
        cx: &mut Context<Self>,
    ) -> Self {
        let subs = [
            cx.observe(&MessageSearchStore::global(cx), |this, store, cx| {
                let fp = store
                    .read(cx)
                    .state_ref(this.channel_id)
                    .map(|state| (state.generation, state.revision, state.current_page));
                if fp == this.observed_store_fp {
                    return;
                }
                this.observed_store_fp = fp;
                cx.notify();
            }),
        ];
        let members_sub = (!is_direct)
            .then(|| mezon_store::ClanMembersStore::try_global(cx))
            .flatten()
            .map(|store| {
                cx.subscribe(
                    &store,
                    |this, _, event: &mezon_store::ClanMembersEvent, cx| {
                        if event.clan_id() == this.clan_id {
                            cx.notify();
                        }
                    },
                )
            });
        let _decor_subs = subscribe_user_decor(cx, |this, matches| {
            search_rows_contain_user(&this.cached_rows, matches)
        });
        Self {
            focus_handle: cx.focus_handle(),
            layout,
            channel_id,
            clan_id,
            is_direct,
            locale,
            list_state: ListState::new(0, ListAlignment::Top, px(SEARCH_LIST_OVERDRAW))
                .measure_all(),
            last_results_page: 0,
            cached_rows: Rc::new(Vec::new()),
            cached_highlights: Rc::new(Vec::new()),
            rows_cache_fp: None,
            observed_store_fp: None,
            avatar_image_cache: cx.new(|cx| {
                LruImageCache::avatar_thumbnail(
                    "message-search-avatars",
                    crate::image_cache::AVATAR_IMAGE_CACHE_CAPACITY,
                    crate::image_cache::AVATAR_IMAGE_CACHE_BYTES,
                    crate::image_cache::AVATAR_ENTRY_MAX_BYTES,
                    cx,
                )
            }),
            attachment_image_cache: cx.new(|cx| {
                LruImageCache::message(
                    "message-search-attachments",
                    MESSAGE_IMAGE_CACHE_CAPACITY,
                    MESSAGE_IMAGE_CACHE_BYTES,
                    MESSAGE_ENTRY_MAX_BYTES,
                    cx,
                )
            }),
            ogp_image_cache: crate::image_cache::ogp_aux_cache("message-search-ogp", cx),
            _subs: subs,
            _members_sub: members_sub,
            _cdn_access_sub: crate::chat::message::parts::observe_cdn_access(cx),
            _decor_subs,
        }
    }

    fn close_results(&self, cx: &mut App) {
        if let Some(layout) = self.layout.upgrade() {
            layout.update(cx, |layout, cx| layout.close_results_panel(cx));
        }
    }

    fn sync_results_list(&mut self, state: &mezon_store::ChannelSearchState) {
        if state.loaded_page != state.current_page {
            return;
        }

        let fp = (state.generation, state.revision, state.loaded_page);
        if self.rows_cache_fp == Some(fp) {
            return;
        }

        let page_changed = self.last_results_page != state.loaded_page;
        let generation_changed = self
            .rows_cache_fp
            .is_none_or(|(generation, _, _)| generation != state.generation);
        let prev_row_count = self.cached_rows.len();

        self.rows_cache_fp = Some(fp);
        self.cached_rows = Rc::new(build_search_list_rows(&state.results));
        self.cached_highlights = Rc::new(search_content_highlight_terms(&state.query));

        let row_count_changed = self.cached_rows.len() != prev_row_count;
        if page_changed || row_count_changed || generation_changed {
            self.list_state.reset(self.cached_rows.len());
            self.list_state.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            self.last_results_page = state.loaded_page;
        }
    }

    fn go_to_page(&self, page: i32, cx: &mut App) {
        MessageSearchStore::global(cx).update(cx, |store, cx| {
            store.set_page(self.channel_id, self.clan_id, self.is_direct, page, cx);
        });
    }

    fn jump_to_hit(&self, hit: &SearchHit, cx: &mut App) {
        if !hit.can_jump {
            return;
        }
        let route = jump_route_for_hit(hit);
        navigate(cx, route);
        MessagesStore::global(cx).update(cx, |store, cx| {
            store.request_jump(hit.channel_id, hit.message_id, cx);
        });
    }
}

impl Render for MessageSearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ogp_image_cache
            .update(cx, |cache, cx| cache.sweep_once_per_frame(window, cx));
        self.avatar_image_cache
            .update(cx, |cache, cx| cache.sweep_once_per_frame(window, cx));
        self.attachment_image_cache
            .update(cx, |cache, cx| cache.sweep_once_per_frame(window, cx));
        let theme = cx.theme().clone();
        let locale = self.locale.clone();
        let channel_id = self.channel_id;
        let show_channel_label = !self.is_direct;
        let is_direct = self.is_direct;
        let clan_id = self.clan_id;
        let state = MessageSearchStore::global(cx).read(cx).state(channel_id);
        let entity = cx.weak_entity();
        let page_count = search_page_count(state.total);

        let page_mismatch = state.loaded_page != state.current_page;
        let show_searching_header = state.is_searching || page_mismatch;
        let show_loading_body = page_mismatch || (state.is_searching && state.results.is_empty());
        let show_empty_page = !show_loading_body
            && !state.has_error
            && !page_mismatch
            && state.results.is_empty()
            && state.total > 0;

        let header_label: SharedString = if show_searching_header {
            mezon_i18n::t(&locale, "searchMessageChannel.searching").into()
        } else if state.has_error {
            mezon_i18n::t(&locale, "searchMessageChannel.searchFailed").into()
        } else if state.total < 1 {
            mezon_i18n::t(&locale, "searchMessageChannel.noResults").into()
        } else {
            mezon_i18n::t(&locale, "searchMessageChannel.resultsCount")
                .replace("{{count}}", &state.total.to_string())
                .into()
        };

        let body: gpui::AnyElement = if show_loading_body {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.bg_secondary)
                .child(
                    Spinner::new()
                        .with_size(Size::Large)
                        .color(theme.tokens.text_theme_primary.into()),
                )
                .into_any_element()
        } else if state.has_error {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .px_6()
                .gap_2()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.tokens.text_theme_primary)
                        .child(mezon_i18n::t(&locale, "searchMessageChannel.searchFailed")),
                )
                .into_any_element()
        } else if state.results.is_empty() && state.total < 1 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            img("icons/empty-search.svg")
                                .w(px(160.))
                                .h(px(160.))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .mt(px(40.))
                                .w(px(280.))
                                .text_center()
                                .text_size(px(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.tokens.text_theme_primary)
                                .child(mezon_i18n::t(
                                    &locale,
                                    "searchMessageChannel.emptySearch.title",
                                )),
                        ),
                )
                .into_any_element()
        } else if show_empty_page {
            let current_page = state.current_page;
            let panel = cx.weak_entity();
            let pagination = (page_count > 1)
                .then(|| render_search_pagination(&theme, current_page, page_count, panel));
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(theme.tokens.text_theme_primary)
                                .child(mezon_i18n::t(&locale, "searchMessageChannel.emptyPage")),
                        ),
                )
                .children(pagination)
                .into_any_element()
        } else {
            self.sync_results_list(&state);
            let current_page = state.current_page;
            let panel = cx.weak_entity();
            let now = Local::now();
            let highlight_terms = self.cached_highlights.clone();
            let avatar_cache = self.avatar_image_cache.clone();
            let attachment_cache = self.attachment_image_cache.clone();
            let ogp_cache = self.ogp_image_cache.clone();
            let pagination = (page_count > 1)
                .then(|| render_search_pagination(&theme, current_page, page_count, panel));
            let list_state = self.list_state.clone();
            let flat_rows = self.cached_rows.clone();
            let theme_for_list = theme.clone();
            let locale_for_list = locale.clone();
            let entity_for_list = entity.clone();
            let row_count = flat_rows.len();
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            list(list_state.clone(), move |ix, _window, cx| {
                                let Some(row) = flat_rows.get(ix) else {
                                    return div().into_any_element();
                                };
                                div()
                                    .w_full()
                                    .px_4()
                                    .pt(if ix == 0 { px(16.) } else { px(0.) })
                                    .pb(if ix + 1 == row_count { px(8.) } else { px(0.) })
                                    .child(render_search_row(
                                        &theme_for_list,
                                        &row.hit,
                                        show_channel_label,
                                        row.channel_label.as_ref(),
                                        &locale_for_list,
                                        entity_for_list.clone(),
                                        row.show_group_header,
                                        now,
                                        &highlight_terms,
                                        clan_id,
                                        is_direct,
                                        avatar_cache.clone(),
                                        attachment_cache.clone(),
                                        ogp_cache.clone(),
                                        cx,
                                    ))
                                    .into_any_element()
                            })
                            .size_full(),
                        )
                        .custom_scrollbars(
                            Scrollbars::always_visible(ScrollAxes::Vertical)
                                .tracked_scroll_handle(&list_state),
                            window,
                            cx,
                        ),
                )
                .children(pagination)
                .into_any_element()
        };

        div()
            .flex()
            .flex_row()
            .h_full()
            .flex_shrink_0()
            .child(div().w(px(1.)).h_full().bg(theme.tokens.border_primary))
            .child(
                div()
                    .track_focus(&self.focus_handle)
                    .key_context(KEY_CONTEXT)
                    .image_cache(self.avatar_image_cache.clone())
                    .on_action(cx.listener(|this, _: &::menu::Cancel, _, cx| {
                        this.close_results(cx);
                    }))
                    .flex()
                    .flex_col()
                    .w(px(MESSAGE_SEARCH_PANEL_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .bg(theme.bg_secondary)
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .h(px(56.))
                            .px_4()
                            .border_b_1()
                            .border_color(theme.tokens.border_primary)
                            .bg(theme.bg_secondary)
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.tokens.text_theme_primary)
                                    .child(header_label),
                            ),
                    )
                    .child(body),
            )
    }
}

fn render_search_pagination(
    theme: &Theme,
    current_page: i32,
    page_count: i32,
    panel: WeakEntity<MessageSearchPanel>,
) -> gpui::AnyElement {
    let pages = search_page_numbers(current_page, page_count);
    let prev_disabled = current_page <= 1;
    let next_disabled = current_page >= page_count;

    div()
        .flex_shrink_0()
        .mt_4()
        .w_full()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap_2()
        .py_2()
        .child(render_pagination_nav_button(theme, true, prev_disabled, {
            let panel = panel.clone();
            let page = current_page - 1;
            move |_, _, cx| {
                if let Some(panel) = panel.upgrade() {
                    panel.update(cx, |panel, cx| panel.go_to_page(page, cx));
                }
            }
        }))
        .children(pages.into_iter().map(|token| {
            let panel = panel.clone();
            match token {
                SearchPageToken::Ellipsis => div()
                    .px_2()
                    .text_size(px(14.))
                    .text_color(theme.text_muted)
                    .child("...")
                    .into_any_element(),
                SearchPageToken::Page(page) => {
                    let active = page == current_page;
                    render_pagination_page_button(theme, page, active, move |_, _, cx| {
                        if let Some(panel) = panel.upgrade() {
                            panel.update(cx, |panel, cx| panel.go_to_page(page, cx));
                        }
                    })
                }
            }
        }))
        .child(render_pagination_nav_button(theme, false, next_disabled, {
            let panel = panel.clone();
            let page = current_page + 1;
            move |_, _, cx| {
                if let Some(panel) = panel.upgrade() {
                    panel.update(cx, |panel, cx| panel.go_to_page(page, cx));
                }
            }
        }))
        .into_any_element()
}

fn render_pagination_nav_button(
    theme: &Theme,
    previous: bool,
    disabled: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let icon_color = if disabled {
        theme.text_muted
    } else {
        theme.tokens.text_theme_primary
    };
    let mut icon = Icon::new(IconName::ChevronRight)
        .size(px(20.))
        .text_color(icon_color);
    if previous {
        icon = icon.with_transformation(Transformation::rotate(radians(std::f32::consts::PI)));
    }
    div()
        .flex_shrink_0()
        .w(px(40.))
        .h(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(theme.tokens.border_primary)
        .when(disabled, |el| {
            el.bg(theme.tokens.bg_tertiary)
                .opacity(50.)
                .cursor_default()
        })
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
                .on_mouse_down(MouseButton::Left, on_click)
        })
        .child(icon)
        .into_any_element()
}

fn render_pagination_page_button(
    theme: &Theme,
    page: i32,
    active: bool,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .min_w(px(40.))
        .h(px(32.))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(theme.tokens.border_primary)
        .when(active, |el| {
            el.bg(theme.tokens.bg_active_button)
                .text_color(theme.tokens.color_text_active_button)
        })
        .when(!active, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
                .on_mouse_down(MouseButton::Left, on_click)
        })
        .text_size(px(14.))
        .text_color(theme.tokens.text_theme_primary)
        .child(page.to_string())
        .into_any_element()
}

fn build_search_list_rows(hits: &[SearchHit]) -> Vec<SearchListRow> {
    let groups = group_hits_by_channel(hits);
    let flat: Vec<(Option<SharedString>, SearchHit)> = groups
        .into_iter()
        .flat_map(|(label, group_hits)| {
            group_hits
                .into_iter()
                .map(move |hit| (label.clone(), hit))
                .collect::<Vec<_>>()
        })
        .collect();
    flat.iter()
        .enumerate()
        .map(|(ix, (channel_label, hit))| {
            let show_group_header = ix == 0
                || flat
                    .get(ix.wrapping_sub(1))
                    .map(|(l, h)| {
                        l.as_ref().map(|s| s.as_ref()) != channel_label.as_ref().map(|s| s.as_ref())
                            || h.channel_id != hit.channel_id
                    })
                    .unwrap_or(true);
            SearchListRow {
                channel_label: channel_label.clone(),
                show_group_header,
                hit: hit.clone(),
            }
        })
        .collect()
}

fn group_hits_by_channel(hits: &[SearchHit]) -> Vec<(Option<SharedString>, Vec<SearchHit>)> {
    let mut order: Vec<ChannelId> = Vec::new();
    let mut map: BTreeMap<ChannelId, (Option<SharedString>, Vec<SearchHit>)> = BTreeMap::new();
    for hit in hits {
        if !order.contains(&hit.channel_id) {
            order.push(hit.channel_id);
        }
        let entry = map
            .entry(hit.channel_id)
            .or_insert_with(|| (None, Vec::new()));
        if entry.0.is_none() && !hit.channel_label.is_empty() {
            entry.0 = Some(hit.channel_label.clone());
        }
        entry.1.push(hit.clone());
    }
    order.into_iter().filter_map(|id| map.remove(&id)).collect()
}

fn search_rows_contain_user(rows: &[SearchListRow], matches: impl Fn(UserId) -> bool) -> bool {
    rows.iter()
        .any(|row| row.hit.sender_id.is_some_and(&matches))
}

fn render_search_row(
    theme: &Theme,
    hit: &SearchHit,
    show_channel_label: bool,
    channel_label: Option<&SharedString>,
    locale: &SharedString,
    entity: WeakEntity<MessageSearchPanel>,
    show_group_header: bool,
    now: chrono::DateTime<Local>,
    highlight_terms: &[String],
    clan_id: ClanId,
    is_direct: bool,
    avatar_image_cache: Entity<LruImageCache>,
    attachment_image_cache: Entity<LruImageCache>,
    ogp_image_cache: Entity<LruImageCache>,
    cx: &App,
) -> gpui::AnyElement {
    let hit_for_jump = hit.clone();
    let entity_for_jump = entity.clone();
    let jump_label = mezon_i18n::t(locale, "searchMessageChannel.jump");
    let jump_button = hit.can_jump.then(|| {
        div()
            .absolute()
            .top(px(10.))
            .right_3()
            .opacity(0.)
            .group_hover("message-search-hit", |s| s.opacity(100.))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded(px(6.))
                    .bg(theme.surfaces.secondary)
                    .text_size(px(10.))
                    .text_color(theme.tokens.text_theme_primary)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        if let Some(panel) = entity_for_jump.upgrade() {
                            panel.update(cx, |panel, cx| {
                                panel.jump_to_hit(&hit_for_jump, cx);
                            });
                        }
                    })
                    .child(jump_label),
            )
    });
    let head_right_padding = if hit.can_jump { px(56.) } else { px(0.) };
    let time_label = format_message_time(&hit.time_hhmm, hit.local_date, locale, now);
    let has_text = !hit.content_preview.is_empty()
        || hit
            .rich_layout
            .as_ref()
            .is_some_and(|layout| !layout.text.is_empty())
        || hit
            .spans
            .iter()
            .any(|span| !matches!(span, MessageSpan::CodeBlock { .. }));
    let sender_color = resolve_search_sender_color(hit, is_direct, cx);
    let resolved_channel_label = resolve_search_channel_label(hit, channel_label, cx);
    let (sender_name, avatar_proxied) = resolve_search_sender_identity(hit, clan_id, is_direct, cx);
    let decor = hit
        .sender_id
        .map(|id| resolve_user_decor(id, cx))
        .unwrap_or_default();
    let pro_badge = hit.sender_id.and_then(|_| {
        name_pro_badge(
            ("search-hit-pro", hit.message_id.get() as usize),
            decor.pro,
            locale,
            cx,
        )
    });
    let leading_inner = if avatar_proxied.is_empty() {
        div()
            .size(px(40.))
            .rounded_full()
            .flex_shrink_0()
            .bg(theme.tokens.bg_active_member_channel)
            .into_any_element()
    } else {
        div()
            .image_cache(avatar_image_cache.clone())
            .child(
                img(avatar_proxied)
                    .size(px(40.))
                    .rounded_full()
                    .flex_shrink_0(),
            )
            .into_any_element()
    };
    let leading = decorate_avatar(leading_inner, px(40.), decor.frame, avatar_image_cache);

    let image_preview = hit.image_attachment.as_ref().and_then(|image| {
        if image.proxied_src.is_empty() {
            return None;
        }
        let (width, height) = if image.contain && image.unmeasured {
            attachment_image_cache
                .read(cx)
                .cached_bitmap_size(image.proxied_src.as_ref())
                .map(|(width, height)| {
                    mezon_store::sticker_search_display_dimensions(width, height)
                })
                .unwrap_or((image.display_width, image.display_height))
        } else {
            (image.display_width, image.display_height)
        };
        let width = width.clamp(1., 280.);
        let height = height.clamp(1., 200.);
        if mezon_store::hides_media(image.proxied_src.as_ref(), false, hit.channel_id.0) {
            return Some(
                div()
                    .mt_1()
                    .child(crate::chat::message::parts::render_private_media_tile(
                        theme, width, height,
                    ))
                    .into_any_element(),
            );
        }
        let fit = if image.contain {
            ObjectFit::Contain
        } else {
            ObjectFit::Cover
        };
        Some(
            div()
                .mt_1()
                .w(px(width))
                .h(px(height))
                .max_w_full()
                .flex_shrink_0()
                .overflow_hidden()
                .rounded_md()
                .image_cache(attachment_image_cache.clone())
                .child(img(image.proxied_src.clone()).size_full().object_fit(fit))
                .into_any_element(),
        )
    });
    let more_attachments =
        crate::chat::message::parts::more_attachments_label(hit.hidden_attachment_count, locale)
            .map(|label| {
                div()
                    .text_xs()
                    .text_color(theme.tokens.text_secondary)
                    .child(label)
            });
    let ogp = resolve_search_hit_ogp(hit, cx);
    let poll_card = hit.poll.as_deref().map(|poll| {
        let voted = MessagesStore::try_global(cx)
            .and_then(|store| {
                store
                    .read(cx)
                    .poll_my_vote(hit.message_id)
                    .map(<[i32]>::to_vec)
            })
            .unwrap_or_default();
        render_poll_card_readonly(
            poll,
            &voted,
            theme,
            locale,
            now.timestamp(),
            &attachment_image_cache,
        )
    });

    let group_header =
        (show_channel_label && show_group_header && resolved_channel_label.is_some()).then(|| {
            div()
                .mb_2()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.tokens.text_theme_primary)
                .truncate()
                .child(format!("# {}", resolved_channel_label.unwrap()))
        });

    div()
        .id(format!("message-search-hit-{}", hit.message_id.get()))
        .w_full()
        .mb_2()
        .children(group_header)
        .child(
            div()
                .relative()
                .group("message-search-hit")
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .px(px(5.))
                .pb_3()
                .rounded_md()
                .bg(theme.tokens.bg_active_member_channel)
                .children(jump_button)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .pt_2()
                        .px_2()
                        .child(leading)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().w_full().min_w_0().pr(head_right_padding).child(
                                    render_message_head(
                                        theme,
                                        &sender_name,
                                        &time_label,
                                        sender_color,
                                        pro_badge,
                                    ),
                                ))
                                .when(has_text, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_size(px(14.))
                                            .text_color(theme.tokens.text_theme_message)
                                            .child(render_search_message_content(
                                                hit,
                                                highlight_terms,
                                                theme,
                                                locale,
                                                cx,
                                            )),
                                    )
                                })
                                .children(poll_card)
                                .children(ogp.as_ref().and_then(|ogp| {
                                    let preview = render_ogp_preview(
                                        ogp,
                                        hit.message_id,
                                        theme,
                                        ogp_image_cache.clone(),
                                    )?;
                                    Some(
                                        div()
                                            .w_full()
                                            .image_cache(attachment_image_cache.clone())
                                            .child(preview)
                                            .into_any_element(),
                                    )
                                }))
                                .children(image_preview)
                                .children(hit.files.iter().enumerate().map(|(index, file)| {
                                    render_search_file_box(
                                        hit.message_id,
                                        index,
                                        file,
                                        theme,
                                        locale,
                                    )
                                }))
                                .children(more_attachments),
                        ),
                ),
        )
        .into_any_element()
}

fn render_search_file_box(
    message_id: MessageId,
    index: usize,
    file: &SearchHitFile,
    theme: &Theme,
    locale: &SharedString,
) -> gpui::AnyElement {
    let filename = if file.filename.is_empty() {
        SharedString::new_static("Attachment")
    } else {
        file.filename.clone()
    };
    let clickable = !file.pending && !file.failed && !file.url.is_empty();
    let status_label = if file.failed {
        Some(SharedString::from(mezon_i18n::t(
            locale,
            "message.failAttachment",
        )))
    } else if file.pending {
        Some(SharedString::from(mezon_i18n::t(
            locale,
            "message.attachment.uploading",
        )))
    } else {
        None
    };
    let leading = if file.pending {
        Spinner::new()
            .with_size(Size::Small)
            .color(theme.tokens.text_theme_primary.into())
            .into_any_element()
    } else if file.failed {
        Icon::new(IconName::File)
            .size(px(24.))
            .text_color(theme.tokens.text_theme_primary)
            .into_any_element()
    } else {
        Icon::new(crate::chat::message::parts::file_icon_for(
            file.filetype.as_ref(),
        ))
        .size(px(24.))
        .text_color(theme.tokens.text_theme_primary)
        .into_any_element()
    };
    let download_url = file.url.clone();
    let download_name = filename.clone();
    let file_id = (message_id.get() as usize)
        .wrapping_mul(31)
        .wrapping_add(index);

    div()
        .id(("search-hit-file", file_id))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .max_w_full()
        .min_w_0()
        .mt_1()
        .px_3()
        .py_2()
        .rounded_lg()
        .bg(theme.tokens.bg_item_theme_hover)
        .border_1()
        .border_color(theme.tokens.border_primary)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(28.))
                .h(px(32.))
                .child(leading),
        )
        .child(
            div()
                .id(("search-hit-file-body", file_id))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .when(clickable, |d| {
                    d.cursor_pointer().on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        crate::util::download::save_with_progress_toast(
                            download_url.clone(),
                            download_name.clone(),
                            cx,
                        );
                    })
                })
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.))
                        .text_color(if file.failed {
                            theme.danger_text
                        } else {
                            gpui::rgb(crate::chat::message::parts::FILE_NAME_COLOR)
                        })
                        .when(clickable, |d| d.hover(|s| s.underline()))
                        .child(filename),
                )
                .when_some(status_label, |d, label| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.tokens.text_theme_primary)
                            .child(label),
                    )
                })
                .when(
                    !file.pending && !file.failed && !file.size_label.is_empty(),
                    |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_row()
                                .text_size(px(12.))
                                .text_color(theme.tokens.text_theme_primary)
                                .child("size: ")
                                .child(file.size_label.clone()),
                        )
                    },
                ),
        )
        .into_any_element()
}

fn resolve_search_channel_label(
    hit: &SearchHit,
    channel_label: Option<&SharedString>,
    cx: &App,
) -> Option<String> {
    if let Some(label) = channel_label.filter(|label| !label.is_empty()) {
        return Some(label.to_string());
    }
    if !hit.channel_label.is_empty() {
        return Some(hit.channel_label.to_string());
    }
    ChannelList::try_global(cx).and_then(|channels| {
        channels
            .read(cx)
            .channel(hit.clan_id, hit.channel_id)
            .map(|channel| channel.name.clone())
            .filter(|name| !name.is_empty())
    })
}

fn resolve_search_sender_color(hit: &SearchHit, is_direct: bool, cx: &App) -> gpui::Hsla {
    let clan_id = (!is_direct && !mezon_store::is_dm_or_group_channel_type(hit.channel_type))
        .then_some(hit.clan_id)
        .filter(|id| id.is_real_clan());
    message_sender_color(clan_id, hit.sender_id, cx)
}

fn prefer_clan_search_identity<'a>(
    member_name: Option<&'a str>,
    member_avatar: Option<&'a str>,
    doc_name: &'a str,
    doc_avatar: &'a str,
) -> (&'a str, &'a str) {
    let name = member_name
        .filter(|name| !name.is_empty())
        .unwrap_or(doc_name);
    let avatar = member_avatar
        .filter(|avatar| !avatar.is_empty())
        .unwrap_or(doc_avatar);
    (name, avatar)
}

fn resolve_search_sender_identity(
    hit: &SearchHit,
    clan_id: ClanId,
    is_direct: bool,
    cx: &App,
) -> (SharedString, SharedString) {
    if is_direct
        || mezon_store::is_dm_or_group_channel_type(hit.channel_type)
        || !clan_id.is_real_clan()
    {
        return (hit.sender_name.clone(), hit.avatar_proxied.clone());
    }
    if hit
        .sender_id
        .is_some_and(|user_id| mezon_store::is_anonymous_user_id(user_id, cx))
    {
        return (hit.sender_name.clone(), hit.avatar_proxied.clone());
    }
    let member = hit.sender_id.and_then(|user_id| {
        mezon_store::ClanMembersStore::try_global(cx).and_then(|store| {
            store
                .read(cx)
                .member(clan_id, user_id)
                .map(|member| (member.name().to_string(), member.avatar().to_string()))
        })
    });
    let (name, avatar) = prefer_clan_search_identity(
        member.as_ref().map(|(name, _)| name.as_str()),
        member.as_ref().map(|(_, avatar)| avatar.as_str()),
        hit.sender_name.as_ref(),
        hit.avatar_url.as_ref(),
    );
    let sender_name = if name == hit.sender_name.as_ref() {
        hit.sender_name.clone()
    } else {
        SharedString::from(name.to_string())
    };
    let avatar_proxied = if avatar.is_empty() {
        SharedString::default()
    } else if avatar == hit.avatar_url.as_ref() {
        hit.avatar_proxied.clone()
    } else {
        SharedString::from(crate::util::imgproxy::avatar_url(cx, avatar))
    };
    (sender_name, avatar_proxied)
}

fn render_search_message_content(
    hit: &SearchHit,
    terms: &[String],
    theme: &Theme,
    locale: &str,
    cx: &App,
) -> gpui::AnyElement {
    let masked = mask_hidden_hashtags(&hit.spans, locale, cx);
    let spans: &[MessageSpan] = masked.as_deref().unwrap_or(&hit.spans);
    let masked_layout = masked.as_deref().and_then(build_rich_layout);
    if spans
        .iter()
        .any(|span| matches!(span, MessageSpan::Code(_) | MessageSpan::CodeBlock { .. }))
    {
        return render_search_spans(spans, hit.message_id, theme);
    }
    if let Some(layout) = masked_layout.as_ref().or(hit.rich_layout.as_ref())
        && !layout.text.is_empty()
    {
        return render_rich_search_content(layout, terms, theme);
    }
    if !hit.content_preview.is_empty() {
        return render_search_styled_plain(hit.content_preview.as_ref(), terms, theme);
    }
    div().into_any_element()
}

fn mask_hidden_hashtags(spans: &[MessageSpan], locale: &str, cx: &App) -> Option<Vec<MessageSpan>> {
    let hidden_label = |span: &MessageSpan| match span {
        MessageSpan::Hashtag {
            display,
            channel_id,
            meta,
        } => hidden_hashtag_label(display, channel_id.as_deref(), meta.as_deref(), locale, cx),
        _ => None,
    };
    if !spans.iter().any(|span| hidden_label(span).is_some()) {
        return None;
    }
    Some(
        spans
            .iter()
            .map(|span| match hidden_label(span) {
                Some(label) => MessageSpan::Hashtag {
                    display: label,
                    channel_id: None,
                    meta: None,
                },
                None => span.clone(),
            })
            .collect(),
    )
}

fn render_search_spans(
    spans: &[MessageSpan],
    message_id: MessageId,
    theme: &Theme,
) -> gpui::AnyElement {
    let link_color = theme.tokens.mention_color;
    let mention_bg = theme.tokens.mention_primary;
    let mention_color = theme.tokens.mention_color;
    let code_bg = theme.tokens.bg_markdown_code;
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(4.));
    let mut link_index = 0usize;
    let mut code_key = 0usize;
    for span in spans {
        match span {
            MessageSpan::Text(text) => {
                for child in search_text_segments(text) {
                    row = row.child(child);
                }
            }
            MessageSpan::Bold(text) => {
                row = row.child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .font_weight(FontWeight::BOLD)
                        .child(text.to_string()),
                );
            }
            MessageSpan::Styled { text, style } => {
                row = row.child(
                    div()
                        .max_w_full()
                        .min_w_0()
                        .when(style.bold, |d| d.font_weight(FontWeight::BOLD))
                        .when(style.italic, |d| d.italic())
                        .when(style.strike, |d| d.line_through())
                        .when(style.underline, |d| d.underline())
                        .child(text.to_string()),
                );
            }
            MessageSpan::Code(text) => {
                row = row.child(inline_code_chip(theme).child(text.to_string()));
            }
            MessageSpan::Link { text, url, .. } => {
                let resolved = if url.is_empty() {
                    text.to_string()
                } else {
                    url.clone()
                };
                row = row.child(search_link_element(
                    text.as_ref(),
                    &resolved,
                    link_color,
                    &mut link_index,
                ));
            }
            MessageSpan::Mention { display, .. } | MessageSpan::Hashtag { display, .. } => {
                row = row.child(
                    div()
                        .flex_none()
                        .px(px(2.))
                        .rounded_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .bg(mention_bg)
                        .text_color(mention_color)
                        .child(display.to_string()),
                );
            }
            MessageSpan::Emoji { name, .. } => {
                row = row.child(div().max_w_full().min_w_0().child(name.to_string()));
            }
            MessageSpan::CodeBlock {
                text,
                fenced_source,
                ..
            } => {
                let copy_id =
                    SharedString::from(format!("search-code-copy-{}-{code_key}", message_id.get()));
                code_key += 1;
                row = row.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .my_1()
                        .p_2()
                        .rounded_md()
                        .bg(code_bg)
                        .child(text.to_string())
                        .child(code_block_copy_overlay(
                            copy_id,
                            fenced_source.clone(),
                            theme,
                        )),
                );
            }
            MessageSpan::Canvas { title, .. } | MessageSpan::Heading { text: title, .. } => {
                row = row.child(div().max_w_full().min_w_0().child(title.to_string()));
            }
        }
    }
    row.into_any_element()
}

fn search_link_element(
    text: &str,
    url: &str,
    color: gpui::Rgba,
    link_index: &mut usize,
) -> gpui::AnyElement {
    let open_url = url.to_string();
    let tooltip_url = (text != url).then(|| SharedString::from(url.to_string()));
    let index = *link_index;
    *link_index += 1;
    let mut link = div()
        .id(("search-link", index))
        .flex_none()
        .cursor_pointer()
        .text_color(color)
        .when_some(tooltip_url, |link, tooltip_url| {
            link.tooltip(ui::Tooltip::text(tooltip_url))
        })
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            open_message_link(open_url.clone(), cx);
        });
    for segment in split_search_link_segments(text) {
        link = link.child(segment);
    }
    link.into_any_element()
}

fn split_search_link_segments(text: &str) -> Vec<String> {
    const MAX_SEGMENT_LEN: usize = 24;
    let mut parts = Vec::new();
    let mut buf = String::new();
    for ch in text.chars() {
        buf.push(ch);
        if matches!(
            ch,
            '/' | '-' | '_' | '.' | '?' | '&' | '#' | '=' | '@' | ':'
        ) || buf.chars().count() >= MAX_SEGMENT_LEN
        {
            parts.push(std::mem::take(&mut buf));
        }
    }
    if !buf.is_empty() {
        parts.push(buf);
    }
    if parts.is_empty() {
        parts.push(text.to_string());
    }
    parts
}

fn search_text_segments(text: &str) -> Vec<gpui::AnyElement> {
    let mut out = Vec::new();
    let mut first_line = true;
    for line in text.split('\n') {
        if !first_line {
            out.push(div().w_full().h_0().into_any_element());
        }
        first_line = false;
        for word in line.split_whitespace() {
            out.push(div().child(word.to_string()).into_any_element());
        }
    }
    out
}

fn render_rich_search_content(
    layout: &RichLayout,
    terms: &[String],
    theme: &Theme,
) -> gpui::AnyElement {
    let palette = RichRunPalette::from_theme(theme);
    let search_bg: Hsla = theme.tokens.bg_item_theme_hover.into();
    let body_color: Hsla = theme.tokens.text_theme_message.into();
    let body_style = HighlightStyle {
        color: Some(body_color),
        ..Default::default()
    };
    let text = layout.text.clone();
    let mut tokens = Vec::new();

    for range in search_highlight_ranges(text.as_ref(), terms) {
        tokens.push((
            range,
            HighlightStyle {
                background_color: Some(search_bg),
                color: Some(body_color),
                ..Default::default()
            },
            SearchHighlightKind::QueryMatch,
        ));
    }

    for run in layout.runs.iter() {
        tokens.push((
            run.range.clone(),
            rich_run_highlight_with_link_underline(run.kind, &palette),
            SearchHighlightKind::Rich(run.kind),
        ));
    }

    let occupied: Vec<(Range<usize>, HighlightStyle)> = tokens
        .iter()
        .filter(|(_, _, kind)| *kind != SearchHighlightKind::QueryMatch)
        .map(|(r, s, _)| (r.clone(), *s))
        .collect();
    tokens.extend(
        search_auto_link_highlights(theme, text.as_ref(), &occupied)
            .into_iter()
            .map(|(range, style)| (range, style, SearchHighlightKind::Link)),
    );

    let links = search_content_links(text.as_ref(), &tokens, Some(layout));
    let highlights = search_merge_content_highlights(text.as_ref(), tokens, body_style);

    div()
        .w_full()
        .min_w_0()
        .child(interactive_link_text(
            "search-body",
            text,
            highlights,
            links,
        ))
        .into_any_element()
}

fn render_search_styled_plain(text: &str, terms: &[String], theme: &Theme) -> gpui::AnyElement {
    let search_bg: Hsla = theme.tokens.bg_item_theme_hover.into();
    let body_color: Hsla = theme.tokens.text_theme_message.into();
    let body_style = HighlightStyle {
        color: Some(body_color),
        ..Default::default()
    };
    let mut tokens = Vec::new();
    for range in search_highlight_ranges(text, terms) {
        tokens.push((
            range,
            HighlightStyle {
                background_color: Some(search_bg),
                color: Some(body_color),
                ..Default::default()
            },
            SearchHighlightKind::QueryMatch,
        ));
    }
    let occupied: Vec<(Range<usize>, HighlightStyle)> = tokens
        .iter()
        .filter(|(_, _, kind)| *kind != SearchHighlightKind::QueryMatch)
        .map(|(r, s, _)| (r.clone(), *s))
        .collect();
    tokens.extend(
        search_auto_link_highlights(theme, text, &occupied)
            .into_iter()
            .map(|(range, style)| (range, style, SearchHighlightKind::Link)),
    );
    let links = search_content_links(text, &tokens, None);
    let highlights = search_merge_content_highlights(text, tokens, body_style);
    div()
        .w_full()
        .min_w_0()
        .child(interactive_link_text(
            "search-body",
            text.to_string(),
            if highlights.is_empty() {
                vec![(0..text.len(), body_style)]
            } else {
                highlights
            },
            links,
        ))
        .into_any_element()
}

fn search_content_links(
    text: &str,
    tokens: &[(Range<usize>, HighlightStyle, SearchHighlightKind)],
    layout: Option<&RichLayout>,
) -> Vec<(Range<usize>, String)> {
    let mut links: Vec<_> = tokens
        .iter()
        .filter_map(|(range, _, kind)| {
            if *kind != SearchHighlightKind::Link {
                return None;
            }
            text.get(range.clone())
                .map(|url| (range.clone(), url.to_string()))
        })
        .collect();
    if let Some(layout) = layout {
        links.extend(layout.runs.iter().filter_map(|run| {
            search_char_boundary_range(text, run.range.clone())?;
            match &run.click {
                Some(RichClick::Link(url)) if !url.is_empty() => {
                    Some((run.range.clone(), url.to_string()))
                }
                _ => None,
            }
        }));
    }
    links
}

fn search_link_highlight_style(theme: &Theme) -> HighlightStyle {
    let link_color: Hsla = theme.tokens.mention_color.into();
    HighlightStyle {
        color: Some(link_color),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(link_color),
            wavy: false,
        }),
        ..Default::default()
    }
}

fn search_ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn search_next_char_index(text: &str, index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    let Some(ch) = text[index..].chars().next() else {
        return text.len();
    };
    index + ch.len_utf8()
}

fn search_char_boundary_range(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    if range.start >= range.end || range.end > text.len() {
        return None;
    }
    if !text.is_char_boundary(range.start) || !text.is_char_boundary(range.end) {
        return None;
    }
    Some(range)
}

fn search_auto_link_highlights(
    theme: &Theme,
    text: &str,
    occupied: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while index < text.len() {
        if !text.is_char_boundary(index) {
            index = search_next_char_index(text, index);
            continue;
        }
        let rest = &text[index..];
        let scheme_len = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            index = search_next_char_index(text, index);
            continue;
        };
        let start = index;
        let mut end = index + scheme_len;
        while end < text.len() {
            if !text.is_char_boundary(end) {
                break;
            }
            let Some(ch) = text[end..].chars().next() else {
                break;
            };
            if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '(' | '[') {
                break;
            }
            if matches!(ch, ')' | ']') {
                break;
            }
            end += ch.len_utf8();
        }
        while end > start + scheme_len {
            if !text.is_char_boundary(end) {
                break;
            }
            let Some(ch) = text[..end].chars().last() else {
                break;
            };
            if matches!(ch, '.' | ',' | ';' | '!' | '?' | ')' | ']') {
                end -= ch.len_utf8();
            } else {
                break;
            }
        }
        let range = start..end;
        if end > start + scheme_len
            && search_char_boundary_range(text, range.clone()).is_some()
            && !occupied
                .iter()
                .any(|(occupied_range, _)| search_ranges_overlap(occupied_range, &range))
            && !out
                .iter()
                .any(|(existing, _)| search_ranges_overlap(existing, &range))
        {
            out.push((range, search_link_highlight_style(theme)));
            index = end;
        } else {
            index = search_next_char_index(text, index);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchHighlightKind {
    QueryMatch,
    Rich(RichRunKind),
    Link,
}

fn search_merge_content_highlights(
    text: &str,
    tokens: Vec<(Range<usize>, HighlightStyle, SearchHighlightKind)>,
    body_style: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let text_len = text.len();
    let mut styled = Vec::new();
    let mut links = Vec::new();
    let mut queries = Vec::new();
    for (range, style, kind) in tokens {
        if range.start >= range.end || range.end > text_len {
            continue;
        }
        if !text.is_char_boundary(range.start) || !text.is_char_boundary(range.end) {
            continue;
        }
        match kind {
            SearchHighlightKind::Link => links.push((range, style)),
            SearchHighlightKind::QueryMatch => queries.push((
                range,
                HighlightStyle {
                    background_color: style.background_color,
                    ..Default::default()
                },
            )),
            SearchHighlightKind::Rich(RichRunKind::Link) => links.push((range, style)),
            SearchHighlightKind::Rich(_) => styled.push((range, style)),
        }
    }
    styled.sort_by_key(|(range, _)| range.start);
    links.sort_by_key(|(range, _)| range.start);
    let mut picked = styled;
    for (link_range, link_style) in links {
        if !picked
            .iter()
            .any(|(range, _)| search_ranges_overlap(range, &link_range))
        {
            picked.push((link_range, link_style));
        }
    }
    picked.sort_by_key(|(range, _)| range.start);
    let mut highlights = Vec::with_capacity(picked.len() * 2 + 1);
    let mut cursor = 0usize;
    for (range, style) in picked {
        if range.start < cursor {
            continue;
        }
        if cursor < range.start {
            highlights.push((cursor..range.start, body_style));
        }
        highlights.push((range.clone(), style));
        cursor = range.end;
    }
    if cursor < text_len {
        highlights.push((cursor..text_len, body_style));
    }
    gpui::combine_highlights(highlights, queries).collect()
}

fn search_fold_char(ch: char) -> impl Iterator<Item = char> {
    ch.to_lowercase()
        .map(|lower| if lower == 'ς' { 'σ' } else { lower })
}

fn search_highlight_ranges(text: &str, terms: &[String]) -> Vec<Range<usize>> {
    if terms.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let mut lower = String::with_capacity(text.len());
    let mut aligned = true;
    for ch in text.chars() {
        let before = lower.len();
        let mut count = 0;
        for folded in search_fold_char(ch) {
            lower.push(folded);
            count += 1;
        }
        aligned &= count == 1 && lower.len() - before == ch.len_utf8();
    }
    let origin: Option<Vec<Range<usize>>> = (!aligned).then(|| {
        let mut origin = Vec::with_capacity(lower.len());
        for (index, ch) in text.char_indices() {
            let char_range = index..index + ch.len_utf8();
            for folded in search_fold_char(ch) {
                origin.extend(std::iter::repeat_n(char_range.clone(), folded.len_utf8()));
            }
        }
        origin
    });
    let mut ranges = Vec::new();
    for term in terms {
        if term.chars().count() < 2 {
            continue;
        }
        let needle: String = term.chars().flat_map(search_fold_char).collect();
        let mut start = 0;
        while let Some(rel) = lower[start..].find(&needle) {
            let begin = start + rel;
            let end = begin + needle.len();
            ranges.push(match &origin {
                Some(origin) => origin[begin].start..origin[end - 1].end,
                None => begin..end,
            });
            start = end;
        }
    }
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|range| range.start);
    let mut merged = Vec::with_capacity(ranges.len());
    merged.push(ranges[0].clone());
    for range in ranges.into_iter().skip(1) {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
    }
    merged
}

pub fn render_header_search_bar(
    theme: &Theme,
    locale: &str,
    search_input: Option<&Entity<InputState>>,
    expanded: bool,
    show_options: bool,
    layout: WeakEntity<ChatLayout>,
    cx: &mut App,
) -> gpui::AnyElement {
    let placeholder = mezon_i18n::t(locale, "searchMessageChannel.searchPlaceholder");
    let query = search_input
        .map(|input| input.read(cx).value().to_string())
        .unwrap_or_default();
    let has_query = !query.is_empty();
    let width = if expanded {
        SEARCH_BAR_WIDTH_EXPANDED
    } else {
        SEARCH_BAR_WIDTH_COLLAPSED
    };
    let layout_for_click = layout.clone();
    let layout_for_option = layout.clone();
    let layout_for_close = layout.clone();
    let layout_for_dismiss = layout.clone();
    let search_input_for_close = search_input.cloned();
    let (selected_index, suggestions) = layout
        .upgrade()
        .map(|layout| {
            let layout = layout.read(cx);
            (
                layout.search_dropdown_index(),
                layout.search_suggestion_items(),
            )
        })
        .unwrap_or_default();

    let options_dropdown = show_options.then(|| {
        render_search_options(
            theme,
            locale,
            &query,
            suggestions,
            layout_for_option,
            selected_index,
            cx,
        )
    });

    let input_or_placeholder: gpui::AnyElement = if expanded {
        if let Some(search_input) = search_input {
            Input::new(search_input)
                .w_full()
                .text_size(px(14.))
                .text_color(theme.tokens.text_theme_primary)
                .into_any_element()
        } else {
            div()
                .w_full()
                .text_size(px(14.))
                .text_color(theme.tokens.text_theme_primary)
                .child(placeholder)
                .into_any_element()
        }
    } else {
        div()
            .w_full()
            .text_size(px(14.))
            .text_color(theme.tokens.text_theme_primary)
            .child(placeholder)
            .into_any_element()
    };

    div()
        .relative()
        .children(crate::tour::probe(
            crate::tour::TourAnchor::ChannelHeaderSearch,
        ))
        .flex_shrink_0()
        .when(expanded, |el| {
            el.on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
                if let Some(layout) = layout_for_dismiss.upgrade() {
                    layout.update(cx, |layout, cx| {
                        layout.dismiss_message_search_options(window, cx);
                    });
                }
            })
        })
        .when(expanded && show_options, |el| {
            el.key_context(SEARCH_DROPDOWN_KEY_CONTEXT)
        })
        .child(
            div()
                .relative()
                .w(px(width))
                .h(px(32.))
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .rounded_lg()
                .border_1()
                .border_color(theme.tokens.border_primary)
                .bg(theme.surfaces.surface)
                .px_2()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    if let Some(layout) = layout_for_click.upgrade() {
                        layout.update(cx, |layout, cx| layout.expand_message_search(window, cx));
                    }
                })
                .child(div().flex_1().min_w_0().child(input_or_placeholder))
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(24.))
                        .h(px(24.))
                        .when(!has_query, |el| {
                            el.child(
                                Icon::new(IconName::Search)
                                    .size(px(16.))
                                    .mt(px(1.))
                                    .text_color(theme.tokens.text_theme_primary),
                            )
                        })
                        .when(has_query, |el| {
                            el.cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                    if let Some(search_input_for_close) =
                                        search_input_for_close.clone()
                                    {
                                        search_input_for_close.update(cx, |input, cx| {
                                            input.set_value("", window, cx);
                                        });
                                    }
                                    if let Some(layout) = layout_for_close.upgrade() {
                                        layout.update(cx, |layout, cx| {
                                            layout.on_search_input_cleared(window, cx);
                                        });
                                    }
                                })
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(px(16.))
                                        .text_color(theme.tokens.text_theme_primary),
                                )
                        }),
                ),
        )
        .children(options_dropdown.map(|menu| {
            deferred(
                div()
                    .absolute()
                    .left_0()
                    .top(px(40.))
                    .w(px(SEARCH_OPTIONS_WIDTH))
                    .occlude()
                    .child(menu),
            )
        }))
        .into_any_element()
}

fn render_search_options(
    theme: &Theme,
    locale: &str,
    query: &str,
    suggestions: Rc<Vec<SearchDropdownItem>>,
    layout: WeakEntity<ChatLayout>,
    selected_index: Option<usize>,
    cx: &App,
) -> gpui::AnyElement {
    let mode = search_dropdown_mode(query);
    let has_query = !query.trim().is_empty();
    let search_for_label = mezon_i18n::t(locale, "searchMessageChannel.searchFor");
    let enter_label = mezon_i18n::t(locale, "searchMessageChannel.enter");
    let needle = autocomplete_needle(query);
    let mut item_index = 0usize;

    let search_for_row = has_query.then(|| {
        div()
            .flex_shrink_0()
            .p_3()
            .border_b_1()
            .border_color(theme.tokens.border_primary)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .mr_1()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.tokens.text_theme_primary)
                                    .child(search_for_label.to_uppercase()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .mr(px(10.))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.interactive_active)
                                    .truncate()
                                    .child(query.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .h(px(20.))
                            .w(px(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .bg(theme.tokens.border_divider)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.tokens.text_theme_primary)
                            .child(enter_label),
                    ),
            )
    });

    let mut sections: Vec<gpui::AnyElement> = Vec::new();

    match mode {
        SearchDropdownMode::Options => {
            sections.push(render_default_search_options(
                theme,
                locale,
                layout.clone(),
                selected_index,
                &mut item_index,
            ));
        }
        SearchDropdownMode::FromUser
        | SearchDropdownMode::PlainMembers
        | SearchDropdownMode::Mentions => {
            let (group_key, prefix_key) = if mode == SearchDropdownMode::Mentions {
                (
                    "searchMessageChannel.mentionsUser",
                    "searchMessageChannel.prefixes.mentions",
                )
            } else {
                (
                    "searchMessageChannel.fromUser",
                    "searchMessageChannel.prefixes.from",
                )
            };
            let highlight = (mode != SearchDropdownMode::PlainMembers).then(|| needle.clone());
            if !suggestions.is_empty() {
                sections.push(render_member_suggestions(
                    theme,
                    locale,
                    group_key,
                    prefix_key,
                    suggestions,
                    highlight,
                    layout.clone(),
                    selected_index,
                    cx,
                ));
            }
        }
        SearchDropdownMode::Has => {
            sections.push(render_has_suggestions(
                theme,
                locale,
                &needle,
                layout.clone(),
                selected_index,
                &mut item_index,
            ));
        }
        SearchDropdownMode::Hidden => {}
    }

    render_search_options_frame(theme, has_query, search_for_row, sections)
}

fn render_search_options_frame(
    theme: &Theme,
    has_query: bool,
    search_for_row: Option<impl IntoElement>,
    sections: Vec<gpui::AnyElement>,
) -> gpui::AnyElement {
    div()
        .debug_selector(|| SEARCH_OPTIONS_DEBUG_SELECTOR.into())
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .max_h(px(SEARCH_OPTIONS_MAX_HEIGHT))
        .rounded_md()
        .overflow_hidden()
        .shadow_lg()
        .border_1()
        .border_color(theme.tokens.border_primary)
        .text_color(theme.tokens.text_theme_primary)
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(theme.tokens.bg_theme_contexify),
        )
        .child(div().absolute().inset_0().bg(theme.tokens.theme_base_color))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .min_h_0()
                .when(has_query, |el| el.pt_0())
                .when(!has_query, |el| el.pt_3())
                .pb_3()
                .children(search_for_row)
                .children(sections),
        )
        .into_any_element()
}

fn render_default_search_options(
    theme: &Theme,
    locale: &str,
    layout: WeakEntity<ChatLayout>,
    selected_index: Option<usize>,
    item_index: &mut usize,
) -> gpui::AnyElement {
    let options = [
        (
            ">",
            mezon_i18n::t(
                locale,
                "searchMessageChannel.searchOptionsData.fromUserShort",
            ),
        ),
        (
            "~",
            mezon_i18n::t(
                locale,
                "searchMessageChannel.searchOptionsData.mentionsUserShort",
            ),
        ),
        (
            "&",
            mezon_i18n::t(
                locale,
                "searchMessageChannel.searchOptionsData.hasContentShort",
            ),
        ),
    ];
    let header = mezon_i18n::t(locale, "searchMessageChannel.searchOptions");

    div()
        .mx_3()
        .mt_3()
        .border_b_1()
        .border_color(theme.tokens.border_primary)
        .pb_3()
        .child(
            div().flex().items_center().pb_2().px_2().child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.tokens.text_theme_primary)
                    .child(header.to_uppercase()),
            ),
        )
        .children(
            options
                .into_iter()
                .map(|(prefix, content)| {
                    let selected = selected_index == Some(*item_index);
                    *item_index += 1;
                    render_prefix_option_row(theme, prefix, content, layout.clone(), selected)
                })
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

fn render_prefix_option_row(
    theme: &Theme,
    prefix: &str,
    content: &str,
    layout: WeakEntity<ChatLayout>,
    selected: bool,
) -> gpui::AnyElement {
    let prefix_label = prefix.to_string();
    let prefix_insert = prefix.to_string();
    let prefix_weight = if prefix == "~" {
        FontWeight::BOLD
    } else {
        FontWeight::SEMIBOLD
    };
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .when(selected, |el| el.bg(theme.tokens.bg_item_theme_hover))
        .when(!selected, |el| {
            el.hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if let Some(layout) = layout.upgrade() {
                layout.update(cx, |layout, cx| {
                    layout.insert_search_option_prefix(&prefix_insert, window, cx);
                });
            }
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(prefix_weight)
                        .text_color(theme.interactive_active)
                        .child(format!("{prefix_label} ")),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(theme.tokens.text_theme_primary)
                        .child(content.to_string()),
                ),
        )
        .into_any_element()
}

fn render_member_suggestions(
    theme: &Theme,
    locale: &str,
    group_key: &'static str,
    prefix_key: &'static str,
    members: Rc<Vec<SearchDropdownItem>>,
    highlight: Option<String>,
    layout: WeakEntity<ChatLayout>,
    selected_index: Option<usize>,
    cx: &App,
) -> gpui::AnyElement {
    let group_name = mezon_i18n::t(locale, group_key).to_string();
    let prefix_label = SharedString::from(mezon_i18n::t(locale, prefix_key).to_string());
    let scroll_handle = layout
        .upgrade()
        .map(|layout| layout.read(cx).search_dropdown_scroll())
        .unwrap_or_default();
    let row_count = members.len();
    div()
        .mx_3()
        .mt_3()
        .min_h_0()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(theme.tokens.border_primary)
        .pb_3()
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .pb_2()
                .px_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.tokens.text_theme_primary)
                        .child(group_name.to_uppercase()),
                ),
        )
        .child(
            uniform_list(
                "message-search-member-suggestions",
                row_count,
                move |range, _window, cx| {
                    let theme = cx.theme();
                    range
                        .filter_map(|ix| match members.get(ix) {
                            Some(SearchDropdownItem::Member {
                                trigger,
                                display,
                                user_id,
                            }) => Some(render_member_suggestion_row(
                                theme,
                                ix,
                                &prefix_label,
                                *trigger,
                                display,
                                user_id,
                                highlight.as_deref(),
                                layout.clone(),
                                selected_index == Some(ix),
                            )),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                },
            )
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .track_scroll(&scroll_handle)
            .w_full()
            .min_h_0(),
        )
        .into_any_element()
}

fn member_suggestion_debug_selector(ix: usize) -> String {
    format!("message-search-member-suggestion-{ix}")
}

fn member_suggestion_label(
    prefix_label: &str,
    display: &str,
    highlight: Option<&str>,
    prefix_style: HighlightStyle,
    match_style: HighlightStyle,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let text = format!("{prefix_label}{display}");
    let offset = prefix_label.len();
    let mut highlights = vec![(0..offset, prefix_style)];
    if let Some(needle) = highlight {
        highlights.extend(
            highlight_word_ranges(display, needle)
                .into_iter()
                .map(|range| (range.start + offset..range.end + offset, match_style)),
        );
    }
    (text, highlights)
}

fn render_member_suggestion_row(
    theme: &Theme,
    ix: usize,
    prefix_label: &str,
    trigger: char,
    display: &str,
    user_id: &str,
    highlight: Option<&str>,
    layout: WeakEntity<ChatLayout>,
    selected: bool,
) -> gpui::AnyElement {
    let prefix_style = HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        color: Some(theme.interactive_active.into()),
        ..Default::default()
    };
    let match_style = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    let (text, highlights) =
        member_suggestion_label(prefix_label, display, highlight, prefix_style, match_style);
    let display_for_insert = display.to_string();
    let user_id = user_id.to_string();
    div()
        .debug_selector(|| member_suggestion_debug_selector(ix))
        .px_2()
        .py_1()
        .rounded_md()
        .cursor_pointer()
        .when(selected, |el| el.bg(theme.tokens.bg_item_theme_hover))
        .when(!selected, |el| {
            el.hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            if let Some(layout) = layout.upgrade() {
                layout.update(cx, |layout, cx| {
                    layout.insert_search_filter_markup(
                        trigger,
                        &display_for_insert,
                        &user_id,
                        window,
                        cx,
                    );
                });
            }
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .text_color(theme.tokens.text_theme_primary)
                .child(StyledText::new(text).with_highlights(highlights)),
        )
        .into_any_element()
}

fn render_has_suggestions(
    theme: &Theme,
    locale: &str,
    needle: &str,
    layout: WeakEntity<ChatLayout>,
    selected_index: Option<usize>,
    item_index: &mut usize,
) -> gpui::AnyElement {
    let group_name = mezon_i18n::t(locale, "searchMessageChannel.hasContent").to_string();
    let prefix_label = mezon_i18n::t(locale, "searchMessageChannel.prefixes.has").to_string();
    let options: Vec<(String, String)> = filtered_has_options(locale, needle)
        .into_iter()
        .map(|option| (option.clone(), has_option_label(locale, &option)))
        .collect();

    div()
        .mx_3()
        .mt_3()
        .border_b_1()
        .border_color(theme.tokens.border_primary)
        .pb_3()
        .child(
            div().flex().items_center().pb_2().px_2().child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.tokens.text_theme_primary)
                    .child(group_name.to_uppercase()),
            ),
        )
        .children(
            options
                .into_iter()
                .map(|(option, label)| {
                    let selected = selected_index == Some(*item_index);
                    *item_index += 1;
                    let layout = layout.clone();
                    let option_id = option;
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |el| el.bg(theme.tokens.bg_item_theme_hover))
                        .when(!selected, |el| {
                            el.hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
                        })
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            if let Some(layout) = layout.upgrade() {
                                layout.update(cx, |layout, cx| {
                                    layout.insert_search_filter_markup(
                                        '&', &option_id, &option_id, window, cx,
                                    );
                                });
                            }
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.interactive_active)
                                        .child(format!("{prefix_label} ")),
                                )
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .text_color(theme.tokens.text_theme_primary)
                                        .child(label),
                                ),
                        )
                        .into_any_element()
                })
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

fn filtered_has_values(needle: &str) -> Vec<String> {
    let needle_lc = needle.to_lowercase();
    has_filter_options()
        .iter()
        .filter(|option| needle.is_empty() || option.contains(&needle_lc))
        .map(|option| option.to_string())
        .collect()
}

fn filtered_has_options(locale: &str, needle: &str) -> Vec<String> {
    let needle_lc = needle.to_lowercase();
    has_filter_options()
        .iter()
        .filter(|option| {
            needle.is_empty()
                || option.contains(&needle_lc)
                || has_option_label(locale, option)
                    .to_lowercase()
                    .contains(&needle_lc)
        })
        .map(|option| option.to_string())
        .collect()
}

fn has_option_label(locale: &str, option: &str) -> String {
    let key = match option {
        "image" => "searchMessageChannel.hasOptions.image",
        "video" => "searchMessageChannel.hasOptions.video",
        "link" => "searchMessageChannel.hasOptions.link",
        _ => return option.to_string(),
    };
    mezon_i18n::t(locale, key).to_string()
}

fn jump_route_for_hit(hit: &SearchHit) -> Route {
    if mezon_store::is_dm_or_group_channel_type(hit.channel_type) || !hit.clan_id.is_real_clan() {
        Route::DirectMessage {
            direct_id: hit.channel_id,
            message_type: hit.channel_type.to_string(),
        }
    } else {
        Route::Channel {
            clan_id: hit.clan_id,
            channel_id: hit.channel_id,
        }
    }
}

pub fn message_search_available(cx: &App) -> Option<(ChannelId, ClanId, bool)> {
    let route = Router::global(cx).read(cx).route();
    match route {
        Route::DirectMessage { direct_id, .. } => Some((direct_id, ClanId(0), true)),
        Route::Channel {
            channel_id,
            clan_id,
            ..
        }
        | Route::Thread {
            channel_id,
            clan_id,
            ..
        } => {
            let channel = ChannelList::global(cx)
                .read(cx)
                .channel(clan_id, channel_id)?;
            if channel.channel_type == ChannelType::Voice {
                None
            } else {
                Some((channel_id, clan_id, false))
            }
        }
        _ => {
            let channel = ChannelList::global(cx).read(cx).active_channel()?;
            if channel.channel_type == ChannelType::Voice {
                None
            } else if channel.channel_type.is_dm_or_group() || !channel.clan_id.is_real_clan() {
                Some((channel.id, ClanId(0), true))
            } else {
                Some((channel.id, channel.clan_id, false))
            }
        }
    }
}

pub fn try_open_message_search(window: &mut Window, cx: &mut App) {
    let Some(layout) = cx
        .try_global::<GlobalChatLayout>()
        .and_then(|global| global.0.upgrade())
    else {
        return;
    };
    layout.update(cx, |layout, cx| layout.expand_message_search(window, cx));
}

pub fn init(cx: &mut App) {
    gpui::actions!(
        mezon_message_search,
        [
            OpenMessageSearch,
            SelectNextSearchOption,
            SelectPrevSearchOption
        ]
    );
    cx.bind_keys([
        gpui::KeyBinding::new("secondary-f", OpenMessageSearch, None),
        gpui::KeyBinding::new("ctrl-f", OpenMessageSearch, None),
        gpui::KeyBinding::new("escape", ::menu::Cancel, Some(KEY_CONTEXT)),
        gpui::KeyBinding::new(
            "up",
            SelectPrevSearchOption,
            Some(SEARCH_DROPDOWN_KEY_CONTEXT),
        ),
        gpui::KeyBinding::new(
            "down",
            SelectNextSearchOption,
            Some(SEARCH_DROPDOWN_KEY_CONTEXT),
        ),
    ]);
    cx.on_action(|_: &OpenMessageSearch, cx: &mut App| {
        let Some(window_handle) =
            crate::app::main_window::handle(cx).or_else(|| cx.active_window())
        else {
            return;
        };
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                try_open_message_search(window, cx);
            });
        });
    });
    cx.on_action(|_: &SelectNextSearchOption, cx: &mut App| {
        let Some(layout) = cx
            .try_global::<GlobalChatLayout>()
            .and_then(|global| global.0.upgrade())
        else {
            return;
        };
        layout.update(cx, |layout, cx| layout.select_next_search_dropdown_item(cx));
    });
    cx.on_action(|_: &SelectPrevSearchOption, cx: &mut App| {
        let Some(layout) = cx
            .try_global::<GlobalChatLayout>()
            .and_then(|global| global.0.upgrade())
        else {
            return;
        };
        layout.update(cx, |layout, cx| layout.select_prev_search_dropdown_item(cx));
    });
}

#[cfg(test)]
mod header_search_bar_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::prelude::*;
    use gpui::{
        Context, Modifiers, MouseButton, Render, VisualTestContext, WeakEntity, Window, div, point,
        px, size,
    };

    use super::{SEARCH_BAR_WIDTH_COLLAPSED, render_header_search_bar};
    use crate::chat::layout::ChatLayout;
    use crate::theme::Theme;

    #[test]
    fn query_highlights_preserve_link_style_across_the_entire_url() {
        use super::*;

        let text = "https://example.com/plain";
        for theme in [Theme::dark(), Theme::light()] {
            let link_style = search_link_highlight_style(&theme);
            let query_style = HighlightStyle {
                color: Some(theme.tokens.text_theme_message.into()),
                background_color: Some(theme.tokens.bg_item_theme_hover.into()),
                ..Default::default()
            };
            for query in [0..5, 8..15, 20..25, 0..text.len()] {
                for kind in [
                    SearchHighlightKind::Link,
                    SearchHighlightKind::Rich(RichRunKind::Link),
                ] {
                    let highlights = search_merge_content_highlights(
                        text,
                        vec![
                            (query.clone(), query_style, SearchHighlightKind::QueryMatch),
                            (0..text.len(), link_style, kind),
                        ],
                        HighlightStyle::default(),
                    );
                    assert_eq!(highlights.first().unwrap().0.start, 0);
                    assert_eq!(highlights.last().unwrap().0.end, text.len());
                    for (range, style) in highlights {
                        assert_eq!(style.color, link_style.color);
                        assert_eq!(style.underline, link_style.underline);
                        assert_eq!(
                            style.background_color,
                            if search_ranges_overlap(&range, &query) {
                                query_style.background_color
                            } else {
                                None
                            }
                        );
                    }
                }
            }
        }
    }

    struct LinkHost {
        width: gpui::Pixels,
        content: Box<dyn Fn() -> gpui::AnyElement>,
    }

    impl Render for LinkHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.width).child((self.content)())
        }
    }

    fn show_link_content(
        host: &gpui::Entity<LinkHost>,
        content: impl Fn() -> gpui::AnyElement + 'static,
        cx: &mut gpui::VisualTestContext,
    ) {
        host.update(cx, |host, cx| {
            host.content = Box::new(content);
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn search_message_links_open_their_targets_after_rerender(cx: &mut gpui::TestAppContext) {
        let opened = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        cx.update(|cx| {
            let store = mezon_store::PlatformStore::init(cx);
            let opened = opened.clone();
            mezon_store::PlatformStore::set_open_url(
                &store,
                std::sync::Arc::new(move |url| {
                    opened.lock().unwrap().push(url.to_string());
                    Ok(())
                }),
                cx,
            );
        });
        let (host, cx) = cx.add_window_view(|_, _| LinkHost {
            width: px(300.),
            content: Box::new(|| div().into_any_element()),
        });
        for (label, url) in [
            ("Tài liệu 📎", "https://example.com/first"),
            ("Tài liệu 📎", "https://example.com/second"),
        ] {
            let layout = mezon_store::RichLayout {
                text: label.to_string().into(),
                runs: vec![mezon_store::RichRun {
                    range: 0..label.len(),
                    kind: mezon_store::RichRunKind::Link,
                    click: Some(mezon_store::RichClick::Link(url.to_string().into())),
                }]
                .into(),
                content_tokens: None,
            };
            show_link_content(
                &host,
                move || {
                    super::render_rich_search_content(&layout, &["Tài".to_string()], &Theme::dark())
                },
                cx,
            );
            cx.simulate_click(point(px(5.), px(8.)), Modifiers::none());
        }
        show_link_content(
            &host,
            || {
                super::render_search_styled_plain(
                    "https://example.com/plain",
                    &["example".to_string()],
                    &Theme::dark(),
                )
            },
            cx,
        );
        cx.simulate_click(point(px(5.), px(8.)), Modifiers::none());
        assert_eq!(
            *opened.lock().unwrap(),
            vec![
                "https://example.com/first",
                "https://example.com/second",
                "https://example.com/plain"
            ]
        );
        show_link_content(
            &host,
            || super::render_search_styled_plain("Văn bản thường", &[], &Theme::dark()),
            cx,
        );
        cx.simulate_click(point(px(5.), px(8.)), Modifiers::none());
        assert_eq!(opened.lock().unwrap().len(), 3);
    }

    struct DragAreaHost {
        pressed_behind: Rc<Cell<bool>>,
    }

    impl Render for DragAreaHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let pressed_behind = self.pressed_behind.clone();
            div()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .size_full()
                        .on_mouse_down(MouseButton::Left, move |_, _, _| pressed_behind.set(true)),
                )
                .child(render_header_search_bar(
                    &Theme::dark(),
                    "en",
                    None,
                    false,
                    false,
                    WeakEntity::<ChatLayout>::new_invalid(),
                    cx,
                ))
        }
    }

    fn draw_over_drag_area(cx: &mut VisualTestContext, pressed_behind: Rc<Cell<bool>>) {
        cx.draw(
            point(px(0.), px(0.)),
            size(px(400.), px(50.)),
            move |_, cx| {
                cx.new(|_| DragAreaHost { pressed_behind })
                    .into_any_element()
            },
        );
    }

    #[gpui::test]
    fn a_press_in_the_search_bar_never_reaches_the_window_drag_area(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        let pressed_behind = Rc::new(Cell::new(false));

        draw_over_drag_area(cx, pressed_behind.clone());
        cx.simulate_mouse_down(
            point(px(20.), px(16.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(!pressed_behind.get());

        draw_over_drag_area(cx, pressed_behind.clone());
        cx.simulate_mouse_down(
            point(px(SEARCH_BAR_WIDTH_COLLAPSED + 20.), px(16.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(pressed_behind.get());
    }

    #[test]
    fn clan_search_sender_prefers_the_member_name_and_avatar() {
        let (name, avatar) = super::prefer_clan_search_identity(
            Some("gia.chuvan"),
            Some("https://cdn/clan.png"),
            "Chu Gia",
            "https://cdn/account.png",
        );
        assert_eq!(name, "gia.chuvan");
        assert_eq!(avatar, "https://cdn/clan.png");
    }

    #[test]
    fn clan_search_sender_keeps_the_document_when_the_member_is_missing() {
        let (name, avatar) =
            super::prefer_clan_search_identity(None, None, "Chu Gia", "https://cdn/account.png");
        assert_eq!(name, "Chu Gia");
        assert_eq!(avatar, "https://cdn/account.png");
    }

    #[test]
    fn clan_search_sender_keeps_each_document_field_the_member_leaves_empty() {
        let (name, avatar) = super::prefer_clan_search_identity(
            Some(""),
            Some(""),
            "Chu Gia",
            "https://cdn/account.png",
        );
        assert_eq!(name, "Chu Gia");
        assert_eq!(avatar, "https://cdn/account.png");
    }

    #[test]
    fn jump_route_for_hit_uses_channel_type_for_dm_and_group_with_negative_clan_id() {
        use mezon_store::{ChannelId, ClanId, MessageId, SearchHit};

        let make_hit = |clan_id: i64, channel_id: i64, channel_type: i32| SearchHit {
            message_id: MessageId(1),
            can_jump: true,
            channel_id: ChannelId(channel_id),
            clan_id: ClanId(clan_id),
            channel_type,
            sender_id: None,
            sender_name: gpui::SharedString::default(),
            sender_username: gpui::SharedString::default(),
            avatar_url: gpui::SharedString::default(),
            avatar_proxied: gpui::SharedString::default(),
            content_preview: gpui::SharedString::default(),
            spans: std::sync::Arc::from([]),
            rich_layout: None,
            ogp: None,
            embeds: std::sync::Arc::from([]),
            poll: None,
            channel_label: gpui::SharedString::default(),
            create_time_seconds: 0,
            time_hhmm: gpui::SharedString::default(),
            local_date: None,
            image_attachment: None,
            files: std::sync::Arc::from([]),
            hidden_attachment_count: 0,
        };

        assert_eq!(
            super::jump_route_for_hit(&make_hit(-999_001, 50, 3)),
            crate::router::Route::DirectMessage {
                direct_id: ChannelId(50),
                message_type: "3".into(),
            }
        );
        assert_eq!(
            super::jump_route_for_hit(&make_hit(-51, 51, 2)),
            crate::router::Route::DirectMessage {
                direct_id: ChannelId(51),
                message_type: "2".into(),
            }
        );
        assert_eq!(
            super::jump_route_for_hit(&make_hit(10, 52, 1)),
            crate::router::Route::Channel {
                clan_id: ClanId(10),
                channel_id: ChannelId(52),
            }
        );
    }
}

#[cfg(test)]
mod member_suggestion_tests {
    use gpui::prelude::*;
    use gpui::{
        Context, FontWeight, HighlightStyle, Render, VisualTestContext, WeakEntity, Window, div,
        point, px, size,
    };

    use std::rc::Rc;

    use super::{
        SEARCH_OPTIONS_DEBUG_SELECTOR, SEARCH_OPTIONS_MAX_HEIGHT, SearchDropdownItem,
        member_suggestion_debug_selector, member_suggestion_label, render_search_options,
    };
    use crate::chat::layout::ChatLayout;
    use crate::theme::Theme;

    fn prefix_style() -> HighlightStyle {
        HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        }
    }

    fn match_style() -> HighlightStyle {
        HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        }
    }

    fn bold_slices(label: &(String, Vec<(std::ops::Range<usize>, HighlightStyle)>)) -> Vec<&str> {
        label
            .1
            .iter()
            .filter(|(_, style)| *style == match_style())
            .map(|(range, _)| &label.0[range.clone()])
            .collect()
    }

    #[test]
    fn the_prefix_sits_flush_against_the_name() {
        let label = member_suggestion_label(
            "from:",
            "ha.lehongg",
            Some("ha"),
            prefix_style(),
            match_style(),
        );
        assert_eq!(label.0, "from:ha.lehongg");
        assert_eq!(&label.0[label.1[0].0.clone()], "from:");
        assert_eq!(bold_slices(&label), vec!["ha"]);
    }

    #[test]
    fn the_match_inside_an_accented_name_is_bolded_on_char_boundaries() {
        let label = member_suggestion_label(
            "từ:",
            "Dương Thanh Lịch",
            Some("ha"),
            prefix_style(),
            match_style(),
        );
        assert_eq!(label.0, "từ:Dương Thanh Lịch");
        assert_eq!(bold_slices(&label), vec!["ha"]);

        let label =
            member_suggestion_label("from:", "Hà Hà", Some("ha"), prefix_style(), match_style());
        assert_eq!(bold_slices(&label), vec!["Hà"]);
    }

    #[test]
    fn without_a_needle_only_the_prefix_is_styled() {
        let label = member_suggestion_label("from:", "Hà Hà", None, prefix_style(), match_style());
        assert_eq!(label.1.len(), 1);
        let label =
            member_suggestion_label("from:", "Bình", Some("zz"), prefix_style(), match_style());
        assert_eq!(label.1.len(), 1);
    }

    struct DropdownHost {
        suggestions: Rc<Vec<SearchDropdownItem>>,
    }

    impl Render for DropdownHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).child(render_search_options(
                &Theme::dark(),
                "en",
                ">ha",
                self.suggestions.clone(),
                WeakEntity::<ChatLayout>::new_invalid(),
                None,
                cx,
            ))
        }
    }

    fn member_items(member_count: usize) -> Rc<Vec<SearchDropdownItem>> {
        Rc::new(
            (0..member_count)
                .map(|ix| SearchDropdownItem::Member {
                    trigger: '>',
                    display: format!("ha.member{ix}"),
                    user_id: ix.to_string(),
                })
                .collect(),
        )
    }

    fn draw_dropdown(cx: &mut VisualTestContext, member_count: usize) {
        let suggestions = member_items(member_count);
        cx.draw(
            point(px(0.), px(0.)),
            size(px(400.), px(SEARCH_OPTIONS_MAX_HEIGHT * 2.)),
            move |_, cx| cx.new(|_| DropdownHost { suggestions }).into_any_element(),
        );
    }

    #[gpui::test]
    fn redrawing_the_dropdown_reads_only_the_cached_suggestions(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::theme::set_theme(Theme::dark(), cx));
        let cx = cx.add_empty_window();
        for _ in 0..3 {
            draw_dropdown(cx, 5);
        }
        assert!(
            cx.debug_bounds(Box::leak(
                member_suggestion_debug_selector(4).into_boxed_str()
            ))
            .is_some()
        );
    }

    #[gpui::test]
    fn a_long_member_list_scrolls_inside_a_capped_dropdown(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::theme::set_theme(Theme::dark(), cx));
        let cx = cx.add_empty_window();
        draw_dropdown(cx, 200);

        let frame = cx
            .debug_bounds(SEARCH_OPTIONS_DEBUG_SELECTOR)
            .expect("dropdown frame painted");
        assert!(frame.size.height <= px(SEARCH_OPTIONS_MAX_HEIGHT));
        let first = cx
            .debug_bounds(Box::leak(
                member_suggestion_debug_selector(0).into_boxed_str(),
            ))
            .expect("first member painted");
        assert!(frame.contains(&first.origin));
        assert!(
            cx.debug_bounds(Box::leak(
                member_suggestion_debug_selector(199).into_boxed_str()
            ))
            .is_none()
        );
    }

    #[gpui::test]
    fn a_short_member_list_leaves_no_empty_space(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| crate::theme::set_theme(Theme::dark(), cx));
        let cx = cx.add_empty_window();
        draw_dropdown(cx, 3);

        let frame = cx
            .debug_bounds(SEARCH_OPTIONS_DEBUG_SELECTOR)
            .expect("dropdown frame painted");
        let last = cx
            .debug_bounds(Box::leak(
                member_suggestion_debug_selector(2).into_boxed_str(),
            ))
            .expect("every member painted");
        assert!(frame.size.height < px(SEARCH_OPTIONS_MAX_HEIGHT));
        assert!(last.bottom() <= frame.bottom());
        assert!(frame.bottom() - last.bottom() < last.size.height * 2.);
    }
}

#[cfg(test)]
mod search_suggestion_source_tests {
    use mezon_store::{ChannelId, ClanId, SearchDropdownMode};

    use super::{
        SearchDropdownItem, merge_remote_members, remote_search_request,
        search_dropdown_items_from_pool,
    };
    use crate::chat::member_list::MentionMemberRaw;
    use crate::util::text_utils::normalize_search_string;

    fn raw(user_id: &str, display: &str, username: &str) -> MentionMemberRaw {
        MentionMemberRaw {
            user_id: user_id.to_string(),
            display: display.to_string(),
            username: username.to_string(),
            avatar_raw: String::new(),
            display_lc: display.to_lowercase(),
            username_lc: username.to_lowercase(),
            display_norm: normalize_search_string(display),
            username_norm: normalize_search_string(username),
            alt_norm: String::new(),
            alt_lc: String::new(),
        }
    }

    fn local_pool() -> Vec<MentionMemberRaw> {
        vec![
            raw("1", "Dương Thanh Lịch", "lich.duongthanh"),
            raw("2", "ha.lehong+1", "ha.lehong+1"),
            raw("3", "ha.lehongg", "ha.lehongg"),
            raw("4", "lehongha638+1", "lehongha638+1"),
        ]
    }

    fn member_ids(items: &[SearchDropdownItem]) -> Vec<&str> {
        items
            .iter()
            .filter_map(|item| match item {
                SearchDropdownItem::Member { user_id, .. } => Some(user_id.as_str()),
                _ => None,
            })
            .collect()
    }

    const CAPPED: Option<(ClanId, Option<ChannelId>)> = Some((ClanId(7), None));

    #[test]
    fn a_capped_clan_asks_the_server_for_trigger_searches() {
        assert_eq!(
            remote_search_request(SearchDropdownMode::FromUser, " ha ", CAPPED),
            Some((ClanId(7), None, "ha".to_string()))
        );
        assert_eq!(
            remote_search_request(
                SearchDropdownMode::Mentions,
                "ha",
                Some((ClanId(7), Some(ChannelId(9))))
            ),
            Some((ClanId(7), Some(ChannelId(9)), "ha".to_string()))
        );
    }

    #[test]
    fn the_server_is_not_asked_without_a_capped_roster_or_a_needle() {
        assert_eq!(
            remote_search_request(SearchDropdownMode::FromUser, "ha", None),
            None
        );
        assert_eq!(
            remote_search_request(SearchDropdownMode::FromUser, "  ", CAPPED),
            None
        );
        for mode in [
            SearchDropdownMode::PlainMembers,
            SearchDropdownMode::Has,
            SearchDropdownMode::Options,
            SearchDropdownMode::Hidden,
        ] {
            assert_eq!(remote_search_request(mode, "ha", CAPPED), None);
        }
    }

    #[test]
    fn server_hits_join_the_local_roster_without_duplicates() {
        let merged = merge_remote_members(
            local_pool(),
            &[
                raw("3", "ha.lehongg", "ha.lehongg"),
                raw("99", "Hà Cũ", "ha.old"),
            ],
        );
        let ids: Vec<&str> = merged
            .iter()
            .map(|member| member.user_id.as_str())
            .collect();
        assert_eq!(ids, vec!["1", "2", "3", "4", "99"]);
    }

    #[test]
    fn a_member_beyond_the_local_cap_is_ranked_with_the_local_matches() {
        let items = search_dropdown_items_from_pool(
            SearchDropdownMode::FromUser,
            "ha",
            local_pool(),
            &[raw("99", "Hà Cũ", "ha.old")],
        );
        assert_eq!(member_ids(&items), vec!["2", "3", "99", "4", "1"]);
        assert!(
            items
                .iter()
                .all(|item| matches!(item, SearchDropdownItem::Member { trigger: '>', .. }))
        );
    }

    #[test]
    fn mention_suggestions_use_their_own_trigger() {
        let items =
            search_dropdown_items_from_pool(SearchDropdownMode::Mentions, "ha", local_pool(), &[]);
        assert_eq!(items.len(), 4);
        assert!(
            items
                .iter()
                .all(|item| matches!(item, SearchDropdownItem::Member { trigger: '~', .. }))
        );
    }

    #[test]
    fn plain_text_suggestions_ignore_server_hits_and_keep_their_limit() {
        let items = search_dropdown_items_from_pool(
            SearchDropdownMode::PlainMembers,
            "ha",
            local_pool(),
            &[raw("99", "Hà Cũ", "ha.old")],
        );
        assert_eq!(items.len(), 3);
        assert!(!member_ids(&items).contains(&"99"));
    }

    #[test]
    fn search_rows_contain_user_matches_hit_sender_ids() {
        let row = super::SearchListRow {
            channel_label: None,
            show_group_header: false,
            hit: mezon_store::SearchHit {
                message_id: mezon_store::MessageId(1),
                can_jump: true,
                channel_id: mezon_store::ChannelId(2),
                clan_id: mezon_store::ClanId(3),
                channel_type: 1,
                sender_id: Some(mezon_store::UserId(77)),
                sender_name: gpui::SharedString::default(),
                sender_username: gpui::SharedString::default(),
                avatar_url: gpui::SharedString::default(),
                avatar_proxied: gpui::SharedString::default(),
                content_preview: gpui::SharedString::default(),
                spans: std::sync::Arc::from([]),
                rich_layout: None,
                ogp: None,
                embeds: std::sync::Arc::from([]),
                poll: None,
                channel_label: gpui::SharedString::default(),
                create_time_seconds: 0,
                time_hhmm: gpui::SharedString::default(),
                local_date: None,
                image_attachment: None,
                files: std::sync::Arc::from([]),
                hidden_attachment_count: 0,
            },
        };
        let rows = [row];
        assert!(super::search_rows_contain_user(&rows, |id| {
            id == mezon_store::UserId(77)
        }));
        assert!(!super::search_rows_contain_user(&rows, |id| {
            id == mezon_store::UserId(88)
        }));
        assert!(!super::search_rows_contain_user(&rows, |_| false));
    }
}

#[cfg(test)]
mod search_highlight_range_tests {
    use super::search_highlight_ranges;

    fn highlighted<'a>(text: &'a str, terms: &[&str]) -> Vec<&'a str> {
        let terms: Vec<String> = terms.iter().map(|t| t.to_string()).collect();
        search_highlight_ranges(text, &terms)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn ascii_match_is_case_insensitive() {
        assert_eq!(
            highlighted("Hello HELLO", &["hello"]),
            vec!["Hello", "HELLO"]
        );
    }

    #[test]
    fn vietnamese_match_maps_to_original_text() {
        assert_eq!(highlighted("Xin chào Việt Nam", &["việt"]), vec!["Việt"]);
    }

    #[test]
    fn lowercase_expansion_before_match_does_not_shift_range() {
        assert_eq!(highlighted("İstanbul hello", &["hello"]), vec!["hello"]);
        assert_eq!(highlighted("İİ hello world", &["world"]), vec!["world"]);
        assert_eq!(highlighted("ȺȺ abcdef", &["cd"]), vec!["cd"]);
    }

    #[test]
    fn lowercase_shrink_before_match_does_not_shift_range() {
        assert_eq!(
            highlighted("\u{212A}elvin hello", &["hello"]),
            vec!["hello"]
        );
        assert_eq!(
            highlighted("\u{212A}\u{212A}\u{212A} test", &["test"]),
            vec!["test"]
        );
    }

    #[test]
    fn match_on_changed_char_covers_whole_original_char() {
        assert_eq!(highlighted("İstanbul", &["i̇st"]), vec!["İst"]);
        assert_eq!(highlighted("\u{212A}elvin", &["kel"]), vec!["\u{212A}el"]);
    }

    #[test]
    fn greek_final_sigma_matches_in_any_case() {
        assert_eq!(highlighted("ΟΔΟΣ", &["ΟΔΟΣ"]), vec!["ΟΔΟΣ"]);
        assert_eq!(highlighted("ΟΔΟΣ", &["οδος"]), vec!["ΟΔΟΣ"]);
        assert_eq!(highlighted("οδος", &["ΟΔΟΣ"]), vec!["οδος"]);
        assert_eq!(highlighted("οδος", &["οδος"]), vec!["οδος"]);
        assert_eq!(highlighted("ΟΔΟΣ ΚΑΛΟΣ", &["ΚΑΛΟΣ"]), vec!["ΚΑΛΟΣ"]);
    }

    #[test]
    fn greek_sigma_with_shifting_chars_maps_to_original_text() {
        assert_eq!(highlighted("İİ ΟΔΟΣ", &["οδος"]), vec!["ΟΔΟΣ"]);
        assert_eq!(highlighted("\u{212A} οδος", &["ΟΔΟΣ"]), vec!["οδος"]);
    }

    #[test]
    fn overlapping_terms_are_merged() {
        assert_eq!(
            highlighted("hello world", &["hello", "lo wo"]),
            vec!["hello wo"]
        );
    }

    #[test]
    fn single_char_terms_are_skipped_regardless_of_byte_length() {
        assert!(highlighted("ở đây ở", &["ở"]).is_empty());
        assert!(highlighted("a b a", &["a"]).is_empty());
    }
}
