use std::collections::HashSet;

use gpui::{
    AnyElement, App, Context, DismissEvent, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, ListAlignment, ListOffset, ListState, Pixels, ScrollStrategy, SharedString,
    Stateful, Subscription, UniformListScrollHandle, Window, div, img, list, prelude::*, px,
    uniform_list,
};
use mezon_store::{ClanList, EmojiEvent, EmojiStore};

use super::reaction_detail::emoji_error_fallback;
use crate::components::primitives::{Icon, IconName, Input, InputEvent, InputState};
use crate::image_cache::LruImageCache;
use crate::theme::{ActiveTheme, Theme};

const RAIL_W: f32 = 44.;
const RAIL_TILE_PX: f32 = 36.;
const RAIL_ICON_PX: f32 = 28.;
const ACCENT_BLUE: u32 = 0x5865f2;
const CELL_PX: f32 = 36.;
const EMOJI_PX: f32 = 32.;
const ROW_PX: f32 = 48.;
const PREFETCH_ROWS: usize = 8;
const EMOJI_ROW_GAP: f32 = 12.;
const PANEL_W: f32 = 500.;
const PANEL_MAX_H: f32 = 512.;
const PANEL_MIN_H: f32 = 400.;
const PANEL_VIEWPORT_INSET: f32 = 88.;
const HOVER_BAR_PX: f32 = 36.;
const HEADER_ICON_PX: f32 = 16.;
const COLS: usize = 9;
const SEARCH_PLACEHOLDER: &str = "Find the perfect reaction";
const GRID_GAP: f32 = 4.;
const GRID_CELL_PAD: f32 = 4.;
const GRID_OVERDRAW: f32 = 400.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerSurface {
    Popover,
    Settings,
}

#[derive(Clone)]
struct PickerEmoji {
    emoji_id: SharedString,
    emoji: SharedString,
    src: SharedString,
    cell_id: SharedString,
}

/// A pre-lowercased emoji kept in the cached snapshot so per-keystroke search
/// filters over `&str` without re-fetching/re-lowercasing the whole corpus.
struct SnapshotEmoji {
    emoji: PickerEmoji,
    lower: String,
}

struct CategorySnapshot {
    name: SharedString,
    rail_id: SharedString,
    icon: SharedString,
    initial: SharedString,
    emojis: Vec<SnapshotEmoji>,
}

enum PickerRow {
    Header {
        name: SharedString,
        icon: SharedString,
        initial: SharedString,
        collapsed: bool,
    },
    Emojis(Vec<PickerEmoji>),
}

struct NavCategory {
    name: SharedString,
    rail_id: SharedString,
    icon: SharedString,
    initial: SharedString,
    row_index: usize,
}

pub enum ReactionPickerEvent {
    Picked { emoji_id: String, emoji: String },
}

pub struct ReactionPicker {
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    query: String,
    snapshot: Vec<CategorySnapshot>,
    snapshot_stale: bool,
    rows: Vec<PickerRow>,
    nav: Vec<NavCategory>,
    collapsed: HashSet<String>,
    selected: Option<String>,
    hover_emoji: Option<(SharedString, SharedString)>,
    /// The cell the pointer is over. Only that one animates: a grid is scanned
    /// rather than watched, and animating every visible cell uploads all 24
    /// frames of each to the sprite atlas and redraws the window at the rate of
    /// whichever emoji is fastest. Animating what the pointer is on keeps the
    /// motion where the eye is for a fraction of the cost.
    hovered_cell: Option<SharedString>,
    embedded_search: bool,
    fill_container: bool,
    surface: PickerSurface,
    grid_list: Option<ListState>,
    scroll: UniformListScrollHandle,
    image_cache: Entity<LruImageCache>,
    /// Last row the warm-ahead reached. The list closure runs every frame while
    /// scrolling, and re-walking the same rows to re-request images already in
    /// flight is pure per-frame cost.
    warmed_through: std::cell::Cell<usize>,
    _emoji_sub: Option<Subscription>,
    _search_sub: Subscription,
}

impl EventEmitter<ReactionPickerEvent> for ReactionPicker {}
impl EventEmitter<DismissEvent> for ReactionPicker {}

