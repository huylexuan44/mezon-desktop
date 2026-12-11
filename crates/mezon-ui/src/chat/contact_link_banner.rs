use gpui::{App, Context, Entity, FontWeight, Subscription, Window, div, prelude::*, px};
use mezon_store::{
    AccountStore, MissingContact, Settings, contact_link_now_ms, schedule_settings_save,
};

use crate::components::primitives::{Button, ButtonVariants, Icon, IconName, Sizable, Size};
use crate::settings::email_modal::EmailModal;
use crate::settings::phone_modal::PhoneModal;
use crate::theme::ActiveTheme;

pub(crate) struct ContactLinkBannerView {
    settings: Entity<Settings>,
    _account_sub: Subscription,
    _settings_sub: Subscription,
}

impl ContactLinkBannerView {
    pub(crate) fn new(settings: Entity<Settings>, cx: &mut Context<Self>) -> Self {
        let account_sub = cx.observe(&AccountStore::global(cx), |_, _, cx| cx.notify());
        let settings_sub = cx.observe(&settings, |_, _, cx| cx.notify());
        Self {
            settings,
            _account_sub: account_sub,
            _settings_sub: settings_sub,
        }
    }

    fn due_contact(&self, cx: &App) -> Option<(i64, MissingContact)> {
        let store = AccountStore::global(cx).read(cx);
        if !store.loaded_from_server() {
            return None;
        }
        let account = store.account.as_ref()?;
        let contact = self.settings.read(cx).due_contact_link(
            account.user_id,
            account.email.as_deref(),
            account.phone_number.as_deref(),
            contact_link_now_ms(),
        )?;
        Some((account.user_id, contact))
    }

    fn open(&mut self, contact: MissingContact, window: &mut Window, cx: &mut Context<Self>) {
        let locale = self.settings.read(cx).language.clone();
        match contact {
            MissingContact::Email => EmailModal::open(locale, window, cx),
            MissingContact::Phone => PhoneModal::open(locale, window, cx),
        }
    }

    fn close(&mut self, user_id: i64, contact: MissingContact, cx: &mut Context<Self>) {
        self.settings.update(cx, |settings, _| {
            settings.snooze_contact_link(user_id, contact, contact_link_now_ms());
        });
        schedule_settings_save(&self.settings, cx);
        cx.notify();
    }
}

impl Render for ContactLinkBannerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((user_id, contact)) = self.due_contact(cx) else {
            return div().into_any_element();
        };
        let locale = self.settings.read(cx).language.clone();
        let (icon, title_key, message_key) = match contact {
            MissingContact::Email => (
                IconName::Mail,
                "chat.contactLinkReminder.emailTitle",
                "chat.contactLinkReminder.emailMessage",
            ),
            MissingContact::Phone => (
                IconName::DeviceMobile,
                "chat.contactLinkReminder.phoneTitle",
                "chat.contactLinkReminder.phoneMessage",
            ),
        };
        let title = mezon_i18n::t(&locale, title_key);
        let message = mezon_i18n::t(&locale, message_key);
        let theme = cx.theme();
        let hover_bg = theme.bg_hover;

        div()
            .id("contact-link-banner")
            .flex()
            .flex_row()
            .flex_none()
            .mt(px(4.))
            .ml(px(6.))
            .mr(px(6.))
            .h(px(48.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .size_full()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.bg_secondary)
                    .overflow_hidden()
                    .child(
                        div()
                            .id("contact-link-banner-open")
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .gap(px(10.))
                            .px(px(12.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open(contact, window, cx)
                            }))
                            .child(
                                Icon::new(icon)
                                    .size(px(20.))
                                    .text_color(theme.tokens.text_theme_primary),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.tokens.text_theme_primary)
                                            .truncate()
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.tokens.text_secondary)
                                            .truncate()
                                            .child(message),
                                    ),
                            ),
                    )
                    .child(
                        div().flex_none().px(px(6.)).child(
                            Button::new("contact-link-banner-close")
                                .icon(Icon::new(IconName::Close).size(px(20.)))
                                .with_size(Size::Small)
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close(user_id, contact, cx)
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }
}
