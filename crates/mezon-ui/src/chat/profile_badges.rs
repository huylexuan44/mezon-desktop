use gpui::{
    AnyElement, AnyView, App, Background, BoxShadow, Context, Div, ElementId, Entity, FontWeight,
    Hsla, ImageSource, Pixels, Resource, Rgba, SharedString, Subscription, div, img,
    linear_color_stop, linear_gradient, point, prelude::*, px, white,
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
    let frame = DecorationStore::try_global(cx)
        .and_then(|store| store.read(cx).frame(user_id))
        .unwrap_or(0);
    UserDecor {
        pro: true,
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
    frame_id: &str,
    animated: bool,
    image_cache: Entity<LruImageCache>,
) -> Div {
    let frame_size = avatar_size * 1.25;
    let offset = -avatar_size * 0.125;
    let path = avatar_decoration_asset(avatar_size, frame_id, animated);
    let overlay: AnyElement = if animated {
        img(ImageSource::Resource(Resource::Embedded(path.clone())))
            .image_cache(&image_cache)
            .id((
                ElementId::Name(SharedString::new_static("avatar-frame")),
                path,
            ))
            .absolute()
            .left(offset)
            .top(offset)
            .size(frame_size)
            .into_any_element()
    } else {
        img(ImageSource::Resource(Resource::Embedded(path)))
            .image_cache(&image_cache)
            .absolute()
            .left(offset)
            .top(offset)
            .size(frame_size)
            .into_any_element()
    };
    div()
        .relative()
        .size(avatar_size)
        .flex_shrink_0()
        .child(avatar)
        .child(overlay)
}

pub(crate) fn avatar_decoration(
    avatar: impl IntoElement,
    avatar_size: Pixels,
    frame_id: &str,
    animated: bool,
    image_cache: Entity<LruImageCache>,
) -> AnyElement {
    avatar_decoration_div(avatar, avatar_size, frame_id, animated, image_cache).into_any_element()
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
                            "edu_1",
                            false,
                            self.cache.clone(),
                        )
                        .on_children_prepainted(move |bounds, _, _| {
                            *static_slot.borrow_mut() = Some(bounds);
                        }),
                    )
                    .child(
                        avatar_decoration_div(
                            div().size(px(96.)),
                            px(96.),
                            "mascot_2",
                            true,
                            self.cache.clone(),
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
            let png = cache
                .ready_render_image(&Resource::Embedded(frame_png_small("edu_1")))
                .expect("static PNG frame decoded into cache");
            assert_eq!(png.frame_count(), 1);
            let webp = cache
                .ready_render_image(&Resource::Embedded(frame_webp("mascot_2")))
                .expect("animated WebP frame decoded into cache");
            assert!(webp.frame_count() > 1);
        });

        drop(window);
        app.update(|cx| cx.shutdown());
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

        cx.update(|cx| {
            let mut cfg = AppConfig::dev_defaults();
            cfg.anonymous_user_id = "9876".into();
            AppConfig::init_global(Arc::new(cfg), cx);
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            let account = AccountStore::init(api.clone(), cx);
            DecorationStore::init(api, cx);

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
}
