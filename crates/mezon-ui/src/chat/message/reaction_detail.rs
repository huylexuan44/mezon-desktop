use gpui::{
    AnyElement, App, Context, Entity, ObjectFit, SharedString, Subscription, Window, div, img,
    prelude::*, px,
};
use mezon_store::{
    AccountStore, BadgeService, ChannelId, ClanId, ClanList, ClanMembersStore, DirectKind,
    DirectMessageStore, GroupMembersStore, MessageRef, MessagesEvent, MessagesStore, Settings,
    UserId,
};

use crate::chat::profile_badges::{
    decorate_avatar, name_pro_badge, parse_positive_user_id, resolve_user_decor,
    subscribe_user_decor,
};
use crate::components::primitives::{Avatar, Icon, IconName};
use crate::image_cache::LruImageCache;
use crate::theme::ActiveTheme;

const HEADER_EMOJI_SOURCE_PX: u32 = 40;

pub struct UserReactionPanel {
    target: MessageRef,
    emoji_id: SharedString,
    emoji: SharedString,
    image_cache: Entity<LruImageCache>,
    shown_user_ids: Vec<UserId>,
    _messages_sub: Subscription,
    _decor_subs: Vec<Subscription>,
}

fn reaction_sender_ids(target: MessageRef, emoji_id: &str, emoji: &str, cx: &App) -> Vec<UserId> {
    MessagesStore::global(cx)
        .read(cx)
        .reaction_view(target, emoji_id, emoji)
        .map(|(_, senders)| {
            senders
                .iter()
                .filter_map(|(sender_id, _)| parse_positive_user_id(sender_id))
                .collect()
        })
        .unwrap_or_default()
}

fn reactors_contain_user(shown: &[UserId], matches: impl Fn(UserId) -> bool) -> bool {
    shown.iter().any(|&id| matches(id))
}

impl UserReactionPanel {
    pub fn new(
        target: MessageRef,
        emoji_id: SharedString,
        emoji: SharedString,
        image_cache: Entity<LruImageCache>,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = MessagesStore::global(cx);
        let shown_user_ids = reaction_sender_ids(target, &emoji_id, &emoji, cx);
        let messages_sub = cx.subscribe(&store, |this, _store, event: &MessagesEvent, cx| {
            if let MessagesEvent::Updated { message_id } = event
                && (message_id.is_none() || *message_id == Some(this.target.id))
            {
                this.shown_user_ids =
                    reaction_sender_ids(this.target, &this.emoji_id, &this.emoji, cx);
                cx.notify();
            }
        });
        let decor_subs = subscribe_user_decor(cx, |this, matches| {
            reactors_contain_user(&this.shown_user_ids, matches)
        });
        Self {
            target,
            emoji_id,
            emoji,
            image_cache,
            shown_user_ids,
            _messages_sub: messages_sub,
            _decor_subs: decor_subs,
        }
    }
}

