use gpui::{
    Context, Entity, FontWeight, Render, SharedString, Task, Window, div, prelude::*, px,
};
use mezon_store::{ClanId, ClanList, JoinPendingItem, Settings, UserId};
use ui::utils::{DateTimeType, format_distance_from_now};

use crate::app::shell::Shell;
use crate::components::primitives::{
    Avatar, Button, ButtonVariants, Sizable, Size, h_flex, v_flex,
};
use crate::theme::{ActiveTheme, Theme};

const PAGE_LIMIT: i32 = 50;

pub struct JoinRequestsSettingPage {
    clan_id: ClanId,
    clan_list: Entity<ClanList>,
    settings: Entity<Settings>,
    items: Vec<JoinPendingItem>,
    cursor: String,
    loading: bool,
    loading_more: bool,
    fetch_failed: bool,
    reviewing_user: Option<UserId>,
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
        let mut this = Self {
            clan_id,
            clan_list,
            settings,
            items: Vec::new(),
            cursor: String::new(),
            loading: true,
            loading_more: false,
            fetch_failed: false,
            reviewing_user: None,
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
        let mut avatar = Avatar::new().size_px(px(40.0));
        if !item.avatar_url.is_empty() {
            avatar = avatar.src(item.avatar_url.clone());
        }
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
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(primary_name),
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
                                el.child(div().text_xs().text_color(theme.text_secondary).child(sub))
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

        v_flex().w_full().pb(px(32.0)).child(header).child(body)
    }
}
