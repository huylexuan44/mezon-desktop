use gpui::{
    AnyElement, ClickEvent, Context, Entity, FocusHandle, FontWeight, Hsla, Rgba, SharedString,
    Subscription, Task, Window, div, linear_color_stop, linear_gradient, prelude::*, px, rgb,
    white,
};
use mezon_store::{
    AccountStore, AppConfig, ClanId, ClanList, ProPlanUnlockTarget, UserId, WalletStore,
    apply_pro_plan_unlock_locally, can_afford,
};

use super::Shell;
use crate::components::primitives::{
    Icon, IconName, Input, InputEvent, InputState, h_flex, v_flex,
};
use crate::theme::{ActiveTheme, Theme};

const ON_GOLD: u32 = 0x1A1028;

const FREE_FEATURES: [&str; 4] = [
    "proPlan.free.feature.voice",
    "proPlan.free.feature.livestream",
    "proPlan.free.feature.sound",
    "proPlan.free.feature.storage",
];
const USER_FEATURES: [&str; 5] = [
    "proPlan.user.feature.meeting",
    "proPlan.user.feature.sound",
    "proPlan.user.feature.storage",
    "proPlan.user.feature.badge",
    "proPlan.user.feature.studio",
];
const CLAN_FEATURES: [&str; 6] = [
    "proPlan.clan.feature.livestream",
    "proPlan.clan.feature.event",
    "proPlan.clan.feature.webinar",
    "proPlan.clan.feature.storage",
    "proPlan.clan.feature.soundboard",
    "proPlan.clan.feature.customize",
];

#[derive(Clone, Copy)]
struct PlanStyle {
    page_bg: Rgba,
    card_bg: Rgba,
    card_featured_bg: Hsla,
    border: Rgba,
    border_featured: Rgba,
    text: Rgba,
    muted: Rgba,
    accent: Rgba,
    gold: Rgba,
    check: Rgba,
    monthly: Rgba,
    brand: Rgba,
    brand_hover: Rgba,
    hover: Rgba,
}

impl PlanStyle {
    fn from_theme(theme: &Theme) -> Self {
        Self {
            page_bg: theme.bg_tertiary,
            card_bg: theme.bg_secondary,
            card_featured_bg: Hsla::from(theme.brand).opacity(0.14),
            border: theme.border,
            border_featured: theme.brand,
            text: theme.text_primary,
            muted: theme.text_secondary,
            accent: theme.brand,
            gold: theme.status_idle,
            check: theme.status_online,
            monthly: theme.status_online,
            brand: theme.brand,
            brand_hover: theme.brand_hover,
            hover: theme.bg_hover,
        }
    }

    fn card_bg(self, featured: bool) -> Hsla {
        if featured {
            self.card_featured_bg
        } else {
            Hsla::from(self.card_bg)
        }
    }

    fn card_border(self, featured: bool) -> Rgba {
        if featured {
            self.border_featured
        } else {
            self.border
        }
    }

    fn mix_opaque(base: Rgba, tint: Rgba, amount: f32) -> Rgba {
        Rgba {
            r: base.r + (tint.r - base.r) * amount,
            g: base.g + (tint.g - base.g) * amount,
            b: base.b + (tint.b - base.b) * amount,
            a: 1.0,
        }
    }

    fn badge_current_bg(self) -> Rgba {
        Self::mix_opaque(self.page_bg, self.accent, 0.35)
    }

    fn badge_chip_bg(self) -> Rgba {
        Self::mix_opaque(self.page_bg, self.accent, 0.28)
    }
}

pub(super) struct UpgradeProPlanModal {
    pub(super) focus_handle: FocusHandle,
    locale: String,
    preferred: ProPlanUnlockTarget,
    user_code: Entity<InputState>,
    clan_code: Entity<InputState>,
    user_redeeming: bool,
    clan_redeeming: bool,
    user_coupon_error: Option<SharedString>,
    clan_coupon_error: Option<SharedString>,
    user_redeem_task: Option<Task<()>>,
    clan_redeem_task: Option<Task<()>>,
    _account_sub: Option<Subscription>,
    _clan_sub: Option<Subscription>,
    _wallet_sub: Option<Subscription>,
    _user_code_sub: Subscription,
    _clan_code_sub: Subscription,
}