impl Focusable for ReactionPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ReactionPicker {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, false, PickerSurface::Popover, window, cx)
    }

    pub fn new_in_container(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, true, PickerSurface::Popover, window, cx)
    }

    pub fn new_hosted(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(false, false, PickerSurface::Popover, window, cx)
    }

    pub fn new_settings(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(true, true, PickerSurface::Settings, window, cx)
    }

    pub fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query;
            self.rebuild();
            cx.notify();
        }
    }

    fn build(
        embedded_search: bool,
        fill_container: bool,
        surface: PickerSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(SEARCH_PLACEHOLDER)
                .height(px(32.))
        });
        let search_sub = cx.subscribe(&search, |this, _input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = this.search.read(cx).value().to_string();
                this.rebuild();
                cx.notify();
            }
        });
        let emoji_sub = EmojiStore::try_global(cx).map(|store| {
            cx.subscribe(&store, |this, _store, _event: &EmojiEvent, cx| {
                this.snapshot_stale = true;
                cx.notify();
            })
        });
        let image_cache = cx.new(|cx| {
            LruImageCache::icon_thumbnail(
                "reaction-picker",
                crate::image_cache::EMOJI_PICKER_CACHE_CAPACITY,
                crate::image_cache::EMOJI_PICKER_CACHE_BYTES,
                crate::image_cache::ICON_ENTRY_MAX_BYTES,
                cx,
            )
        });
        let mut picker = Self {
            focus_handle,
            search,
            query: String::new(),
            snapshot: Vec::new(),
            snapshot_stale: false,
            rows: Vec::new(),
            nav: Vec::new(),
            collapsed: HashSet::new(),
            selected: None,
            hover_emoji: None,
            hovered_cell: None,
            embedded_search,
            fill_container,
            surface,
            grid_list: (surface == PickerSurface::Settings)
                .then(|| ListState::new(0, ListAlignment::Top, px(GRID_OVERDRAW))),
            scroll: UniformListScrollHandle::new(),
            image_cache,
            warmed_through: std::cell::Cell::new(0),
            _emoji_sub: emoji_sub,
            _search_sub: search_sub,
        };
        picker.rebuild_snapshot(cx);
        picker
    }

    /// Emoji just past the bottom of the viewport. A cell only starts fetching
    /// once it is painted, so scrolling into fresh rows shows empty squares for
    /// as long as the request takes; warming the next rows means the images are
    /// already decoded by the time they scroll in.
    fn set_hovered_cell(&mut self, emoji_id: Option<SharedString>, cx: &mut Context<Self>) {
        if self.hovered_cell != emoji_id {
            self.hovered_cell = emoji_id;
            cx.notify();
        }
    }

    fn sources_below(&self, first_unseen_row: usize) -> Vec<SharedString> {
        if self.warmed_through.get() == first_unseen_row {
            return Vec::new();
        }
        self.warmed_through.set(first_unseen_row);
        self.rows
            .iter()
            .skip(first_unseen_row)
            .take(PREFETCH_ROWS)
            .filter_map(|row| match row {
                PickerRow::Emojis(emojis) => Some(emojis),
                PickerRow::Header { .. } => None,
            })
            .flatten()
            .filter(|emoji| !emoji.src.is_empty())
            .map(|emoji| emoji.src.clone())
            .collect()
    }

    fn rebuild_snapshot(&mut self, cx: &mut Context<Self>) {
        self.snapshot_stale = false;
        let active = ClanList::global(cx)
            .read(cx)
            .active_clan_id
            .map(|id| id.to_string());
        self.snapshot = match EmojiStore::try_global(cx) {
            Some(store) => store
                .read(cx)
                .by_category(active.as_deref())
                .into_iter()
                .map(|(category, emojis)| {
                    let name = SharedString::from(category);
                    let rail_id = SharedString::from(format!("rail-{name}"));
                    let clan_logo = emojis
                        .first()
                        .map(|e| e.clan_logo.clone())
                        .filter(|logo| !logo.is_empty());
                    let items: Vec<SnapshotEmoji> = emojis
                        .iter()
                        .map(|e| SnapshotEmoji {
                            emoji: PickerEmoji {
                                emoji_id: e.id.clone().into(),
                                emoji: e.shortname.clone().into(),
                                src: crate::util::imgproxy::emoji_url(cx, &e.id).into(),
                                cell_id: SharedString::from(format!(
                                    "react-pick-{}-{}",
                                    name, e.id
                                )),
                            },
                            lower: e.shortname.to_lowercase(),
                        })
                        .collect();
                    let icon = match clan_logo {
                        Some(logo) => SharedString::from(crate::util::imgproxy::proxied(
                            cx, &logo, 100, 100, "fill",
                        )),
                        None => SharedString::default(),
                    };
                    let initial = SharedString::from(
                        name.chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_default(),
                    );
                    CategorySnapshot {
                        name,
                        rail_id,
                        icon,
                        initial,
                        emojis: items,
                    }
                })
                .collect(),
            None => Vec::new(),
        };
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.rebuild_rows();
        if let Some(grid_list) = &self.grid_list {
            grid_list.reset(self.rows.len());
        }
    }

    fn rebuild_rows(&mut self) {
        self.warmed_through.set(0);
        let query = self.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut nav = Vec::new();

        if !query.is_empty() {
            for cat in &self.snapshot {
                nav.push(NavCategory {
                    name: cat.name.clone(),
                    rail_id: cat.rail_id.clone(),
                    icon: cat.icon.clone(),
                    initial: cat.initial.clone(),
                    row_index: 0,
                });
            }
            let mut current: Vec<PickerEmoji> = Vec::new();
            let mut seen: HashSet<SharedString> = HashSet::new();
            for cat in &self.snapshot {
                for e in &cat.emojis {
                    if !e.lower.contains(&query) {
                        continue;
                    }
                    if !seen.insert(e.emoji.emoji_id.clone()) {
                        continue;
                    }
                    current.push(e.emoji.clone());
                    if current.len() == COLS {
                        rows.push(PickerRow::Emojis(std::mem::take(&mut current)));
                    }
                }
            }
            if !current.is_empty() {
                rows.push(PickerRow::Emojis(current));
            }
        } else {
            for cat in &self.snapshot {
                let collapsed = self.collapsed.contains(cat.name.as_ref());
                nav.push(NavCategory {
                    name: cat.name.clone(),
                    rail_id: cat.rail_id.clone(),
                    icon: cat.icon.clone(),
                    initial: cat.initial.clone(),
                    row_index: rows.len(),
                });
                rows.push(PickerRow::Header {
                    name: cat.name.clone(),
                    icon: cat.icon.clone(),
                    initial: cat.initial.clone(),
                    collapsed,
                });
                if collapsed {
                    continue;
                }
                let mut current: Vec<PickerEmoji> = Vec::new();
                for se in &cat.emojis {
                    current.push(se.emoji.clone());
                    if current.len() == COLS {
                        rows.push(PickerRow::Emojis(std::mem::take(&mut current)));
                    }
                }
                if !current.is_empty() {
                    rows.push(PickerRow::Emojis(current));
                }
            }
        }

        self.rows = rows;
        self.nav = nav;
    }

    fn scroll_to_row(&self, ix: usize) {
        match &self.grid_list {
            Some(grid_list) => grid_list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: Pixels::ZERO,
            }),
            None => self.scroll.scroll_to_item_strict(ix, ScrollStrategy::Top),
        }
    }

    fn toggle_collapse(&mut self, category: String, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&category) {
            self.collapsed.insert(category.clone());
        }
        let before = category_span(&self.rows, &category);
        self.rebuild_rows();
        let after = category_span(&self.rows, &category);
        if let Some(grid_list) = &self.grid_list {
            match (before, after) {
                (Some((header, old_len)), Some((_, new_len))) => {
                    grid_list.splice(header + 1..header + 1 + old_len, new_len)
                }
                _ => grid_list.reset(self.rows.len()),
            }
        }
        cx.notify();
    }

    fn set_hover_emoji(&mut self, src: SharedString, name: SharedString, cx: &mut Context<Self>) {
        if self
            .hover_emoji
            .as_ref()
            .is_none_or(|(_, current)| current != &name)
        {
            self.hover_emoji = Some((src, name));
            cx.notify();
        }
    }
}

