use std::rc::Rc;

use gpui::{
    Context, FontWeight, ListSizingBehavior, SharedString, Window, div, prelude::*, px, size,
    uniform_list,
};

use mezon_store::{ClanMembersStore, RoleUser, RolesStore, UserId};

use super::role_add_members_modal::RoleAddMembersModal;
use super::role_setting_page::RoleSettingPage;
use crate::chat::profile_badges::{decorate_avatar, name_pro_badge, resolve_user_decor};
use crate::components::primitives::{
    Avatar, Button, ButtonVariants, Icon, IconName, Input, InputEvent, InputState, Sizable, Size,
    h_flex, v_flex,
};
use crate::image_cache::{LruImageCache, shared_small_avatar_cache};
use crate::theme::{ActiveTheme, Theme};

const MEMBER_CONTROL_HEIGHT: f32 = 34.0;
const MEMBER_REMOVE_ICON_SIZE: f32 = 14.0;
const MEMBER_ROW_HEIGHT: f32 = 44.0;

#[derive(Clone)]
pub(super) struct MemberDisplay {
    pub(super) user_id: UserId,
    pub(super) name: SharedString,
    pub(super) username: SharedString,
    pub(super) avatar: SharedString,
}

fn member_matches_query(member: &MemberDisplay, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    member.name.to_ascii_lowercase().contains(query)
        || member.username.to_ascii_lowercase().contains(query)
}

fn role_user_display(
    user: &RoleUser,
    clan_id: mezon_store::ClanId,
    cx: &gpui::App,
) -> MemberDisplay {
    if let Some(member) = ClanMembersStore::global(cx)
        .read(cx)
        .member(clan_id, user.id)
    {
        return MemberDisplay {
            user_id: user.id,
            name: member.name().into(),
            username: member.user.username.clone().into(),
            avatar: member.avatar().into(),
        };
    }
    let name = if !user.display_name.is_empty() {
        user.display_name.clone()
    } else {
        user.username.clone()
    };
    MemberDisplay {
        user_id: user.id,
        name: name.into(),
        username: user.username.clone().into(),
        avatar: user.avatar_url.clone().into(),
    }
}

pub(super) fn clan_member_display(member: &mezon_store::ClanMember) -> MemberDisplay {
    MemberDisplay {
        user_id: member.id(),
        name: member.name().into(),
        username: member.user.username.clone().into(),
        avatar: member.avatar().into(),
    }
}

fn member_name_column(
    theme: &Theme,
    member: &MemberDisplay,
    pro: bool,
    badge_id: (&'static str, usize),
    locale: &str,
    cx: &gpui::App,
) -> impl IntoElement {
    let pro_badge = name_pro_badge(badge_id, pro, locale, cx);
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex()
                .min_w_0()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .line_height(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child(member.name.clone()),
                )
                .when_some(pro_badge, |el, badge| {
                    el.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                }),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .line_height(px(14.0))
                .font_weight(FontWeight::LIGHT)
                .text_color(theme.text_secondary)
                .child(member.username.clone()),
        )
}