impl UpgradeProPlanModal {
    pub(super) fn new(
        preferred: ProPlanUnlockTarget,
        locale: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let account_sub = AccountStore::try_global(cx).map(|store| {
            cx.observe(&store, |_, _, cx| {
                cx.notify();
            })
        });
        let clan_sub = ClanList::try_global(cx).map(|store| {
            cx.observe(&store, |_, _, cx| {
                cx.notify();
            })
        });
        let wallet_sub = WalletStore::try_global(cx).map(|store| {
            cx.observe(&store, |_, _, cx| {
                cx.notify();
            })
        });
        let placeholder: SharedString = mezon_i18n::t(&locale, "proPlan.coupon.placeholder")
            .to_string()
            .into();
        let user_code = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder.clone())
                .height(px(40.))
        });
        let clan_code = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .height(px(40.))
        });
        let user_code_sub =
            cx.subscribe(&user_code, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    if this.user_coupon_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter => this.redeem(ProPlanUnlockTarget::User, cx),
            });
        let clan_code_sub =
            cx.subscribe(&clan_code, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    if this.clan_coupon_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter => {
                    let clan_id = match this.preferred {
                        ProPlanUnlockTarget::Clan(id) => id,
                        ProPlanUnlockTarget::User => 0,
                    };
                    this.redeem(ProPlanUnlockTarget::Clan(clan_id), cx);
                }
            });
        Self {
            focus_handle: cx.focus_handle(),
            locale,
            preferred,
            user_code,
            clan_code,
            user_redeeming: false,
            clan_redeeming: false,
            user_coupon_error: None,
            clan_coupon_error: None,
            user_redeem_task: None,
            clan_redeem_task: None,
            _account_sub: account_sub,
            _clan_sub: clan_sub,
            _wallet_sub: wallet_sub,
            _user_code_sub: user_code_sub,
            _clan_code_sub: clan_code_sub,
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        Shell::global(cx).update(cx, |shell, cx| shell.dismiss_modal(window, cx));
    }

    fn continue_to_confirm(
        &self,
        target: ProPlanUnlockTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locale = self.locale.clone();
        Shell::global(cx).update(cx, |shell, cx| {
            shell.begin_pro_plan_checkout(target, &locale, window, cx);
        });
    }
}

fn thousands(n: i64, sep: char) -> String {
    let s = n.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(sep);
        }
        grouped.push(ch);
    }
    grouped = grouped.chars().rev().collect();
    if n < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

fn price_label(n: i64, locale: &str) -> String {
    let sep = if locale == "vi" { '.' } else { ',' };
    format!("{} đ", thousands(n, sep))
}

fn monthly_label(n: i64, locale: &str) -> String {
    let sep = if locale == "vi" { '.' } else { ',' };
    let monthly = n / 12;
    mezon_i18n::t(locale, "proPlan.monthlyEquivalent")
        .replace("{{amount}}", &format!("{} đ", thousands(monthly, sep)))
}

fn t(locale: &str, key: &'static str) -> SharedString {
    mezon_i18n::t(locale, key).to_string().into()
}

fn pill(label: SharedString, bg: impl Into<Hsla>, fg: impl Into<Hsla>) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(4.))
        .rounded_full()
        .bg(bg.into())
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg.into())
        .child(label)
        .into_any_element()
}

fn wrapping_text(size: f32, color: impl Into<gpui::Hsla>, text: SharedString) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .text_size(px(size))
        .text_color(color.into())
        .whitespace_normal()
        .child(text)
        .into_any_element()
}

