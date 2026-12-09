use std::collections::HashSet;

use gpui::{
    App, Context, Entity, EntityId, FocusHandle, Focusable, FontWeight, ListSizingBehavior,
    SharedString, Subscription, UniformListScrollHandle, Window, div, prelude::*, px, size,
    uniform_list,
};

use mezon_store::{
    ClanId, ClanMember, ClanMembersEvent, ClanMembersStore, RoleId, RolesEvent, RolesStore, UserId,
};

use super::role_manage_members_tab::{MemberDisplay, clan_member_display};
use crate::app::shell::Shell;
use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, resolve_user_decor, subscribe_decorations,
};
use crate::components::primitives::{
    Avatar, Button, ButtonVariants, Checkbox, Icon, IconName, Input, InputEvent, InputState,
    Sizable, Size, h_flex, v_flex,
};
use crate::image_cache::shared_small_avatar_cache;
use crate::theme::ActiveTheme;

const MODAL_WIDTH: f32 = 440.0;
const MODAL_PADDING: f32 = 24.0;
const MODAL_RADIUS: f32 = 5.0;
const TITLE_TEXT_SIZE: f32 = 24.0;
const ROLE_LABEL_TEXT_SIZE: f32 = 16.0;
const ROLE_ICON_SIZE: f32 = 20.0;
const SEARCH_HEIGHT: f32 = 40.0;
const SEARCH_TEXT_SIZE: f32 = 16.0;
const CANDIDATE_LIST_MAX_HEIGHT: f32 = 200.0;
const CANDIDATE_ROW_HEIGHT: f32 = 25.0;
const CANDIDATE_AVATAR_SIZE: f32 = 20.0;
const ACTION_GAP: f32 = 28.0;

fn member_matches_lowercase_query(member: &ClanMember, query: &str) -> bool {
    query.is_empty()
        || member.clan_nick.to_lowercase().contains(query)
        || member.user.display_name.to_lowercase().contains(query)
        || member.user.username.to_lowercase().contains(query)
}

fn role_member_candidates<'a>(
    members: impl IntoIterator<Item = &'a ClanMember>,
    assigned: &HashSet<UserId>,
) -> Vec<&'a ClanMember> {
    members
        .into_iter()
        .filter(|member| !assigned.contains(&member.id()))
        .collect()
}

fn visible_candidates<'a>(
    members: impl IntoIterator<Item = &'a ClanMember>,
    assigned: &HashSet<UserId>,
    selected: &mut HashSet<UserId>,
    raw_query: &str,
) -> Vec<&'a ClanMember> {
    let eligible = role_member_candidates(members, assigned);
    let eligible_ids: HashSet<UserId> = eligible.iter().map(|member| member.id()).collect();
    selected.retain(|id| eligible_ids.contains(id));
    let query = raw_query.trim().to_lowercase();
    eligible
        .into_iter()
        .filter(|member| member_matches_lowercase_query(member, &query))
        .collect()
}

pub(super) struct RoleAddMembersModal {
    focus_handle: FocusHandle,
    clan_id: ClanId,
    role_id: RoleId,
    locale: String,
    search_input: Entity<InputState>,
    candidates: Vec<MemberDisplay>,
    selected: HashSet<UserId>,
    scroll: UniformListScrollHandle,
    _input_sub: Subscription,
    _roles_sub: Subscription,
    _members_sub: Subscription,
    _decor_sub: Option<Subscription>,
}

impl Focusable for RoleAddMembersModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RoleAddMembersModal {
    pub(super) fn open(
        clan_id: ClanId,
        role_id: RoleId,
        locale: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        let modal = cx.new(|cx| Self::new(clan_id, role_id, locale, window, cx));
        Shell::global(cx).update(cx, |shell, cx| {
            shell.show_modal_restoring_focus(modal.clone().into(), window, cx)
        });
        window.defer(cx, move |window, cx| {
            modal.update(cx, |this, cx| {
                this.search_input
                    .update(cx, |input, cx| input.focus(window, cx));
            });
        });
    }

