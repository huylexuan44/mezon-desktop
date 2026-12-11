use std::collections::{HashMap, HashSet};

use gpui::App;
use mezon_client::transport::prioritize_avatar;

use crate::account::{AccountStore, UserAccount};
use crate::badge::BadgeService;
use crate::clan::ClanList;
use crate::clan_members::{ClanMember, ClanMembersStore, User};
use crate::decoration::DecorationStore;
use crate::direct::{DirectChannel, DirectKind, DirectMessageStore};
use crate::friend::FriendStore;
use crate::group_members::{GroupMember, GroupMembersStore};
use crate::ids::{ChannelId, ClanId, RoleId, UserId};
use crate::message::Message;
use crate::presence::PresenceStore;
use crate::users_by_user::UsersByUserStore;

pub(crate) fn apply_user_profile(user: &User, cx: &mut App) {
    if let Some(store) = ClanMembersStore::try_global(cx) {
        store.update(cx, |store, cx| store.apply_user_profile(user, cx));
    }
    if let Some(store) = GroupMembersStore::try_global(cx) {
        store.update(cx, |store, cx| store.apply_user_profile(user, cx));
    }
    if let Some(store) = DirectMessageStore::try_global(cx) {
        store.update(cx, |store, cx| store.apply_user_profile(user, cx));
    }
}