fn feature_row(text: SharedString, style: PlanStyle) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div().mt(px(2.)).flex_shrink_0().child(
                Icon::new(IconName::CheckCircle)
                    .size(px(16.))
                    .color(style.check),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(style.text)
                .whitespace_normal()
                .child(text),
        )
        .into_any_element()
}

fn coupon_message_key(code: u32) -> &'static str {
    match code {
        3 => "proPlan.coupon.invalid",
        5 => "proPlan.coupon.notFound",
        6 => "proPlan.coupon.used",
        7 => "proPlan.coupon.forbidden",
        _ => "proPlan.coupon.failed",
    }
}

fn coupon_error_text(locale: &str, code: u32) -> SharedString {
    t(locale, coupon_message_key(code))
}

fn pay_button_enabled(
    eligible: bool,
    purchase_ready: bool,
    balance: Option<&str>,
    price: i64,
) -> bool {
    eligible && purchase_ready && balance.is_some_and(|value| can_afford(value, price))
}

fn features_block(
    title: SharedString,
    keys: &[&'static str],
    locale: &str,
    style: PlanStyle,
) -> AnyElement {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .w_full()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style.muted)
                .whitespace_normal()
                .child(title),
        )
        .children(keys.iter().map(|key| feature_row(t(locale, key), style)))
        .into_any_element()
}

fn badge_overlay(left: bool, child: AnyElement) -> AnyElement {
    let overlay = div().absolute().top(px(3.)).occlude();
    let overlay = if left {
        overlay.left(px(16.))
    } else {
        overlay.right(px(16.))
    };
    overlay.child(child).into_any_element()
}

fn with_card_badges(card: AnyElement, badges: Vec<AnyElement>) -> AnyElement {
    v_flex()
        .relative()
        .flex_1()
        .w_full()
        .min_w(px(280.))
        .max_w(px(360.))
        .pt(px(14.))
        .child(card)
        .children(badges)
        .into_any_element()
}