    fn new(
        clan_id: ClanId,
        role_id: RoleId,
        locale: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        ClanMembersStore::global(cx).update(cx, |store, cx| store.ensure_loaded(clan_id, cx));
        RolesStore::global(cx).update(cx, |store, cx| store.ensure_role_users_loaded(role_id, cx));

        let placeholder: SharedString =
            mezon_i18n::t(&locale, "clanRoles.setupMember.searchMembers").into();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .height(px(SEARCH_HEIGHT))
                .text_size(px(SEARCH_TEXT_SIZE))
        });
        let input_sub = cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if *event == InputEvent::Change {
                this.rebuild_candidates(cx);
                cx.notify();
            }
        });
        let roles_sub = cx.subscribe(
            &RolesStore::global(cx),
            |this, store, event: &RolesEvent, cx| {
                let RolesEvent::Changed { clan_id } = event else {
                    return;
                };
                if *clan_id != this.clan_id {
                    return;
                }
                if store.read(cx).role(this.clan_id, this.role_id).is_none() {
                    let modal_id = cx.entity_id();
                    Shell::global(cx)
                        .update(cx, |shell, cx| shell.close_modal_if_current(modal_id, cx));
                    return;
                }
                this.rebuild_candidates(cx);
                cx.notify();
            },
        );
        let members_sub = cx.subscribe(
            &ClanMembersStore::global(cx),
            |this, _, event: &ClanMembersEvent, cx| {
                if event.clan_id() == this.clan_id {
                    this.rebuild_candidates(cx);
                    cx.notify();
                }
            },
        );
        let decor_sub = subscribe_decorations(cx, |this, matches| {
            this.candidates.iter().any(|member| matches(member.user_id))
        });

        let mut modal = Self {
            focus_handle: cx.focus_handle(),
            clan_id,
            role_id,
            locale,
            search_input,
            candidates: Vec::new(),
            selected: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
            _input_sub: input_sub,
            _roles_sub: roles_sub,
            _members_sub: members_sub,
            _decor_sub: decor_sub,
        };
        modal.rebuild_candidates(cx);
        modal
    }

    fn rebuild_candidates(&mut self, cx: &mut Context<Self>) {
        let assigned: HashSet<UserId> = RolesStore::global(cx)
            .read(cx)
            .role_users(self.role_id)
            .iter()
            .map(|user| user.id)
            .collect();
        let query = self.search_input.read(cx).value();
        let members = ClanMembersStore::global(cx);
        self.candidates = visible_candidates(
            members.read(cx).members(self.clan_id),
            &assigned,
            &mut self.selected,
            query,
        )
        .into_iter()
        .map(clan_member_display)
        .collect();
    }

    fn is_saving(&self, cx: &App) -> bool {
        let roles = RolesStore::global(cx);
        let roles = roles.read(cx);
        roles.is_saving(self.clan_id) || roles.is_saving_order(self.clan_id)
    }

    fn toggle(&mut self, user_id: UserId, cx: &mut Context<Self>) {
        if self.is_saving(cx) {
            return;
        }
        if !self.selected.remove(&user_id) {
            self.selected.insert(user_id);
        }
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_saving(cx) || self.selected.is_empty() {
            return;
        }
        let user_ids: Vec<i64> = self.selected.iter().map(|id| id.get()).collect();
        let (clan_id, role_id) = (self.clan_id, self.role_id);
        let accepted = RolesStore::global(cx).update(cx, |store, cx| {
            store.mutate_role_members(clan_id, role_id, user_ids, Vec::new(), cx)
        });
        if accepted {
            Self::dismiss(cx.entity_id(), window, cx);
        }
    }

    fn dismiss(modal_id: EntityId, window: &mut Window, cx: &mut App) {
        Shell::global(cx).update(cx, |shell, cx| {
            if shell.modal_view_id() == Some(modal_id) {
                shell.dismiss_modal(window, cx);
            }
        });
    }

    fn render_candidate_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.candidates.len();
        if count == 0 {
            return div()
                .py_2()
                .text_sm()
                .text_color(theme.text_secondary)
                .child(mezon_i18n::t(
                    &self.locale,
                    "clanRoles.setupMember.noMembersFound",
                ))
                .into_any_element();
        }
        let entity = cx.entity();
        let avatar_cache = shared_small_avatar_cache(cx);
        let locale = SharedString::from(self.locale.clone());
        let disabled = self.is_saving(cx);
        uniform_list(
            "role-add-member-candidates",
            count,
            move |range, _window, cx| {
                let theme = cx.theme().clone();
                let modal = entity.read(cx);
                range
                    .map(|ix| {
                        let Some(member) = modal.candidates.get(ix) else {
                            return div().h(px(CANDIDATE_ROW_HEIGHT)).into_any_element();
                        };
                        let user_id = member.user_id;
                        let checked = modal.selected.contains(&user_id);
                        let decor = resolve_user_decor(user_id, cx);
                        let mut avatar = Avatar::new()
                            .size_px(px(CANDIDATE_AVATAR_SIZE))
                            .image_cache(avatar_cache.clone());
                        if !member.avatar.is_empty() {
                            avatar = avatar.src(member.avatar.clone());
                        }
                        let avatar = decorate_avatar(
                            avatar,
                            px(CANDIDATE_AVATAR_SIZE),
                            decor.frame,
                            avatar_cache.clone(),
                        );
                        let pro_badge = name_pro_badge(
                            ("role-add-candidate-pro", user_id.get() as usize),
                            decor.pro,
                            &locale,
                            cx,
                        );
                        let toggle_entity = entity.clone();
                        h_flex()
                            .id(("role-add-member-candidate", user_id.get() as u64))
                            .w_full()
                            .h(px(CANDIDATE_ROW_HEIGHT))
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_sm()
                            .font_weight(FontWeight::LIGHT)
                            .when(disabled, |row| row.opacity(0.5))
                            .when(!disabled, |row| {
                                row.cursor_pointer()
                                    .hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
                                    .on_click(move |_, _, cx| {
                                        toggle_entity
                                            .update(cx, |this, cx| this.toggle(user_id, cx));
                                    })
                            })
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_shrink_0().child(avatar))
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .items_center()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.tokens.text_theme_primary)
                                                    .child(member.name.clone()),
                                            )
                                            .when_some(pro_badge, |el, badge| {
                                                el.child(div().ml_1().flex_shrink_0().child(badge))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_color(theme.text_secondary)
                                            .child(member.username.clone()),
                                    ),
                            )
                            .child(
                                Checkbox::new(("role-add-member-check", user_id.get() as u64))
                                    .checked(checked)
                                    .disabled(disabled),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            },
        )
        .with_item_size(size(px(0.0), px(CANDIDATE_ROW_HEIGHT)))
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .track_scroll(&self.scroll)
        .w_full()
        .max_h(px(CANDIDATE_LIST_MAX_HEIGHT))
        .into_any_element()
    }
}

