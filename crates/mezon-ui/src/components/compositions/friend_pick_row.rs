use crate::chat::profile_badges::{decorate_avatar, name_pro_badge, resolve_user_decor};
use crate::components::primitives::{Icon, IconName};
use crate::image_cache::shared_small_avatar_cache;

use gpui::{AnyElement, App, ClickEvent, FontWeight, SharedString, Window, div, prelude::*, px};
use mezon_store::{Friend, Settings, UserId};

use crate::theme::{ActiveTheme, Theme};
use crate::util::imgproxy;

pub const FRIEND_PICK_ROW_HEIGHT: f32 = 40.;

#[derive(Clone)]
pub struct FriendPickRow {
    pub user_id: UserId,
    pub key: SharedString,
    pub name: SharedString,
    pub username: SharedString,
    pub avatar_src: SharedString,
    pub avatar_raw: SharedString,
    name_lc: String,
    username_lc: String,
}

impl FriendPickRow {
    pub fn from_friend(friend: &Friend, cx: &App) -> Self {
        let avatar_src = if friend.avatar_url.is_empty() {
            String::new()
        } else {
            imgproxy::avatar_url(cx, &friend.avatar_url)
        };
        Self {
            user_id: friend.id,
            key: format!("friend-{}", friend.id).into(),
            name: SharedString::from(friend.label().to_string()),
            username: SharedString::from(friend.username.clone()),
            avatar_src: SharedString::from(avatar_src),
            avatar_raw: SharedString::from(friend.avatar_url.clone()),
            name_lc: friend.label().to_lowercase(),
            username_lc: friend.username.to_lowercase(),
        }
    }

    pub fn matches_lowercase_query(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        self.name_lc.contains(query) || self.username_lc.contains(query)
    }
}

#[derive(IntoElement)]
struct FriendPickRowElement {
    row: FriendPickRow,
    selected: bool,
    on_toggle: Box<dyn Fn(UserId, &mut App) + 'static>,
}

impl RenderOnce for FriendPickRowElement {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let avatar_cache = shared_small_avatar_cache(cx);
        let decor = resolve_user_decor(self.row.user_id, cx);
        let locale = Settings::try_global(cx)
            .map(|s| s.read(cx).language.clone())
            .unwrap_or_else(|| "en".to_string());
        let pro_badge = name_pro_badge(
            ("friend-pick-pro", self.row.user_id.get() as usize),
            decor.pro,
            &locale,
            cx,
        );
        let theme = cx.theme();

        let mut avatar = crate::components::primitives::Avatar::new()
            .size_px(px(32.))
            .image_cache(avatar_cache.clone());
        if !self.row.avatar_src.is_empty() {
            avatar = avatar.src(self.row.avatar_src.clone());
            if !self.row.avatar_raw.is_empty() && self.row.avatar_raw != self.row.avatar_src {
                avatar = avatar.fallback_src(self.row.avatar_raw.clone());
            }
        } else if !self.row.avatar_raw.is_empty() {
            avatar = avatar.src(self.row.avatar_raw.clone());
        }
        let avatar = decorate_avatar(avatar, px(32.), decor.frame, avatar_cache);

        let user_id = self.row.user_id;
        let selected = self.selected;
        let on_toggle = self.on_toggle;
        let checkbox_border = if selected {
            theme.brand
        } else {
            theme.interactive_normal
        };

        div().pl(px(12.)).pr(px(8.)).child(
            div()
                .id(SharedString::from(format!("pick-row-{}", self.row.key)))
                .h(px(FRIEND_PICK_ROW_HEIGHT))
                .w_full()
                .px(px(8.))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .rounded_lg()
                .cursor_pointer()
                .hover(|s| s.bg(theme.tokens.bg_active_member_channel))
                .on_click(move |_: &ClickEvent, _window, cx| on_toggle(user_id, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .flex_1()
                        .child(avatar)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.tokens.text_theme_primary)
                                        .child(self.row.name),
                                )
                                .when_some(pro_badge, |el, badge| {
                                    el.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(self.row.username),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(checkbox_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(selected, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(px(16.))
                                    .flex_none()
                                    .text_color(theme.brand),
                            )
                        }),
                ),
        )
    }
}

pub fn render_friend_pick_row(
    _theme: &Theme,
    row: &FriendPickRow,
    selected: bool,
    on_toggle: impl Fn(UserId, &mut App) + 'static,
) -> AnyElement {
    FriendPickRowElement {
        row: row.clone(),
        selected,
        on_toggle: Box::new(on_toggle),
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, username: &str) -> FriendPickRow {
        FriendPickRow {
            user_id: UserId(1),
            key: "friend-1".into(),
            name: name.to_string().into(),
            username: username.to_string().into(),
            avatar_src: SharedString::default(),
            avatar_raw: SharedString::default(),
            name_lc: name.to_lowercase(),
            username_lc: username.to_lowercase(),
        }
    }

    #[test]
    fn empty_query_matches_everything() {
        assert!(row("Alice", "alice").matches_lowercase_query(""));
    }

    #[test]
    fn matches_display_name_and_username_case_insensitively() {
        let row = row("Alice Nguyen", "alice99");
        assert!(row.matches_lowercase_query("nguyen"));
        assert!(row.matches_lowercase_query("alice9"));
        assert!(!row.matches_lowercase_query("bob"));
    }

    #[gpui::test]
    fn from_friend_preserves_user_id_and_zero_id_has_no_decor(cx: &mut gpui::TestAppContext) {
        let friend = Friend {
            id: UserId(42),
            username: "alice".to_string(),
            display_name: "Alice".to_string(),
            avatar_url: String::new(),
            state: mezon_store::FriendState::Friend,
            source_id: UserId(0),
        };
        cx.update(|cx| {
            let picked = FriendPickRow::from_friend(&friend, cx);
            assert_eq!(picked.user_id, UserId(42));
            let decor = resolve_user_decor(UserId(0), cx);
            assert!(!decor.pro);
            assert_eq!(decor.frame, None);
        });
    }
}
