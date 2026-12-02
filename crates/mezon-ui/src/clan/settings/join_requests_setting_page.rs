use gpui::{
    App, Context, Entity, FontWeight, Render, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use mezon_store::{
    CLAN_JOIN_MODE_INSTANT, CLAN_JOIN_MODE_REQUEST_APPROVAL, ClanId, ClanList, JoinPendingItem,
    Settings, UserId,
};
use ui::utils::{DateTimeType, format_distance_from_now};

use crate::app::shell::Shell;
use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_user_decor,
};
use crate::components::primitives::{
    Avatar, Button, ButtonVariants, Sizable, Size, UnsavedChangesBar, h_flex, v_flex,
};
use crate::image_cache::{LruImageCache, shared_small_avatar_cache};
use crate::theme::{ActiveTheme, Theme};

const PAGE_LIMIT: i32 = 50;

fn join_requests_contain_user(items: &[JoinPendingItem], matches: impl Fn(UserId) -> bool) -> bool {
    items.iter().any(|item| matches(item.user_id))
}

pub struct JoinRequestsSettingPage {
    clan_id: ClanId,
    clan_list: Entity<ClanList>,
    settings: Entity<Settings>,
    saved_join_mode: i32,
    draft_join_mode: i32,
    saving_join_mode: bool,
    items: Vec<JoinPendingItem>,
    cursor: String,
    loading: bool,
    loading_more: bool,
    fetch_failed: bool,
    reviewing_user: Option<UserId>,
    avatar_cache: Entity<LruImageCache>,
    _clan_sub: Subscription,
    _decor_subs: Vec<Subscription>,
    _fetch_task: Option<Task<()>>,
    _review_task: Option<Task<()>>,
}

impl JoinRequestsSettingPage {
    pub fn new(
        clan_id: ClanId,
        clan_list: Entity<ClanList>,
        settings: Entity<Settings>,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved_join_mode = clan_list
            .read(cx)
            .clan_by_id(clan_id)
            .map(|c| c.join_mode)
            .unwrap_or(CLAN_JOIN_MODE_INSTANT);
        let clan_sub = cx.observe(&clan_list, move |this, list, cx| {
            if this.saving_join_mode {
                return;
            }
            if let Some(clan) = list.read(cx).clan_by_id(clan_id)
                && sync_join_mode(
                    &mut this.draft_join_mode,
                    &mut this.saved_join_mode,
                    clan.join_mode,
                )
            {
                cx.notify();
            }
        });
        let avatar_cache = shared_small_avatar_cache(cx);
        let decor_subs = subscribe_user_decor(cx, |this, matches| {
            join_requests_contain_user(&this.items, matches)
        });
        let mut this = Self {
            clan_id,
            clan_list,
            settings,
            saved_join_mode,
            draft_join_mode: saved_join_mode,
            saving_join_mode: false,
            items: Vec::new(),
            cursor: String::new(),
            loading: true,
            loading_more: false,
            fetch_failed: false,
            reviewing_user: None,
            avatar_cache,
            _clan_sub: clan_sub,
            _decor_subs: decor_subs,
            _fetch_task: None,
            _review_task: None,
        };
        this.fetch_requests(String::new(), false, cx);
        this
    }

    pub fn release(&mut self) {
        self._fetch_task.take();
        self._review_task.take();
    }

    pub fn should_show_save_bar(&self) -> bool {
        self.draft_join_mode != self.saved_join_mode
    }

    pub fn is_saving(&self) -> bool {
        self.saving_join_mode
    }

    pub fn select_join_mode(&mut self, next_mode: i32, cx: &mut Context<Self>) {
        if self.saving_join_mode || self.draft_join_mode == next_mode {
            return;
        }
        self.draft_join_mode = next_mode;
        cx.notify();
    }

    pub fn reset_join_mode(&mut self, cx: &mut Context<Self>) {
        if self.saving_join_mode || self.draft_join_mode == self.saved_join_mode {
            return;
        }
        self.draft_join_mode = self.saved_join_mode;
        cx.notify();
    }