impl Render for ReactionPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.snapshot_stale {
            self.rebuild_snapshot(cx);
        }
        let theme = cx.theme();
        let text_muted = theme.text_muted;
        let text_primary = theme.text_primary;
        let settings_surface = self.surface == PickerSurface::Settings;
        let panel_bg = if settings_surface {
            theme.tokens.theme_setting_primary
        } else {
            theme.tokens.bg_theme_contexify
        };
        let panel_border = if settings_surface {
            theme.tokens.border_primary
        } else {
            theme.border
        };
        let hover_bar_bg = if settings_surface {
            theme.tokens.bg_active_member_channel
        } else {
            theme.bg_tertiary
        };
        let rail_bg = theme.tokens.bg_active_member_channel;
        let rail_item_hover = theme.tokens.bg_item_hover;
        let rail_icon_color = theme.tokens.text_theme_primary;
        let entity = cx.entity();
        let searching = !self.query.trim().is_empty();
        let hosted = !self.embedded_search;

        let rail = (!self.nav.is_empty()).then(|| {
            let mut rail = div()
                .id("reaction-rail")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .w(px(RAIL_W))
                .py_2()
                .px_1()
                .bg(rail_bg)
                .overflow_y_scroll();
            rail = if hosted {
                rail.h_full().rounded_l(px(8.))
            } else {
                rail.h_full().rounded_tl_lg()
            };
            for nav in &self.nav {
                let ent = entity.clone();
                let idx = nav.row_index;
                let cat = nav.name.to_string();
                let active = self.selected.as_deref() == Some(nav.name.as_ref());
                let icon_src = nav.icon.clone();
                let rail_icon = category_rail_icon(nav.name.as_ref());
                let mut btn = div()
                    .id(nav.rail_id.clone())
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(RAIL_TILE_PX))
                    .rounded_lg()
                    .cursor_pointer();
                if active {
                    btn = btn.bg(gpui::rgb(ACCENT_BLUE)).shadow_md();
                } else {
                    btn = btn.hover(move |s| s.bg(rail_item_hover));
                }
                if let Some(icon) = rail_icon {
                    btn = btn.child(
                        Icon::new(icon)
                            .size(px(RAIL_ICON_PX))
                            .text_color(rail_icon_color),
                    );
                } else {
                    btn = btn.child(category_logo(theme, &icon_src, &nav.initial, RAIL_ICON_PX));
                }
                let btn = btn.on_click(move |_, _, cx| {
                    if searching {
                        return;
                    }
                    ent.update(cx, |this, cx| {
                        this.selected = Some(cat.clone());
                        this.scroll_to_row(idx);
                        cx.notify();
                    });
                });
                rail = rail.child(btn);
            }
            rail
        });

        let track_hover = self.embedded_search;
        let list = match &self.grid_list {
            Some(grid_list) => {
                let grid_entity = entity.clone();
                list(grid_list.clone(), move |ix, _window, cx| {
                    let theme = cx.theme().clone();
                    let this = grid_entity.read(cx);
                    match this.rows.get(ix) {
                        Some(PickerRow::Header {
                            name,
                            icon,
                            initial,
                            collapsed,
                        }) => render_header(&theme, name, icon, initial, *collapsed, &grid_entity),
                        Some(PickerRow::Emojis(emojis)) => render_emoji_grid_row(
                            &theme,
                            emojis,
                            &grid_entity,
                            track_hover,
                            this.hovered_cell.as_ref(),
                        ),
                        None => div().into_any_element(),
                    }
                })
                .flex_1()
                .into_any_element()
            }
            None => {
                let count = self.rows.len();
                let list_entity = entity.clone();
                uniform_list("reaction-picker-list", count, move |range, window, cx| {
                    let theme = cx.theme().clone();
                    let (rows, ahead, cache) = {
                        let this = list_entity.read(cx);
                        let rows = range
                            .clone()
                            .map(|ix| match this.rows.get(ix) {
                                Some(PickerRow::Header {
                                    name,
                                    icon,
                                    initial,
                                    collapsed,
                                }) => render_header(
                                    &theme,
                                    name,
                                    icon,
                                    initial,
                                    *collapsed,
                                    &list_entity,
                                ),
                                Some(PickerRow::Emojis(emojis)) => render_emoji_row(
                                    &theme,
                                    emojis,
                                    &list_entity,
                                    track_hover,
                                    this.hovered_cell.as_ref(),
                                ),
                                None => div().h(px(ROW_PX)).into_any_element(),
                            })
                            .collect::<Vec<_>>();
                        let ahead = this.sources_below(range.end);
                        (rows, ahead, this.image_cache.clone())
                    };
                    warm_emoji_sources(&cache, ahead, window, cx);
                    rows
                })
                .track_scroll(&self.scroll)
                .flex_1()
                .into_any_element()
            }
        };

        let body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .children(rail)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .pl_2()
                    .pr_1()
                    .child(list),
            );

        if !self.embedded_search {
            return div()
                .image_cache(self.image_cache.clone())
                .size_full()
                .px_2()
                .pt_2()
                .flex()
                .flex_col()
                .child(body)
                .into_any_element();
        }

        let panel_h = (window.viewport_size().height - px(PANEL_VIEWPORT_INSET))
            .min(px(PANEL_MAX_H))
            .max(px(PANEL_MIN_H));

        let hover_bar = div()
            .w_full()
            .h(px(HOVER_BAR_PX))
            .mt_1()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl_1()
            .bg(hover_bar_bg)
            .rounded_md()
            .when_some(self.hover_emoji.clone(), |el, (src, name)| {
                el.when(!src.is_empty(), |el| {
                    el.child(
                        img(src)
                            .id("picker-hover-emoji-frames")
                            .max_w(px(28.))
                            .max_h(px(28.))
                            .aspect_square()
                            .with_fallback(emoji_error_fallback(px(28.), text_muted)),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.))
                        .text_color(text_primary)
                        .truncate()
                        .child(name),
                )
            });

        div()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|_, _: &::menu::Cancel, _window, cx| {
                cx.emit(DismissEvent);
            }))
            .image_cache(self.image_cache.clone())
            .when(self.fill_container, |el| el.w_full().h_full())
            .when(!self.fill_container, |el| el.w(px(PANEL_W)).h(panel_h))
            .flex()
            .flex_col()
            .rounded_lg()
            .border_1()
            .border_color(panel_border)
            .bg(panel_bg)
            .when(!self.fill_container, |el| el.shadow_lg())
            .p_2()
            .child(div().w_full().pb_2().child(if settings_surface {
                Input::new(&self.search)
                    .bg(theme.tokens.bg_active_member_channel)
                    .border_color(theme.tokens.border_primary)
            } else {
                Input::new(&self.search)
            }))
            .child(body)
            .child(hover_bar)
            .into_any_element()
    }
}

