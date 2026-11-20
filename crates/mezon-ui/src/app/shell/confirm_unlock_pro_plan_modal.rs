use gpui::{Context, FocusHandle, SharedString, Subscription, Window, div, prelude::*, px};
use mezon_store::{
    AccountStore, BadgeService, ProPlanUnlockTarget, TOKEN_DECIMAL_FACTOR, WalletStore,
};

use super::Shell;
use crate::components::primitives::{Button, ButtonVariants, Icon, IconName, h_flex, v_flex};
use crate::theme::ActiveTheme;

const CURRENCY_SYMBOL: &str = "đồng";

pub(super) struct ConfirmUnlockProPlanModal {
    pub(super) focus_handle: FocusHandle,
    pub(super) target: ProPlanUnlockTarget,
    pub(super) locale: String,
    pub(super) title: SharedString,
    pub(super) description: SharedString,
    pub(super) cancel_label: SharedString,
    pub(super) confirm_label: SharedString,
    pub(super) submitting: bool,
    _wallet_sub: Option<Subscription>,
}

impl ConfirmUnlockProPlanModal {
    pub(super) fn new(
        target: ProPlanUnlockTarget,
        locale: String,
        title: SharedString,
        description: SharedString,
        cancel_label: SharedString,
        confirm_label: SharedString,
        cx: &mut Context<Self>,
    ) -> Self {
        let wallet_sub = WalletStore::try_global(cx).map(|store| {
            cx.observe(&store, |_, _, cx| {
                cx.notify();
            })
        });
        Self {
            focus_handle: cx.focus_handle(),
            target,
            locale,
            title,
            description,
            cancel_label,
            confirm_label,
            submitting: false,
            _wallet_sub: wallet_sub,
        }
    }
}

fn format_thousands_i128(n: i128) -> String {
    let s = n.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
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

fn format_thousands(n: i64) -> String {
    format_thousands_i128(n as i128)
}

fn format_wallet_balance(scaled: &str) -> String {
    let value: i128 = scaled.trim().parse().unwrap_or(0);
    format_thousands_i128(value / TOKEN_DECIMAL_FACTOR)
}

impl ConfirmUnlockProPlanModal {
    fn confirm(&mut self, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let wallet_available = WalletStore::try_global(cx)
            .map(|wallet| wallet.read(cx).is_available())
            .unwrap_or(false);
        if !wallet_available {
            return;
        }
        let Some(sender_id) =
            BadgeService::try_global(cx).and_then(|b| b.read(cx).current_user_id(cx))
        else {
            return;
        };
        let sender = sender_id.0.to_string();
        let sender_username = AccountStore::try_global(cx)
            .and_then(|a| {
                a.read(cx)
                    .account
                    .as_ref()
                    .map(|acct| acct.username.clone())
            })
            .unwrap_or_default();
        let target = self.target;
        let locale = self.locale.clone();

        self.set_submitting(true, cx);

        cx.spawn(async move |this, cx| {
            let task = this
                .update(cx, |_, cx| {
                    WalletStore::global(cx).update(cx, |wallet, cx| {
                        wallet.unlock_pro_plan(target, sender, sender_username, cx)
                    })
                })
                .ok();
            let Some(task) = task else {
                let _ = this.update(cx, |this, cx| {
                    this.set_submitting(false, cx);
                });
                return;
            };
            let result = task.await;

            let ok = matches!(&result, Ok(response) if response.ok);
            if !ok {
                let _ = this.update(cx, |this, cx| {
                    this.set_submitting(false, cx);
                });
            }
            cx.update(|cx| {
                Shell::global(cx).update(cx, |shell, cx| match &result {
                    Ok(response) if response.ok => {
                        shell.set_modal_backdrop_dismissible(true);
                        shell.close_modal(cx);
                        shell.success(
                            mezon_i18n::t(&locale, "common.transferredSuccessfully").to_string(),
                            cx,
                        );
                    }
                    Ok(response) => {
                        let message = if response.error.is_empty() {
                            mezon_i18n::t(&locale, "proPlan.purchaseFailed").to_string()
                        } else {
                            response.error.clone()
                        };
                        shell.error(message, cx);
                    }
                    Err(message) => shell.error(message.clone(), cx),
                });
            });
        })
        .detach();
    }

    fn set_submitting(&mut self, submitting: bool, cx: &mut Context<Self>) {
        self.submitting = submitting;
        Shell::global(cx).update(cx, |shell, _| {
            shell.set_modal_backdrop_dismissible(!submitting);
        });
        cx.notify();
    }
}

impl Render for ConfirmUnlockProPlanModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let submitting = self.submitting;
        let text_primary = theme.text_primary;
        let text_secondary = theme.text_secondary;
        let balance = WalletStore::try_global(cx)
            .and_then(|wallet| wallet.read(cx).balance().map(format_wallet_balance))
            .unwrap_or_else(|| "0".to_string());
        let balance_label = format!(
            "{}: {} {CURRENCY_SYMBOL}",
            mezon_i18n::t(&self.locale, "userProfile.statusProfile.balance"),
            balance
        );

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|this, _: &::menu::Cancel, window, cx| {
                if this.submitting {
                    return;
                }
                Shell::global(cx).update(cx, |shell, cx| shell.dismiss_modal(window, cx));
            }))
            .w(px(400.))
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg_floating)
            .shadow_lg()
            .child(
                v_flex()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(20.))
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(15.))
                            .text_color(theme.text_primary)
                            .child(self.description.clone()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .px_2()
                            .py(px(6.))
                            .child(
                                Icon::new(IconName::Wallet)
                                    .size(px(16.))
                                    .text_color(text_secondary),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(text_primary)
                                    .child(balance_label),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .items_center()
                    .gap_4()
                    .p(px(16.))
                    .bg(theme.bg_secondary)
                    .child(
                        Button::new("confirm-unlock-pro-plan-cancel")
                            .label(self.cancel_label.clone())
                            .ghost()
                            .disabled(submitting)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.submitting {
                                    return;
                                }
                                Shell::global(cx)
                                    .update(cx, |shell, cx| shell.dismiss_modal(window, cx));
                            })),
                    )
                    .child(
                        Button::new("confirm-unlock-pro-plan-confirm")
                            .label(self.confirm_label.clone())
                            .disabled(submitting)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.confirm(cx);
                            })),
                    ),
            )
    }
}

pub(super) fn pro_plan_description(locale: &str, amount: i64) -> SharedString {
    let amount = format!("{}đ", format_thousands(amount));
    mezon_i18n::t(locale, "proPlan.confirmDescription")
        .replace("{{amount}}", &amount)
        .into()
}
