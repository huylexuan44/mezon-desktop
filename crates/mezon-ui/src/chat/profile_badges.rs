use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AnyView, App, AvailableSpace, Background, Bounds, BoxShadow, Context, Corners,
    DispatchPhase, Div, ElementId, Entity, FontWeight, GlobalElementId, Hitbox, HitboxBehavior,
    Hsla, ImageSource, InspectorElementId, LayoutId, MouseExitEvent, MouseMoveEvent, ObjectFit,
    Pixels, Point, RenderImage, Resource, Rgba, SharedString, Style, Subscription, Task, Window,
    div, img, linear_color_stop, linear_gradient, point, prelude::*, px, relative, size, white,
};
use mezon_store::{
    ClanId, ClanMembersEvent, ClanMembersStore, DecorationEvent, DecorationStore, ProfileBadge,
    UserId,
};
use mezon_theme::tokens::ThemeTokens;

use crate::chat::avatar_frames::{frame_png, frame_png_small, frame_webp, user_frame_id};
use crate::components::primitives::{Icon, IconName};
use crate::image_cache::LruImageCache;
use crate::theme::ActiveTheme;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProPalette {
    pub start: Rgba,
    pub end: Rgba,
    pub accent: Rgba,
}

impl ProPalette {
    fn from_hex(start: u32, end: u32, accent: u32) -> Self {
        Self {
            start: gpui::rgb(start),
            end: gpui::rgb(end),
            accent: gpui::rgb(accent),
        }
    }
}

pub(crate) fn pro_palette(theme_name: &str) -> ProPalette {
    match theme_name {
        "purple_haze" => ProPalette::from_hex(0xa78bfa, 0xf472b6, 0xf472b6),
        "sunrise" => ProPalette::from_hex(0x9f4175, 0xdb2777, 0xdb2777),
        "redDark" => ProPalette::from_hex(0xe11d48, 0xfb7185, 0xfb7185),
        "abyss_dark" => ProPalette::from_hex(0x3b82f6, 0x8b5cf6, 0xa78bfa),
        "berrynade" => ProPalette::from_hex(0xdb2777, 0xe7a525, 0xe7a525),
        "cisher" => ProPalette::from_hex(0xf3b336, 0xee8558, 0xd9622b),
        "sunset" => ProPalette::from_hex(0x8b5cf6, 0xdb7f4b, 0xdb7f4b),
        _ => ProPalette::from_hex(0x8b5cf6, 0xec4899, 0xec4899),
    }
}

pub(crate) fn active_pro_palette(cx: &App) -> ProPalette {
    pro_palette(cx.theme().tokens.theme_name())
}

const PRO_BADGE_LABEL: &str = "PRO";
const PRO_BADGE_GRADIENT_ANGLE: f32 = 135.;
const PRO_BADGE_HOVER_GLOW_ALPHA: f32 = 0.55;
const PRO_CARD_BORDER_ALPHA: f32 = 0.55;
const PRO_CARD_GLOW_ALPHA: f32 = 0.45;
const SMALL_FRAME_MAX_AVATAR_PX: f32 = 40.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UserDecor {
    pub pro: bool,
    pub frame: Option<&'static str>,
}

pub(crate) fn parse_positive_user_id(raw: &str) -> Option<UserId> {
    raw.parse::<UserId>().ok().filter(|id| id.get() > 0)
}

pub(crate) fn resolve_user_decor(user_id: UserId, cx: &App) -> UserDecor {
    if user_id.get() <= 0
        || mezon_store::is_anonymous_user_id(user_id, cx)
        || !mezon_store::user_profile::is_pro_user(user_id, cx)
    {
        return UserDecor::default();
    }
    let (frame, show_pro_badge) = DecorationStore::try_global(cx)
        .map(|store| {
            let store = store.read(cx);
            (
                store.frame(user_id).unwrap_or(0),
                store.show_pro_badge(user_id).unwrap_or(false),
            )
        })
        .unwrap_or((0, false));
    UserDecor {
        pro: show_pro_badge,
        frame: user_frame_id(true, frame, user_id),
    }
}

fn decoration_event_is_relevant(
    event: &DecorationEvent,
    shows_any: impl Fn(&dyn Fn(UserId) -> bool) -> bool,
) -> bool {
    matches!(
        event,
        DecorationEvent::Changed { user_ids }
            if !user_ids.is_empty() && shows_any(&|id| user_ids.contains(&id))
    )
}

fn clan_members_event_is_relevant(
    event: &ClanMembersEvent,
    has_member: impl Fn(ClanId, UserId) -> bool,
    shows_any: impl Fn(&dyn Fn(UserId) -> bool) -> bool,
) -> bool {
    match event {
        ClanMembersEvent::Changed { clan_id } => {
            let clan_id = *clan_id;
            shows_any(&|id| has_member(clan_id, id))
        }
        ClanMembersEvent::ProfileUpdated { .. } => false,
    }
}

pub(crate) fn subscribe_decorations_with_cx<T: 'static>(
    cx: &mut Context<T>,
    shows_any: impl Fn(&T, &dyn Fn(UserId) -> bool, &App) -> bool + 'static,
) -> Option<Subscription> {
    let decorations = DecorationStore::try_global(cx)?;
    Some(
        cx.subscribe(&decorations, move |this, _, event: &DecorationEvent, cx| {
            if decoration_event_is_relevant(event, |matches| shows_any(this, matches, cx)) {
                cx.notify();
            }
        }),
    )
}

pub(crate) fn subscribe_decorations<T: 'static>(
    cx: &mut Context<T>,
    shows_any: impl Fn(&T, &dyn Fn(UserId) -> bool) -> bool + 'static,
) -> Option<Subscription> {
    subscribe_decorations_with_cx(cx, move |this, matches, _| shows_any(this, matches))
}

pub(crate) fn subscribe_user_decor<T: 'static>(
    cx: &mut Context<T>,
    shows_any: impl Fn(&T, &dyn Fn(UserId) -> bool) -> bool + 'static,
) -> Vec<Subscription> {
    let shows_any = std::rc::Rc::new(shows_any);
    let mut subscriptions = Vec::new();
    if let Some(decorations) = DecorationStore::try_global(cx) {
        let shows_any = std::rc::Rc::clone(&shows_any);
        subscriptions.push(cx.subscribe(
            &decorations,
            move |this, _, event: &DecorationEvent, cx| {
                if decoration_event_is_relevant(event, |matches| shows_any(this, matches)) {
                    cx.notify();
                }
            },
        ));
    }
    if let Some(members) = ClanMembersStore::try_global(cx) {
        subscriptions.push(cx.subscribe(
            &members,
            move |this, store, event: &ClanMembersEvent, cx| {
                let store = store.read(cx);
                if clan_members_event_is_relevant(
                    event,
                    |clan_id, user_id| store.has_member(clan_id, user_id),
                    |matches| shows_any(this, matches),
                ) {
                    cx.notify();
                }
            },
        ));
    }
    subscriptions
}

