use gpui::{App, Context, FocusHandle, FontWeight, SharedString, Window, div, prelude::*, px};

use super::Shell;
use crate::components::primitives::{Button, ButtonVariants, Icon, IconName, h_flex, v_flex};
use crate::theme::ActiveTheme;

pub(super) struct LongMessageModal {
    pub(super) focus_handle: FocusHandle,
    pub(super) title: SharedString,
    pub(super) description: SharedString,
    pub(super) size_label: SharedString,
    pub(super) chars_label: SharedString,
    pub(super) cancel_label: SharedString,
    pub(super) convert_label: SharedString,
    pub(super) on_confirm: Option<Box<dyn FnOnce(&mut Window, &mut App)>>,
    pub(super) on_cancel: Option<Box<dyn FnOnce(&mut Window, &mut App)>>,
}

impl LongMessageModal {
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Shell::global(cx).update(cx, |shell, cx| shell.dismiss_modal(window, cx));
        if let Some(on_confirm) = self.on_confirm.take() {
            on_confirm(window, cx);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Shell::global(cx).update(cx, |shell, cx| shell.dismiss_modal(window, cx));
        if let Some(on_cancel) = self.on_cancel.take() {
            on_cancel(window, cx);
        }
    }
}

impl Render for LongMessageModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tokens = &theme.tokens;

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(cx.listener(|this, _: &::menu::Cancel, window, cx| {
                this.cancel(window, cx);
            }))
            .on_action(cx.listener(|this, _: &::menu::Confirm, window, cx| {
                this.confirm(window, cx);
            }))
            .w(px(440.))
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(tokens.theme_setting_primary)
            .shadow_lg()
            .overflow_hidden()
            .child(
                v_flex()
                    .px(px(16.))
                    .pt(px(16.))
                    .pb(px(20.))
                    .gap_3()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_theme_primary)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(tokens.text_theme_primary)
                            .child(self.description.clone()),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .p(px(12.))
                            .rounded_lg()
                            .bg(tokens.theme_setting_nav)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(40.))
                                    .rounded_full()
                                    .bg(tokens.button_theme_primary)
                                    .flex_none()
                                    .child(
                                        Icon::new(IconName::FileText)
                                            .size(px(20.))
                                            .text_color(gpui::white()),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tokens.text_theme_primary)
                                            .truncate()
                                            .child(".txt"),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .text_xs()
                                            .text_color(tokens.text_theme_primary)
                                            .child(self.size_label.clone())
                                            .child("·")
                                            .child(self.chars_label.clone()),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .items_center()
                    .gap_3()
                    .p(px(16.))
                    .bg(tokens.theme_setting_nav)
                    .child(
                        Button::new("long-message-cancel")
                            .label(self.cancel_label.clone())
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel(window, cx);
                            })),
                    )
                    .child(
                        Button::new("long-message-convert")
                            .label(self.convert_label.clone())
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm(window, cx);
                            })),
                    ),
            )
    }
}
