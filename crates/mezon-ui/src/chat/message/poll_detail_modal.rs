use crate::components::primitives::{Icon, IconName};

use std::sync::Arc;

use gpui::{
    App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, Task,
    UniformListScrollHandle, Window, div, img, prelude::*, px, relative, uniform_list,
};
use mezon_store::{MessageId, MessagesStore, PollAnswerView, PollVoter, UserId};

use crate::app::shell::Shell;
use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_user_decor,
};
use crate::image_cache::LruImageCache;
use crate::theme::ActiveTheme;

use super::poll_card::render_poll_label_plain;

const DETAIL_OPTIONS_SCROLL_AFTER: usize = 5;
const DETAIL_MODAL_HEIGHT_PX: f32 = 700.;
const DETAIL_MODAL_WIDTH_PX: f32 = 620.;
const DETAIL_MODAL_VIEWPORT_INSET_PX: f32 = 48.;
const VOTER_ROW_PX: f32 = 56.;

pub struct PollDetailModal {
    focus_handle: FocusHandle,
    locale: SharedString,
    poll_id: i64,
    question: SharedString,
    answers: Vec<PollAnswerView>,
    answer_counts: Vec<i32>,
    total_votes: i32,
    selected_index: usize,
    voters_by_answer: Option<Vec<Arc<[PollVoter]>>>,
    loading: bool,
    voter_scroll: UniformListScrollHandle,
    image_cache: Entity<LruImageCache>,
    _fetch: Task<()>,
    _decor_subs: Vec<Subscription>,
}

fn voters_contain_user(
    voters_by_answer: Option<&[Arc<[PollVoter]>]>,
    matches: impl Fn(UserId) -> bool,
) -> bool {
    voters_by_answer.is_some_and(|by_answer| {
        by_answer
            .iter()
            .any(|voters| voters.iter().any(|voter| matches(voter.user_id)))
    })
}

impl Focusable for PollDetailModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl PollDetailModal {
    pub fn open(
        poll_id: i64,
        message_id: MessageId,
        locale: SharedString,
        window: &mut Window,
        cx: &mut App,
    ) {
        let store = MessagesStore::global(cx);
        let Some((question, answers, answer_counts, total_votes)) =
            store.read(cx).active_message(message_id).and_then(|msg| {
                msg.poll.as_ref().map(|poll| {
                    (
                        poll.question.clone(),
                        poll.answers.clone(),
                        poll.answer_counts.clone(),
                        poll.total_votes,
                    )
                })
            })
        else {
            return;
        };

        let fetch_task = store.update(cx, |store, cx| {
            store.fetch_poll_detail(poll_id, message_id, cx)
        });

        let view = cx.new(|cx| {
            let image_cache = crate::image_cache::shared_avatar_cache(cx);
            let fetch = cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| {
                let result = fetch_task.await;
                let _ = this.update(cx, |modal, cx| {
                    modal.loading = false;
                    if let Ok(detail) = result {
                        modal.answer_counts = detail.answer_counts;
                        modal.total_votes = detail.total_votes;
                        modal.voters_by_answer =
                            Some(detail.voters_by_answer.into_iter().map(Arc::from).collect());
                    }
                    cx.notify();
                });
            });
            let decor_subs = subscribe_user_decor(cx, |this, matches| {
                voters_contain_user(this.voters_by_answer.as_deref(), matches)
            });
            Self {
                focus_handle: cx.focus_handle(),
                locale,
                poll_id,
                question,
                answers,
                answer_counts,
                total_votes,
                selected_index: 0,
                voters_by_answer: None,
                loading: true,
                voter_scroll: UniformListScrollHandle::new(),
                image_cache,
                _fetch: fetch,
                _decor_subs: decor_subs,
            }
        });

        let focus_handle = view.read(cx).focus_handle.clone();
        window.focus(&focus_handle, cx);
        Shell::global(cx).update(cx, |shell, cx| shell.show_modal(view.into(), cx));
    }

    fn close(cx: &mut App) {
        Shell::global(cx).update(cx, |shell, cx| shell.close_modal(cx));
    }
}