    pub fn save_join_mode(&mut self, cx: &mut Context<Self>) {
        if self.saving_join_mode || self.draft_join_mode == self.saved_join_mode {
            return;
        }
        let target_mode = self.draft_join_mode;
        self.saving_join_mode = true;
        cx.notify();

        let clan_id = self.clan_id;
        let locale = self.settings.read(cx).language.clone();
        let save_task = self.clan_list.update(cx, |store, cx| {
            store.update_join_mode(clan_id, target_mode, cx)
        });
        cx.spawn(async move |this, cx| {
            let result = save_task.await;
            let succeeded = result.is_ok();
            if let Err(err) = &result {
                tracing::error!("update join_mode failed: {err}");
            }
            let _ = this.update(cx, |this, cx| {
                this.saving_join_mode = false;
                if succeeded {
                    this.saved_join_mode = target_mode;
                }
                cx.notify();
            });
            cx.update(|cx| {
                Shell::global(cx).update(cx, |shell, cx| {
                    if succeeded {
                        shell.success(
                            mezon_i18n::t(&locale, "clanOverviewSetting.toast.saveSuccess")
                                .to_string(),
                            cx,
                        );
                    } else {
                        let message = mezon_i18n::t(&locale, "clanOverviewSetting.toast.saveError")
                            .to_string();
                        shell.error(message, cx);
                    }
                });
            });
        })
        .detach();
    }

    fn fetch_requests(&mut self, next_cursor: String, append: bool, cx: &mut Context<Self>) {
        if append {
            if self.loading_more {
                return;
            }
            self.loading_more = true;
        } else {
            self.loading = true;
            self.fetch_failed = false;
        }
        cx.notify();

        let clan_id = self.clan_id;
        let locale = self.settings.read(cx).language.clone();
        self._fetch_task = Some(cx.spawn(async move |this, cx| {
            let task = this
                .update(cx, |this, cx| {
                    this.clan_list.update(cx, |store, cx| {
                        store.list_join_pending(clan_id, PAGE_LIMIT, next_cursor, cx)
                    })
                })
                .ok();
            let Some(task) = task else {
                return;
            };
            let result = task.await;
            let show_append_error = append && result.is_err();
            let _ = this.update(cx, |this, cx| {
                if append {
                    this.loading_more = false;
                } else {
                    this.loading = false;
                }
                match result {
                    Ok(page) => {
                        this.fetch_failed = false;
                        if append {
                            this.items.extend(page.items);
                        } else {
                            this.items = page.items;
                        }
                        this.cursor = page.cursor;
                    }
                    Err(err) => {
                        tracing::error!("list join pending failed: {err}");
                        if !append {
                            this.items.clear();
                            this.cursor.clear();
                            this.fetch_failed = true;
                        }
                    }
                }
                cx.notify();
            });
            if show_append_error {
                cx.update(|cx| {
                    Shell::global(cx).update(cx, |shell, cx| {
                        let message =
                            mezon_i18n::t(&locale, "clanSettings.joinRequests.fetchError")
                                .to_string();
                        shell.error(message, cx);
                    });
                });
            }
        }));
    }

    fn review_request(&mut self, user_id: UserId, approve: bool, cx: &mut Context<Self>) {
        if self.reviewing_user.is_some() {
            return;
        }
        self.reviewing_user = Some(user_id);
        cx.notify();

        let clan_id = self.clan_id;
        let locale = self.settings.read(cx).language.clone();
        self._review_task = Some(cx.spawn(async move |this, cx| {
            let task = this
                .update(cx, |this, cx| {
                    this.clan_list.update(cx, |store, cx| {
                        store.review_join_pending(clan_id, user_id, approve, cx)
                    })
                })
                .ok();
            let Some(task) = task else {
                return;
            };
            let result = task.await;
            let success = result.is_ok();
            let _ = this.update(cx, |this, cx| {
                this.reviewing_user = None;
                if result.is_ok() {
                    this.items.retain(|item| item.user_id != user_id);
                } else if let Err(err) = &result {
                    tracing::error!("review join pending failed: {err}");
                }
                cx.notify();
            });
            cx.update(|cx| {
                Shell::global(cx).update(cx, |shell, cx| {
                    if success {
                        let key = if approve {
                            "clanSettings.joinRequests.approveSuccess"
                        } else {
                            "clanSettings.joinRequests.rejectSuccess"
                        };
                        shell.success(mezon_i18n::t(&locale, key).to_string(), cx);
                    } else {
                        let message =
                            mezon_i18n::t(&locale, "clanSettings.joinRequests.reviewError")
                                .to_string();
                        shell.error(message, cx);
                    }
                });
            });
        }));
    }

