use gpui::{
    App, ClickEvent, Context, DismissEvent, Entity, FocusHandle, Focusable, MouseButton,
    MouseDownEvent, Point, SharedString, Subscription, Window, anchored, deferred, div, prelude::*,
    px,
};

use crate::chat::profile_badges::{UserDecor, decorate_avatar, name_pro_badge, resolve_user_decor};
use crate::components::compositions::footer_profile_popup::FooterProfilePopup;
use crate::components::primitives::{Avatar, Icon, IconName};
use crate::image_cache::{LruImageCache, shared_small_avatar_cache};
use crate::theme::ActiveTheme;
use crate::util::user_status::{presence_badge_element, status_label_key};
use mezon_store::{
    AccountStore, AuthState, DecorationEvent, DecorationStore, DmAvatarPresence, Settings, UserId,
    UserPresence, current_user_status,
};

fn on_settings_click() -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
        crate::router::navigate(cx, crate::router::Route::SettingsAccount);
    }
}

pub struct UserInfoBar {
    auth_state: Entity<AuthState>,
    account_store: Entity<AccountStore>,
    settings: Option<Entity<Settings>>,
    user_id: Option<UserId>,
    decor: UserDecor,
    avatar_image_cache: Entity<LruImageCache>,
    display_name: SharedString,
    status: UserPresence,
    user_status: SharedString,
    avatar_src: SharedString,
    avatar_raw: SharedString,
    profile_popup: Option<Entity<FooterProfilePopup>>,
    _popup_sub: Option<Subscription>,
    popup_prev_focus: Option<FocusHandle>,
    _decor_sub: Option<Subscription>,
}

impl UserInfoBar {
    pub fn new(auth_state: Entity<AuthState>, cx: &mut Context<Self>) -> Self {
        let account_store = AccountStore::global(cx);
        let settings = Settings::try_global(cx);
        cx.observe(&auth_state, |this, _, cx| {
            let changed = this.sync_display_name(cx) | this.sync_user_id(cx) | this.sync_decor(cx);
            if changed {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&account_store, |this, _, cx| {
            let changed = this.sync_avatar(cx)
                | this.sync_status(cx)
                | this.sync_display_name(cx)
                | this.sync_user_id(cx)
                | this.sync_decor(cx);
            if changed {
                cx.notify();
            }
        })
        .detach();
        account_store.update(cx, |store, cx| store.ensure_account(cx));
        let user_id = Self::read_user_id(&account_store, &auth_state, cx);
        let decor = user_id
            .map(|id| resolve_user_decor(id, cx))
            .unwrap_or_default();
        let display_name = Self::read_display_name(&account_store, &auth_state, cx);
        let decor_sub = DecorationStore::try_global(cx).map(|store| {
            cx.subscribe(&store, |this, _, event: &DecorationEvent, cx| {
                if let DecorationEvent::Changed { user_ids } = event
                    && this.user_id.is_some_and(|id| user_ids.contains(&id))
                    && this.sync_decor(cx)
                {
                    cx.notify();
                }
            })
        });
        let mut bar = Self {
            auth_state,
            account_store,
            settings,
            user_id,
            decor,
            avatar_image_cache: shared_small_avatar_cache(cx),
            display_name,
            status: UserPresence::default(),
            user_status: SharedString::default(),
            avatar_src: SharedString::default(),
            avatar_raw: SharedString::default(),
            profile_popup: None,
            _popup_sub: None,
            popup_prev_focus: None,
            _decor_sub: decor_sub,
        };
        bar.sync_avatar(cx);
        bar.sync_status(cx);
        bar
    }

    fn sync_status(&mut self, cx: &App) -> bool {
        let status = current_user_status(cx)
            .map(|(_, status)| status)
            .unwrap_or_default();
        let custom = SharedString::from(status.custom_status);
        if self.status == status.presence && self.user_status == custom {
            return false;
        }
        self.status = status.presence;
        self.user_status = custom;
        true
    }

    fn toggle_profile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_popup.is_some() {
            self.close_profile_popup(window, cx);
            return;
        }
        let popup = cx.new(|cx| FooterProfilePopup::new(window, cx));
        self._popup_sub =
            Some(
                cx.subscribe_in(&popup, window, |this, _, _: &DismissEvent, window, cx| {
                    this.close_profile_popup(window, cx);
                }),
            );
        self.popup_prev_focus = window.focused(cx);
        let popup_focus = popup.focus_handle(cx);
        self.profile_popup = Some(popup);
        window.focus(&popup_focus, cx);
        cx.notify();
    }

    fn close_profile_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.profile_popup.take() else {
            return;
        };
        self._popup_sub = None;
        let prev_focus = self.popup_prev_focus.take();
        let popup_had_focus =
            popup.focus_handle(cx).contains_focused(window, cx) || window.focused(cx).is_none();
        if popup_had_focus && let Some(prev_focus) = prev_focus {
            window.focus(&prev_focus, cx);
        }
        cx.notify();
    }