fn category_span(rows: &[PickerRow], category: &str) -> Option<(usize, usize)> {
    let header = rows.iter().position(
        |row| matches!(row, PickerRow::Header { name, .. } if name.as_ref() == category),
    )?;
    let len = rows[header + 1..]
        .iter()
        .take_while(|row| matches!(row, PickerRow::Emojis(_)))
        .count();
    Some((header, len))
}

fn category_logo(
    theme: &Theme,
    logo: &SharedString,
    initial: &SharedString,
    size: f32,
) -> AnyElement {
    if !logo.is_empty() {
        return img(logo.clone())
            .size(px(size))
            .aspect_square()
            .rounded_full()
            .object_fit(gpui::ObjectFit::Cover)
            .with_fallback(emoji_error_fallback(px(size), theme.text_muted))
            .into_any_element();
    }
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(theme.tokens.bg_active_member_channel)
        .text_size(px(size * 0.42))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.tokens.text_theme_primary)
        .child(initial.clone())
        .into_any_element()
}

fn category_rail_icon(name: &str) -> Option<IconName> {
    Some(match name {
        "Recent" => IconName::Star,
        "Frequently" => IconName::Clock,
        "People" => IconName::Emoji,
        "Nature" => IconName::Leaf,
        "Food" => IconName::Food,
        "Activities" => IconName::Gamepad,
        "Travel" => IconName::Bicycle,
        "Objects" => IconName::Lamp,
        "Symbols" => IconName::Heart,
        "Flags" => IconName::Flag,
        _ => return None,
    })
}