fn pro_gradient(angle: f32, palette: ProPalette) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(palette.start, 0.),
        linear_color_stop(palette.end, 1.),
    )
}

fn pro_tint(palette: ProPalette, alpha: f32) -> Rgba {
    let mut color = palette.accent;
    color.a = alpha;
    color
}

fn hsla_with_alpha(rgb: Rgba, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb.into();
    color.a = alpha;
    color
}

pub(crate) fn pro_card_border(palette: ProPalette) -> Rgba {
    pro_tint(palette, PRO_CARD_BORDER_ALPHA)
}

pub(crate) fn pro_card_glow(palette: ProPalette) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: hsla_with_alpha(palette.start, PRO_CARD_GLOW_ALPHA),
            offset: point(px(-6.), px(-6.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: hsla_with_alpha(palette.end, PRO_CARD_GLOW_ALPHA),
            offset: point(px(6.), px(6.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct IconBadgeVisual {
    icon: IconName,
    bg: Rgba,
    border: Rgba,
    icon_color: Rgba,
    hover_bg: Rgba,
    hover_border: Rgba,
    hover_glow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ProPillVisual {
    label: &'static str,
    gradient_start: Rgba,
    gradient_end: Rgba,
    glow: Rgba,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BadgeVisual {
    ProPill(ProPillVisual),
    IconTile(IconBadgeVisual),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BadgeTooltip {
    Static(&'static str),
    Simple(SharedString),
    WithMeta {
        title: SharedString,
        meta: SharedString,
    },
}

fn badge_visual(badge: &ProfileBadge, tokens: &ThemeTokens, palette: ProPalette) -> BadgeVisual {
    match badge {
        ProfileBadge::Pro => BadgeVisual::ProPill(ProPillVisual {
            label: PRO_BADGE_LABEL,
            gradient_start: palette.start,
            gradient_end: palette.end,
            glow: palette.accent,
        }),
        ProfileBadge::Quest { .. } => BadgeVisual::IconTile(IconBadgeVisual {
            icon: IconName::Target,
            bg: tokens.bg_mention_evryone,
            border: tokens.color_mention_evryone,
            icon_color: tokens.color_mention_everyone_hover,
            hover_bg: tokens.bg_mention_evryone,
            hover_border: tokens.color_mention_everyone_hover,
            hover_glow: false,
        }),
        ProfileBadge::Clan { .. } => BadgeVisual::IconTile(IconBadgeVisual {
            icon: IconName::Shield,
            bg: tokens.bg_active_button,
            border: tokens.border_primary,
            icon_color: tokens.text_secondary,
            hover_bg: tokens.bg_active_button,
            hover_border: tokens.text_secondary,
            hover_glow: false,
        }),
    }
}

fn badge_tooltip(badge: &ProfileBadge, locale: &str) -> BadgeTooltip {
    match badge {
        ProfileBadge::Pro => BadgeTooltip::Static(mezon_i18n::t(locale, "userProfile.badges.pro")),
        ProfileBadge::Quest { name, description } => {
            let title = SharedString::from(name.clone());
            if description.is_empty() {
                BadgeTooltip::Simple(title)
            } else {
                BadgeTooltip::WithMeta {
                    title,
                    meta: SharedString::from(description.clone()),
                }
            }
        }
        ProfileBadge::Clan { clan_name } => {
            BadgeTooltip::Simple(SharedString::from(clan_name.clone()))
        }
    }
}

fn avatar_decoration_asset(avatar_size: Pixels, frame_id: &str, animated: bool) -> SharedString {
    if animated {
        frame_webp(frame_id)
    } else if avatar_size <= px(SMALL_FRAME_MAX_AVATAR_PX) {
        frame_png_small(frame_id)
    } else {
        frame_png(frame_id)
    }
}

fn avatar_decoration_div(
    avatar: impl IntoElement,
    avatar_size: Pixels,
    overlay: AnyElement,
) -> Div {
    let offset = -avatar_size * 0.125;
    div()
        .relative()
        .size(avatar_size)
        .flex_shrink_0()
        .child(avatar)
        .child(
            div()
                .absolute()
                .left(offset)
                .top(offset)
                .size(avatar_size * 1.25)
                .child(overlay),
        )
}

const FRAME_HOVER_INTENT: Duration = Duration::from_millis(150);

fn animated_frame_img(path: SharedString, cache: &Entity<LruImageCache>) -> AnyElement {
    img(ImageSource::Resource(Resource::Uri(path.clone().into())))
        .image_cache(cache)
        .size_full()
        .id((
            ElementId::Name(SharedString::new_static("avatar-frame")),
            path,
        ))
        .into_any_element()
}

struct HoverIntent {
    avatar: Bounds<Pixels>,
    ready: Rc<Cell<bool>>,
    _wakeup: Task<()>,
}

#[derive(Default)]
struct HoverFrameState {
    intent: Option<HoverIntent>,
    pointer_left_window: Rc<Cell<bool>>,
    window_hover_reported: bool,
}

impl HoverFrameState {
    fn pointer_outside_window(&mut self, window: &Window) -> bool {
        let window_hovered = window.is_window_hovered();
        self.window_hover_reported |= window_hovered;
        self.pointer_left_window.get() || (self.window_hover_reported && !window_hovered)
    }

    fn intent_ready(&self, avatar: Bounds<Pixels>, mouse: Point<Pixels>) -> bool {
        self.intent.as_ref().is_some_and(|intent| {
            intent.avatar == avatar && avatar.contains(&mouse) && intent.ready.get()
        })
    }
}

fn pointer_over(hitbox: &Hitbox, window: &Window) -> bool {
    window.is_window_active() && hitbox.is_hovered(window)
}

fn frame_avatar_bounds(frame: Bounds<Pixels>) -> Bounds<Pixels> {
    let inset = frame.size.width * 0.1;
    Bounds::new(
        frame.origin + point(inset, inset),
        size(
            frame.size.width - inset * 2.,
            frame.size.height - inset * 2.,
        ),
    )
}

struct HoverFramePrepaint {
    hitbox: Option<Hitbox>,
    animated_prepainted: bool,
    static_image: Option<Arc<RenderImage>>,
    animated: Option<AnyElement>,
}

struct HoverFrame {
    id: ElementId,
    static_path: SharedString,
    animated_path: SharedString,
    image_cache: Entity<LruImageCache>,
}

impl IntoElement for HoverFrame {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for HoverFrame {
    type RequestLayoutState = ();
    type PrepaintState = HoverFramePrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let motion = mezon_store::Settings::try_global(cx).is_none_or(|s| s.read(cx).icon_motion);
        let mut hitbox = None;
        let mut animated_prepainted = false;
        let mut show_animated = false;
        if motion && let Some(global_id) = global_id {
            let avatar = frame_avatar_bounds(bounds);
            let mouse = window.mouse_position();
            let ready =
                window.with_element_state(global_id, |state: Option<HoverFrameState>, window| {
                    let mut state = state.unwrap_or_default();
                    let ready =
                        !state.pointer_outside_window(window) && state.intent_ready(avatar, mouse);
                    (ready, state)
                });
            animated_prepainted = ready && window.is_window_active();
            show_animated = animated_prepainted
                && self
                    .image_cache
                    .read(cx)
                    .ready_render_image(&Resource::Uri(self.animated_path.clone().into()))
                    .is_some();
            hitbox = Some(window.insert_hitbox(avatar, HitboxBehavior::Normal));
        }
        let static_image = if show_animated {
            None
        } else {
            let resource = Resource::Uri(self.static_path.clone().into());
            self.image_cache
                .update(cx, |cache, cx| {
                    <LruImageCache as gpui::ImageCache>::load(cache, &resource, window, cx)
                })
                .and_then(Result::ok)
        };
        let animated = animated_prepainted.then(|| {
            let mut element = animated_frame_img(self.animated_path.clone(), &self.image_cache);
            element.prepaint_as_root(
                bounds.origin,
                size(
                    AvailableSpace::Definite(bounds.size.width),
                    AvailableSpace::Definite(bounds.size.height),
                ),
                window,
                cx,
            );
            element
        });
        HoverFramePrepaint {
            hitbox,
            animated_prepainted,
            static_image,
            animated,
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(image) = prepaint.static_image.take() {
            let image_bounds = ObjectFit::Contain.get_bounds(bounds, image.size(0));
            let _ = window.paint_image(bounds, image_bounds, Corners::default(), image, 0, false);
        }
        if let Some(element) = prepaint.animated.as_mut() {
            element.paint(window, cx);
        }
        let (Some(hitbox), Some(global_id)) = (prepaint.hitbox.take(), global_id) else {
            return;
        };
        let avatar = hitbox.bounds;
        let mouse = window.mouse_position();
        let animated_prepainted = prepaint.animated_prepainted;
        let view = window.current_view();
        let (over, pointer_left_window, needs_frame) =
            window.with_element_state(global_id, |state: Option<HoverFrameState>, window| {
                let mut state = state.unwrap_or_default();
                let left = state.pointer_left_window.clone();
                let over = pointer_over(&hitbox, window);
                let hovered = !state.pointer_outside_window(window) && over;
                let needs_frame = match &state.intent {
                    Some(intent) if hovered && intent.avatar == avatar => false,
                    _ if hovered => {
                        let ready = Rc::new(Cell::new(false));
                        let fired = ready.clone();
                        state.intent = Some(HoverIntent {
                            avatar,
                            ready,
                            _wakeup: window.spawn(cx, async move |cx| {
                                cx.background_executor().timer(FRAME_HOVER_INTENT).await;
                                fired.set(true);
                                cx.update(move |_, cx| cx.notify(view)).ok();
                            }),
                        });
                        false
                    }
                    Some(intent) if intent.avatar == avatar || !intent.avatar.contains(&mouse) => {
                        state.intent = None;
                        animated_prepainted
                    }
                    _ => false,
                };
                ((over, left, needs_frame), state)
            });
        if needs_frame {
            window.request_animation_frame();
        }
        let entered_window = pointer_left_window.clone();
        let mut left_before_move = pointer_left_window.get();
        let mut was_over = over;
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            entered_window.set(false);
            let came_back = std::mem::take(&mut left_before_move);
            let now_over = pointer_over(&hitbox, window);
            if now_over != was_over || (came_back && now_over) {
                was_over = now_over;
                cx.notify(view);
            }
        });
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                pointer_left_window.set(true);
                if over {
                    cx.notify(view);
                }
            }
        });
    }
}

pub(crate) fn avatar_decoration(
    avatar: impl IntoElement,
    avatar_size: Pixels,
    frame_id: &str,
    animated: bool,
    image_cache: Entity<LruImageCache>,
) -> AnyElement {
    let overlay = if animated {
        animated_frame_img(
            avatar_decoration_asset(avatar_size, frame_id, true),
            &image_cache,
        )
    } else {
        let static_path = avatar_decoration_asset(avatar_size, frame_id, false);
        HoverFrame {
            id: ElementId::Name(static_path.clone()),
            static_path,
            animated_path: avatar_decoration_asset(avatar_size, frame_id, true),
            image_cache,
        }
        .into_any_element()
    };
    avatar_decoration_div(avatar, avatar_size, overlay).into_any_element()
}

pub(crate) fn decorate_avatar(
    avatar: impl IntoElement,
    avatar_size: Pixels,
    frame: Option<&'static str>,
    image_cache: Entity<LruImageCache>,
) -> AnyElement {
    match frame {
        Some(frame_id) => avatar_decoration(avatar, avatar_size, frame_id, false, image_cache),
        None => avatar.into_any_element(),
    }
}

#[derive(IntoElement)]
struct DecoratedSharedCacheAvatar {
    avatar: crate::components::primitives::Avatar,
    size: Pixels,
    frame: &'static str,
}

impl RenderOnce for DecoratedSharedCacheAvatar {
    fn render(self, _window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let cache = if self.size <= px(SMALL_FRAME_MAX_AVATAR_PX) {
            crate::image_cache::shared_small_avatar_cache(cx)
        } else {
            crate::image_cache::shared_avatar_cache(cx)
        };
        let avatar = self.avatar.image_cache(cache.clone());
        avatar_decoration(avatar, self.size, self.frame, false, cache)
    }
}

pub(crate) fn decorated_avatar_shared_cache(
    avatar: crate::components::primitives::Avatar,
    size: Pixels,
    frame: Option<&'static str>,
) -> AnyElement {
    match frame {
        Some(frame) => DecoratedSharedCacheAvatar {
            avatar,
            size,
            frame,
        }
        .into_any_element(),
        None => avatar.into_any_element(),
    }
}

fn build_badge_tooltip(tooltip: &BadgeTooltip, cx: &mut App) -> AnyView {
    match tooltip {
        BadgeTooltip::Static(title) => ui::Tooltip::simple(SharedString::new_static(title), cx),
        BadgeTooltip::Simple(title) => ui::Tooltip::simple(title.clone(), cx),
        BadgeTooltip::WithMeta { title, meta } => {
            ui::Tooltip::with_meta(title.clone(), None, meta.clone(), cx)
        }
    }
}

#[derive(Clone, Copy)]
enum ProPillSize {
    Regular,
    Compact,
}

fn pro_badge_pill(
    id: impl Into<ElementId>,
    tooltip: BadgeTooltip,
    palette: ProPalette,
    size: ProPillSize,
) -> AnyElement {
    let (height, pad_x, radius, text_size) = match size {
        ProPillSize::Regular => (px(18.), px(6.), px(5.), px(10.)),
        ProPillSize::Compact => (px(14.), px(4.), px(4.), px(9.)),
    };
    div()
        .id(id)
        .h(height)
        .px(pad_x)
        .rounded(radius)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .bg(pro_gradient(PRO_BADGE_GRADIENT_ANGLE, palette))
        .text_color(white())
        .text_size(text_size)
        .line_height(text_size)
        .font_weight(FontWeight::BOLD)
        .hover(move |s| {
            s.shadow(vec![BoxShadow {
                color: hsla_with_alpha(palette.accent, PRO_BADGE_HOVER_GLOW_ALPHA),
                offset: point(px(0.), px(0.)),
                blur_radius: px(10.),
                spread_radius: px(0.),
                inset: false,
            }])
        })
        .child(SharedString::new_static(PRO_BADGE_LABEL))
        .tooltip(move |_, cx| build_badge_tooltip(&tooltip, cx))
        .into_any_element()
}

pub(crate) fn name_pro_badge(
    id: impl Into<ElementId>,
    pro: bool,
    locale: &str,
    cx: &App,
) -> Option<AnyElement> {
    if !pro {
        return None;
    }
    Some(pro_badge_pill(
        id,
        BadgeTooltip::Static(mezon_i18n::t(locale, "userProfile.badges.pro")),
        active_pro_palette(cx),
        ProPillSize::Compact,
    ))
}

fn badge_tile(
    id: impl Into<ElementId>,
    visual: BadgeVisual,
    tooltip: BadgeTooltip,
    palette: ProPalette,
) -> AnyElement {
    let visual = match visual {
        BadgeVisual::ProPill(_) => {
            return pro_badge_pill(id, tooltip, palette, ProPillSize::Regular);
        }
        BadgeVisual::IconTile(tile) => tile,
    };
    let tile = div()
        .id(id)
        .size(px(22.))
        .rounded(px(6.))
        .border_1()
        .border_color(visual.border)
        .bg(visual.bg)
        .flex()
        .items_center()
        .justify_center()
        .hover(move |s| {
            let s = s.bg(visual.hover_bg).border_color(visual.hover_border);
            if visual.hover_glow {
                s.shadow(vec![BoxShadow {
                    color: hsla_with_alpha(palette.accent, PRO_BADGE_HOVER_GLOW_ALPHA),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(10.),
                    spread_radius: px(0.),
                    inset: false,
                }])
            } else {
                s
            }
        })
        .child(
            Icon::new(visual.icon)
                .size(px(14.))
                .text_color(visual.icon_color),
        )
        .tooltip(move |_, cx| build_badge_tooltip(&tooltip, cx));
    Icon::motion_scope(tile, true).into_any_element()
}

pub(crate) fn render_clan_pro_badge(locale: &str, cx: &App) -> AnyElement {
    let tokens = cx.theme().tokens;
    let palette = active_pro_palette(cx);
    badge_tile(
        "clan-pro-badge",
        badge_visual(&ProfileBadge::Pro, &tokens, palette),
        BadgeTooltip::Static(mezon_i18n::t(locale, "proPlan.clan.name")),
        palette,
    )
}

pub(crate) fn render_profile_badges(
    id_prefix: &'static str,
    badges: &[ProfileBadge],
    locale: &str,
    cx: &App,
) -> Option<AnyElement> {
    if badges.is_empty() {
        return None;
    }
    let tokens = cx.theme().tokens;
    let palette = active_pro_palette(cx);
    Some(
        div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .children(badges.iter().enumerate().map(|(index, badge)| {
                let visual = badge_visual(badge, &tokens, palette);
                let tooltip = badge_tooltip(badge, locale);
                badge_tile((id_prefix, index), visual, tooltip, palette)
            }))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    impl BadgeTooltip {
        fn parts(&self) -> (&str, Option<&str>) {
            match self {
                Self::Static(title) => (title, None),
                Self::Simple(title) => (title.as_ref(), None),
                Self::WithMeta { title, meta } => (title.as_ref(), Some(meta.as_ref())),
            }
        }
    }

    #[test]
    fn pro_palette_has_an_entry_for_every_theme() {
        let default = ProPalette {
            start: gpui::rgb(0x8b5cf6),
            end: gpui::rgb(0xec4899),
            accent: gpui::rgb(0xec4899),
        };
        for name in ["dark", "light", "unknown"] {
            assert_eq!(pro_palette(name), default);
        }
        for (name, start, end, accent) in [
            ("purple_haze", 0xa78bfa, 0xf472b6, 0xf472b6),
            ("sunrise", 0x9f4175, 0xdb2777, 0xdb2777),
            ("redDark", 0xe11d48, 0xfb7185, 0xfb7185),
            ("abyss_dark", 0x3b82f6, 0x8b5cf6, 0xa78bfa),
            ("berrynade", 0xdb2777, 0xe7a525, 0xe7a525),
            ("cisher", 0xf3b336, 0xee8558, 0xd9622b),
            ("sunset", 0x8b5cf6, 0xdb7f4b, 0xdb7f4b),
        ] {
            assert_eq!(
                pro_palette(name),
                ProPalette {
                    start: gpui::rgb(start),
                    end: gpui::rgb(end),
                    accent: gpui::rgb(accent),
                },
                "unexpected palette for {name}"
            );
        }
    }

    #[test]
    fn badge_visuals_distinguish_pro_quest_and_clan() {
        let pro = ProfileBadge::Pro;
        let quest = ProfileBadge::Quest {
            name: "First Steps".into(),
            description: "Complete onboarding".into(),
        };
        let clan = ProfileBadge::Clan {
            clan_name: "Mezon Core".into(),
        };

        for theme_name in ["dark", "light", "redDark"] {
            let tokens = ThemeTokens::for_theme(theme_name);
            let palette = pro_palette(theme_name);
            let BadgeVisual::ProPill(pro_v) = badge_visual(&pro, &tokens, palette) else {
                panic!("expected ProPill visual");
            };
            let BadgeVisual::IconTile(quest_v) = badge_visual(&quest, &tokens, palette) else {
                panic!("expected IconTile visual for quest");
            };
            let BadgeVisual::IconTile(clan_v) = badge_visual(&clan, &tokens, palette) else {
                panic!("expected IconTile visual for clan");
            };

            assert_eq!(pro_v.label, "PRO");
            assert_eq!(pro_v.gradient_start, palette.start);
            assert_eq!(pro_v.gradient_end, palette.end);
            assert_eq!(pro_v.glow, palette.accent);
            assert_eq!(quest_v.icon, IconName::Target);
            assert_eq!(quest_v.hover_bg, quest_v.bg);
            assert_eq!(quest_v.hover_border, quest_v.icon_color);
            assert!(!quest_v.hover_glow);
            assert_eq!(clan_v.icon, IconName::Shield);
            assert_eq!(clan_v.hover_bg, clan_v.bg);
            assert_eq!(clan_v.hover_border, tokens.text_secondary);
            assert!(!clan_v.hover_glow);

            assert_ne!(quest_v.bg, clan_v.bg);
            assert_ne!(quest_v.icon_color, clan_v.icon_color);
        }

        assert_ne!(
            badge_visual(
                &pro,
                &ThemeTokens::for_theme("redDark"),
                pro_palette("redDark")
            ),
            badge_visual(&pro, &ThemeTokens::for_theme("dark"), pro_palette("dark")),
        );
    }

    #[test]
    fn pro_icon_asset_is_embedded_and_renders() {
        use gpui::AssetSource;

        assert_eq!(IconName::Pro.path(), "icons/pro.svg");
        let bytes = crate::util::assets::Assets
            .load(IconName::Pro.path())
            .expect("pro icon is embedded")
            .expect("pro icon has bytes");
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(crate::util::assets::Assets));
        let frame = renderer
            .render_single_frame(&bytes, 1.0)
            .expect("pro icon parses as svg");
        assert!(frame.size(0).width.0 > 0);
        assert!(frame.size(0).height.0 > 0);
    }

    #[test]
    fn badge_tooltips_format_pro_quest_and_clan() {
        assert_eq!(
            badge_tooltip(&ProfileBadge::Pro, "en").parts(),
            ("Mezon Pro", None)
        );
        assert_eq!(
            badge_tooltip(&ProfileBadge::Pro, "vi").parts(),
            ("Mezon Pro", None)
        );
        assert_eq!(
            badge_tooltip(
                &ProfileBadge::Quest {
                    name: "Quest Title".into(),
                    description: "Quest Details".into(),
                },
                "en",
            )
            .parts(),
            ("Quest Title", Some("Quest Details"))
        );
        assert_eq!(
            badge_tooltip(
                &ProfileBadge::Quest {
                    name: "Quest Title".into(),
                    description: String::new(),
                },
                "en",
            )
            .parts(),
            ("Quest Title", None)
        );
        assert_eq!(
            badge_tooltip(
                &ProfileBadge::Clan {
                    clan_name: "Builders".into(),
                },
                "en",
            )
            .parts(),
            ("Builders", None)
        );
    }

    #[gpui::test]
    fn render_profile_badges_returns_none_when_empty_and_some_when_present(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            crate::theme::set_theme(crate::theme::resolve_theme("dark"), cx);
            assert!(render_profile_badges("profile-popover-badge", &[], "en", cx).is_none());

            let badges = [
                ProfileBadge::Pro,
                ProfileBadge::Quest {
                    name: "Quest".into(),
                    description: "Details".into(),
                },
                ProfileBadge::Clan {
                    clan_name: "Clan".into(),
                },
            ];
            assert!(render_profile_badges("profile-popover-badge", &badges, "en", cx).is_some());
        });
    }

    #[test]
    fn pro_badges_render_pill_for_user_and_clan() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        let mut app = gpui::TestApp::with_text_system_and_assets(
            Arc::new(gpui::NoopTextSystem),
            Arc::new(crate::util::assets::Assets),
        );
        app.update(|cx| {
            crate::theme::set_theme(crate::theme::resolve_theme("dark"), cx);
        });
        let captured: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>> = Rc::new(RefCell::new(None));

        struct Preview {
            captured: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>>,
        }

        impl gpui::Render for Preview {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let slot = self.captured.clone();
                let user_pro =
                    render_profile_badges("profile-popover-badge", &[ProfileBadge::Pro], "en", cx)
                        .expect("user pro badge renders");
                let clan_pro = render_clan_pro_badge("en", cx);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(user_pro)
                    .child(clan_pro)
                    .on_children_prepainted(move |bounds, _, _| {
                        *slot.borrow_mut() = Some(bounds);
                    })
            }
        }

        let captured_for_view = captured.clone();
        let mut window = app.open_window(|_, _| Preview {
            captured: captured_for_view,
        });
        window.draw();

        let children = captured.borrow().clone().expect("badges were prepainted");
        assert_eq!(children.len(), 2);
        for bounds in children {
            assert_eq!(bounds.size.height, px(18.));
            assert!(bounds.size.width > px(12.));
        }

        drop(window);
        app.update(|cx| cx.shutdown());
    }

    #[test]
    fn avatar_decoration_renders_frame_at_125_percent_centered_and_cached() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        let mut app = gpui::TestApp::with_text_system_and_assets(
            Arc::new(gpui::NoopTextSystem),
            Arc::new(crate::util::assets::Assets),
        );
        let cache = app.update(crate::image_cache::shared_avatar_cache);
        let static_bounds: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>> =
            Rc::new(RefCell::new(None));
        let animated_bounds: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>> =
            Rc::new(RefCell::new(None));

        struct Preview {
            cache: Entity<LruImageCache>,
            static_bounds: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>>,
            animated_bounds: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>>,
        }

        impl gpui::Render for Preview {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let static_slot = self.static_bounds.clone();
                let animated_slot = self.animated_bounds.clone();
                div()
                    .p(px(24.))
                    .flex()
                    .gap(px(40.))
                    .child(
                        avatar_decoration_div(
                            div().size(px(32.)),
                            px(32.),
                            HoverFrame {
                                id: ElementId::Name(frame_png_small("edu_1")),
                                static_path: frame_png_small("edu_1"),
                                animated_path: frame_webp("edu_1"),
                                image_cache: self.cache.clone(),
                            }
                            .into_any_element(),
                        )
                        .on_children_prepainted(move |bounds, _, _| {
                            *static_slot.borrow_mut() = Some(bounds);
                        }),
                    )
                    .child(
                        avatar_decoration_div(
                            div().size(px(96.)),
                            px(96.),
                            animated_frame_img(frame_webp("mascot_2"), &self.cache),
                        )
                        .on_children_prepainted(move |bounds, _, _| {
                            *animated_slot.borrow_mut() = Some(bounds);
                        }),
                    )
            }
        }

        let cache_for_view = cache.clone();
        let static_for_view = static_bounds.clone();
        let animated_for_view = animated_bounds.clone();
        let mut window = app.open_window(|_, _| Preview {
            cache: cache_for_view,
            static_bounds: static_for_view,
            animated_bounds: animated_for_view,
        });
        window.draw();
        app.run_until_parked();
        window.draw();

        for (slot, expected_avatar) in [(static_bounds, 32.0f32), (animated_bounds, 96.0f32)] {
            let children = slot.borrow().clone().expect("children were prepainted");
            assert_eq!(children.len(), 2);
            let avatar = children[0];
            let frame = children[1];
            assert_eq!(
                avatar.size,
                gpui::size(px(expected_avatar), px(expected_avatar))
            );
            assert_eq!(
                frame.size,
                gpui::size(px(expected_avatar * 1.25), px(expected_avatar * 1.25))
            );
            assert_eq!(frame.center(), avatar.center());
        }

        app.read_entity(&cache, |cache, _| {
            assert!(cache.is_resident(&Resource::Uri(frame_png_small("edu_1").into())));
            assert!(cache.is_resident(&Resource::Uri(frame_webp("mascot_2").into())));
        });

        drop(window);
        app.update(|cx| cx.shutdown());
    }

    struct HoverPreview {
        cache: Entity<LruImageCache>,
        frames: usize,
        bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,
    }

    impl gpui::Render for HoverPreview {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let slot = self.bounds.clone();
            div().p(px(24.)).child(
                div()
                    .flex()
                    .gap(px(40.))
                    .children((0..self.frames).map(|_| {
                        avatar_decoration(
                            div().size(px(32.)),
                            px(32.),
                            "edu_1",
                            false,
                            self.cache.clone(),
                        )
                    }))
                    .on_children_prepainted(move |bounds, _, _| {
                        *slot.borrow_mut() = bounds;
                    }),
            )
        }
    }

    struct HoverHarness {
        app: gpui::TestApp,
        window: gpui::TestAppWindow<HoverPreview>,
        cache: Entity<LruImageCache>,
        notifies: std::rc::Rc<std::cell::Cell<usize>>,
        bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,
    }

    impl HoverHarness {
        fn new(icon_motion: bool, frames: usize) -> Self {
            let mut app = gpui::TestApp::with_text_system_and_assets(
                std::sync::Arc::new(gpui::NoopTextSystem),
                std::sync::Arc::new(crate::util::assets::Assets),
            );
            app.update(|cx| {
                let settings = cx.new(|_| mezon_store::Settings {
                    icon_motion,
                    ..Default::default()
                });
                mezon_store::Settings::init_global(&settings, cx);
            });
            let cache = app.update(crate::image_cache::shared_avatar_cache);
            let notifies = std::rc::Rc::new(std::cell::Cell::new(0));
            let bounds = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let (view_cache, view_bounds) = (cache.clone(), bounds.clone());
            let mut window = app.open_window(move |_, _| HoverPreview {
                cache: view_cache,
                frames,
                bounds: view_bounds,
            });
            let view = window.update(|_, window, cx| {
                window.activate_window();
                cx.entity()
            });
            let counter = notifies.clone();
            app.update(|cx| {
                cx.observe(&view, move |_, _| counter.set(counter.get() + 1))
                    .detach();
            });
            let mut harness = Self {
                app,
                window,
                cache,
                notifies,
                bounds,
            };
            harness.settle();
            harness.app.advance_clock(Duration::from_secs(1));
            harness.settle();
            harness.notifies.set(0);
            harness
        }

        fn settle(&mut self) {
            self.window.draw();
            self.app.run_until_parked();
            self.window.draw();
        }

        fn hover(&mut self, index: usize) {
            let center = self.bounds.borrow()[index].center();
            self.window.simulate_mouse_move(center);
            self.settle();
        }

        fn wait_hover_intent(&mut self) {
            self.app.advance_clock(FRAME_HOVER_INTENT);
            self.app.run_until_parked();
            self.settle();
        }

        fn finish(self) {
            let Self {
                mut app,
                window,
                cache,
                ..
            } = self;
            drop(window);
            drop(cache);
            app.update(|cx| cx.shutdown());
        }

        fn swap_cache(&mut self) {
            let fresh = self.app.update(|cx| {
                cx.new(|cx| {
                    LruImageCache::avatar_thumbnail_small(
                        "avatar-hover-test",
                        64,
                        8 * 1024 * 1024,
                        crate::image_cache::AVATAR_ENTRY_MAX_BYTES,
                        cx,
                    )
                })
            });
            let view_cache = fresh.clone();
            self.window.update(|view, _, cx| {
                view.cache = view_cache;
                cx.notify();
            });
            self.cache = fresh;
            self.settle();
        }

        fn requested(&mut self, path: SharedString) -> bool {
            self.app.read_entity(&self.cache, |cache, _| {
                cache.is_resident(&Resource::Uri(path.into()))
            })
        }
    }

    #[test]
    fn hovered_frame_requests_the_webp_only_after_the_hover_intent_delay() {
        let mut h = HoverHarness::new(true, 1);
        assert!(h.requested(frame_png_small("edu_1")));
        assert!(!h.requested(frame_webp("edu_1")));

        h.hover(0);
        assert!(!h.requested(frame_webp("edu_1")));

        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        assert!(h.requested(frame_png_small("edu_1")));
        h.finish();
    }

    #[test]
    fn the_hover_intent_timer_wakes_the_view_once_at_the_deadline() {
        let mut h = HoverHarness::new(true, 1);
        h.hover(0);
        let after_enter = h.notifies.get();
        h.app
            .advance_clock(FRAME_HOVER_INTENT - Duration::from_millis(10));
        h.app.run_until_parked();
        assert_eq!(h.notifies.get(), after_enter);
        h.app.advance_clock(Duration::from_millis(20));
        h.app.run_until_parked();
        assert_eq!(h.notifies.get(), after_enter + 1);
        h.settle();
        assert!(h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn leaving_before_the_hover_intent_delay_cancels_the_timer_and_never_requests_the_webp() {
        let mut h = HoverHarness::new(true, 1);
        h.hover(0);
        let notifies_while_hovered = h.notifies.get();
        h.window.simulate_mouse_move(point(px(2.), px(2.)));
        h.settle();
        let notifies_after_leave = h.notifies.get();
        assert!(notifies_after_leave > notifies_while_hovered);
        h.app.advance_clock(FRAME_HOVER_INTENT * 2);
        h.app.run_until_parked();
        assert_eq!(h.notifies.get(), notifies_after_leave);
        h.settle();
        assert!(!h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn leaving_after_the_frame_animated_goes_back_to_the_static_png() {
        let mut h = HoverHarness::new(true, 1);
        h.hover(0);
        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        let notifies_while_animating = h.notifies.get();
        h.window.simulate_mouse_move(point(px(2.), px(2.)));
        h.settle();
        assert!(h.notifies.get() > notifies_while_animating);
        h.swap_cache();
        assert!(h.requested(frame_png_small("edu_1")));
        assert!(!h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn pointer_leaving_the_window_stops_the_animation() {
        let mut h = HoverHarness::new(true, 1);
        h.hover(0);
        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        let center = h.bounds.borrow()[0].center();
        let notifies_before_exit = h.notifies.get();
        h.window.simulate_event(gpui::MouseExitEvent {
            position: center,
            pressed_button: None,
            modifiers: Default::default(),
        });
        h.settle();
        assert!(h.notifies.get() > notifies_before_exit);
        h.swap_cache();
        assert!(h.requested(frame_png_small("edu_1")));
        assert!(!h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn a_pointer_that_crosses_the_avatar_and_leaves_the_window_in_one_frame_never_animates() {
        let mut h = HoverHarness::new(true, 1);
        let center = h.bounds.borrow()[0].center();
        h.window.simulate_mouse_move(center);
        h.window.simulate_event(gpui::MouseExitEvent {
            position: center,
            pressed_button: None,
            modifiers: Default::default(),
        });
        h.settle();
        h.wait_hover_intent();
        assert!(!h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn moving_the_pointer_inside_a_hovered_avatar_does_not_redraw_on_every_move() {
        let mut h = HoverHarness::new(true, 1);
        let bounds = h.bounds.borrow()[0];
        h.hover(0);
        let after_enter = h.notifies.get();
        for step in 1..=8 {
            h.window
                .simulate_mouse_move(bounds.center() + point(px(step as f32), px(0.)));
        }
        h.settle();
        assert_eq!(h.notifies.get(), after_enter);
        h.finish();
    }

    #[test]
    fn re_entering_the_window_onto_the_same_avatar_restarts_the_hover() {
        let mut h = HoverHarness::new(true, 1);
        let center = h.bounds.borrow()[0].center();
        h.hover(0);
        h.window.simulate_event(gpui::MouseExitEvent {
            position: center,
            pressed_button: None,
            modifiers: Default::default(),
        });
        h.settle();
        h.wait_hover_intent();
        assert!(!h.requested(frame_webp("edu_1")));
        let notifies_outside = h.notifies.get();
        h.window.simulate_mouse_move(center);
        h.app.run_until_parked();
        assert_eq!(h.notifies.get(), notifies_outside + 1);
        h.settle();
        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn re_entering_the_window_onto_the_second_of_two_identical_frames_restarts_it() {
        let mut h = HoverHarness::new(true, 2);
        let center = h.bounds.borrow()[1].center();
        h.hover(1);
        h.window.simulate_event(gpui::MouseExitEvent {
            position: center,
            pressed_button: None,
            modifiers: Default::default(),
        });
        h.settle();
        h.wait_hover_intent();
        assert!(!h.requested(frame_webp("edu_1")));
        let notifies_outside = h.notifies.get();
        h.window.simulate_mouse_move(center);
        h.app.run_until_parked();
        assert_eq!(h.notifies.get(), notifies_outside + 1);
        h.settle();
        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        h.finish();
    }

    #[test]
    fn hover_does_nothing_when_icon_animations_are_off() {
        let mut h = HoverHarness::new(false, 1);
        let notifies_at_rest = h.notifies.get();
        h.hover(0);
        h.wait_hover_intent();
        assert!(!h.requested(frame_webp("edu_1")));
        assert_eq!(h.notifies.get(), notifies_at_rest);
        h.finish();
    }

    #[test]
    fn two_identical_frames_side_by_side_do_not_rerender_in_a_loop() {
        let mut h = HoverHarness::new(true, 2);
        assert_eq!(h.bounds.borrow().len(), 2);
        h.hover(0);
        h.wait_hover_intent();
        assert!(h.requested(frame_webp("edu_1")));
        let settled = h.notifies.get();
        for _ in 0..5 {
            h.settle();
        }
        assert_eq!(h.notifies.get(), settled);
        h.finish();
    }

    #[test]
    fn pro_card_glow_has_violet_and_pink_shadows() {
        for palette in [pro_palette("dark"), pro_palette("redDark")] {
            assert_eq!(
                pro_card_border(palette),
                pro_tint(palette, PRO_CARD_BORDER_ALPHA)
            );
            let shadows = pro_card_glow(palette);
            assert_eq!(shadows.len(), 2);
            assert_eq!(
                shadows[0],
                BoxShadow {
                    color: hsla_with_alpha(palette.start, PRO_CARD_GLOW_ALPHA),
                    offset: point(px(-6.), px(-6.)),
                    blur_radius: px(28.),
                    spread_radius: px(0.),
                    inset: false,
                }
            );
            assert_eq!(
                shadows[1],
                BoxShadow {
                    color: hsla_with_alpha(palette.end, PRO_CARD_GLOW_ALPHA),
                    offset: point(px(6.), px(6.)),
                    blur_radius: px(28.),
                    spread_radius: px(0.),
                    inset: false,
                }
            );
        }
    }

    #[gpui::test]
    fn resolve_user_decor_handles_non_pro_pro_hidden_and_anonymous(cx: &mut gpui::TestAppContext) {
        use std::sync::Arc;

        use mezon_store::{AccountStore, AppConfig, RealtimeDispatch, UserAccount};

        let (api, account) = cx.update(|cx| {
            let mut cfg = AppConfig::dev_defaults();
            cfg.anonymous_user_id = "9876".into();
            AppConfig::init_global(Arc::new(cfg), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            let account = AccountStore::init(api.clone(), cx);
            DecorationStore::init(api.clone(), cx);

            assert_eq!(
                resolve_user_decor(UserId(0), cx),
                UserDecor {
                    pro: false,
                    frame: None,
                }
            );
            assert_eq!(
                resolve_user_decor(UserId(9876), cx),
                UserDecor {
                    pro: false,
                    frame: None,
                }
            );
            assert_eq!(
                resolve_user_decor(UserId(42), cx),
                UserDecor {
                    pro: false,
                    frame: None,
                }
            );

            account.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id: 42,
                    pro_plan: true,
                    ..Default::default()
                });
            });
            let expected_default = crate::chat::avatar_frames::default_frame_for_user(UserId(42));
            assert_eq!(
                resolve_user_decor(UserId(42), cx),
                UserDecor {
                    pro: false,
                    frame: Some(expected_default),
                }
            );
            (api, account)
        });
        cx.run_until_parked();

        let mut event = mezon_client::RealtimeEvent::UserDecorationUpdated(Default::default());
        if let mezon_client::RealtimeEvent::UserDecorationUpdated(e) = &mut event {
            e.user_id = 42;
            e.frame = 0;
            e.pro_plan = true;
            e.show_pro_badge = Some(true);
        }
        api.publish_event(event);
        cx.run_until_parked();

        cx.update(|cx| {
            let expected_default = crate::chat::avatar_frames::default_frame_for_user(UserId(42));
            assert_eq!(
                resolve_user_decor(UserId(42), cx),
                UserDecor {
                    pro: true,
                    frame: Some(expected_default),
                }
            );

            account.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id: 9876,
                    pro_plan: true,
                    ..Default::default()
                });
            });
            assert_eq!(resolve_user_decor(UserId(9876), cx), UserDecor::default());
        });
    }

    #[test]
    fn avatar_decoration_asset_selects_small_large_and_animated() {
        assert_eq!(
            avatar_decoration_asset(px(20.), "edu_1", false),
            frame_png_small("edu_1")
        );
        assert_eq!(
            avatar_decoration_asset(px(32.), "edu_1", false),
            frame_png_small("edu_1")
        );
        assert_eq!(
            avatar_decoration_asset(px(40.), "edu_1", false),
            frame_png_small("edu_1")
        );
        assert_eq!(
            avatar_decoration_asset(px(48.), "edu_1", false),
            frame_png("edu_1")
        );
        assert_eq!(
            avatar_decoration_asset(px(32.), "edu_1", true),
            frame_webp("edu_1")
        );
        assert_eq!(
            avatar_decoration_asset(px(96.), "edu_1", true),
            frame_webp("edu_1")
        );
    }

    #[test]
    fn name_pro_badge_returns_none_for_non_pro_and_compact_pill_for_pro() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use std::sync::Arc;

        let mut app = gpui::TestApp::with_text_system_and_assets(
            Arc::new(gpui::NoopTextSystem),
            Arc::new(crate::util::assets::Assets),
        );
        app.update(|cx| {
            crate::theme::set_theme(crate::theme::resolve_theme("dark"), cx);
            assert!(name_pro_badge("non-pro-pill", false, "en", cx).is_none());
        });

        let captured: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>> = Rc::new(RefCell::new(None));

        struct Preview {
            captured: Rc<RefCell<Option<Vec<gpui::Bounds<Pixels>>>>>,
        }

        impl gpui::Render for Preview {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                let slot = self.captured.clone();
                let compact =
                    name_pro_badge("compact-pro-pill", true, "en", cx).expect("pro pill renders");
                div()
                    .flex()
                    .items_center()
                    .child(compact)
                    .on_children_prepainted(move |bounds, _, _| {
                        *slot.borrow_mut() = Some(bounds);
                    })
            }
        }

        let captured_for_view = captured.clone();
        let mut window = app.open_window(|_, _| Preview {
            captured: captured_for_view,
        });
        window.draw();

        let children = captured.borrow().clone().expect("pill was prepainted");
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].size.height, px(14.));
        assert!(children[0].size.width > px(10.));

        drop(window);
        app.update(|cx| cx.shutdown());
    }

    #[test]
    fn parse_positive_user_id_filters_zero_negative_empty_and_non_numeric() {
        assert_eq!(parse_positive_user_id("42"), Some(UserId(42)));
        assert_eq!(parse_positive_user_id("0"), None);
        assert_eq!(parse_positive_user_id("-5"), None);
        assert_eq!(parse_positive_user_id(""), None);
        assert_eq!(parse_positive_user_id("abc"), None);
    }

    #[test]
    fn decoration_event_is_relevant_only_for_shown_ids() {
        let shown = [UserId(1), UserId(2)];
        let shows_any = |matches: &dyn Fn(UserId) -> bool| shown.iter().any(|&id| matches(id));
        assert!(!decoration_event_is_relevant(
            &DecorationEvent::Changed {
                user_ids: Vec::new(),
            },
            shows_any,
        ));
        assert!(!decoration_event_is_relevant(
            &DecorationEvent::Changed {
                user_ids: vec![UserId(9)],
            },
            shows_any,
        ));
        assert!(decoration_event_is_relevant(
            &DecorationEvent::Changed {
                user_ids: vec![UserId(9), UserId(2)],
            },
            shows_any,
        ));
        assert!(!decoration_event_is_relevant(
            &DecorationEvent::Invalidated,
            shows_any
        ));
    }

    #[test]
    fn clan_members_event_is_relevant_gates_changed_and_ignores_profile_updated() {
        let shown = [UserId(1), UserId(2)];
        let shows_any = |matches: &dyn Fn(UserId) -> bool| shown.iter().any(|&id| matches(id));
        let has_member = |clan_id: ClanId, user_id: UserId| match clan_id.0 {
            1 => user_id == UserId(99),
            2 => user_id == UserId(2),
            _ => false,
        };
        assert!(!clan_members_event_is_relevant(
            &ClanMembersEvent::Changed { clan_id: ClanId(1) },
            has_member,
            shows_any,
        ));
        assert!(clan_members_event_is_relevant(
            &ClanMembersEvent::Changed { clan_id: ClanId(2) },
            has_member,
            shows_any,
        ));
        assert!(!clan_members_event_is_relevant(
            &ClanMembersEvent::ProfileUpdated { clan_id: ClanId(2) },
            has_member,
            shows_any,
        ));
    }

    #[gpui::test]
    fn subscribe_user_decor_gates_clan_members_events(cx: &mut gpui::TestAppContext) {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use mezon_store::RealtimeDispatch;

        struct Subscriber {
            shown: UserId,
            _subs: Vec<Subscription>,
        }

        let notifies = Arc::new(AtomicUsize::new(0));
        let (members, decorations, _obs, _sub_entity) = cx.update(|cx| {
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            let members = ClanMembersStore::init(api.clone(), cx);
            let decorations = DecorationStore::init(api, cx);

            let sub_entity = cx.new(|cx| Subscriber {
                shown: UserId(1),
                _subs: subscribe_user_decor(cx, |this: &Subscriber, matches| matches(this.shown)),
            });
            let sink = notifies.clone();
            let obs = cx.observe(&sub_entity, move |_, _| {
                sink.fetch_add(1, Ordering::SeqCst);
            });
            (members, decorations, obs, sub_entity)
        });
        cx.run_until_parked();
        notifies.store(0, Ordering::SeqCst);

        cx.update(|cx| {
            members.update(cx, |_, cx| {
                cx.emit(ClanMembersEvent::Changed { clan_id: ClanId(1) });
                cx.emit(ClanMembersEvent::ProfileUpdated { clan_id: ClanId(1) });
            });
        });
        cx.run_until_parked();
        assert_eq!(notifies.load(Ordering::SeqCst), 0);

        cx.update(|cx| {
            decorations.update(cx, |_, cx| {
                cx.emit(DecorationEvent::Changed {
                    user_ids: vec![UserId(9)],
                });
            });
        });
        cx.run_until_parked();
        assert_eq!(notifies.load(Ordering::SeqCst), 0);

        cx.update(|cx| {
            decorations.update(cx, |_, cx| {
                cx.emit(DecorationEvent::Changed {
                    user_ids: vec![UserId(1)],
                });
            });
        });
        cx.run_until_parked();
        assert_eq!(notifies.load(Ordering::SeqCst), 1);

        cx.update(|cx| {
            decorations.update(cx, |_, cx| {
                cx.emit(DecorationEvent::Invalidated);
            });
        });
        cx.run_until_parked();
        assert_eq!(notifies.load(Ordering::SeqCst), 1);
    }

    #[gpui::test]
    fn resolve_user_decor_hides_pro_badge_while_keeping_frame(cx: &mut gpui::TestAppContext) {
        use std::sync::Arc;

        use mezon_client::RealtimeEvent;
        use mezon_store::RealtimeDispatch;

        let api = cx.update(|cx| {
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            DecorationStore::init(api.clone(), cx);
            api
        });
        cx.run_until_parked();

        let publish_decor = |show_pro_badge: Option<bool>| {
            let mut event = RealtimeEvent::UserDecorationUpdated(Default::default());
            if let RealtimeEvent::UserDecorationUpdated(e) = &mut event {
                e.user_id = 42;
                e.frame = 1;
                e.pro_plan = true;
                e.show_pro_badge = show_pro_badge;
            }
            api.publish_event(event);
        };

        publish_decor(None);
        cx.run_until_parked();

        cx.update(|cx| {
            let decor = resolve_user_decor(UserId(42), cx);
            assert!(!decor.pro);
            assert!(decor.frame.is_some());
        });

        publish_decor(Some(false));
        cx.run_until_parked();

        cx.update(|cx| {
            let decor = resolve_user_decor(UserId(42), cx);
            assert!(!decor.pro);
            assert!(decor.frame.is_some());
        });

        publish_decor(Some(true));
        cx.run_until_parked();

        cx.update(|cx| {
            let decor = resolve_user_decor(UserId(42), cx);
            assert!(decor.pro);
            assert!(decor.frame.is_some());
        });
    }
}
