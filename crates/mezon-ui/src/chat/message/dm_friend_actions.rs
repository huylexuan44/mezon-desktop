use gpui::{
    AnyElement, App, ClickEvent, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};
use mezon_store::{BadgeService, DirectChannel, FriendState, FriendStore, UserId};

use super::context::RowCtx;
use crate::app::shell::{FriendRemovalKind, Shell};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmFriendRelation {
    Stranger,
    Friend,
    RequestReceived,
    RequestSent,
    BlockedByMe,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DmFriendActions {
    pub peer_user_id: UserId,
    pub peer_username: SharedString,
    pub relation: DmFriendRelation,
}

fn dm_friend_relation(state: Option<FriendState>, blocked_by_me: bool) -> Option<DmFriendRelation> {
    match state {
        None => Some(DmFriendRelation::Stranger),
        Some(FriendState::Friend) => Some(DmFriendRelation::Friend),
        Some(FriendState::InviteReceived) => Some(DmFriendRelation::RequestReceived),
        Some(FriendState::InviteSent) => Some(DmFriendRelation::RequestSent),
        Some(FriendState::Blocked) => blocked_by_me.then_some(DmFriendRelation::BlockedByMe),
    }
}

pub fn build_dm_friend_actions(channel: &DirectChannel, cx: &App) -> Option<DmFriendActions> {
    let peer_user_id = channel.peer_user_id?;
    let me = BadgeService::try_global(cx).and_then(|badge| badge.read(cx).current_user_id(cx));
    if me == Some(peer_user_id) {
        return None;
    }
    let store = FriendStore::try_global(cx)?;
    let friends = store.read(cx);
    let relation = dm_friend_relation(
        friends.friend(peer_user_id).map(|friend| friend.state),
        friends.is_user_blocked_by_me(peer_user_id, cx),
    )?;
    Some(DmFriendActions {
        peer_user_id,
        peer_username: channel.peer_username.clone().into(),
        relation,
    })
}

#[derive(Clone, Copy)]
enum ButtonTone {
    Primary,
    Secondary,
    Pending,
}

pub fn render_dm_friend_actions(
    actions: &DmFriendActions,
    display_name: &SharedString,
    avatar: &SharedString,
    ctx: &RowCtx,
) -> AnyElement {
    let user_id = actions.peer_user_id;
    let username = actions.peer_username.clone();
    let label = |key: &'static str| SharedString::from(mezon_i18n::t(ctx.locale, key).to_string());
    let confirm_removal = |kind: FriendRemovalKind| {
        let username = username.clone();
        let locale = SharedString::from(ctx.locale.to_string());
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            Shell::global(cx).update(cx, |shell, cx| {
                shell.confirm_remove_friend(user_id, &username, kind, &locale, window, cx);
            });
        }
    };
    let row = div().flex().items_center().gap_x_2().text_sm();

    match actions.relation {
        DmFriendRelation::Stranger => {
            let username = username.clone();
            let display_name = display_name.clone();
            let avatar = avatar.clone();
            row.child(action_button(
                "dm-welcome-add-friend",
                label("chatWelcome.welcome.addFriend"),
                ButtonTone::Primary,
                ctx,
                move |_, _, cx| {
                    FriendStore::global(cx).update(cx, |store, cx| {
                        store.add_friend(
                            user_id,
                            username.to_string(),
                            display_name.to_string(),
                            avatar.to_string(),
                            cx,
                        );
                    });
                },
            ))
        }
        DmFriendRelation::Friend => row
            .child(action_button(
                "dm-welcome-remove-friend",
                label("chatWelcome.welcome.removeFriend"),
                ButtonTone::Secondary,
                ctx,
                confirm_removal(FriendRemovalKind::RemoveFriend),
            ))
            .child(action_button(
                "dm-welcome-block",
                label("chatWelcome.welcome.block"),
                ButtonTone::Secondary,
                ctx,
                move |_, _, cx| {
                    FriendStore::global(cx).update(cx, |store, cx| store.block_friend(user_id, cx));
                },
            )),
        DmFriendRelation::RequestReceived => row
            .child(
                div()
                    .text_color(ctx.theme.tokens.text_theme_primary)
                    .child(label("chatWelcome.welcome.friendRequestSent")),
            )
            .child(action_button(
                "dm-welcome-accept",
                label("chatWelcome.welcome.accept"),
                ButtonTone::Primary,
                ctx,
                move |_, _, cx| {
                    FriendStore::global(cx)
                        .update(cx, |store, cx| store.accept_friend(user_id, cx));
                },
            ))
            .child(action_button(
                "dm-welcome-ignore",
                label("chatWelcome.welcome.ignore"),
                ButtonTone::Primary,
                ctx,
                confirm_removal(FriendRemovalKind::RejectRequest),
            )),
        DmFriendRelation::RequestSent => row.child(action_button(
            "dm-welcome-request-sent",
            label("chatWelcome.welcome.friendRequestSentButton"),
            ButtonTone::Pending,
            ctx,
            |_, _, _| {},
        )),
        DmFriendRelation::BlockedByMe => row.child(action_button(
            "dm-welcome-unblock",
            label("chatWelcome.welcome.unblock"),
            ButtonTone::Secondary,
            ctx,
            move |_, _, cx| {
                FriendStore::global(cx).update(cx, |store, cx| store.unblock_friend(user_id, cx));
            },
        )),
    }
    .into_any_element()
}

fn action_button(
    id: &'static str,
    label: SharedString,
    tone: ButtonTone,
    ctx: &RowCtx,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let tokens = &ctx.theme.tokens;
    let (background, hover, text) = match tone {
        ButtonTone::Primary | ButtonTone::Pending => (
            tokens.bg_button_primary,
            tokens.bg_button_primary_hover,
            gpui::white().into(),
        ),
        ButtonTone::Secondary => (
            tokens.bg_button_secondary,
            tokens.bg_item_hover,
            tokens.text_theme_primary,
        ),
    };
    let button = div()
        .id(id)
        .rounded(px(8.))
        .border_1()
        .border_color(tokens.border_theme_primary)
        .px_4()
        .py_0p5()
        .font_weight(FontWeight::MEDIUM)
        .bg(background)
        .text_color(text)
        .child(label);
    match tone {
        ButtonTone::Pending => button.cursor_not_allowed(),
        ButtonTone::Primary | ButtonTone::Secondary => button
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(on_click),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_follows_the_friend_state() {
        for (state, expected) in [
            (None, DmFriendRelation::Stranger),
            (Some(FriendState::Friend), DmFriendRelation::Friend),
            (
                Some(FriendState::InviteReceived),
                DmFriendRelation::RequestReceived,
            ),
            (Some(FriendState::InviteSent), DmFriendRelation::RequestSent),
        ] {
            assert_eq!(dm_friend_relation(state, false), Some(expected));
        }
    }

    #[test]
    fn only_the_blocker_gets_an_unblock_action() {
        assert_eq!(
            dm_friend_relation(Some(FriendState::Blocked), true),
            Some(DmFriendRelation::BlockedByMe)
        );
        assert_eq!(dm_friend_relation(Some(FriendState::Blocked), false), None);
    }
}