    fn format_requested_subtitle(timestamp_sec: u32, locale: &str) -> Option<SharedString> {
        if timestamp_sec == 0 {
            return None;
        }
        let prefix = mezon_i18n::t(locale, "clanSettings.joinRequests.requested");
        let ts = i64::from(timestamp_sec);
        let now = chrono::Local::now().timestamp();
        let diff = now.saturating_sub(ts);
        let time_ago = if diff <= 1 {
            mezon_i18n::t(locale, "common.justNow").to_string()
        } else {
            let utc = chrono::DateTime::from_timestamp(ts, 0)?;
            let naive = utc.with_timezone(&chrono::Local).naive_local();
            format_distance_from_now(DateTimeType::Naive(naive), false, true, false)
        };
        Some(format!("{prefix} {time_ago}").into())
    }

    fn render_join_mode_option(
        &self,
        id: &'static str,
        mode: i32,
        title: SharedString,
        description: SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.draft_join_mode == mode;
        let disabled = self.saving_join_mode;
        let indicator_border = if selected {
            theme.text_primary
        } else {
            theme.border
        };
        let card_bg = if selected {
            theme.bg_hover
        } else {
            theme.tokens.theme_setting_nav
        };
        let card_border = if selected {
            theme.text_primary
        } else {
            theme.border
        };

        h_flex()
            .id(id)
            .w_full()
            .items_start()
            .gap_3()
            .p(px(12.0))
            .rounded_md()
            .border_1()
            .border_color(card_border)
            .bg(card_bg)
            .when(disabled, |el| el.opacity(0.6))
            .when(!disabled, |el| {
                el.cursor_pointer().hover(|s| s.bg(theme.bg_hover))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_join_mode(mode, cx);
            }))
            .child(
                div()
                    .mt(px(2.0))
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_2()
                    .border_color(indicator_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |el| {
                        el.child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .bg(theme.text_primary),
                        )
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme.text_secondary)
                            .child(description),
                    ),
            )
    }

    fn render_row(
        &self,
        index: usize,
        item: &JoinPendingItem,
        locale: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let user_id = item.user_id;
        let primary_name: SharedString = if !item.display_name.trim().is_empty() {
            item.display_name.trim().to_string().into()
        } else if !item.username.trim().is_empty() {
            item.username.trim().to_string().into()
        } else {
            user_id.get().to_string().into()
        };
        let secondary_username: Option<SharedString> = if !item.username.trim().is_empty()
            && !item.display_name.trim().is_empty()
            && item.username.trim() != item.display_name.trim()
        {
            Some(format!("@{}", item.username.trim()).into())
        } else {
            None
        };
        let subtitle = Self::format_requested_subtitle(item.create_time_seconds, locale);
        let decor = resolve_user_decor(user_id, cx);
        let mut avatar = Avatar::new()
            .size_px(px(40.0))
            .image_cache(self.avatar_cache.clone());
        if !item.avatar_url.is_empty() {
            avatar = avatar.src(item.avatar_url.clone());
        }
        let avatar = decorate_avatar(avatar, px(40.0), decor.frame, self.avatar_cache.clone());
        let pro_badge = name_pro_badge(
            ("join-request-pro", user_id.get() as usize),
            decor.pro,
            locale,
            cx,
        );
        let any_busy = self.reviewing_user.is_some();

        h_flex()
            .id(("join-request-row", index))
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(12.0))
            .rounded_lg()
            .bg(theme.tokens.bg_item_theme_hover)
            .shadow_sm()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(12.0))
                    .child(avatar)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .child(
                                h_flex()
                                    .min_w(px(0.0))
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        h_flex()
                                            .min_w(px(0.0))
                                            .items_center()
                                            .child(
                                                div()
                                                    .min_w(px(0.0))
                                                    .text_base()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_primary)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .child(primary_name),
                                            )
                                            .when_some(pro_badge, |el, badge| {
                                                el.child(
                                                    div().ml(px(4.)).flex_shrink_0().child(badge),
                                                )
                                            }),
                                    )
                                    .when_some(secondary_username, |el, username| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.text_secondary)
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(username),
                                        )
                                    }),
                            )
                            .when_some(subtitle, |el, sub| {
                                el.child(
                                    div().text_xs().text_color(theme.text_secondary).child(sub),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(format!("join-request-reject-{}", user_id.get()))
                            .label(mezon_i18n::t(locale, "clanSettings.joinRequests.reject"))
                            .danger()
                            .with_size(Size::Small)
                            .disabled(any_busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.review_request(user_id, false, cx);
                            })),
                    )
                    .child(
                        Button::new(format!("join-request-approve-{}", user_id.get()))
                            .label(mezon_i18n::t(locale, "clanSettings.joinRequests.approve"))
                            .primary()
                            .with_size(Size::Small)
                            .disabled(any_busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.review_request(user_id, true, cx);
                            })),
                    ),
            )
    }
}

