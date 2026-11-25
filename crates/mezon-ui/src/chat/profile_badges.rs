use gpui::{
    AnyElement, App, Background, BoxShadow, ElementId, Hsla, Pixels, Rgba, SharedString, div,
    linear_color_stop, linear_gradient, point, prelude::*, px,
};
use mezon_store::ProfileBadge;
use mezon_theme::tokens::ThemeTokens;

use crate::components::primitives::{Icon, IconName};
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

pub(crate) fn pro_gradient(angle: f32, palette: ProPalette) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(palette.start, 0.),
        linear_color_stop(palette.end, 1.),
    )
}

fn pro_glow_color(palette: ProPalette) -> Hsla {
    hsla_with_alpha(palette.accent, 0.45)
}

const PRO_BADGE_BG_ALPHA: f32 = 0.16;
const PRO_BADGE_BORDER_ALPHA: f32 = 0.45;
const PRO_BADGE_HOVER_BG_ALPHA: f32 = 0.30;
const PRO_BADGE_HOVER_GLOW_ALPHA: f32 = 0.55;
const PRO_CARD_BORDER_ALPHA: f32 = 0.55;
const PRO_CARD_GLOW_ALPHA: f32 = 0.45;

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
struct BadgeVisual {
    icon: IconName,
    bg: Rgba,
    border: Rgba,
    icon_color: Rgba,
    hover_bg: Rgba,
    hover_border: Rgba,
    hover_glow: bool,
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
        ProfileBadge::Pro => BadgeVisual {
            icon: IconName::Pro,
            bg: pro_tint(palette, PRO_BADGE_BG_ALPHA),
            border: pro_tint(palette, PRO_BADGE_BORDER_ALPHA),
            icon_color: palette.accent,
            hover_bg: pro_tint(palette, PRO_BADGE_HOVER_BG_ALPHA),
            hover_border: palette.accent,
            hover_glow: true,
        },
        ProfileBadge::Quest { .. } => BadgeVisual {
            icon: IconName::Target,
            bg: tokens.bg_mention_evryone,
            border: tokens.color_mention_evryone,
            icon_color: tokens.color_mention_everyone_hover,
            hover_bg: tokens.bg_mention_evryone,
            hover_border: tokens.color_mention_everyone_hover,
            hover_glow: false,
        },
        ProfileBadge::Clan { .. } => BadgeVisual {
            icon: IconName::Shield,
            bg: tokens.bg_active_button,
            border: tokens.border_primary,
            icon_color: tokens.text_secondary,
            hover_bg: tokens.bg_active_button,
            hover_border: tokens.text_secondary,
            hover_glow: false,
        },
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

pub(crate) fn pro_avatar_frame(
    avatar: impl IntoElement,
    ring: Pixels,
    gap: Pixels,
    gap_color: Rgba,
    glow: bool,
    palette: ProPalette,
) -> AnyElement {
    let mut frame = div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded_full()
        .p(ring)
        .bg(pro_gradient(135., palette))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(gap_color)
                .border(gap)
                .border_color(gap_color)
                .child(avatar),
        );
    if glow {
        frame = frame.shadow(vec![BoxShadow {
            color: pro_glow_color(palette),
            offset: point(px(0.), px(0.)),
            blur_radius: px(14.),
            spread_radius: px(0.),
            inset: false,
        }]);
    }
    frame.into_any_element()
}

fn badge_tile(
    id: impl Into<ElementId>,
    visual: BadgeVisual,
    tooltip: BadgeTooltip,
    palette: ProPalette,
) -> AnyElement {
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
        .tooltip(move |_, cx| match &tooltip {
            BadgeTooltip::Static(title) => ui::Tooltip::simple(SharedString::new_static(title), cx),
            BadgeTooltip::Simple(title) => ui::Tooltip::simple(title.clone(), cx),
            BadgeTooltip::WithMeta { title, meta } => {
                ui::Tooltip::with_meta(title.clone(), None, meta.clone(), cx)
            }
        });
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
    use gpui::size;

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
            let pro_v = badge_visual(&pro, &tokens, palette);
            let quest_v = badge_visual(&quest, &tokens, palette);
            let clan_v = badge_visual(&clan, &tokens, palette);

            assert_eq!(pro_v.icon, IconName::Pro);
            assert_eq!(pro_v.icon_color, palette.accent);
            assert_eq!(pro_v.bg, pro_tint(palette, PRO_BADGE_BG_ALPHA));
            assert_eq!(pro_v.border, pro_tint(palette, PRO_BADGE_BORDER_ALPHA));
            assert_eq!(pro_v.hover_bg, pro_tint(palette, PRO_BADGE_HOVER_BG_ALPHA));
            assert_eq!(pro_v.hover_border, palette.accent);
            assert!(pro_v.hover_glow);
            assert_eq!(quest_v.icon, IconName::Target);
            assert_eq!(quest_v.hover_bg, quest_v.bg);
            assert_eq!(quest_v.hover_border, quest_v.icon_color);
            assert!(!quest_v.hover_glow);
            assert_eq!(clan_v.icon, IconName::Shield);
            assert_eq!(clan_v.hover_bg, clan_v.bg);
            assert_eq!(clan_v.hover_border, tokens.text_secondary);
            assert!(!clan_v.hover_glow);

            assert_ne!(pro_v.bg, quest_v.bg);
            assert_ne!(pro_v.bg, clan_v.bg);
            assert_ne!(quest_v.bg, clan_v.bg);
            assert_ne!(pro_v.icon_color, quest_v.icon_color);
            assert_ne!(pro_v.icon_color, clan_v.icon_color);
            assert_ne!(quest_v.icon_color, clan_v.icon_color);
        }

        assert_ne!(
            badge_visual(
                &pro,
                &ThemeTokens::for_theme("redDark"),
                pro_palette("redDark")
            )
            .icon_color,
            badge_visual(&pro, &ThemeTokens::for_theme("dark"), pro_palette("dark")).icon_color,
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

    #[gpui::test]
    fn pro_avatar_frame_builds_with_and_without_glow(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.draw(point(px(0.), px(0.)), size(px(120.), px(120.)), |_, _| {
            pro_avatar_frame(
                div().size(px(32.)),
                px(3.),
                px(2.),
                gpui::rgb(0x1e1f22),
                true,
                pro_palette("dark"),
            )
        });
        cx.draw(point(px(0.), px(0.)), size(px(120.), px(120.)), |_, _| {
            pro_avatar_frame(
                div().size(px(32.)),
                px(2.),
                px(1.),
                gpui::rgb(0x1e1f22),
                false,
                pro_palette("redDark"),
            )
        });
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
}