impl Render for UserReactionPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let emoji_cache = crate::image_cache::shared_emoji_cache(cx);
        let font_family = crate::theme::ui_font_family(cx);
        let theme = cx.theme();
        let (count, senders) = MessagesStore::global(cx)
            .read(cx)
            .reaction_view(self.target, &self.emoji_id, &self.emoji)
            .unwrap_or((0, Vec::new()));
        let emoji_src =
            crate::util::imgproxy::emoji_url_sized(cx, &self.emoji_id, HEADER_EMOJI_SOURCE_PX);
        let current_uid = BadgeService::global(cx).read(cx).current_user_id(cx);
        let is_dm = MessagesStore::global(cx).read(cx).is_dm();
        let clan_id = (!is_dm)
            .then(|| ClanList::global(cx).read(cx).active_clan_id)
            .flatten();
        let dm_context = is_dm
            .then(|| {
                let direct = DirectMessageStore::global(cx);
                let direct = direct.read(cx);
                direct
                    .current()
                    .and_then(|(cid, _)| direct.find(cid))
                    .map(|dm| DmContext {
                        id: dm.id,
                        kind: dm.kind,
                        peer: dm.peer_user_id,
                        label: dm.label.clone(),
                        avatar: dm.avatar.clone(),
                    })
            })
            .flatten();
        let self_profile = is_dm
            .then(|| {
                AccountStore::try_global(cx).and_then(|store| {
                    store.read(cx).account.as_ref().map(|account| {
                        let name = if account.display_name.is_empty() {
                            account.username.clone()
                        } else {
                            account.display_name.clone()
                        };
                        (name, account.avatar_url.clone().unwrap_or_default())
                    })
                })
            })
            .flatten();

        let emoji_glyph = self.emoji.clone();
        let header_emoji = if emoji_src.is_empty() {
            div()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .child(emoji_glyph.clone())
                .into_any_element()
        } else {
            img(SharedString::from(emoji_src))
                .image_cache(&emoji_cache)
                .id("reaction-panel-emoji-frames")
                .size(px(20.))
                .aspect_square()
                .object_fit(ObjectFit::ScaleDown)
                .with_fallback(emoji_error_fallback(px(20.), theme.text_muted))
                .into_any_element()
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(theme.border)
            .child(header_emoji)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.tokens.text_theme_primary)
                    .child(count.to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .truncate()
                    .max_w(px(200.))
                    .text_color(theme.text_secondary)
                    .child(self.emoji.clone()),
            );

        let locale = Settings::try_global(cx)
            .map(|settings| settings.read(cx).language.clone())
            .unwrap_or_else(|| "en".to_string());

        let mut list = div()
            .id("reaction-users")
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .max_h(px(160.))
            .overflow_y_scroll();
        for (index, (sender_id, sender_count)) in senders.iter().enumerate() {
            let uid = sender_id.parse::<i64>().ok().map(UserId::new);
            let (name, avatar) = resolve_reactor(
                uid,
                clan_id,
                current_uid,
                dm_context.as_ref(),
                self_profile.as_ref(),
                cx,
            );
            let display_name = if name.is_empty() {
                SharedString::from(sender_id.clone())
            } else {
                SharedString::from(name)
            };
            let avatar_url = if avatar.is_empty() {
                String::new()
            } else {
                crate::util::imgproxy::avatar_url(cx, &avatar)
            };
            let decor = uid.map(|id| resolve_user_decor(id, cx)).unwrap_or_default();
            let mut avatar_el = Avatar::new()
                .size_px(px(32.))
                .image_cache(self.image_cache.clone());
            if !avatar_url.is_empty() {
                avatar_el = avatar_el.src(avatar_url);
            }
            let avatar_el =
                decorate_avatar(avatar_el, px(32.), decor.frame, self.image_cache.clone());
            let pro_badge =
                uid.and_then(|_| name_pro_badge(("reaction-pro", index), decor.pro, &locale, cx));

            let is_own = current_uid.is_some_and(|u| u.get().to_string() == *sender_id);
            let remove = if is_own {
                let target = self.target;
                let emoji_id = self.emoji_id.clone();
                let emoji = self.emoji.clone();
                Some(
                    div()
                        .id(("reaction-remove", index))
                        .cursor_pointer()
                        .child(Icon::new(IconName::Close).size(px(16.)).selected(false))
                        .on_click(move |_, _, cx| {
                            MessagesStore::global(cx).update(cx, |store, cx| {
                                store.remove_reaction(
                                    target,
                                    emoji_id.to_string(),
                                    emoji.to_string(),
                                    cx,
                                );
                            });
                        }),
                )
            } else {
                None
            };

            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_1()
                .child(avatar_el)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(150.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.tokens.text_theme_primary)
                                .child(display_name),
                        )
                        .when_some(pro_badge, |row, badge| {
                            row.child(div().ml(px(4.)).flex_shrink_0().child(badge))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child(sender_count.to_string()),
                )
                .children(remove);
            list = list.child(row);
        }

        div()
            .occlude()
            .font_family(font_family)
            .image_cache(self.image_cache.clone())
            .w(px(288.))
            .max_h(px(400.))
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.bg_floating)
            .shadow_lg()
            .p_1()
            .child(header)
            .child(list)
    }
}

struct DmContext {
    id: ChannelId,
    kind: DirectKind,
    peer: Option<UserId>,
    label: String,
    avatar: String,
}

fn resolve_reactor(
    uid: Option<UserId>,
    clan_id: Option<ClanId>,
    current_uid: Option<UserId>,
    dm: Option<&DmContext>,
    self_profile: Option<&(String, String)>,
    cx: &App,
) -> (String, String) {
    let Some(u) = uid else {
        return (String::new(), String::new());
    };
    if let Some(cid) = clan_id {
        return ClanMembersStore::global(cx)
            .read(cx)
            .member(cid, u)
            .map(|m| (m.name().to_string(), m.avatar().to_string()))
            .unwrap_or_default();
    }
    if current_uid == Some(u)
        && let Some((name, avatar)) = self_profile
    {
        return (name.clone(), avatar.clone());
    }
    if let Some(dm) = dm {
        if dm.kind == DirectKind::Group {
            if let Some(m) = GroupMembersStore::global(cx).read(cx).member(dm.id, u) {
                return (m.name().to_string(), m.avatar().to_string());
            }
        } else if dm.peer == Some(u) {
            return (dm.label.clone(), dm.avatar.clone());
        }
    }
    (String::new(), String::new())
}

pub fn emoji_error_fallback(
    size: gpui::Pixels,
    color: impl Into<gpui::Hsla>,
) -> impl Fn() -> AnyElement + 'static {
    let color = color.into();
    move || {
        div()
            .size(size)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(IconName::FileImage).size(size).text_color(color))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use mezon_store::UserId;

    use super::reactors_contain_user;

    #[test]
    fn reactors_contain_user_matches_shown_ids_only() {
        let shown = vec![UserId(10), UserId(20)];
        assert!(reactors_contain_user(&shown, |id| id == UserId(20)));
        assert!(!reactors_contain_user(&shown, |id| id == UserId(30)));
        assert!(!reactors_contain_user(&shown, |_| false));
    }
}