fn render_header(
    theme: &Theme,
    name: &SharedString,
    icon: &SharedString,
    initial: &SharedString,
    collapsed: bool,
    entity: &Entity<ReactionPicker>,
) -> AnyElement {
    let ent = entity.clone();
    let cat = name.to_string();
    let chevron = if collapsed {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    let category_icon: AnyElement = match category_rail_icon(name.as_ref()) {
        Some(icon) => Icon::new(icon)
            .size(px(HEADER_ICON_PX))
            .text_color(theme.text_muted)
            .into_any_element(),
        None => category_logo(theme, icon, initial, HEADER_ICON_PX),
    };
    div()
        .id(SharedString::from(format!("reaction-cat-{}", name)))
        .h(px(ROW_PX))
        .flex()
        .flex_row()
        .items_center()
        .px_1()
        .cursor_pointer()
        .child(category_icon)
        .child(
            div()
                .ml_2()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .truncate()
                .child(name.to_uppercase()),
        )
        .child(
            div().ml_1().flex().items_center().child(
                Icon::new(chevron)
                    .size(px(16.))
                    .text_color(theme.text_muted),
            ),
        )
        .on_click(move |_, _, cx| {
            ent.update(cx, |this, cx| this.toggle_collapse(cat.clone(), cx));
        })
        .into_any_element()
}

fn render_emoji_row(
    theme: &Theme,
    emojis: &[PickerEmoji],
    entity: &Entity<ReactionPicker>,
    track_hover: bool,
    hovered_cell: Option<&SharedString>,
) -> AnyElement {
    let mut row = div()
        .h(px(ROW_PX))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(EMOJI_ROW_GAP));
    for emoji in emojis {
        row = row.child(
            emoji_cell(
                theme,
                emoji,
                entity,
                track_hover,
                hovered_cell,
                Some(px(EMOJI_PX)),
            )
            .size(px(CELL_PX)),
        );
    }
    row.into_any_element()
}