pub(crate) fn reconcile_user_profile(user: &mut User, cx: &App) {
    if let Some(store) = UsersByUserStore::try_global(cx)
        && let Some(profile) = store.read(cx).confirmed_profile(user.id)
    {
        user.update_profile(profile);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserProfileView {
    pub user_id: UserId,
    pub display_name: String,
    pub username: String,
    pub avatar_url: String,
    pub about_me: String,
    pub role_ids: Vec<RoleId>,
    pub create_time_seconds: u32,
    pub conversation_create_time_seconds: u32,
    pub join_time_seconds: u32,
    pub online: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileContext {
    Clan(ClanId),
    Direct(ChannelId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileBadge {
    Pro,
    Quest { name: String, description: String },
    Clan { clan_name: String },
}

#[derive(Default)]
pub struct CachedUserProfiles(HashMap<UserId, UserProfileView>);

impl CachedUserProfiles {
    pub fn new(user_ids: impl IntoIterator<Item = UserId>, cx: &App) -> Self {
        let ids: HashSet<_> = user_ids.into_iter().filter(|id| !id.is_zero()).collect();
        let mut profiles = Self::default();
        if let Some(store) = DirectMessageStore::try_global(cx) {
            for channel in store.read(cx).channels().iter().rev() {
                if channel.kind == DirectKind::Dm
                    && let Some(id) = channel.peer_user_id.filter(|id| ids.contains(id))
                {
                    let mut profile = UserProfileView::from_direct_peer(channel, false);
                    profile.user_id = id;
                    profiles.merge(profile);
                }
            }
        }
        if let Some(store) = FriendStore::try_global(cx) {
            for friend in store
                .read(cx)
                .friends()
                .iter()
                .filter(|friend| ids.contains(&friend.id))
            {
                profiles.merge(UserProfileView {
                    user_id: friend.id,
                    username: friend.username.clone(),
                    display_name: friend.label().to_string(),
                    avatar_url: friend.avatar_url.clone(),
                    ..Default::default()
                });
            }
        }
        if let Some(store) = UsersByUserStore::try_global(cx) {
            for id in ids {
                if let Some(user) = store.read(cx).user(id) {
                    profiles.merge(UserProfileView::from_user(user, false));
                }
            }
        }
        profiles
    }

    fn merge(&mut self, profile: UserProfileView) {
        let entry = self
            .0
            .entry(profile.user_id)
            .or_insert_with(|| UserProfileView {
                user_id: profile.user_id,
                ..Default::default()
            });
        if !profile.username.is_empty() {
            entry.username = profile.username;
        }
        if !profile.display_name.is_empty() {
            entry.display_name = profile.display_name;
        }
        if !profile.avatar_url.is_empty() {
            entry.avatar_url = profile.avatar_url;
        }
    }

    pub fn cached_avatar_url(&self, user_id: UserId) -> Option<&str> {
        self.profile(user_id)
            .map(|profile| profile.avatar_url.as_str())
            .filter(|url| !url.is_empty())
    }

    pub fn profile(&self, user_id: UserId) -> Option<&UserProfileView> {
        self.0.get(&user_id)
    }
}

impl FromIterator<UserProfileView> for CachedUserProfiles {
    fn from_iter<T: IntoIterator<Item = UserProfileView>>(profiles: T) -> Self {
        let mut cached = Self::default();
        for profile in profiles {
            cached.merge(profile);
        }
        cached
    }
}

impl UserProfileView {
    pub fn from_clan_member(member: &ClanMember, online: bool) -> Self {
        Self {
            user_id: member.id(),
            display_name: member.name().to_string(),
            username: member.user.username.clone(),
            avatar_url: member.avatar().to_string(),
            about_me: member.user.about_me.clone(),
            role_ids: member.role_ids.clone(),
            create_time_seconds: member.user.create_time_seconds,
            conversation_create_time_seconds: 0,
            join_time_seconds: member.user.join_time_seconds,
            online,
        }
    }

    pub fn from_group_member(member: &GroupMember, online: bool) -> Self {
        Self {
            user_id: member.id(),
            display_name: member.name().to_string(),
            username: member.user.username.clone(),
            avatar_url: member.avatar().to_string(),
            about_me: member.user.about_me.clone(),
            role_ids: Vec::new(),
            create_time_seconds: member.user.create_time_seconds,
            conversation_create_time_seconds: 0,
            join_time_seconds: member.user.join_time_seconds,
            online: online || member.online,
        }
    }

    pub fn from_user(user: &User, online: bool) -> Self {
        let display_name = if user.display_name.is_empty() {
            user.username.clone()
        } else {
            user.display_name.clone()
        };
        Self {
            user_id: user.id,
            display_name,
            username: user.username.clone(),
            avatar_url: user.avatar_url.clone(),
            about_me: user.about_me.clone(),
            role_ids: Vec::new(),
            create_time_seconds: user.create_time_seconds,
            conversation_create_time_seconds: 0,
            join_time_seconds: user.join_time_seconds,
            online,
        }
    }

    pub fn from_direct_peer(channel: &DirectChannel, online: bool) -> Self {
        Self {
            user_id: channel.peer_user_id.unwrap_or_default(),
            display_name: channel.label.clone(),
            username: channel.peer_username.clone(),
            avatar_url: channel.avatar.clone(),
            about_me: String::new(),
            role_ids: Vec::new(),
            create_time_seconds: 0,
            conversation_create_time_seconds: channel.create_time_seconds,
            join_time_seconds: 0,
            online: online || channel.online,
        }
    }

    pub fn from_account(user_id: UserId, account: &UserAccount, online: bool) -> Self {
        Self {
            user_id,
            display_name: if account.display_name.is_empty() {
                account.username.clone()
            } else {
                account.display_name.clone()
            },
            username: account.username.clone(),
            avatar_url: account.avatar_url.clone().unwrap_or_default(),
            about_me: account.about_me.clone().unwrap_or_default(),
            role_ids: Vec::new(),
            create_time_seconds: account.create_time_seconds,
            conversation_create_time_seconds: 0,
            join_time_seconds: 0,
            online,
        }
    }

    pub fn from_message_sender(msg: &Message) -> Option<Self> {
        if msg.anonymous_sender || msg.sender_username.is_empty() {
            return None;
        }
        let user_id = msg.sender_user_id.filter(|id| id.get() > 0)?;
        Some(Self {
            user_id,
            display_name: msg.sender_name.to_string(),
            username: msg.sender_username.to_string(),
            avatar_url: msg.avatar_url.to_string(),
            ..Default::default()
        })
    }

    pub fn since_time_seconds(&self, context: ProfileContext) -> u32 {
        match context {
            ProfileContext::Clan(_) => self.join_time_seconds,
            ProfileContext::Direct(_) => self.conversation_create_time_seconds,
        }
    }
}

/// Avatar for the signed-in user in the active clan context (clan profile avatar, then account avatar).
pub fn current_user_clan_avatar(cx: &App, clan_id: Option<ClanId>) -> String {
    let store = AccountStore::global(cx).read(cx);
    let clan = store
        .clan_profile
        .as_ref()
        .filter(|profile| clan_id.is_none_or(|id| profile.clan_id == id));
    let clan_av = clan
        .and_then(|profile| profile.avatar_url.as_deref())
        .unwrap_or("");
    let user_av = store
        .account
        .as_ref()
        .and_then(|acct| acct.avatar_url.as_deref())
        .unwrap_or("");
    prioritize_avatar(clan_av, user_av)
}

/// Active clan id when the user is in a clan channel view.
pub fn active_clan_id(cx: &App) -> Option<ClanId> {
    ClanList::global(cx).read(cx).active_clan_id
}

/// Resolve a single user's profile for the popover, mirroring React's `useUserById`: a clan
/// channel reads the clan member, a DM group reads the group member, and a 1-1 DM resolves the
/// peer from the already-loaded [`DirectChannel`] (plus any cached friend record) — **no API call**.
pub fn resolve_user_profile(
    user_id: UserId,
    context: ProfileContext,
    cx: &App,
) -> Option<UserProfileView> {
    let online = PresenceStore::global(cx)
        .read(cx)
        .member_online(user_id, cx);
    match context {
        ProfileContext::Clan(clan_id) => ClanMembersStore::global(cx)
            .read(cx)
            .member(clan_id, user_id)
            .map(|member| UserProfileView::from_clan_member(member, online)),
        ProfileContext::Direct(channel_id) => resolve_direct(channel_id, user_id, online, cx),
    }
}

pub fn resolve_user_profile_or(
    user_id: UserId,
    context: ProfileContext,
    fallback: Option<&UserProfileView>,
    cx: &App,
) -> Option<UserProfileView> {
    resolve_user_profile(user_id, context, cx).or_else(|| {
        if let ProfileContext::Clan(clan_id) = context
            && ClanMembersStore::global(cx)
                .read(cx)
                .is_known_non_member(clan_id, user_id)
        {
            return None;
        }
        let mut profile = fallback.filter(|p| p.user_id == user_id)?.clone();
        profile.online = PresenceStore::global(cx)
            .read(cx)
            .member_online(user_id, cx);
        Some(profile)
    })
}

pub fn resolve_profile_banner(user_id: UserId, cx: &App) -> Option<String> {
    if user_id.is_zero() {
        return None;
    }
    if let Some(store) = AccountStore::try_global(cx)
        && let Some(account) = store.read(cx).account.as_ref()
        && account.user_id == user_id.get()
    {
        return Some(account.banner.clone().unwrap_or_default());
    }
    UsersByUserStore::try_global(cx)
        .and_then(|store| {
            store
                .read(cx)
                .user(user_id)
                .and_then(|user| user.banner.clone())
        })
        .or_else(|| {
            ClanMembersStore::try_global(cx).and_then(|store| {
                store
                    .read(cx)
                    .find_user(user_id)
                    .and_then(|user| user.banner.clone())
            })
        })
}

pub fn is_pro_user(user_id: UserId, cx: &App) -> bool {
    if user_id.is_zero() {
        return false;
    }
    if let Some(store) = AccountStore::try_global(cx)
        && let Some(account) = store.read(cx).account.as_ref()
        && account.user_id == user_id.get()
    {
        return account.pro_plan;
    }
    DecorationStore::try_global(cx).and_then(|s| s.read(cx).pro(user_id)) == Some(true)
        || ClanMembersStore::try_global(cx)
            .is_some_and(|store| store.read(cx).user_has_pro_plan(user_id))
}

pub fn shows_pro_badge(user_id: UserId, cx: &App) -> bool {
    if !is_pro_user(user_id, cx) {
        return false;
    }
    DecorationStore::try_global(cx)
        .and_then(|s| s.read(cx).show_pro_badge(user_id))
        .unwrap_or(false)
}

pub fn resolve_profile_badges(user_id: UserId, cx: &App) -> Vec<ProfileBadge> {
    if shows_pro_badge(user_id, cx) {
        vec![ProfileBadge::Pro]
    } else {
        Vec::new()
    }
}

pub fn resolve_avatar_url(user_id: UserId, context: ProfileContext, cx: &App) -> Option<String> {
    match context {
        ProfileContext::Clan(clan_id) => ClanMembersStore::global(cx)
            .read(cx)
            .member(clan_id, user_id)
            .map(|member| member.avatar().to_string()),
        ProfileContext::Direct(channel_id) => {
            let kind = DirectMessageStore::global(cx)
                .read(cx)
                .find(channel_id)
                .map(|dm| dm.kind)?;
            match kind {
                DirectKind::Group => GroupMembersStore::global(cx)
                    .read(cx)
                    .member(channel_id, user_id)
                    .map(|member| member.avatar().to_string()),
                DirectKind::Dm => {
                    if is_current_user(user_id, cx)
                        && let Some(account) = AccountStore::global(cx).read(cx).account.as_ref()
                    {
                        return Some(account.avatar_url.clone().unwrap_or_default());
                    }
                    if let Some(url) = UsersByUserStore::global(cx)
                        .read(cx)
                        .user(user_id)
                        .map(|user| user.avatar_url.clone())
                    {
                        return Some(url);
                    }
                    let store = DirectMessageStore::global(cx);
                    let dm = store.read(cx).find(channel_id)?;
                    (dm.peer_user_id == Some(user_id)).then(|| dm.avatar.clone())
                }
            }
        }
    }
}

pub fn cached_username(user_id: UserId, cx: &App) -> Option<String> {
    let non_empty = |name: &str| (!name.is_empty()).then(|| name.to_string());
    if is_current_user(user_id, cx)
        && let Some(name) = AccountStore::try_global(cx).and_then(|store| {
            store
                .read(cx)
                .account
                .as_ref()
                .and_then(|me| non_empty(&me.username))
        })
    {
        return Some(name);
    }
    UsersByUserStore::try_global(cx)
        .and_then(|store| {
            store
                .read(cx)
                .user(user_id)
                .and_then(|u| non_empty(&u.username))
        })
        .or_else(|| {
            FriendStore::try_global(cx).and_then(|store| {
                store
                    .read(cx)
                    .friend(user_id)
                    .and_then(|f| non_empty(&f.username))
            })
        })
        .or_else(|| {
            ClanMembersStore::try_global(cx).and_then(|store| {
                store
                    .read(cx)
                    .find_user(user_id)
                    .and_then(|u| non_empty(&u.username))
            })
        })
        .or_else(|| {
            DirectMessageStore::try_global(cx).and_then(|store| {
                store
                    .read(cx)
                    .dm_with_peer(user_id)
                    .and_then(|dm| non_empty(&dm.peer_username))
            })
        })
}

fn resolve_direct(
    channel_id: ChannelId,
    user_id: UserId,
    online: bool,
    cx: &App,
) -> Option<UserProfileView> {
    let direct_store = DirectMessageStore::global(cx);
    let direct_store = direct_store.read(cx);
    let dm = direct_store.find(channel_id)?;
    let kind = dm.kind;
    let conversation_create_time_seconds = dm.create_time_seconds;
    match kind {
        DirectKind::Group => GroupMembersStore::global(cx)
            .read(cx)
            .member(channel_id, user_id)
            .map(|member| {
                let mut view = UserProfileView::from_group_member(member, online);
                view.conversation_create_time_seconds = conversation_create_time_seconds;
                view
            }),
        DirectKind::Dm => {
            let mut cached = UsersByUserStore::global(cx)
                .read(cx)
                .user(user_id)
                .map(|user| UserProfileView::from_user(user, online));
            if let Some(view) = cached.as_mut() {
                view.conversation_create_time_seconds = conversation_create_time_seconds;
            }
            if is_current_user(user_id, cx)
                && let Some(account) = AccountStore::global(cx).read(cx).account.as_ref()
            {
                let mut view = UserProfileView::from_account(user_id, account, online);
                view.conversation_create_time_seconds = conversation_create_time_seconds;
                return Some(view);
            }
            if cached.is_some() {
                return cached;
            }
            (dm.peer_user_id == Some(user_id)).then(|| {
                let mut view = UserProfileView::from_direct_peer(dm, online);
                view.conversation_create_time_seconds = conversation_create_time_seconds;
                view
            })
        }
    }
}

fn is_current_user(user_id: UserId, cx: &App) -> bool {
    BadgeService::try_global(cx)
        .and_then(|badge| badge.read(cx).current_user_id(cx))
        .is_some_and(|me| me == user_id)
}

#[cfg(test)]
mod tests {
    use super::UserProfileView;
    use crate::clan_members::{ClanMember, User};
    use crate::direct::{DirectChannel, DirectKind};
    use crate::group_members::GroupMember;
    use crate::ids::{ChannelId, ClanId, MessageId, RoleId, UserId};
    use crate::message::Message;

    fn user(id: i64, username: &str, display: &str) -> User {
        User {
            id: UserId(id),
            username: username.into(),
            display_name: display.into(),
            banner: None,
            avatar_url: "avatar.png".into(),
            about_me: "hi there".into(),
            create_time_seconds: 1_700_000_000,
            join_time_seconds: 1_700_000_100,
            pro_plan: false,
        }
    }

    #[test]
    fn clan_member_prefers_nick_and_keeps_roles() {
        let member = ClanMember {
            user: user(7, "bob", "Bobby"),
            clan_nick: "Boss".into(),
            clan_avatar: "clan_avatar.png".into(),
            role_ids: vec![RoleId(3), RoleId(4)],
            online: false,
        };
        let view = UserProfileView::from_clan_member(&member, true);
        assert_eq!(view.user_id, UserId(7));
        assert_eq!(view.display_name, "Boss");
        assert_eq!(view.username, "bob");
        assert_eq!(view.avatar_url, "clan_avatar.png");
        assert_eq!(view.about_me, "hi there");
        assert_eq!(view.role_ids, vec![RoleId(3), RoleId(4)]);
        assert_eq!(view.create_time_seconds, 1_700_000_000);
        assert_eq!(view.join_time_seconds, 1_700_000_100);
        assert!(view.online);
    }

    #[test]
    fn group_member_has_no_roles_and_merges_online() {
        let member = GroupMember {
            user: user(9, "kay", ""),
            online: true,
        };
        let view = UserProfileView::from_group_member(&member, false);
        assert_eq!(view.display_name, "kay");
        assert!(view.role_ids.is_empty());
        assert!(view.online);
    }

    #[test]
    fn account_profile_maps_signed_in_user() {
        let account = crate::account::UserAccount {
            banner: None,
            user_id: 1,
            username: "me".into(),
            display_name: "Hello Me".into(),
            email: None,
            avatar_url: Some("me.png".into()),
            phone_number: None,
            about_me: Some("about".into()),
            password_setted: false,
            logo: None,
            status: String::new(),
            user_status: String::new(),
            dob_seconds: 0,
            create_time_seconds: 1_700_000_000,
            pro_plan: false,
        };
        let view = UserProfileView::from_account(UserId(1), &account, true);
        assert_eq!(view.display_name, "Hello Me");
        assert_eq!(view.username, "me");
        assert_eq!(view.avatar_url, "me.png");
        assert_eq!(view.about_me, "about");
        assert_eq!(view.create_time_seconds, 1_700_000_000);
        assert!(view.online);
    }

    #[test]
    fn direct_peer_resolves_from_channel_without_api() {
        let channel = DirectChannel {
            id: ChannelId(100),
            label: "Alice".into(),
            kind: DirectKind::Dm,
            avatar: "alice.png".into(),
            peer_user_id: Some(UserId(5)),
            peer_username: "alice".into(),
            creator_id: None,
            online: true,
            member_count: 2,
            unread_count: 0,
            last_sent_timestamp: 0,
            last_seen_timestamp: 0,
            create_time_seconds: 1_777_574_400,
        };
        let view = UserProfileView::from_direct_peer(&channel, false);
        assert_eq!(view.user_id, UserId(5));
        assert_eq!(view.display_name, "Alice");
        assert_eq!(view.username, "alice");
        assert_eq!(view.avatar_url, "alice.png");
        assert_eq!(view.create_time_seconds, 0);
        assert_eq!(view.conversation_create_time_seconds, 1_777_574_400);
        assert!(view.online);
    }

    #[gpui::test]
    fn resolve_profile_badges_checks_account_and_clan_members(cx: &mut gpui::TestAppContext) {
        let (api, account_store) = cx.update(|cx| {
            let api = std::sync::Arc::new(mezon_client::AppApi::new(
                std::sync::Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let account_store = crate::account::AccountStore::init(api.clone(), cx);
            let members_store = crate::clan_members::ClanMembersStore::init(api.clone(), cx);
            crate::decoration::DecorationStore::init(api.clone(), cx);

            account_store.update(cx, |store, _| {
                store.account = Some(crate::account::UserAccount {
                    banner: None,
                    user_id: 1,
                    username: "me".into(),
                    display_name: "Me".into(),
                    email: None,
                    avatar_url: None,
                    phone_number: None,
                    about_me: None,
                    password_setted: false,
                    logo: None,
                    status: String::new(),
                    user_status: String::new(),
                    dob_seconds: 0,
                    create_time_seconds: 0,
                    pro_plan: true,
                });
            });

            members_store.update(cx, |store, _| {
                store.seed_members_for_test(
                    crate::ids::ClanId(10),
                    vec![
                        ClanMember {
                            user: User {
                                id: UserId(2),
                                username: "pro".into(),
                                pro_plan: true,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        ClanMember {
                            user: User {
                                id: UserId(3),
                                username: "regular".into(),
                                pro_plan: false,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    ],
                );
            });

            assert!(super::resolve_profile_badges(UserId(1), cx).is_empty());
            assert!(super::resolve_profile_badges(UserId(2), cx).is_empty());

            (api, account_store)
        });
        cx.run_until_parked();

        for user_id in [1, 2, 3] {
            api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
                mezon_proto::realtime::UserDecorationUpdatedEvent {
                    user_id,
                    frame: 0,
                    pro_plan: user_id != 3,
                    show_pro_badge: Some(true),
                },
            ));
        }
        cx.run_until_parked();

        cx.update(|cx| {
            assert_eq!(
                super::resolve_profile_badges(UserId(1), cx),
                vec![super::ProfileBadge::Pro]
            );
            assert_eq!(
                super::resolve_profile_badges(UserId(2), cx),
                vec![super::ProfileBadge::Pro]
            );
            assert!(super::resolve_profile_badges(UserId(3), cx).is_empty());
            assert!(super::resolve_profile_badges(UserId(99), cx).is_empty());
            assert!(super::resolve_profile_badges(UserId(0), cx).is_empty());

            account_store.update(cx, |store, _| {
                store.account.as_mut().unwrap().pro_plan = false;
            });
            assert!(super::resolve_profile_badges(UserId(1), cx).is_empty());
        });
    }

    #[gpui::test]
    fn is_pro_user_prefers_own_account_over_stale_clan_cache(cx: &mut gpui::TestAppContext) {
        let (api, account_store, members_store) = cx.update(|cx| {
            let api = std::sync::Arc::new(mezon_client::AppApi::new(
                std::sync::Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let account_store = crate::account::AccountStore::init(api.clone(), cx);
            let members_store = crate::clan_members::ClanMembersStore::init(api.clone(), cx);
            crate::decoration::DecorationStore::init(api.clone(), cx);

            account_store.update(cx, |store, _| {
                store.account = Some(crate::account::UserAccount {
                    banner: None,
                    user_id: 1,
                    username: "me".into(),
                    display_name: "Me".into(),
                    email: None,
                    avatar_url: None,
                    phone_number: None,
                    about_me: None,
                    password_setted: false,
                    logo: None,
                    status: String::new(),
                    user_status: String::new(),
                    dob_seconds: 0,
                    create_time_seconds: 0,
                    pro_plan: false,
                });
            });

            members_store.update(cx, |store, _| {
                store.seed_members_for_test(
                    crate::ids::ClanId(10),
                    vec![
                        ClanMember {
                            user: User {
                                id: UserId(1),
                                username: "me".into(),
                                pro_plan: true,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        ClanMember {
                            user: User {
                                id: UserId(2),
                                username: "pro".into(),
                                pro_plan: true,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                        ClanMember {
                            user: User {
                                id: UserId(3),
                                username: "regular".into(),
                                pro_plan: false,
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    ],
                );
            });

            (api, account_store, members_store)
        });
        cx.run_until_parked();

        for user_id in [1, 2] {
            api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
                mezon_proto::realtime::UserDecorationUpdatedEvent {
                    user_id,
                    frame: 0,
                    pro_plan: true,
                    show_pro_badge: Some(true),
                },
            ));
        }
        cx.run_until_parked();

        cx.update(|cx| {
            assert!(!super::is_pro_user(UserId(1), cx));
            assert!(super::resolve_profile_badges(UserId(1), cx).is_empty());
            assert!(super::is_pro_user(UserId(2), cx));
            assert_eq!(
                super::resolve_profile_badges(UserId(2), cx),
                vec![super::ProfileBadge::Pro]
            );
            assert!(!super::is_pro_user(UserId(3), cx));
            assert!(!super::is_pro_user(UserId(0), cx));

            members_store.update(cx, |store, _| {
                store.seed_members_for_test(
                    crate::ids::ClanId(10),
                    vec![ClanMember {
                        user: User {
                            id: UserId(1),
                            username: "me".into(),
                            pro_plan: false,
                            ..Default::default()
                        },
                        ..Default::default()
                    }],
                );
            });
            account_store.update(cx, |store, _| {
                store.account.as_mut().unwrap().pro_plan = true;
            });
            assert!(super::is_pro_user(UserId(1), cx));
            assert_eq!(
                super::resolve_profile_badges(UserId(1), cx),
                vec![super::ProfileBadge::Pro]
            );
        });
    }

    #[gpui::test]
    fn is_pro_user_true_from_decoration_store_alone(cx: &mut gpui::TestAppContext) {
        let api = cx.update(|cx| {
            let api = std::sync::Arc::new(mezon_client::AppApi::new(
                std::sync::Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let account_store = crate::account::AccountStore::init(api.clone(), cx);
            account_store.update(cx, |store, _| {
                store.account = Some(crate::account::UserAccount {
                    user_id: 1,
                    username: "me".into(),
                    pro_plan: false,
                    ..Default::default()
                });
            });
            crate::clan_members::ClanMembersStore::init(api.clone(), cx);
            crate::decoration::DecorationStore::init(api.clone(), cx);
            api
        });
        cx.run_until_parked();

        api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
            mezon_proto::realtime::UserDecorationUpdatedEvent {
                user_id: 42,
                frame: 0,
                pro_plan: true,
                show_pro_badge: None,
            },
        ));
        api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
            mezon_proto::realtime::UserDecorationUpdatedEvent {
                user_id: 1,
                frame: 3,
                pro_plan: true,
                show_pro_badge: Some(true),
            },
        ));
        cx.run_until_parked();

        cx.update(|cx| {
            assert!(super::is_pro_user(UserId(42), cx));
            assert!(!super::shows_pro_badge(UserId(42), cx));
            assert!(super::resolve_profile_badges(UserId(42), cx).is_empty());
            assert!(!super::is_pro_user(UserId(1), cx));
            assert!(!super::shows_pro_badge(UserId(1), cx));
            assert!(!super::is_pro_user(UserId(99), cx));
        });

        api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
            mezon_proto::realtime::UserDecorationUpdatedEvent {
                user_id: 42,
                frame: 0,
                pro_plan: true,
                show_pro_badge: Some(true),
            },
        ));
        cx.run_until_parked();

        cx.update(|cx| {
            assert!(super::is_pro_user(UserId(42), cx));
            assert!(super::shows_pro_badge(UserId(42), cx));
            assert_eq!(
                super::resolve_profile_badges(UserId(42), cx),
                vec![super::ProfileBadge::Pro]
            );
        });

        api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
            mezon_proto::realtime::UserDecorationUpdatedEvent {
                user_id: 42,
                frame: 0,
                pro_plan: true,
                show_pro_badge: Some(false),
            },
        ));
        cx.run_until_parked();

        cx.update(|cx| {
            assert!(super::is_pro_user(UserId(42), cx));
            assert!(!super::shows_pro_badge(UserId(42), cx));
            assert!(super::resolve_profile_badges(UserId(42), cx).is_empty());
        });

        api.publish_event(mezon_client::RealtimeEvent::UserDecorationUpdated(
            mezon_proto::realtime::UserDecorationUpdatedEvent {
                user_id: 42,
                frame: 0,
                pro_plan: false,
                show_pro_badge: Some(true),
            },
        ));
        cx.run_until_parked();

        cx.update(|cx| {
            assert!(!super::is_pro_user(UserId(42), cx));
            assert!(!super::shows_pro_badge(UserId(42), cx));
            assert!(super::resolve_profile_badges(UserId(42), cx).is_empty());
        });
    }

    #[gpui::test]
    fn direct_profile_carries_peer_bio_and_conversation_date(cx: &mut gpui::TestAppContext) {
        let context = super::ProfileContext::Direct(ChannelId(100));
        let api = std::sync::Arc::new(mezon_client::AppApi::new(
            std::sync::Arc::new(mezon_client::TransportClient::new(String::new())),
            String::new(),
        ));
        cx.update(|cx| {
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let auth = gpui::AppContext::new(cx, |_| crate::AuthState::NotAuthenticated);
            crate::badge::BadgeService::init(auth, cx);
            crate::clan::ClanList::init(api.clone(), cx);
            crate::channel::ChannelList::init(api.clone(), cx);
            crate::account::AccountStore::init(api.clone(), cx);
            crate::clan_members::ClanMembersStore::init(api.clone(), cx);
            crate::presence::PresenceStore::init(api.clone(), cx);
            crate::users_by_user::UsersByUserStore::init(api.clone(), cx);
            crate::direct::DirectMessageStore::init(api.clone(), cx);
        });
        cx.run_until_parked();
        api.publish_event(mezon_client::RealtimeEvent::UserChannelAdded(
            mezon_proto::realtime::UserChannelAdded {
                channel_desc: Some(mezon_proto::api::ChannelDescription {
                    channel_id: 100,
                    r#type: 3,
                    create_time_seconds: 1_777_574_400,
                    ..Default::default()
                }),
                users: vec![mezon_proto::realtime::UserProfileRedis {
                    user_id: 5,
                    username: "alice".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ));
        cx.run_until_parked();

        cx.update(|cx| {
            let view = super::resolve_user_profile(UserId(5), context, cx).unwrap();
            assert!(view.about_me.is_empty());
            assert_eq!(view.since_time_seconds(context), 1_777_574_400);

            crate::clan_members::ClanMembersStore::global(cx).update(cx, |store, _| {
                store.seed_members_for_test(
                    crate::ids::ClanId(10),
                    vec![ClanMember {
                        user: user(5, "alice", "Alice"),
                        ..Default::default()
                    }],
                );
            });
            crate::users_by_user::UsersByUserStore::global(cx).update(cx, |store, cx| {
                store.ensure_cover_profile(UserId(5), cx);
            });

            let view = super::resolve_user_profile(UserId(5), context, cx).unwrap();
            assert_eq!(view.about_me, "hi there");
            assert_eq!(view.since_time_seconds(context), 1_777_574_400);

            let clan = super::ProfileContext::Clan(crate::ids::ClanId(10));
            let view = super::resolve_user_profile(UserId(5), clan, cx).unwrap();
            assert_eq!(view.about_me, "hi there");
            assert_eq!(view.since_time_seconds(clan), 1_700_000_100);
        });
    }

    fn init_profile_stores(cx: &mut gpui::TestAppContext) {
        let api = std::sync::Arc::new(mezon_client::AppApi::new(
            std::sync::Arc::new(mezon_client::TransportClient::new(String::new())),
            String::new(),
        ));
        cx.update(|cx| {
            crate::realtime::RealtimeDispatch::init(api.clone(), cx);
            let auth = gpui::AppContext::new(cx, |_| crate::AuthState::NotAuthenticated);
            crate::badge::BadgeService::init(auth, cx);
            crate::clan::ClanList::init(api.clone(), cx);
            crate::channel::ChannelList::init(api.clone(), cx);
            crate::account::AccountStore::init(api.clone(), cx);
            crate::clan_members::ClanMembersStore::init(api.clone(), cx);
            crate::presence::PresenceStore::init(api.clone(), cx);
            crate::users_by_user::UsersByUserStore::init(api.clone(), cx);
            crate::direct::DirectMessageStore::init(api.clone(), cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn fallback_fills_the_profile_when_the_roster_misses_the_user(cx: &mut gpui::TestAppContext) {
        init_profile_stores(cx);
        let context = super::ProfileContext::Clan(ClanId(10));
        let fallback = UserProfileView {
            user_id: UserId(5),
            display_name: "Alice".into(),
            username: "alice".into(),
            avatar_url: "av.png".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            let view =
                super::resolve_user_profile_or(UserId(5), context, Some(&fallback), cx).unwrap();
            assert_eq!(view.user_id, UserId(5));
            assert_eq!(view.display_name, "Alice");
            assert_eq!(view.username, "alice");
            assert_eq!(view.avatar_url, "av.png");
        });
    }

    #[gpui::test]
    fn roster_member_wins_over_the_message_fallback(cx: &mut gpui::TestAppContext) {
        init_profile_stores(cx);
        let context = super::ProfileContext::Clan(ClanId(10));
        let fallback = UserProfileView {
            user_id: UserId(5),
            display_name: "MsgName".into(),
            username: "msg_user".into(),
            avatar_url: "msg.png".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            crate::clan_members::ClanMembersStore::global(cx).update(cx, |store, _| {
                store.seed_members_for_test(
                    ClanId(10),
                    vec![ClanMember {
                        user: user(5, "alice", "Alice"),
                        clan_nick: "RosterNick".into(),
                        clan_avatar: "roster.png".into(),
                        ..Default::default()
                    }],
                );
            });
            let view =
                super::resolve_user_profile_or(UserId(5), context, Some(&fallback), cx).unwrap();
            assert_eq!(view.display_name, "RosterNick");
            assert_eq!(view.username, "alice");
            assert_eq!(view.avatar_url, "roster.png");
        });
    }

    #[gpui::test]
    fn fallback_for_another_user_is_ignored(cx: &mut gpui::TestAppContext) {
        init_profile_stores(cx);
        let context = super::ProfileContext::Clan(ClanId(10));
        let fallback = UserProfileView {
            user_id: UserId(6),
            display_name: "Other".into(),
            username: "other".into(),
            avatar_url: "other.png".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            assert!(
                super::resolve_user_profile_or(UserId(5), context, Some(&fallback), cx).is_none()
            );
        });
    }

    #[gpui::test]
    fn fallback_is_not_used_for_a_member_who_left_an_uncapped_clan(cx: &mut gpui::TestAppContext) {
        init_profile_stores(cx);
        let context = super::ProfileContext::Clan(ClanId(10));
        let fallback = UserProfileView {
            user_id: UserId(5),
            display_name: "Alice".into(),
            username: "alice".into(),
            avatar_url: "av.png".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            crate::clan_members::ClanMembersStore::global(cx).update(cx, |store, _| {
                store.seed_members_for_test(
                    ClanId(10),
                    vec![ClanMember {
                        user: user(6, "bob", "Bob"),
                        ..Default::default()
                    }],
                );
            });
            assert!(
                super::resolve_user_profile_or(UserId(5), context, Some(&fallback), cx).is_none()
            );
        });
    }

    #[gpui::test]
    fn fallback_is_used_when_the_roster_is_capped(cx: &mut gpui::TestAppContext) {
        init_profile_stores(cx);
        let context = super::ProfileContext::Clan(ClanId(10));
        let fallback = UserProfileView {
            user_id: UserId(5),
            display_name: "Alice".into(),
            username: "alice".into(),
            avatar_url: "av.png".into(),
            ..Default::default()
        };
        cx.update(|cx| {
            crate::clan_members::ClanMembersStore::global(cx).update(cx, |store, _| {
                store.seed_members_for_test(
                    ClanId(10),
                    vec![ClanMember {
                        user: user(6, "bob", "Bob"),
                        ..Default::default()
                    }],
                );
                store.mark_roster_capped_for_test(ClanId(10));
            });
            let view =
                super::resolve_user_profile_or(UserId(5), context, Some(&fallback), cx).unwrap();
            assert_eq!(view.user_id, UserId(5));
            assert_eq!(view.display_name, "Alice");
            assert_eq!(view.username, "alice");
            assert_eq!(view.avatar_url, "av.png");
        });
    }

    #[test]
    fn from_message_sender_skips_anonymous_and_missing_sender() {
        let anon = Message::new(MessageId(1), "hi", "5", "Anon", 0)
            .with_sender_username("anon".into())
            .with_avatar("a.png")
            .with_anonymous_sender(true);
        assert!(UserProfileView::from_message_sender(&anon).is_none());

        let non_numeric = Message::new(MessageId(2), "hi", "not-a-user", "Sys", 0)
            .with_sender_username("sys".into());
        assert!(UserProfileView::from_message_sender(&non_numeric).is_none());

        let zero =
            Message::new(MessageId(3), "hi", "0", "Zero", 0).with_sender_username("zero".into());
        assert!(UserProfileView::from_message_sender(&zero).is_none());

        let empty_username = Message::new(MessageId(5), "hi", "5", "Nick", 0);
        assert!(UserProfileView::from_message_sender(&empty_username).is_none());

        let negative =
            Message::new(MessageId(6), "hi", "-5", "Neg", 0).with_sender_username("neg".into());
        assert!(UserProfileView::from_message_sender(&negative).is_none());

        let valid = Message::new(MessageId(4), "hi", "5", "Nick", 0)
            .with_sender_username("alice".into())
            .with_avatar("av.png");
        let view = UserProfileView::from_message_sender(&valid).unwrap();
        assert_eq!(view.user_id, UserId(5));
        assert_eq!(view.display_name, "Nick");
        assert_eq!(view.username, "alice");
        assert_eq!(view.avatar_url, "av.png");
    }
}