impl Render for RoleAddMembersModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let role_name = RolesStore::global(cx)
            .read(cx)
            .role(self.clan_id, self.role_id)
            .map(|role| role.name)
            .unwrap_or_default();
        let saving = self.is_saving(cx);
        let modal_id = cx.entity_id();

        v_flex()
            .track_focus(&self.focus_handle)
            .key_context("menu")
            .occlude()
            .on_action(cx.listener(|_, _: &::menu::Cancel, window, cx| {
                Self::dismiss(cx.entity_id(), window, cx);
            }))
            .w(px(MODAL_WIDTH))
            .gap_2()
            .p(px(MODAL_PADDING))
            .rounded(px(MODAL_RADIUS))
            .bg(theme.tokens.theme_setting_primary)
            .text_color(theme.tokens.text_theme_primary)
            .shadow_lg()
            .child(
                v_flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(TITLE_TEXT_SIZE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.tokens.text_theme_primary)
                            .child(mezon_i18n::t(
                                &self.locale,
                                "clanRoles.setupMember.addMember",
                            )),
                    )
                    .child(
                        h_flex()
                            .mb_4()
                            .gap_2()
                            .items_center()
                            .text_size(px(ROLE_LABEL_TEXT_SIZE))
                            .font_weight(FontWeight::LIGHT)
                            .child(Icon::new(IconName::Role).size(px(ROLE_ICON_SIZE)))
                            .child(role_name),
                    ),
            )
            .child(div().mb_3().child(Input::new(&self.search_input)))
            .child(
                div()
                    .mb_2()
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .child(mezon_i18n::t(&self.locale, "clanRoles.members").to_uppercase()),
            )
            .child(self.render_candidate_list(cx))
            .child(
                h_flex()
                    .mt_2()
                    .justify_center()
                    .gap(px(ACTION_GAP))
                    .child(
                        Button::new("role-add-members-cancel")
                            .label(mezon_i18n::t(
                                &self.locale,
                                "clanRoles.roleDetail.doNotSave",
                            ))
                            .with_size(Size::Medium)
                            .on_click(move |_, window, cx| Self::dismiss(modal_id, window, cx)),
                    )
                    .child(
                        Button::new("role-add-members-confirm")
                            .label(mezon_i18n::t(&self.locale, "clanRoles.setupMember.add"))
                            .primary()
                            .with_size(Size::Medium)
                            .disabled(self.selected.is_empty() || saving)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mezon_store::User;

    fn member(id: i64, username: &str, display_name: &str, clan_nick: &str) -> ClanMember {
        ClanMember {
            user: User {
                id: UserId(id),
                username: username.into(),
                display_name: display_name.into(),
                ..Default::default()
            },
            clan_nick: clan_nick.into(),
            clan_avatar: String::new(),
            role_ids: Vec::new(),
            online: false,
        }
    }

    fn ids(members: &[&ClanMember]) -> Vec<i64> {
        members.iter().map(|member| member.id().get()).collect()
    }

    fn visible(members: &[ClanMember], assigned: &HashSet<UserId>, query: &str) -> Vec<i64> {
        ids(&visible_candidates(
            members,
            assigned,
            &mut HashSet::new(),
            query,
        ))
    }

    #[test]
    fn candidates_exclude_members_already_in_the_role() {
        let members = [
            member(1, "a", "", ""),
            member(2, "b", "", ""),
            member(3, "c", "", ""),
        ];
        let assigned = HashSet::from([UserId(2)]);
        assert_eq!(visible(&members, &assigned, ""), vec![1, 3]);
    }

    #[test]
    fn candidates_are_empty_when_every_member_has_the_role() {
        let members = [member(1, "a", "", ""), member(2, "b", "", "")];
        let assigned = HashSet::from([UserId(1), UserId(2)]);
        assert!(visible(&members, &assigned, "").is_empty());
    }

    #[test]
    fn search_matches_clan_nick_display_name_and_username() {
        let members = [
            member(1, "alpha", "", ""),
            member(2, "bravo", "Alpine", ""),
            member(3, "charlie", "Delta", "alps"),
            member(4, "echo", "Foxtrot", ""),
        ];
        assert_eq!(visible(&members, &HashSet::new(), "ALP"), vec![1, 2, 3]);
    }

    #[test]
    fn search_is_unicode_case_insensitive_and_trimmed() {
        let members = [
            member(1, "duoc", "Đức Phùng", ""),
            member(2, "other", "", ""),
        ];
        assert_eq!(visible(&members, &HashSet::new(), "  đỨC "), vec![1]);
    }

    #[test]
    fn search_without_match_returns_nothing() {
        let members = [member(1, "alpha", "", "")];
        assert!(visible(&members, &HashSet::new(), "zzz").is_empty());
    }

    #[test]
    fn selection_hidden_by_search_is_kept() {
        let members = [member(1, "alpha", "", ""), member(2, "bravo", "", "")];
        let mut selected = HashSet::from([UserId(1), UserId(2)]);
        let shown = visible_candidates(&members, &HashSet::new(), &mut selected, "bra");
        assert_eq!(ids(&shown), vec![2]);
        assert_eq!(selected, HashSet::from([UserId(1), UserId(2)]));
    }

    #[test]
    fn selection_drops_members_who_already_have_the_role() {
        let members = [member(1, "alpha", "", ""), member(2, "bravo", "", "")];
        let mut selected = HashSet::from([UserId(1), UserId(2)]);
        let assigned = HashSet::from([UserId(1)]);
        let shown = visible_candidates(&members, &assigned, &mut selected, "");
        assert_eq!(ids(&shown), vec![2]);
        assert_eq!(selected, HashSet::from([UserId(2)]));
    }
}