fn render_emoji_grid_row(
    theme: &Theme,
    emojis: &[PickerEmoji],
    entity: &Entity<ReactionPicker>,
    track_hover: bool,
    hovered_cell: Option<&SharedString>,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .w_full()
        .gap(px(GRID_GAP))
        .pb(px(GRID_GAP));
    for emoji in emojis {
        row = row.child(
            div().flex_1().min_w_0().child(
                emoji_cell(theme, emoji, entity, track_hover, hovered_cell, None)
                    .w_full()
                    .aspect_square()
                    .p(px(GRID_CELL_PAD)),
            ),
        );
    }
    for _ in emojis.len()..COLS {
        row = row.child(div().flex_1().min_w_0());
    }
    row.into_any_element()
}

fn emoji_cell(
    theme: &Theme,
    emoji: &PickerEmoji,
    entity: &Entity<ReactionPicker>,
    track_hover: bool,
    hovered_cell: Option<&SharedString>,
    image_size: Option<Pixels>,
) -> Stateful<Div> {
    let hover_bg = theme.bg_hover;
    let text_muted = theme.text_muted;
    let emoji_id = emoji.emoji_id.clone();
    let shortname = emoji.emoji.clone();
    let ent = entity.clone();
    let mut cell = div()
        .id(emoji.cell_id.clone())
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(hover_bg));
    if !emoji.src.is_empty() {
        let image = img(emoji.src.clone())
            .aspect_square()
            .object_fit(gpui::ObjectFit::Contain)
            .with_fallback(emoji_error_fallback(
                image_size.unwrap_or(px(EMOJI_PX)),
                text_muted,
            ));
        let image = match image_size {
            Some(size) => image.size(size),
            None => image.size_full(),
        };
        cell = cell.child(if hovered_cell == Some(&emoji.emoji_id) {
            image.id("picker-emoji-frames").into_any_element()
        } else {
            image.into_any_element()
        });
    }
    let hover_ent = entity.clone();
    let hover_name = emoji.emoji.clone();
    let hover_src = emoji.src.clone();
    let hover_id = emoji.emoji_id.clone();
    cell = cell.on_hover(move |hovered, _window, cx| {
        let entered = *hovered;
        let id = entered.then(|| hover_id.clone());
        let name = hover_name.clone();
        let src = hover_src.clone();
        hover_ent.update(cx, |this, cx| {
            this.set_hovered_cell(id, cx);
            if entered && track_hover {
                this.set_hover_emoji(src, name, cx);
            }
        });
    });
    cell.on_click(move |_event, _window, cx| {
        let emoji_id = emoji_id.to_string();
        let emoji = shortname.to_string();
        ent.update(cx, |_this, cx| {
            cx.emit(ReactionPickerEvent::Picked { emoji_id, emoji });
        });
    })
}