impl Render for JoinRequestsSettingPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let locale = self.settings.read(cx).language.clone();
        let next_cursor = self.cursor.clone();

        let is_community = self
            .clan_list
            .read(cx)
            .clan_by_id(self.clan_id)
            .is_some_and(|c| c.is_community);

        let join_mode_section = v_flex()
            .w_full()
            .gap_2()
            .mb(px(28.0))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text_primary)
                    .mb(px(4.0))
                    .child(mezon_i18n::t(&locale, "clanSettings.joinMode.title").to_uppercase()),
            )
            .child(self.render_join_mode_option(
                "join-mode-instant",
                CLAN_JOIN_MODE_INSTANT,
                mezon_i18n::t(&locale, "clanSettings.joinMode.instantTitle").into(),
                mezon_i18n::t(&locale, "clanSettings.joinMode.instantDesc").into(),
                &theme,
                cx,
            ))
            .child(self.render_join_mode_option(
                "join-mode-request-approval",
                CLAN_JOIN_MODE_REQUEST_APPROVAL,
                mezon_i18n::t(&locale, "clanSettings.joinMode.requestTitle").into(),
                mezon_i18n::t(&locale, "clanSettings.joinMode.requestDesc").into(),
                &theme,
                cx,
            ))
            .child(
                div()
                    .mt(px(4.0))
                    .text_xs()
                    .when(is_community, |el| {
                        el.px(px(10.0))
                            .py(px(8.0))
                            .rounded_md()
                            .border_1()
                            .border_color(theme.status_idle)
                            .text_color(theme.status_idle)
                    })
                    .when(!is_community, |el| el.text_color(theme.text_secondary))
                    .child(mezon_i18n::t(
                        &locale,
                        "clanSettings.joinMode.communityNote",
                    )),
            );

        let header = h_flex()
            .w_full()
            .items_start()
            .justify_between()
            .gap(px(12.0))
            .mb(px(20.0))
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .text_color(theme.text_secondary)
                    .child(mezon_i18n::t(
                        &locale,
                        "clanSettings.joinRequests.description",
                    )),
            )
            .child(
                Button::new("join-requests-refresh")
                    .label(mezon_i18n::t(&locale, "clanSettings.joinRequests.refresh"))
                    .ghost()
                    .with_size(Size::Small)
                    .disabled(self.loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.fetch_requests(String::new(), false, cx);
                    })),
            );

        let body = if self.loading {
            v_flex()
                .items_center()
                .justify_center()
                .py(px(48.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text_secondary)
                        .child(mezon_i18n::t(&locale, "clanSettings.joinRequests.loading")),
                )
                .into_any_element()
        } else if self.fetch_failed {
            v_flex()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .py(px(48.0))
                .child(
                    div()
                        .text_base()
                        .text_color(theme.status_dnd)
                        .text_center()
                        .child(mezon_i18n::t(
                            &locale,
                            "clanSettings.joinRequests.fetchError",
                        )),
                )
                .child(
                    Button::new("join-requests-retry")
                        .label(mezon_i18n::t(&locale, "clanSettings.joinRequests.retry"))
                        .with_size(Size::Medium)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.fetch_requests(String::new(), false, cx);
                        })),
                )
                .into_any_element()
        } else if self.items.is_empty() {
            v_flex()
                .items_center()
                .justify_center()
                .py(px(48.0))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child(mezon_i18n::t(
                            &locale,
                            "clanSettings.joinRequests.emptyState",
                        )),
                )
                .into_any_element()
        } else {
            let mut list = v_flex().w_full().gap(px(10.0));
            for (index, item) in self.items.iter().enumerate() {
                list = list.child(self.render_row(index, item, &locale, &theme, cx));
            }
            if !next_cursor.is_empty() {
                let loading_more = self.loading_more;
                list = list.child(
                    h_flex().w_full().justify_center().pt(px(8.0)).child(
                        Button::new("join-requests-load-more")
                            .label(mezon_i18n::t(
                                &locale,
                                if loading_more {
                                    "clanSettings.joinRequests.loading"
                                } else {
                                    "clanSettings.joinRequests.loadMore"
                                },
                            ))
                            .ghost()
                            .with_size(Size::Medium)
                            .disabled(loading_more)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.fetch_requests(next_cursor.clone(), true, cx);
                            })),
                    ),
                );
            }
            list.into_any_element()
        };

        v_flex()
            .w_full()
            .pb(px(if self.should_show_save_bar() {
                96.0
            } else {
                32.0
            }))
            .child(join_mode_section)
            .child(
                v_flex()
                    .w_full()
                    .pt(px(24.0))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(header)
                    .child(body),
            )
    }
}