impl Render for UpgradeProPlanModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let locale = self.locale.as_str();
        let user_pro = AccountStore::try_global(cx)
            .and_then(|store| {
                store
                    .read(cx)
                    .account
                    .as_ref()
                    .map(|account| account.pro_plan)
            })
            .unwrap_or(false);
        let user_id = AccountStore::try_global(cx).and_then(|store| {
            store
                .read(cx)
                .account
                .as_ref()
                .map(|account| account.user_id)
        });
        let config = AppConfig::try_global(cx);
        let user_price = config
            .as_ref()
            .map(|cfg| cfg.pro_plan.user_price)
            .unwrap_or(0);
        let clan_price = config
            .as_ref()
            .map(|cfg| cfg.pro_plan.clan_price)
            .unwrap_or(0);
        let user_ready = config
            .as_ref()
            .is_some_and(|cfg| cfg.pro_plan.user_purchase_ready());
        let clan_ready = config
            .as_ref()
            .is_some_and(|cfg| cfg.pro_plan.clan_purchase_ready());

        let clan_id = match self.preferred {
            ProPlanUnlockTarget::Clan(id) => Some(ClanId(id)),
            ProPlanUnlockTarget::User => None,
        };
        let clan = clan_id.and_then(|id| {
            ClanList::try_global(cx).and_then(|list| list.read(cx).clan(id).cloned())
        });
        let clan_pro = clan.as_ref().is_some_and(|clan| clan.pro_plan);
        let is_owner = match (clan.as_ref(), user_id) {
            (Some(clan), Some(user_id)) => clan.creator_id == UserId(user_id),
            _ => false,
        };
        let clan_name = clan.as_ref().map(|clan| clan.name.clone());

        let wallet = WalletStore::try_global(cx);
        let wallet_state = wallet.as_ref().map(|store| store.read(cx));
        let balance = wallet_state.as_ref().and_then(|store| store.balance());
        let user_current = user_pro;
        let clan_current = clan_pro;
        let user_enabled =
            pay_button_enabled(!user_current, user_ready, balance.as_deref(), user_price);
        let clan_enabled = pay_button_enabled(
            clan_id.is_some() && is_owner && !clan_current,
            clan_ready,
            balance.as_deref(),
            clan_price,
        );
        let clan_target_id = clan_id.map(|id| id.0);
        let highlight_user = matches!(self.preferred, ProPlanUnlockTarget::User);
        let highlight_clan = matches!(self.preferred, ProPlanUnlockTarget::Clan(_));
        let style = PlanStyle::from_theme(cx.theme());

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|this, _: &::menu::Cancel, window, cx| {
                this.close(window, cx);
            }))
            .size_full()
            .relative()
            .bg(style.page_bg)
            .text_color(style.text)
            .child(
                div()
                    .id("upgrade-pro-plan-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .px(px(32.))
                            .py(px(28.))
                            .gap_8()
                            .child(
                                v_flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .text_size(px(32.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(style.text)
                                            .child(t(locale, "proPlan.title")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(32.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(style.accent)
                                            .child(t(locale, "proPlan.titleHighlight")),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(640.))
                                            .px_4()
                                            .text_center()
                                            .text_size(px(14.))
                                            .text_color(style.muted)
                                            .whitespace_normal()
                                            .child(t(locale, "proPlan.subtitle")),
                                    ),
                            )
                            .child(
                                div()
                                    .id("upgrade-pro-plan-cards")
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_stretch()
                                    .justify_center()
                                    .gap(px(20.))
                                    .pt(px(12.))
                                    .w_full()
                                    .max_w(px(1120.))
                                    .min_w_0()
                                    .child(self.free_card(user_current, locale, style))
                                    .child(self.user_card(
                                        user_price,
                                        user_current,
                                        user_enabled,
                                        highlight_user,
                                        locale,
                                        style,
                                        cx,
                                    ))
                                    .child(self.clan_card(
                                        clan_price,
                                        clan_current,
                                        clan_enabled,
                                        highlight_clan,
                                        clan_target_id,
                                        clan_name,
                                        clan_id.is_some() && is_owner,
                                        locale,
                                        style,
                                        cx,
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .id("upgrade-pro-plan-close")
                    .absolute()
                    .top(px(16.))
                    .right(px(16.))
                    .size(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .opacity(0.65)
                    .hover(|s| s.opacity(1.0).bg(style.hover))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close(window, cx);
                    }))
                    .child(
                        Icon::new(IconName::Close)
                            .size(px(20.))
                            .color(style.text)
                            .selected(false),
                    ),
            )
    }
}

impl UpgradeProPlanModal {
    fn free_card(&self, user_current: bool, locale: &str, style: PlanStyle) -> AnyElement {
        let current = !user_current;
        let card = v_flex()
            .w_full()
            .p(px(22.))
            .gap_4()
            .rounded(px(20.))
            .border_1()
            .border_color(style.border)
            .bg(style.card_bg)
            .text_color(style.text)
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style.accent)
                            .child(t(locale, "proPlan.free.package")),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::BOLD)
                            .child(t(locale, "proPlan.free.name")),
                    )
                    .child(wrapping_text(
                        13.,
                        style.muted,
                        t(locale, "proPlan.free.audience"),
                    )),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(34.))
                            .font_weight(FontWeight::BOLD)
                            .child(price_label(0, locale)),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(style.muted)
                            .child(t(locale, "proPlan.free.priceNote")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(44.))
                    .rounded(px(12.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(style.hover)
                    .text_color(style.muted)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t(locale, "proPlan.currentPlan")),
            )
            .child(features_block(
                t(locale, "proPlan.free.featuresTitle"),
                &FREE_FEATURES,
                locale,
                style,
            ))
            .into_any_element();
        let badges = if current {
            vec![badge_overlay(
                true,
                pill(
                    t(locale, "proPlan.badge.current"),
                    style.badge_current_bg(),
                    style.text,
                ),
            )]
        } else {
            Vec::new()
        };
        with_card_badges(card, badges)
    }

    fn user_card(
        &self,
        price: i64,
        current: bool,
        enabled: bool,
        featured: bool,
        locale: &str,
        style: PlanStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = v_flex()
            .w_full()
            .p(px(22.))
            .gap_4()
            .rounded(px(20.))
            .border_1()
            .border_color(style.card_border(featured))
            .bg(style.card_bg(featured))
            .text_color(style.text)
            .when(featured, |el| el.shadow_lg())
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .child(pill(t(locale, "proPlan.badge.pro"), style.accent, white()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(style.accent)
                                    .whitespace_normal()
                                    .child(t(locale, "proPlan.user.path")),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(t(locale, "proPlan.user.name")),
                            )
                            .child(pill(
                                t(locale, "proPlan.badge.vip"),
                                Hsla::from(style.gold).opacity(0.2),
                                style.gold,
                            )),
                    )
                    .child(wrapping_text(
                        13.,
                        style.muted,
                        t(locale, "proPlan.user.audience"),
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_end()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(34.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(price_label(price, locale)),
                            )
                            .child(
                                div()
                                    .pb(px(6.))
                                    .text_size(px(13.))
                                    .text_color(style.muted)
                                    .child(t(locale, "proPlan.perYear")),
                            ),
                    )
                    .child(wrapping_text(
                        12.,
                        style.monthly,
                        monthly_label(price, locale).into(),
                    )),
            )
            .child(self.cta_button(
                "upgrade-user-pro",
                t(locale, "proPlan.user.cta"),
                current,
                enabled,
                featured,
                style,
                ProPlanUnlockTarget::User,
                cx,
            ))
            .when(!current, |el| {
                el.child(self.coupon_row(
                    "upgrade-user-pro-coupon",
                    self.user_code.clone(),
                    self.user_coupon_error.as_ref(),
                    self.user_redeeming,
                    ProPlanUnlockTarget::User,
                    style,
                    cx,
                ))
            })
            .child(features_block(
                t(locale, "proPlan.user.featuresTitle"),
                &USER_FEATURES,
                locale,
                style,
            ))
            .into_any_element();
        with_card_badges(
            card,
            vec![
                badge_overlay(
                    true,
                    h_flex()
                        .items_center()
                        .gap_1()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded_full()
                        .bg(style.gold)
                        .child(Icon::new(IconName::Star).size(px(12.)).color(rgb(ON_GOLD)))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(ON_GOLD))
                                .child(t(locale, "proPlan.badge.mostPopular")),
                        )
                        .into_any_element(),
                ),
                badge_overlay(
                    false,
                    pill(
                        t(locale, "proPlan.badge.personal"),
                        style.badge_chip_bg(),
                        style.accent,
                    ),
                ),
            ],
        )
    }

    fn clan_card(
        &self,
        price: i64,
        current: bool,
        enabled: bool,
        featured: bool,
        clan_id: Option<i64>,
        clan_name: Option<String>,
        can_redeem_coupon: bool,
        locale: &str,
        style: PlanStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = v_flex()
            .w_full()
            .p(px(22.))
            .gap_4()
            .rounded(px(20.))
            .border_1()
            .border_color(style.card_border(featured))
            .bg(style.card_bg(featured))
            .text_color(style.text)
            .when(featured, |el| el.shadow_lg())
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(style.accent)
                            .whitespace_normal()
                            .child(t(locale, "proPlan.clan.path")),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::BOLD)
                            .child(t(locale, "proPlan.clan.name")),
                    )
                    .child(wrapping_text(
                        13.,
                        style.muted,
                        t(locale, "proPlan.clan.audience"),
                    ))
                    .when_some(clan_name, |el, name| {
                        el.child(wrapping_text(12., style.accent, name.into()))
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .items_end()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(34.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(price_label(price, locale)),
                            )
                            .child(
                                div()
                                    .pb(px(6.))
                                    .text_size(px(13.))
                                    .text_color(style.muted)
                                    .child(t(locale, "proPlan.perYear")),
                            ),
                    )
                    .child(wrapping_text(
                        12.,
                        style.monthly,
                        monthly_label(price, locale).into(),
                    )),
            )
            .child(self.cta_button(
                "upgrade-clan-pro",
                t(locale, "proPlan.clan.cta"),
                current,
                enabled,
                featured,
                style,
                ProPlanUnlockTarget::Clan(clan_id.unwrap_or(0)),
                cx,
            ))
            .when(can_redeem_coupon && !current, |el| {
                el.child(self.coupon_row(
                    "upgrade-clan-pro-coupon",
                    self.clan_code.clone(),
                    self.clan_coupon_error.as_ref(),
                    self.clan_redeeming,
                    ProPlanUnlockTarget::Clan(clan_id.unwrap_or(0)),
                    style,
                    cx,
                ))
            })
            .child(features_block(
                t(locale, "proPlan.clan.featuresTitle"),
                &CLAN_FEATURES,
                locale,
                style,
            ))
            .into_any_element();
        with_card_badges(
            card,
            vec![badge_overlay(
                false,
                pill(
                    t(locale, "proPlan.badge.forCommunity"),
                    style.badge_chip_bg(),
                    style.accent,
                ),
            )],
        )
    }

    fn redeem(&mut self, target: ProPlanUnlockTarget, cx: &mut Context<Self>) {
        let (input, busy) = match target {
            ProPlanUnlockTarget::User => (&self.user_code, self.user_redeeming),
            ProPlanUnlockTarget::Clan(_) => (&self.clan_code, self.clan_redeeming),
        };
        if busy {
            return;
        }
        let code = input.read(cx).value().trim().to_string();
        let clan_id = match target {
            ProPlanUnlockTarget::User => 0,
            ProPlanUnlockTarget::Clan(id) if id > 0 => id,
            ProPlanUnlockTarget::Clan(_) => {
                self.set_coupon_error(target, Some(coupon_error_text(&self.locale, 3)), cx);
                return;
            }
        };
        if code.is_empty() {
            self.set_coupon_error(target, Some(coupon_error_text(&self.locale, 3)), cx);
            return;
        }
        let Some(account) = AccountStore::try_global(cx) else {
            self.set_coupon_error(target, Some(coupon_error_text(&self.locale, 2)), cx);
            return;
        };
        match target {
            ProPlanUnlockTarget::User => {
                self.user_redeeming = true;
                self.user_coupon_error = None;
            }
            ProPlanUnlockTarget::Clan(_) => {
                self.clan_redeeming = true;
                self.clan_coupon_error = None;
            }
        }
        cx.notify();
        let task = account.update(cx, |store, cx| {
            store.redeem_pro_plan_coupon(code, clan_id, cx)
        });
        let target_for_task = target;
        let handle = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match target_for_task {
                    ProPlanUnlockTarget::User => this.user_redeeming = false,
                    ProPlanUnlockTarget::Clan(_) => this.clan_redeeming = false,
                }
                match result {
                    Ok(()) => {
                        apply_pro_plan_unlock_locally(target_for_task, cx);
                        this.set_coupon_error(target_for_task, None, cx);
                    }
                    Err(code) => {
                        this.set_coupon_error(
                            target_for_task,
                            Some(coupon_error_text(&this.locale, code)),
                            cx,
                        );
                    }
                }
            });
        });
        match target {
            ProPlanUnlockTarget::User => self.user_redeem_task = Some(handle),
            ProPlanUnlockTarget::Clan(_) => self.clan_redeem_task = Some(handle),
        }
    }

    fn set_coupon_error(
        &mut self,
        target: ProPlanUnlockTarget,
        message: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        match target {
            ProPlanUnlockTarget::User => self.user_coupon_error = message,
            ProPlanUnlockTarget::Clan(_) => self.clan_coupon_error = message,
        }
        cx.notify();
    }

    fn coupon_row(
        &self,
        id: &'static str,
        input: Entity<InputState>,
        error: Option<&SharedString>,
        busy: bool,
        target: ProPlanUnlockTarget,
        style: PlanStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let danger = cx.theme().danger_text;
        v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&input)))
                    .child(self.coupon_button(id, busy, target, style, cx)),
            )
            .when_some(error.cloned(), |el, message| {
                el.child(
                    div()
                        .w_full()
                        .text_size(px(12.))
                        .text_color(danger)
                        .whitespace_normal()
                        .child(message),
                )
            })
            .into_any_element()
    }

    fn coupon_button(
        &self,
        id: &'static str,
        busy: bool,
        target: ProPlanUnlockTarget,
        style: PlanStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = div()
            .id(id)
            .h(px(40.))
            .px(px(14.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(13.))
            .text_color(style.text)
            .border_1()
            .border_color(style.border)
            .bg(style.hover)
            .child(t(&self.locale, "proPlan.coupon.action"));
        if busy {
            button.opacity(0.45).cursor_not_allowed().into_any_element()
        } else {
            button
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                    this.redeem(target, cx);
                }))
                .into_any_element()
        }
    }

    fn cta_button(
        &self,
        id: &'static str,
        label: SharedString,
        current: bool,
        enabled: bool,
        filled: bool,
        style: PlanStyle,
        target: ProPlanUnlockTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if current {
            return div()
                .w_full()
                .h(px(44.))
                .rounded(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .bg(style.hover)
                .text_color(style.muted)
                .font_weight(FontWeight::SEMIBOLD)
                .child(t(&self.locale, "proPlan.currentPlan"))
                .into_any_element();
        }
        let mut button = div()
            .id(id)
            .w_full()
            .h(px(44.))
            .rounded(px(12.))
            .flex()
            .items_center()
            .justify_center()
            .font_weight(FontWeight::SEMIBOLD)
            .child(label);
        if filled {
            button = button.text_color(white()).bg(linear_gradient(
                90.,
                linear_color_stop(style.brand, 0.),
                linear_color_stop(style.brand_hover, 1.),
            ));
        } else {
            button = button
                .text_color(style.text)
                .border_1()
                .border_color(style.border_featured)
                .bg(style.hover);
        }
        if enabled {
            button
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.continue_to_confirm(target, window, cx);
                }))
                .into_any_element()
        } else {
            button.opacity(0.45).cursor_not_allowed().into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{coupon_message_key, pay_button_enabled};

    #[test]
    fn coupon_errors_map_status_codes() {
        assert_eq!(coupon_message_key(3), "proPlan.coupon.invalid");
        assert_eq!(coupon_message_key(5), "proPlan.coupon.notFound");
        assert_eq!(coupon_message_key(6), "proPlan.coupon.used");
        assert_eq!(coupon_message_key(7), "proPlan.coupon.forbidden");
        assert_eq!(coupon_message_key(2), "proPlan.coupon.failed");
        assert_eq!(coupon_message_key(13), "proPlan.coupon.failed");
    }

    #[test]
    fn pay_button_needs_the_wallet_to_cover_the_price() {
        let user_price = 500_000;
        let clan_price = 2_000_000;
        let enough_for_user = "500000000000";
        let enough_for_clan = "2000000000000";
        let short = "499999000000";

        assert!(pay_button_enabled(
            true,
            true,
            Some(enough_for_user),
            user_price
        ));
        assert!(!pay_button_enabled(true, true, Some(short), user_price));
        assert!(!pay_button_enabled(
            true,
            true,
            Some(enough_for_user),
            clan_price
        ));
        assert!(pay_button_enabled(
            true,
            true,
            Some(enough_for_clan),
            clan_price
        ));
        assert!(!pay_button_enabled(true, true, None, user_price));
        assert!(!pay_button_enabled(
            false,
            true,
            Some(enough_for_clan),
            clan_price
        ));
        assert!(!pay_button_enabled(
            true,
            false,
            Some(enough_for_clan),
            clan_price
        ));
    }
}