impl RoleSettingPage {
    pub(super) fn render_manage_members_tab(
        &mut self,
        locale: &str,
        theme: &Theme,
        can_edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_member_search_input(window, cx);

        let query = self.member_search_query.to_ascii_lowercase();
        let members = Rc::new(self.filtered_role_members(query, cx));
        let can_add = can_edit && self.selected_role_id.is_some() && !self.is_saving(cx);
        let members_saving = self.is_saving(cx);
        let entity = cx.entity().clone();
        let locale = locale.to_string();
        let member_count = members.len();

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .h(px(MEMBER_CONTROL_HEIGHT))
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().when_some(
                        self.member_search_input.clone(),
                        |row, input| {
                            row.child(
                                div()
                                    .h(px(MEMBER_CONTROL_HEIGHT))
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.tokens.bg_tertiary)
                                    .child(Input::new(&input)),
                            )
                        },
                    ))
                    .when(can_add, |row| {
                        row.child(
                            Button::new("role-add-members")
                                .label(mezon_i18n::t(&locale, "clanRoles.setupMember.addMember"))
                                .primary()
                                .with_size(Size::Medium)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_add_members_modal(window, cx);
                                })),
                        )
                    }),
            )
            .child(if members.is_empty() {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_8()
                    .text_sm()
                    .text_color(theme.text_secondary)
                    .child(mezon_i18n::t(
                        &locale,
                        "clanRoles.setupMember.noMembersFound",
                    ))
                    .into_any_element()
            } else {
                let avatar_cache = shared_small_avatar_cache(cx);
                let list_locale = SharedString::from(locale.clone());
                uniform_list(
                    "role-member-list",
                    member_count,
                    move |range, _window, cx| {
                        let theme = cx.theme().clone();
                        let page = entity.read(cx);
                        range
                            .map(|ix| match members.get(ix) {
                                Some(member) => page
                                    .render_role_member_row(
                                        &theme,
                                        member.clone(),
                                        can_edit && !members_saving,
                                        entity.clone(),
                                        &list_locale,
                                        &avatar_cache,
                                        cx,
                                    )
                                    .into_any_element(),
                                None => div().h(px(MEMBER_ROW_HEIGHT)).into_any_element(),
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .with_item_size(size(px(0.0), px(MEMBER_ROW_HEIGHT)))
                .with_sizing_behavior(ListSizingBehavior::Infer)
                .track_scroll(&self.member_list_scroll)
                .w_full()
                .into_any_element()
            })
    }

    fn filtered_role_members(&self, query: String, cx: &gpui::App) -> Vec<MemberDisplay> {
        let Some(role_id) = self.selected_role_id else {
            return Vec::new();
        };
        RolesStore::global(cx)
            .read(cx)
            .role_users(role_id)
            .iter()
            .map(|user| role_user_display(user, self.clan_id, cx))
            .filter(|member| member_matches_query(member, &query))
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_role_member_row(
        &self,
        theme: &Theme,
        member: MemberDisplay,
        can_edit: bool,
        page: gpui::Entity<Self>,
        locale: &str,
        avatar_cache: &gpui::Entity<LruImageCache>,
        cx: &gpui::App,
    ) -> impl IntoElement {
        let user_id = member.user_id;
        let row_group = SharedString::from(format!("role-member-row-{}", user_id.get()));
        let decor = resolve_user_decor(user_id, cx);
        let mut avatar = Avatar::new()
            .size_px(px(24.0))
            .image_cache(avatar_cache.clone());
        if !member.avatar.is_empty() {
            avatar = avatar.src(member.avatar.clone());
        }
        let avatar = decorate_avatar(avatar, px(24.0), decor.frame, avatar_cache.clone());

        h_flex()
            .id(("role-member-row", user_id.get() as u64))
            .group(row_group.clone())
            .w_full()
            .w_full()
            .p_2()
            .rounded(px(6.0))
            .items_center()
            .justify_between()
            .hover(|s| s.bg(theme.tokens.bg_item_theme_hover))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .ml_2()
                    .items_center()
                    .child(avatar)
                    .child(member_name_column(
                        theme,
                        &member,
                        decor.pro,
                        ("role-member-pro", user_id.get() as usize),
                        locale,
                        cx,
                    )),
            )
            .when(can_edit, |row| {
                row.child(
                    div()
                        .id(("role-remove-member", user_id.get() as u64))
                        .flex_shrink_0()
                        .mr_2()
                        .p(px(5.0))
                        .cursor_pointer()
                        .rounded_full()
                        .hover(|s| s.bg(theme.bg_hover))
                        .child(
                            Icon::new(IconName::Close)
                                .size(px(MEMBER_REMOVE_ICON_SIZE))
                                .text_color(theme.text_secondary),
                        )
                        .on_click(move |_, _, cx| {
                            page.update(cx, |this, cx| {
                                this.remove_role_member(user_id, cx);
                            });
                        }),
                )
            })
    }

    pub(super) fn open_add_members_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(role_id) = self.selected_role_id else {
            return;
        };
        if self.is_saving(cx) {
            return;
        }
        let locale = self.settings.read(cx).language.clone();
        RoleAddMembersModal::open(self.clan_id, role_id, locale, window, cx);
    }

    pub(super) fn remove_role_member(&mut self, user_id: UserId, cx: &mut Context<Self>) {
        let Some(role_id) = self.selected_role_id else {
            return;
        };
        if self.is_saving(cx) {
            return;
        }
        RolesStore::global(cx).update(cx, |store, cx| {
            store.mutate_role_members(self.clan_id, role_id, Vec::new(), vec![user_id.get()], cx);
        });
    }

    pub(super) fn ensure_member_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.member_search_input.is_some() {
            return;
        }
        let locale = self.settings.read(cx).language.clone();
        let placeholder: SharedString =
            mezon_i18n::t(&locale, "clanRoles.setupMember.searchMembers").into();
        let input_bg = cx.theme().tokens.bg_tertiary;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .height(px(MEMBER_CONTROL_HEIGHT))
                .text_size(px(15.0))
                .borderless()
                .bg(input_bg)
        });
        let sub = cx.subscribe(&input, |this, input_entity, evt: &InputEvent, cx| {
            if *evt == InputEvent::Change {
                this.member_search_query = input_entity.read(cx).value().to_string();
                cx.notify();
            }
        });
        self.member_search_input = Some(input);
        self._member_search_sub = Some(sub);
    }
}