impl Render for PollDetailModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let viewport = window.viewport_size();
        let modal_width = (viewport.width - px(DETAIL_MODAL_VIEWPORT_INSET_PX))
            .min(px(DETAIL_MODAL_WIDTH_PX))
            .max(px(0.));
        let modal_height = (viewport.height - px(DETAIL_MODAL_VIEWPORT_INSET_PX))
            .min(px(DETAIL_MODAL_HEIGHT_PX))
            .max(px(0.));
        let total_word = if self.total_votes < 2 {
            "message.poll.vote"
        } else {
            "message.poll.votes"
        };
        let locale = self.locale.clone();
        let total_label = format!(
            "{} {}",
            self.total_votes,
            mezon_i18n::t(&locale, total_word)
        );

        let mut answer_list = div()
            .id("poll-detail-answers")
            .flex()
            .flex_col()
            .gap_2()
            .w(relative(0.35))
            .min_w_0()
            .min_h_0()
            .pr_3()
            .border_r_1()
            .border_color(theme.tokens.border_primary)
            .when(self.answers.len() > DETAIL_OPTIONS_SCROLL_AFTER, |el| {
                el.max_h(px(280.)).overflow_y_scroll()
            });
        for (i, answer) in self.answers.iter().enumerate() {
            let count = self.answer_counts.get(i).copied().unwrap_or(0);
            let selected = i == self.selected_index;
            answer_list = answer_list.child(
                div()
                    .id(SharedString::from(format!("poll-detail-answer-{i}")))
                    .px_3()
                    .py_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(16.))
                    .when(selected, |d| d.bg(theme.tokens.bg_item_hover))
                    .text_color(theme.tokens.text_secondary)
                    .hover(|s| s.bg(theme.tokens.bg_item_hover))
                    .on_click(cx.listener(move |modal, _, _, cx| {
                        if modal.selected_index != i {
                            modal.selected_index = i;
                            modal.voter_scroll = UniformListScrollHandle::new();
                        }
                        cx.notify();
                    }))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(render_poll_label_plain(
                                answer,
                                self.poll_id,
                                i,
                                &self.image_cache,
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child(format!("({count})")),
                    ),
            );
        }

        let voters = self
            .voters_by_answer
            .as_ref()
            .and_then(|by_answer| by_answer.get(self.selected_index));
        let voter_panel = if self.loading {
            div()
                .text_sm()
                .text_color(theme.tokens.text_theme_primary)
                .child(mezon_i18n::t(&locale, "message.poll.loadingVoterDetails"))
                .into_any_element()
        } else if voters.map(|v| v.is_empty()).unwrap_or(true) {
            div()
                .text_sm()
                .text_color(theme.tokens.text_theme_primary)
                .child(mezon_i18n::t(&locale, "message.poll.noVoterDetails"))
                .into_any_element()
        } else {
            let rows: Arc<[PollVoter]> = voters.cloned().unwrap_or_default();
            let count = rows.len();
            let voter_locale = locale.clone();
            let image_cache = self.image_cache.clone();
            let list = uniform_list("poll-detail-voters", count, move |range, _window, cx| {
                let theme = cx.theme().clone();
                range
                    .map(|ix| match rows.get(ix) {
                        Some(voter) => render_voter(voter, &theme, &voter_locale, &image_cache, cx),
                        None => div().h(px(VOTER_ROW_PX)).into_any_element(),
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&self.voter_scroll)
            .size_full();
            list.into_any_element()
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .p_4()
            .border_b_1()
            .border_color(theme.tokens.border_primary)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .max_h(px(84.))
                            .overflow_hidden()
                            .text_size(px(20.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.tokens.text_secondary)
                            .child(self.question.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.tokens.text_theme_primary)
                            .child(total_label),
                    ),
            )
            .child(
                div()
                    .id("poll-detail-close")
                    .flex_shrink_0()
                    .size_6()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.tokens.bg_item_hover))
                    .on_click(|_, _, cx| Self::close(cx))
                    .child(
                        Icon::new(IconName::Close)
                            .size(px(20.))
                            .text_color(theme.tokens.text_theme_primary),
                    ),
            );

        let body = div()
            .flex()
            .flex_row()
            .gap_4()
            .p_4()
            .flex_1()
            .min_h_0()
            .child(answer_list)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(voter_panel),
            );

        div()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .on_action(|_: &::menu::Cancel, _window, cx| Self::close(cx))
            .occlude()
            .image_cache(self.image_cache.clone())
            .w(modal_width)
            .h(modal_height)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(8.))
            .bg(theme.tokens.theme_setting_primary)
            .shadow_lg()
            .child(header)
            .child(body)
    }
}

fn render_voter(
    voter: &PollVoter,
    theme: &crate::theme::Theme,
    locale: &str,
    image_cache: &Entity<LruImageCache>,
    cx: &App,
) -> gpui::AnyElement {
    let decor = resolve_user_decor(voter.user_id, cx);
    let avatar = decorate_avatar(
        img(voter.avatar_proxied.clone())
            .size(px(40.))
            .rounded_full()
            .flex_shrink_0(),
        px(40.),
        decor.frame,
        image_cache.clone(),
    );
    let pro_badge = name_pro_badge(
        ("poll-voter-pro", voter.user_id.0 as usize),
        decor.pro,
        locale,
        cx,
    );

    div()
        .h(px(VOTER_ROW_PX))
        .px(px(6.))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .child(avatar)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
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
                                .text_color(theme.tokens.text_secondary)
                                .child(voter.display_name.clone()),
                        )
                        .when_some(pro_badge, |row, badge| {
                            row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child(voter.username.clone()),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::SharedString;
    use mezon_store::{PollVoter, UserId};

    use super::voters_contain_user;

    fn voter(id: i64) -> PollVoter {
        PollVoter {
            user_id: UserId(id),
            display_name: SharedString::default(),
            username: SharedString::default(),
            avatar_proxied: SharedString::default(),
        }
    }

    #[test]
    fn voters_contain_user_checks_loaded_answers() {
        let answers = vec![Arc::from([voter(10)]), Arc::from([voter(20)])];
        assert!(!voters_contain_user(None, |id| id == UserId(10)));
        assert!(voters_contain_user(Some(&answers), |id| id == UserId(20)));
        assert!(!voters_contain_user(Some(&answers), |id| id == UserId(30)));
        assert!(!voters_contain_user(Some(&answers), |_| false));
    }
}