    fn sync_avatar(&mut self, cx: &App) -> bool {
        let prev_src = self.avatar_src.clone();
        let prev_raw = self.avatar_raw.clone();
        let raw = self
            .account_store
            .read(cx)
            .account
            .as_ref()
            .and_then(|account| account.avatar_url.clone())
            .unwrap_or_default();
        self.avatar_src = if raw.is_empty() {
            SharedString::default()
        } else {
            SharedString::from(crate::util::imgproxy::avatar_url(cx, &raw))
        };
        self.avatar_raw = SharedString::from(raw);
        self.avatar_src != prev_src || self.avatar_raw != prev_raw
    }

    fn read_display_name(
        account_store: &Entity<AccountStore>,
        auth_state: &Entity<AuthState>,
        cx: &App,
    ) -> SharedString {
        if let Some(account) = account_store.read(cx).account.as_ref() {
            let name = if account.display_name.is_empty() {
                account.username.clone()
            } else {
                account.display_name.clone()
            };
            if !name.is_empty() {
                return SharedString::from(name);
            }
        }
        match auth_state.read(cx) {
            AuthState::Authenticated(session) => SharedString::from(session.username.clone()),
            _ => SharedString::from("Unknown"),
        }
    }

    fn read_user_id(
        account_store: &Entity<AccountStore>,
        auth_state: &Entity<AuthState>,
        cx: &App,
    ) -> Option<UserId> {
        if let Some(account) = account_store.read(cx).account.as_ref()
            && account.user_id > 0
        {
            return Some(UserId(account.user_id));
        }
        match auth_state.read(cx) {
            AuthState::Authenticated(session) | AuthState::Connecting(session) => session
                .user_id
                .parse::<i64>()
                .ok()
                .filter(|&id| id > 0)
                .map(UserId),
            _ => None,
        }
    }

    fn sync_user_id(&mut self, cx: &App) -> bool {
        let user_id = Self::read_user_id(&self.account_store, &self.auth_state, cx);
        if self.user_id == user_id {
            return false;
        }
        self.user_id = user_id;
        true
    }

    fn sync_decor(&mut self, cx: &App) -> bool {
        let decor = self
            .user_id
            .map(|id| resolve_user_decor(id, cx))
            .unwrap_or_default();
        if self.decor == decor {
            return false;
        }
        self.decor = decor;
        true
    }

    fn sync_display_name(&mut self, cx: &App) -> bool {
        let display_name = Self::read_display_name(&self.account_store, &self.auth_state, cx);
        if self.display_name == display_name {
            return false;
        }
        self.display_name = display_name;
        true
    }
}