/// Ask the picker's cache to decode sources that are not on screen yet. Visible
/// rows are built before this runs, so they take the pipeline's permits first.
fn warm_emoji_sources(
    cache: &Entity<LruImageCache>,
    sources: Vec<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    if sources.is_empty() {
        return;
    }
    cache.update(cx, |cache, cx| {
        for src in sources {
            cache.prefetch(&gpui::Resource::Uri(src.to_string().into()), window, cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::{Bounds, TestAppContext};

    use super::super::selection::SelectableRegion;
    use super::*;

    const GRID_WIDTH: f32 = 900.;

    fn emojis(count: usize) -> Vec<PickerEmoji> {
        (0..count)
            .map(|index| PickerEmoji {
                emoji_id: index.to_string().into(),
                emoji: format!(":e{index}:").into(),
                src: SharedString::default(),
                cell_id: format!("cell-{index}").into(),
            })
            .collect()
    }

    struct RowHost {
        picker: Entity<ReactionPicker>,
        grid: Rc<Cell<Option<Bounds<Pixels>>>>,
        default_row: Rc<Cell<Option<Bounds<Pixels>>>>,
    }

    impl Render for RowHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = cx.theme().clone();
            let row = emojis(3);
            div()
                .flex()
                .flex_col()
                .w(px(GRID_WIDTH))
                .child(SelectableRegion::new(
                    render_emoji_grid_row(&theme, &row, &self.picker, true, None),
                    self.grid.clone(),
                    None,
                ))
                .child(SelectableRegion::new(
                    render_emoji_row(&theme, &row, &self.picker, true, None),
                    self.default_row.clone(),
                    None,
                ))
        }
    }

    fn category(name: &str, count: usize) -> CategorySnapshot {
        CategorySnapshot {
            name: name.into(),
            rail_id: format!("rail-{name}").into(),
            icon: SharedString::default(),
            initial: name.to_uppercase().into(),
            emojis: (0..count)
                .map(|index| SnapshotEmoji {
                    emoji: PickerEmoji {
                        emoji_id: format!("{name}{index}").into(),
                        emoji: format!(":{name}{index}:").into(),
                        src: SharedString::default(),
                        cell_id: format!("{name}-{index}").into(),
                    },
                    lower: format!(":{name}{index}:"),
                })
                .collect(),
        }
    }

    struct PickerHost {
        picker: Entity<ReactionPicker>,
    }

    impl Render for PickerHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn settings_picker(
        cx: &mut TestAppContext,
    ) -> (Entity<ReactionPicker>, &mut gpui::VisualTestContext) {
        cx.update(|cx| {
            mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            mezon_store::RealtimeDispatch::init(api.clone(), cx);
            mezon_store::ClanList::init(api, cx);
        });
        let (host, cx) = cx.add_window_view(|window, cx| PickerHost {
            picker: cx.new(|cx| ReactionPicker::new_settings(window, cx)),
        });
        let picker = host.read_with(cx, |host, _| host.picker.clone());
        picker.update(cx, |picker, _| {
            picker.snapshot = vec![category("a", 20), category("b", 20), category("c", 20)];
            picker.rebuild();
        });
        (picker, cx)
    }

    fn scroll_top(picker: &Entity<ReactionPicker>, cx: &mut gpui::VisualTestContext) -> usize {
        picker.read_with(cx, |picker, _| {
            picker
                .grid_list
                .as_ref()
                .expect("settings picker keeps a list state")
                .logical_scroll_top()
                .item_ix
        })
    }

    fn scroll_to(picker: &Entity<ReactionPicker>, ix: usize, cx: &mut gpui::VisualTestContext) {
        picker.update(cx, |picker, _| picker.scroll_to_row(ix));
    }

    fn toggle(picker: &Entity<ReactionPicker>, name: &str, cx: &mut gpui::VisualTestContext) {
        picker.update(cx, |picker, cx| {
            picker.toggle_collapse(name.to_string(), cx)
        });
    }

    #[gpui::test]
    fn collapsing_a_category_above_keeps_the_same_row_in_view(cx: &mut TestAppContext) {
        let (picker, cx) = settings_picker(cx);
        scroll_to(&picker, 9, cx);
        toggle(&picker, "a", cx);
        assert_eq!(scroll_top(&picker, cx), 6);
        toggle(&picker, "a", cx);
        assert_eq!(scroll_top(&picker, cx), 9);
    }

    #[gpui::test]
    fn collapsing_a_category_below_does_not_move_the_list(cx: &mut TestAppContext) {
        let (picker, cx) = settings_picker(cx);
        scroll_to(&picker, 5, cx);
        toggle(&picker, "c", cx);
        assert_eq!(scroll_top(&picker, cx), 5);
        assert_eq!(picker.read_with(cx, |picker, _| picker.rows.len()), 9);
        assert_eq!(
            picker.read_with(cx, |picker, _| picker
                .grid_list
                .as_ref()
                .map(ListState::item_count)),
            Some(9)
        );
    }

    #[gpui::test]
    fn a_new_search_still_starts_from_the_top(cx: &mut TestAppContext) {
        let (picker, cx) = settings_picker(cx);
        scroll_to(&picker, 9, cx);
        picker.update(cx, |picker, cx| picker.set_query("a1".to_string(), cx));
        assert_eq!(scroll_top(&picker, cx), 0);
    }

    #[test]
    fn category_span_counts_only_the_rows_under_its_header() {
        let header = |name: &str| PickerRow::Header {
            name: name.into(),
            icon: SharedString::default(),
            initial: SharedString::default(),
            collapsed: false,
        };
        let rows = vec![
            header("a"),
            PickerRow::Emojis(emojis(9)),
            PickerRow::Emojis(emojis(2)),
            header("b"),
            header("c"),
            PickerRow::Emojis(emojis(1)),
        ];
        assert_eq!(category_span(&rows, "a"), Some((0, 2)));
        assert_eq!(category_span(&rows, "b"), Some((3, 0)));
        assert_eq!(category_span(&rows, "c"), Some((4, 1)));
        assert_eq!(category_span(&rows, "missing"), None);
    }

    #[gpui::test]
    fn settings_grid_fills_the_width_with_nine_square_cells_and_popover_rows_keep_their_size(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            mezon_theme::set_theme(mezon_theme::resolve_theme("dark"), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            mezon_store::RealtimeDispatch::init(api.clone(), cx);
            mezon_store::ClanList::init(api, cx);
        });
        let grid = Rc::new(Cell::new(None));
        let default_row = Rc::new(Cell::new(None));
        let (grid_slot, default_slot) = (grid.clone(), default_row.clone());
        let (_host, cx) = cx.add_window_view(move |window, cx| RowHost {
            picker: cx.new(|cx| ReactionPicker::new_settings(window, cx)),
            grid: grid_slot,
            default_row: default_slot,
        });
        cx.run_until_parked();

        let cell = (GRID_WIDTH - GRID_GAP * (COLS as f32 - 1.)) / COLS as f32;
        let grid = grid.get().expect("grid row was laid out");
        assert_eq!(grid.size.width, px(GRID_WIDTH));
        assert!(
            (f32::from(grid.size.height) - (cell + GRID_GAP)).abs() < 0.5,
            "grid row height {:?}, expected a {cell}px square cell plus the gap",
            grid.size.height
        );
        let default_row = default_row.get().expect("popover row was laid out");
        assert_eq!(default_row.size.height, px(ROW_PX));
    }
}