pub fn render_join_requests_save_bar(
    page: Entity<JoinRequestsSettingPage>,
    locale: &str,
    _theme: &Theme,
    cx: &App,
) -> impl IntoElement {
    let saving = page.read(cx).is_saving();
    let reset = page.clone();
    let save = page.clone();
    UnsavedChangesBar::new(
        mezon_i18n::t(locale, "clanSettings.modalSaveChanges.title"),
        Button::new("join-requests-reset")
            .label(mezon_i18n::t(locale, "clanSettings.modalSaveChanges.reset"))
            .ghost()
            .disabled(saving)
            .on_click(move |_, _, cx| {
                reset.update(cx, |page, cx| page.reset_join_mode(cx));
            }),
        Button::new("join-requests-save")
            .label(mezon_i18n::t(
                locale,
                "clanSettings.modalSaveChanges.saveChanges",
            ))
            .primary()
            .disabled(saving)
            .on_click(move |_, _, cx| {
                save.update(cx, |page, cx| page.save_join_mode(cx));
            }),
    )
}

fn sync_join_mode(draft: &mut i32, saved: &mut i32, incoming: i32) -> bool {
    if *saved == incoming {
        return false;
    }
    if *draft == *saved {
        *draft = incoming;
    }
    *saved = incoming;
    true
}

#[cfg(test)]
mod tests {
    use mezon_store::{
        CLAN_JOIN_MODE_INSTANT, CLAN_JOIN_MODE_REQUEST_APPROVAL, ClanId, JoinPendingItem, UserId,
    };

    use super::{join_requests_contain_user, sync_join_mode};

    #[test]
    fn sync_join_mode_updates_clean_draft() {
        let mut draft = CLAN_JOIN_MODE_INSTANT;
        let mut saved = CLAN_JOIN_MODE_INSTANT;
        assert!(sync_join_mode(
            &mut draft,
            &mut saved,
            CLAN_JOIN_MODE_REQUEST_APPROVAL
        ));
        assert_eq!(draft, CLAN_JOIN_MODE_REQUEST_APPROVAL);
        assert_eq!(saved, CLAN_JOIN_MODE_REQUEST_APPROVAL);
    }

    #[test]
    fn sync_join_mode_preserves_unsaved_draft() {
        let mut draft = CLAN_JOIN_MODE_REQUEST_APPROVAL;
        let mut saved = CLAN_JOIN_MODE_INSTANT;
        assert!(!sync_join_mode(
            &mut draft,
            &mut saved,
            CLAN_JOIN_MODE_INSTANT
        ));
        assert_eq!(draft, CLAN_JOIN_MODE_REQUEST_APPROVAL);
        assert_eq!(saved, CLAN_JOIN_MODE_INSTANT);
    }

    #[test]
    fn sync_join_mode_clears_dirty_state_when_incoming_matches_draft() {
        let mut draft = CLAN_JOIN_MODE_REQUEST_APPROVAL;
        let mut saved = CLAN_JOIN_MODE_INSTANT;
        assert!(sync_join_mode(
            &mut draft,
            &mut saved,
            CLAN_JOIN_MODE_REQUEST_APPROVAL
        ));
        assert_eq!(draft, CLAN_JOIN_MODE_REQUEST_APPROVAL);
        assert_eq!(saved, CLAN_JOIN_MODE_REQUEST_APPROVAL);
    }

    #[test]
    fn join_requests_contain_user_matches_pending_requesters_only() {
        let items = vec![JoinPendingItem {
            id: 1,
            clan_id: ClanId(1),
            user_id: UserId(21),
            username: "bob".into(),
            display_name: "Bob".into(),
            avatar_url: String::new(),
            channel_id: 0,
            invite_id: 0,
            create_time_seconds: 0,
        }];
        assert!(join_requests_contain_user(&items, |id| id == UserId(21)));
        assert!(!join_requests_contain_user(&items, |id| id == UserId(22)));
        assert!(!join_requests_contain_user(&items, |_| false));
    }
}