impl Render for UserInfoBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let decor = self.decor;
        let locale = self
            .settings
            .as_ref()
            .map_or("en", |settings| settings.read(cx).language.as_str());
        let pro_badge = name_pro_badge("user-info-bar-pro", decor.pro, locale, cx);
        let theme = cx.theme();
        let presence_badge = DmAvatarPresence::from(self.status);
        let subtitle: SharedString = if self.user_status.is_empty() {
            SharedString::new_static(mezon_i18n::t(locale, status_label_key(self.status)))
        } else {
            self.user_status.clone()
        };

        let mut settings_btn = div()
            .id(SharedString::from("settings-btn"))
            .cursor_pointer()
            .p_1()
            .rounded_md()
            .hover(|s| s.bg(theme.tokens.bg_item_hover))
            .child(Icon::new(IconName::Settings).size(px(20.0)).selected(false));
        settings_btn.interactivity().on_click(on_settings_click());

        let mut avatar = Avatar::new()
            .size_px(px(32.0))
            .image_cache(self.avatar_image_cache.clone());
        if !self.avatar_src.is_empty() {
            avatar = avatar.src(self.avatar_src.clone());
            if !self.avatar_raw.is_empty() && self.avatar_raw != self.avatar_src {
                avatar = avatar.fallback_src(self.avatar_raw.clone());
            }
        } else if !self.avatar_raw.is_empty() {
            avatar = avatar.src(self.avatar_raw.clone());
        }
        let avatar = decorate_avatar(
            avatar,
            px(32.0),
            decor.frame,
            self.avatar_image_cache.clone(),
        );

        div()
            .relative()
            .children(crate::tour::probe(crate::tour::TourAnchor::UserInfoBar))
            .w_full()
            .min_h(px(56.0))
            .when_some(self.profile_popup.clone(), |bar, popup| {
                bar.child(deferred(anchored().position(Point::default()).child(
                    div().w(px(100000.)).h(px(100000.)).occlude().on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            this.close_profile_popup(window, cx);
                        }),
                    ),
                )))
                .child(deferred(
                    div()
                        .absolute()
                        .bottom_full()
                        .left(px(8.))
                        .mb_2()
                        .child(popup),
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .gap_2()
                    .pl_2()
                    .pr_4()
                    .py_2()
                    .child(
                        div()
                            .id(SharedString::from("footer-profile-open"))
                            .flex()
                            .flex_1()
                            .h(px(40.0))
                            .items_center()
                            .gap_3()
                            .pl_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.tokens.bg_item_hover))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.toggle_profile_popup(window, cx);
                            }))
                            .child(
                                div()
                                    .relative()
                                    .child(avatar)
                                    .children(presence_badge_element(
                                        presence_badge,
                                        theme.tokens.bg_surface,
                                        theme,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .max_w(px(150.))
                                            .min_w_0()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_sm()
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.text_primary)
                                                    .child(self.display_name.clone()),
                                            )
                                            .when_some(pro_badge, |row, badge| {
                                                row.child(
                                                    div().ml(px(4.)).flex_shrink_0().child(badge),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(150.))
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(theme.text_muted)
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .child(settings_btn),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{AppContext, TestAppContext};
    use mezon_store::{AccountStore, AuthState, RealtimeDispatch, UserAccount, UserId};

    use super::UserInfoBar;

    #[gpui::test]
    fn read_user_id_prefers_account_then_session_then_none(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let api = Arc::new(mezon_client::AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            RealtimeDispatch::init(api.clone(), cx);
            let account_store = AccountStore::init(api, cx);
            account_store.update(cx, |store, _| store.account = None);
            let auth_state = cx.new(|_| AuthState::NotAuthenticated);

            assert_eq!(
                UserInfoBar::read_user_id(&account_store, &auth_state, cx),
                None
            );

            auth_state.update(cx, |state, _| {
                *state = AuthState::Authenticated(mezon_client::Session {
                    user_id: "42".to_string(),
                    ..Default::default()
                });
            });
            assert_eq!(
                UserInfoBar::read_user_id(&account_store, &auth_state, cx),
                Some(UserId(42))
            );

            account_store.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id: 99,
                    ..Default::default()
                });
            });
            assert_eq!(
                UserInfoBar::read_user_id(&account_store, &auth_state, cx),
                Some(UserId(99))
            );
        });
    }
}
