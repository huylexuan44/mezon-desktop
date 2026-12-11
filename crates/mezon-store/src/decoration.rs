use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, Subscription, Task};
use mezon_client::{AppApi, ConnectionStatus, RealtimeEvent};
use mezon_proto::api;
use serde::{Deserialize, Serialize};

use crate::KeyedCache;
use crate::account::{AccountEvent, AccountStore};
use crate::clan_members::{ClanMembersEvent, ClanMembersStore};
use crate::direct::{DirectEvent, DirectKind, DirectMessageStore};
use crate::group_members::{GroupMember, GroupMembersEvent, GroupMembersStore};
use crate::ids::{ChannelId, ClanId, UserId};
use crate::messages::{MessagesEvent, MessagesStore};
use crate::realtime::{RealtimeDispatch, RealtimeKind};

const MAX_CACHED_DECORATIONS: usize = 4096;
const MAX_LIST_BATCH_SIZE: usize = 500;
const ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(15);
const STREAM_MODE_DM: i32 = 4;
const DECORATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const PERSIST_DEBOUNCE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decoration {
    pub frame: i32,
    pub pro: bool,
    pub show_pro_badge: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CachedDecoration {
    decoration: Decoration,
    fetched_unix: u64,
}

impl CachedDecoration {
    fn fetched_now(decoration: Decoration) -> Self {
        Self {
            decoration,
            fetched_unix: unix_now(),
        }
    }

    fn is_within_ttl(&self, now_unix: u64) -> bool {
        now_unix
            .checked_sub(self.fetched_unix)
            .is_some_and(|age| age < DECORATION_TTL.as_secs())
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedDecorations {
    owner: i64,
    entries: Vec<(i64, i32, bool, bool, u64)>,
}

enum PersistOp {
    Read(oneshot::Sender<Option<PersistedDecorations>>),
    Write(PersistedDecorations),
    Delete,
}

struct Persistence {
    ops: mpsc::UnboundedSender<PersistOp>,
    _worker: Task<()>,
}

impl Persistence {
    fn spawn(path: PathBuf, cx: &App) -> Self {
        let (ops, mut queue) = mpsc::unbounded();
        let worker = cx.background_executor().spawn(async move {
            while let Some(op) = queue.next().await {
                apply_persist_op(&path, op);
            }
        });
        Self {
            ops,
            _worker: worker,
        }
    }

    fn send(&self, op: PersistOp) {
        let _ = self.ops.unbounded_send(op);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecorationEvent {
    Changed { user_ids: Vec<UserId> },
    Invalidated,
}

type ListRequest = Rc<
    dyn Fn(
        Vec<i64>,
        Option<i64>,
    ) -> LocalBoxFuture<'static, anyhow::Result<api::UserDecorationList>>,
>;
type UpdateRequest =
    Rc<dyn Fn(i32, Option<bool>) -> LocalBoxFuture<'static, anyhow::Result<api::UserDecoration>>>;
type Clock = Rc<dyn Fn() -> Instant>;

pub struct DecorationStore {
    cache: KeyedCache<UserId, CachedDecoration>,
    clan_cache: KeyedCache<ClanId, ()>,
    clan_tasks: HashMap<ClanId, Task<()>>,
    clan_failed_at: HashMap<ClanId, Instant>,
    mutation_seq: u64,
    user_mutation_seq: HashMap<UserId, u64>,
    pending: VecDeque<UserId>,
    pending_set: HashSet<UserId>,
    in_flight: HashSet<UserId>,
    failed_at: HashMap<UserId, Instant>,
    fetch_task: Option<Task<()>>,
    reset_generation: u64,
    unresolved_open_dm: Option<ChannelId>,
    connected_since_reset: bool,
    persistence: Option<Persistence>,
    persist_owner: Option<UserId>,
    persist_load: Option<(UserId, Task<()>)>,
    persist_debounce: Option<Task<()>>,
    list_request: ListRequest,
    update_request: UpdateRequest,
    now: Clock,
    _conn_watch: Task<()>,
    _subscriptions: Vec<Subscription>,
}

struct GlobalDecorationStore(Entity<DecorationStore>);
impl Global for GlobalDecorationStore {}

impl EventEmitter<DecorationEvent> for DecorationStore {}

impl DecorationStore {
    pub fn init(api: Arc<AppApi>, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| Self::new(api, cx));
        cx.set_global(GlobalDecorationStore(entity.clone()));
        entity
    }

    pub fn init_persistent(api: Arc<AppApi>, cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|cx| {
            let mut store = Self::new(api, cx);
            store.enable_persistence(persist_path(), cx);
            store
        });
        cx.set_global(GlobalDecorationStore(entity.clone()));
        entity
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalDecorationStore>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalDecorationStore>()
            .map(|g| g.0.clone())
    }

    fn new(api: Arc<AppApi>, cx: &mut Context<Self>) -> Self {
        let list_api = api.clone();
        let list_request: ListRequest = Rc::new(move |user_ids, clan_id| {
            let api = list_api.clone();
            Box::pin(async move { api.list_user_decorations(user_ids, clan_id).await })
        });
        let update_api = api.clone();
        let update_request: UpdateRequest = Rc::new(move |frame, show_pro_badge| {
            let api = update_api.clone();
            Box::pin(async move { api.update_user_decoration(frame, show_pro_badge).await })
        });
        Self::new_with_requests(api, list_request, update_request, Rc::new(Instant::now), cx)
    }

    fn new_with_requests(
        api: Arc<AppApi>,
        list_request: ListRequest,
        update_request: UpdateRequest,
        now: Clock,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::register_realtime(cx);
        let conn_watch = Self::spawn_connection_watch(api, cx);
        let subscriptions = Self::register_store_subscriptions(cx);
        Self {
            cache: KeyedCache::new(Some(MAX_CACHED_DECORATIONS)),
            clan_cache: KeyedCache::new(None),
            clan_tasks: HashMap::new(),
            clan_failed_at: HashMap::new(),
            mutation_seq: 0,
            user_mutation_seq: HashMap::new(),
            pending: VecDeque::new(),
            pending_set: HashSet::new(),
            in_flight: HashSet::new(),
            failed_at: HashMap::new(),
            fetch_task: None,
            reset_generation: 0,
            unresolved_open_dm: None,
            connected_since_reset: false,
            persistence: None,
            persist_owner: None,
            persist_load: None,
            persist_debounce: None,
            list_request,
            update_request,
            now,
            _conn_watch: conn_watch,
            _subscriptions: subscriptions,
        }
    }

    fn register_realtime(cx: &mut Context<Self>) {
        let entity = cx.entity();
        RealtimeDispatch::global(cx).update(cx, |dispatch, _| {
            dispatch.on(
                RealtimeKind::UserDecorationUpdated,
                &entity,
                |this, event, cx| this.handle_event(event, cx),
            );
            dispatch.on_lagged(&entity, |this, cx| this.handle_invalidated(cx));
        });
    }

    fn spawn_connection_watch(api: Arc<AppApi>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut status_rx = api.status();
            let mut was_connected = false;
            loop {
                if status_rx.changed().await.is_err() {
                    break;
                }
                let connected = *status_rx.borrow() == ConnectionStatus::Connected;
                if connected && !was_connected {
                    was_connected = true;
                    if this
                        .update(cx, |this, cx| this.handle_connected(cx))
                        .is_err()
                    {
                        break;
                    }
                } else if !connected {
                    was_connected = false;
                }
            }
        })
    }

    fn register_store_subscriptions(cx: &mut Context<Self>) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        if let Some(clan_members) = ClanMembersStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&clan_members, |this, _, event, cx| {
                let ClanMembersEvent::Changed { clan_id } = event else {
                    return;
                };
                this.ensure_clan(*clan_id, cx);
            }));
        }
        if let Some(group_members) = GroupMembersStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&group_members, |this, store, event, cx| {
                let GroupMembersEvent::Changed { channel_id } = event;
                let member_ids: Vec<UserId> = store
                    .read(cx)
                    .members(*channel_id)
                    .iter()
                    .map(GroupMember::id)
                    .collect();
                this.ensure(member_ids, cx);
            }));
        }
        if let Some(direct_messages) = DirectMessageStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&direct_messages, |this, store, event, cx| {
                let DirectEvent::Changed { channel_id } = event else {
                    return;
                };
                let Some(open_id) = this.unresolved_open_dm else {
                    return;
                };
                if channel_id.is_some_and(|id| id != open_id) {
                    return;
                }
                let still_open = MessagesStore::try_global(cx)
                    .is_some_and(|messages| messages.read(cx).active_channel_id() == Some(open_id));
                if !still_open {
                    this.unresolved_open_dm = None;
                    return;
                }
                let Some(channel) = store.read(cx).find(open_id) else {
                    return;
                };
                if channel.kind != DirectKind::Dm {
                    this.unresolved_open_dm = None;
                    return;
                }
                if let Some(peer) = channel.peer_user_id {
                    this.unresolved_open_dm = None;
                    this.ensure([peer], cx);
                }
            }));
        }
        if let Some(account_store) = AccountStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&account_store, |this, store, event, cx| {
                if !matches!(event, AccountEvent::AccountLoaded) {
                    return;
                }
                let Some((own_id, pro_plan)) = store
                    .read(cx)
                    .account
                    .as_ref()
                    .filter(|account| account.user_id > 0)
                    .map(|account| (UserId(account.user_id), account.pro_plan))
                else {
                    return;
                };
                this.load_persisted(own_id, cx);
                if pro_plan {
                    this.enqueue([own_id], cx);
                }
            }));
        }
        if let Some(messages) = MessagesStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&messages, |this, store, event, cx| {
                if !matches!(event, MessagesEvent::Reset { .. }) {
                    return;
                }
                let messages = store.read(cx);
                let active_id = messages.active_channel_id();
                let peer = open_dm_peer(active_id, cx);
                let open_dm = messages.is_dm() && messages.mode() == STREAM_MODE_DM;
                this.unresolved_open_dm = active_id.filter(|_| open_dm && peer.is_none());
                if let Some(peer) = peer {
                    this.ensure([peer], cx);
                }
            }));
        }
        subscriptions
    }

    pub fn frame(&self, user_id: UserId) -> Option<i32> {
        if user_id.get() <= 0 {
            return None;
        }
        self.cache
            .get(&user_id)
            .map(|cached| cached.decoration.frame)
    }

    pub fn pro(&self, user_id: UserId) -> Option<bool> {
        if user_id.get() <= 0 {
            return None;
        }
        self.cache.get(&user_id).map(|cached| cached.decoration.pro)
    }

    pub fn show_pro_badge(&self, user_id: UserId) -> Option<bool> {
        if user_id.get() <= 0 {
            return None;
        }
        self.cache
            .get(&user_id)
            .map(|cached| cached.decoration.show_pro_badge)
    }

    fn is_user_fresh(&self, user_id: &UserId, now_unix: u64) -> bool {
        self.cache
            .get(user_id)
            .is_some_and(|cached| cached.is_within_ttl(now_unix))
            && !self.cache.is_invalidated(user_id)
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.reset_generation = self.reset_generation.wrapping_add(1);
        self.unresolved_open_dm = None;
        self.connected_since_reset = false;
        self.persist_owner = None;
        self.persist_load = None;
        self.persist_debounce = None;
        if let Some(persistence) = &self.persistence {
            persistence.send(PersistOp::Delete);
        }
        self.cache.clear();
        self.clan_cache.clear();
        self.clan_tasks.clear();
        self.clan_failed_at.clear();
        self.user_mutation_seq.clear();
        self.pending.clear();
        self.pending_set.clear();
        self.in_flight.clear();
        self.failed_at.clear();
        self.fetch_task = None;
        cx.notify();
    }

    pub fn ensure_clan(&mut self, clan_id: ClanId, cx: &mut Context<Self>) {
        if !clan_id.is_real_clan() {
            return;
        }
        if self.clan_cache.is_fresh(&clan_id, crate::CACHE_TTL) {
            self.ensure_uncached_clan_pro_members(clan_id, cx);
            return;
        }
        let now = (self.now)();
        if self.clan_tasks.contains_key(&clan_id) || self.clan_in_cooldown(clan_id, now) {
            return;
        }
        let generation = self.reset_generation;
        let start_seq = self.mutation_seq;
        let list_request = self.list_request.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = list_request(Vec::new(), Some(clan_id.get())).await;
            let _ = this.update(cx, |this, cx| {
                if this.reset_generation != generation {
                    return;
                }
                this.finish_clan_fetch(clan_id, start_seq, result, cx);
            });
        });
        self.clan_tasks.insert(clan_id, task);
    }

    pub fn ensure(&mut self, ids: impl IntoIterator<Item = UserId>, cx: &mut Context<Self>) {
        let own = own_account_info(cx);
        let roster = ClanMembersStore::try_global(cx);
        let wanted: Vec<UserId> = ids
            .into_iter()
            .filter(|&id| match own {
                Some((own_id, own_pro)) if own_id == id => own_pro,
                _ => !roster
                    .as_ref()
                    .is_some_and(|store| store.read(cx).is_known_non_pro(id)),
            })
            .collect();
        self.enqueue(wanted, cx);
    }

    pub fn ensure_own(&mut self, cx: &mut Context<Self>) {
        if let Some(own_id) = own_user_id(cx) {
            self.enqueue([own_id], cx);
        }
    }

    fn enqueue(&mut self, ids: impl IntoIterator<Item = UserId>, cx: &mut Context<Self>) {
        let now = (self.now)();
        let now_unix = unix_now();
        for id in ids {
            if id.get() <= 0
                || self.is_user_fresh(&id, now_unix)
                || self.in_flight.contains(&id)
                || self.pending_set.contains(&id)
                || self.in_cooldown(id, now)
            {
                continue;
            }
            self.pending_set.insert(id);
            self.pending.push_back(id);
        }
        self.kick_fetch(cx);
    }

    pub fn save(
        &mut self,
        frame: i32,
        show_pro_badge: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let update_request = self.update_request.clone();
        let generation = self.reset_generation;
        cx.spawn(async move |this, cx| {
            let saved = update_request(frame, show_pro_badge).await?;
            let unsupported_badge = show_pro_badge.is_some() && saved.show_pro_badge.is_none();
            this.update(cx, |this, cx| {
                if this.reset_generation != generation {
                    return;
                }
                let user_id = if saved.user_id > 0 {
                    UserId(saved.user_id)
                } else if let Some(id) = own_user_id(cx) {
                    id
                } else {
                    return;
                };
                this.upsert_single(
                    user_id,
                    Decoration {
                        frame: saved.frame,
                        pro: saved.pro_plan,
                        show_pro_badge: saved.show_pro_badge.unwrap_or(false),
                    },
                    cx,
                );
            })?;
            if unsupported_badge {
                return Err(mezon_client::ApiStatusError {
                    code: mezon_client::ApiStatusError::NOT_FOUND,
                }
                .into());
            }
            Ok(())
        })
    }

    fn in_cooldown(&mut self, user_id: UserId, now: Instant) -> bool {
        let Some(&failed_at) = self.failed_at.get(&user_id) else {
            return false;
        };
        if now.saturating_duration_since(failed_at) < ERROR_RETRY_COOLDOWN {
            return true;
        }
        self.failed_at.remove(&user_id);
        false
    }

    fn take_next_chunk(&mut self) -> Vec<UserId> {
        let now = (self.now)();
        let now_unix = unix_now();
        let mut chunk = Vec::new();
        while chunk.len() < MAX_LIST_BATCH_SIZE {
            let Some(id) = self.pending.pop_front() else {
                break;
            };
            self.pending_set.remove(&id);
            if id.get() <= 0
                || self.is_user_fresh(&id, now_unix)
                || self.in_flight.contains(&id)
                || self.in_cooldown(id, now)
            {
                continue;
            }
            self.in_flight.insert(id);
            chunk.push(id);
        }
        chunk
    }

    fn kick_fetch(&mut self, cx: &mut Context<Self>) {
        if self.fetch_task.is_some() || self.pending.is_empty() {
            return;
        }
        let generation = self.reset_generation;
        let list_request = self.list_request.clone();
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let chunk = this
                    .update(cx, |this, _| {
                        if this.reset_generation != generation {
                            return None;
                        }
                        let chunk = this.take_next_chunk();
                        if chunk.is_empty() {
                            this.fetch_task = None;
                            None
                        } else {
                            Some(chunk)
                        }
                    })
                    .ok()
                    .flatten();
                let Some(chunk) = chunk else {
                    break;
                };
                let raw_ids: Vec<i64> = chunk.iter().map(|id| id.get()).collect();
                let result = list_request(raw_ids, None).await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.reset_generation != generation {
                            return false;
                        }
                        this.finish_chunk(&chunk, result, cx);
                        if this.pending.is_empty() {
                            this.fetch_task = None;
                            false
                        } else {
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn finish_chunk(
        &mut self,
        chunk: &[UserId],
        result: anyhow::Result<api::UserDecorationList>,
        cx: &mut Context<Self>,
    ) {
        for id in chunk {
            self.in_flight.remove(id);
        }
        match result {
            Ok(list) => {
                let returned: HashMap<UserId, Decoration> = list
                    .decorations
                    .into_iter()
                    .filter(|item| item.user_id > 0)
                    .map(|item| {
                        (
                            UserId(item.user_id),
                            Decoration {
                                frame: item.frame,
                                pro: item.pro_plan,
                                show_pro_badge: item.show_pro_badge.unwrap_or(false),
                            },
                        )
                    })
                    .collect();
                let own_id = own_user_id(cx);
                let mut changed_ids = Vec::new();
                for &id in chunk {
                    let decoration = returned.get(&id).copied().unwrap_or_default();
                    if self.upsert_decoration(id, decoration, own_id.as_ref()) {
                        changed_ids.push(id);
                    }
                }
                if !changed_ids.is_empty() {
                    cx.emit(DecorationEvent::Changed {
                        user_ids: changed_ids,
                    });
                    cx.notify();
                }
                self.schedule_persist(cx);
            }
            Err(err) => {
                tracing::warn!("list_user_decorations failed: {err}");
                let failed_now = (self.now)();
                self.failed_at
                    .retain(|_, t| failed_now.saturating_duration_since(*t) < ERROR_RETRY_COOLDOWN);
                for &id in chunk {
                    self.failed_at.insert(id, failed_now);
                }
            }
        }
    }

    fn ensure_uncached_clan_pro_members(&mut self, clan_id: ClanId, cx: &mut Context<Self>) {
        let own_pro_id = own_account_info(cx)
            .filter(|&(_, pro)| pro)
            .map(|(id, _)| id);
        let now_unix = unix_now();
        let missing_pro_ids: Vec<UserId> = ClanMembersStore::try_global(cx)
            .map(|store| {
                store
                    .read(cx)
                    .members(clan_id)
                    .into_iter()
                    .filter_map(|member| {
                        let id = member.id();
                        let is_pro = member.user.pro_plan || own_pro_id == Some(id);
                        (is_pro && !self.is_user_fresh(&id, now_unix)).then_some(id)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !missing_pro_ids.is_empty() {
            self.enqueue(missing_pro_ids, cx);
        }
    }

    fn clan_in_cooldown(&mut self, clan_id: ClanId, now: Instant) -> bool {
        let Some(&failed_at) = self.clan_failed_at.get(&clan_id) else {
            return false;
        };
        if now.saturating_duration_since(failed_at) < ERROR_RETRY_COOLDOWN {
            return true;
        }
        self.clan_failed_at.remove(&clan_id);
        false
    }

    fn mutated_since(&self, user_id: UserId, start_seq: u64) -> bool {
        self.user_mutation_seq
            .get(&user_id)
            .is_some_and(|&seq| seq > start_seq)
    }

    fn finish_clan_fetch(
        &mut self,
        clan_id: ClanId,
        start_seq: u64,
        result: anyhow::Result<api::UserDecorationList>,
        cx: &mut Context<Self>,
    ) {
        self.clan_tasks.remove(&clan_id);
        match result {
            Ok(list) => {
                self.clan_failed_at.remove(&clan_id);
                self.clan_cache.insert(clan_id, (), None);
                let own_info = own_account_info(cx);
                let own_id = own_info.map(|(id, _)| id);
                let own_pro_id = own_info.filter(|&(_, pro)| pro).map(|(id, _)| id);
                let mut returned_ids = HashSet::with_capacity(list.decorations.len());
                let mut changed_ids = Vec::new();
                for item in list.decorations {
                    if item.user_id <= 0 {
                        continue;
                    }
                    let id = UserId(item.user_id);
                    if !returned_ids.insert(id) {
                        continue;
                    }
                    if self.mutated_since(id, start_seq) {
                        continue;
                    }
                    if self.upsert_decoration(
                        id,
                        Decoration {
                            frame: item.frame,
                            pro: item.pro_plan,
                            show_pro_badge: item.show_pro_badge.unwrap_or(false),
                        },
                        own_id.as_ref(),
                    ) {
                        changed_ids.push(id);
                    }
                }
                let absent_candidates: Vec<UserId> = ClanMembersStore::try_global(cx)
                    .map(|store| {
                        let store = store.read(cx);
                        store
                            .members(clan_id)
                            .into_iter()
                            .filter_map(|member| {
                                let id = member.id();
                                if id.get() <= 0 || returned_ids.contains(&id) {
                                    return None;
                                }
                                if member.user.pro_plan
                                    || own_pro_id == Some(id)
                                    || self.cache.contains(&id)
                                {
                                    Some(id)
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for id in absent_candidates {
                    if self.mutated_since(id, start_seq) {
                        continue;
                    }
                    if self.upsert_decoration(id, Decoration::default(), own_id.as_ref()) {
                        changed_ids.push(id);
                    }
                }
                if self.clan_tasks.is_empty() {
                    self.user_mutation_seq.clear();
                }
                if !changed_ids.is_empty() {
                    cx.emit(DecorationEvent::Changed {
                        user_ids: changed_ids,
                    });
                    cx.notify();
                }
                self.schedule_persist(cx);
            }
            Err(err) => {
                tracing::warn!(
                    "list_user_decorations failed for clan {}: {err}",
                    clan_id.get()
                );
                let failed_now = (self.now)();
                self.clan_failed_at
                    .retain(|_, t| failed_now.saturating_duration_since(*t) < ERROR_RETRY_COOLDOWN);
                self.clan_failed_at.insert(clan_id, failed_now);
                if self.clan_tasks.is_empty() {
                    self.user_mutation_seq.clear();
                }
            }
        }
    }

    fn upsert_decoration(
        &mut self,
        user_id: UserId,
        decoration: Decoration,
        own_id: Option<&UserId>,
    ) -> bool {
        self.failed_at.remove(&user_id);
        let fetched = CachedDecoration::fetched_now(decoration);
        if let Some(cached) = self.cache.get_mut(&user_id)
            && cached.decoration == decoration
        {
            *cached = fetched;
            self.cache.mark_fetched(&user_id);
            return false;
        }
        self.cache.insert(user_id, fetched, own_id);
        true
    }

    fn upsert_single(&mut self, user_id: UserId, decoration: Decoration, cx: &mut Context<Self>) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        if !self.clan_tasks.is_empty() {
            self.user_mutation_seq.insert(user_id, self.mutation_seq);
        }
        let own_id = own_user_id(cx);
        if self.upsert_decoration(user_id, decoration, own_id.as_ref()) {
            cx.emit(DecorationEvent::Changed {
                user_ids: vec![user_id],
            });
            cx.notify();
        }
        self.schedule_persist(cx);
    }

    fn handle_event(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::UserDecorationUpdated(e) = event else {
            return;
        };
        if e.user_id <= 0 {
            return;
        }
        let user_id = UserId(e.user_id);
        let fallback_show = self
            .cache
            .get(&user_id)
            .map(|cached| cached.decoration.show_pro_badge)
            .unwrap_or(false);
        self.upsert_single(
            user_id,
            Decoration {
                frame: e.frame,
                pro: e.pro_plan,
                show_pro_badge: e.show_pro_badge.unwrap_or(fallback_show),
            },
            cx,
        );
    }

    fn handle_connected(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.connected_since_reset, true) {
            self.cache.mark_all_stale();
        }
        self.restart_fetches(cx);
    }

    fn handle_invalidated(&mut self, cx: &mut Context<Self>) {
        self.cache.mark_all_stale();
        self.restart_fetches(cx);
    }

    fn restart_fetches(&mut self, cx: &mut Context<Self>) {
        self.failed_at.clear();
        self.clan_cache.mark_all_stale();
        self.clan_failed_at.clear();
        self.clan_tasks.clear();
        cx.emit(DecorationEvent::Invalidated);
        if let Some((own_id, true)) = own_account_info(cx) {
            self.enqueue([own_id], cx);
        }
    }

    fn enable_persistence(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.persistence = Some(Persistence::spawn(path, cx));
        if let Some(owner) = own_user_id(cx) {
            self.load_persisted(owner, cx);
        }
    }

    fn load_persisted(&mut self, owner: UserId, cx: &mut Context<Self>) {
        let loading = self.persist_load.as_ref().map(|(loading, _)| *loading);
        if self.persistence.is_none() || self.persist_owner == Some(owner) || loading == Some(owner)
        {
            return;
        }
        if self.persist_owner.take().is_some() {
            self.persist_debounce = None;
            self.cache.clear();
            self.restart_fetches(cx);
            cx.notify();
        }
        let (reply, loaded) = oneshot::channel();
        if let Some(persistence) = &self.persistence {
            persistence.send(PersistOp::Read(reply));
        }
        let generation = self.reset_generation;
        let task = cx.spawn(async move |this, cx| {
            let persisted = loaded.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                if this.reset_generation != generation {
                    return;
                }
                this.persist_load = None;
                this.persist_owner = Some(owner);
                let fetched_while_loading = this.cache.iter().any(|(user_id, _)| *user_id != owner);
                let foreign_file = persisted
                    .as_ref()
                    .is_some_and(|persisted| persisted.owner != owner.get());
                if let Some(persisted) =
                    persisted.filter(|persisted| persisted.owner == owner.get())
                {
                    this.merge_persisted(owner, persisted.entries, cx);
                }
                if fetched_while_loading || foreign_file {
                    this.schedule_persist(cx);
                }
            });
        });
        self.persist_load = Some((owner, task));
    }

    fn merge_persisted(
        &mut self,
        owner: UserId,
        entries: Vec<(i64, i32, bool, bool, u64)>,
        cx: &mut Context<Self>,
    ) {
        let now_unix = unix_now();
        let mut loaded: Vec<(UserId, CachedDecoration)> = entries
            .into_iter()
            .filter(|&(user_id, ..)| user_id > 0 && user_id != owner.get())
            .map(|(user_id, frame, pro, show_pro_badge, fetched_unix)| {
                (
                    UserId(user_id),
                    CachedDecoration {
                        decoration: Decoration {
                            frame,
                            pro,
                            show_pro_badge,
                        },
                        fetched_unix,
                    },
                )
            })
            .filter(|(user_id, cached)| {
                cached.is_within_ttl(now_unix) && !self.cache.contains(user_id)
            })
            .collect();
        loaded.sort_unstable_by_key(|(_, cached)| cached.fetched_unix);
        let room = MAX_CACHED_DECORATIONS.saturating_sub(self.cache.len());
        let skipped = loaded.len().saturating_sub(room);
        let mut user_ids = Vec::with_capacity(loaded.len() - skipped);
        for (user_id, cached) in loaded.into_iter().skip(skipped) {
            self.cache.insert(user_id, cached, None);
            user_ids.push(user_id);
        }
        if !user_ids.is_empty() {
            cx.emit(DecorationEvent::Changed { user_ids });
            cx.notify();
        }
    }

    fn schedule_persist(&mut self, cx: &mut Context<Self>) {
        if self.persistence.is_none()
            || self.persist_owner.is_none()
            || self.persist_debounce.is_some()
        {
            return;
        }
        self.persist_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PERSIST_DEBOUNCE).await;
            let _ = this.update(cx, |this, _| {
                this.persist_debounce = None;
                this.write_snapshot();
            });
        }));
    }

    fn write_snapshot(&self) {
        let (Some(persistence), Some(owner)) = (self.persistence.as_ref(), self.persist_owner)
        else {
            return;
        };
        let now_unix = unix_now();
        let entries = self
            .cache
            .iter()
            .filter(|&(user_id, cached)| *user_id != owner && cached.is_within_ttl(now_unix))
            .map(|(user_id, cached)| {
                (
                    user_id.get(),
                    cached.decoration.frame,
                    cached.decoration.pro,
                    cached.decoration.show_pro_badge,
                    cached.fetched_unix,
                )
            })
            .collect();
        persistence.send(PersistOp::Write(PersistedDecorations {
            owner: owner.get(),
            entries,
        }));
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn persist_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mezon")
        .join("user_decorations.json")
}

fn apply_persist_op(path: &Path, op: PersistOp) {
    match op {
        PersistOp::Read(reply) => {
            let _ = reply.send(read_persisted(path));
        }
        PersistOp::Write(snapshot) => write_persisted(path, &snapshot),
        PersistOp::Delete => {
            if let Err(err) = std::fs::remove_file(path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("Failed to delete user decoration cache: {err}");
            }
        }
    }
}

fn read_persisted(path: &Path) -> Option<PersistedDecorations> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("Failed to read user decoration cache: {err}");
            }
            return None;
        }
    };
    serde_json::from_slice(&data)
        .inspect_err(|err| tracing::warn!("Failed to parse user decoration cache: {err}"))
        .ok()
}

fn write_persisted(path: &Path, snapshot: &PersistedDecorations) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let data = match serde_json::to_vec(snapshot) {
        Ok(data) => data,
        Err(err) => {
            tracing::warn!("Failed to serialize user decoration cache: {err}");
            return;
        }
    };
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = std::fs::write(&tmp, &data) {
        tracing::warn!("Failed to write user decoration cache: {err}");
        return;
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        tracing::warn!("Failed to commit user decoration cache: {err}");
        let _ = std::fs::remove_file(&tmp);
    }
}

fn own_account_info(cx: &App) -> Option<(UserId, bool)> {
    AccountStore::try_global(cx).and_then(|store| {
        store
            .read(cx)
            .account
            .as_ref()
            .filter(|account| account.user_id > 0)
            .map(|account| (UserId(account.user_id), account.pro_plan))
    })
}

fn own_user_id(cx: &App) -> Option<UserId> {
    own_account_info(cx).map(|(id, _)| id)
}

fn open_dm_peer(channel_id: Option<ChannelId>, cx: &App) -> Option<UserId> {
    let channel_id = channel_id?;
    DirectMessageStore::try_global(cx)?
        .read(cx)
        .find(channel_id)
        .filter(|channel| channel.kind == DirectKind::Dm)
        .and_then(|channel| channel.peer_user_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures::channel::oneshot;
    use gpui::{Subscription, TestAppContext};
    use mezon_proto::realtime;

    use crate::account::UserAccount;
    use crate::clan_members::{ClanMember, User};

    type ListReply = oneshot::Sender<anyhow::Result<api::UserDecorationList>>;
    type UpdateReply = oneshot::Sender<anyhow::Result<api::UserDecoration>>;

    #[derive(Default)]
    struct FakeServer {
        list_calls: Vec<(Vec<i64>, Option<i64>)>,
        list_replies: VecDeque<ListReply>,
        update_calls: Vec<(i32, Option<bool>)>,
        update_replies: VecDeque<UpdateReply>,
    }

    impl FakeServer {
        fn answer_list(&mut self, items: &[(i64, i32)]) {
            let items_with_pro: Vec<(i64, i32, bool)> = items
                .iter()
                .map(|&(user_id, frame)| (user_id, frame, false))
                .collect();
            self.answer_list_with_pro(&items_with_pro);
        }

        fn answer_list_with_pro(&mut self, items: &[(i64, i32, bool)]) {
            let items_full: Vec<(i64, i32, bool, Option<bool>)> = items
                .iter()
                .map(|&(user_id, frame, pro_plan)| (user_id, frame, pro_plan, Some(false)))
                .collect();
            self.answer_list_full(&items_full);
        }

        fn answer_list_full(&mut self, items: &[(i64, i32, bool, Option<bool>)]) {
            let reply = self
                .list_replies
                .pop_front()
                .expect("a list request is waiting");
            let decorations = items
                .iter()
                .map(
                    |&(user_id, frame, pro_plan, show_pro_badge)| api::UserDecoration {
                        user_id,
                        frame,
                        pro_plan,
                        show_pro_badge,
                    },
                )
                .collect();
            let _ = reply.send(Ok(api::UserDecorationList { decorations }));
        }

        fn fail_list(&mut self, code: u32) {
            let reply = self
                .list_replies
                .pop_front()
                .expect("a list request is waiting");
            let _ = reply.send(Err(mezon_client::ApiStatusError { code }.into()));
        }

        fn answer_update(&mut self, user_id: i64, frame: i32) {
            self.answer_update_full(user_id, frame, false, Some(false));
        }

        fn answer_update_full(
            &mut self,
            user_id: i64,
            frame: i32,
            pro_plan: bool,
            show_pro_badge: Option<bool>,
        ) {
            let reply = self
                .update_replies
                .pop_front()
                .expect("an update request is waiting");
            let _ = reply.send(Ok(api::UserDecoration {
                user_id,
                frame,
                pro_plan,
                show_pro_badge,
            }));
        }
    }

    struct Harness {
        store: Entity<DecorationStore>,
        api: Arc<AppApi>,
        server: Rc<RefCell<FakeServer>>,
        clock: Rc<Cell<Instant>>,
        events: Rc<RefCell<Vec<DecorationEvent>>>,
        notifies: Arc<AtomicUsize>,
        _subs: Vec<Subscription>,
    }

    impl Harness {
        fn new(cx: &mut TestAppContext) -> Self {
            Self::build(cx, |_| {})
        }

        fn build(cx: &mut TestAppContext, init_peers: impl FnOnce(&mut App)) -> Self {
            let server = Rc::new(RefCell::new(FakeServer::default()));
            let clock = Rc::new(Cell::new(Instant::now()));
            let events = Rc::new(RefCell::new(Vec::new()));
            let notifies = Arc::new(AtomicUsize::new(0));

            let (api, store, sub, obs) = cx.update(|cx| {
                let api = Arc::new(AppApi::new(
                    Arc::new(mezon_client::TransportClient::new(String::new())),
                    String::new(),
                ));
                RealtimeDispatch::init(api.clone(), cx);
                init_peers(cx);

                let list_server = server.clone();
                let list_request: ListRequest = Rc::new(move |user_ids, clan_id| {
                    let (tx, rx) = oneshot::channel();
                    let mut srv = list_server.borrow_mut();
                    srv.list_calls.push((user_ids, clan_id));
                    srv.list_replies.push_back(tx);
                    Box::pin(
                        async move { rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("dropped"))) },
                    )
                });
                let update_server = server.clone();
                let update_request: UpdateRequest = Rc::new(move |frame, show_pro_badge| {
                    let (tx, rx) = oneshot::channel();
                    let mut srv = update_server.borrow_mut();
                    srv.update_calls.push((frame, show_pro_badge));
                    srv.update_replies.push_back(tx);
                    Box::pin(
                        async move { rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("dropped"))) },
                    )
                });
                let now_clock = clock.clone();
                let clock_fn: Clock = Rc::new(move || now_clock.get());

                let store_api = api.clone();
                let store = cx.new(|cx| {
                    DecorationStore::new_with_requests(
                        store_api,
                        list_request,
                        update_request,
                        clock_fn,
                        cx,
                    )
                });
                cx.set_global(GlobalDecorationStore(store.clone()));

                let events_sink = events.clone();
                let sub = cx.subscribe(&store, move |_, event, _| {
                    events_sink.borrow_mut().push(event.clone());
                });
                let notify_sink = notifies.clone();
                let obs = cx.observe(&store, move |_, _| {
                    notify_sink.fetch_add(1, Ordering::SeqCst);
                });
                (api, store, sub, obs)
            });
            cx.run_until_parked();

            Self {
                store,
                api,
                server,
                clock,
                events,
                notifies,
                _subs: vec![sub, obs],
            }
        }

        fn advance_clock(&self, duration: Duration) {
            self.clock.set(self.clock.get() + duration);
        }

        fn take_events(&self) -> Vec<DecorationEvent> {
            std::mem::take(&mut *self.events.borrow_mut())
        }
    }

    #[gpui::test]
    fn ensure_batches_and_chunks_over_500_ids(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2)], cx);
            store.ensure([UserId(2), UserId(3), UserId(0), UserId(-5)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![1, 2, 3], None)]);
        h.server
            .borrow_mut()
            .answer_list(&[(1, 4), (2, 0), (3, -1)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(1)), Some(4));
            assert_eq!(store.frame(UserId(2)), Some(0));
            assert_eq!(store.frame(UserId(3)), Some(-1));
            assert_eq!(store.frame(UserId(0)), None);
        });

        let many: Vec<UserId> = (100..1300).map(UserId).collect();
        h.store.update(cx, |store, cx| store.ensure(many, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
        assert_eq!(h.server.borrow().list_calls[1].0.len(), 500);
        assert_eq!(h.server.borrow().list_calls[1].0[0], 100);
        assert_eq!(h.server.borrow().list_calls[1].0[499], 599);

        h.server.borrow_mut().answer_list(&[(100, 1)]);
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 3);
        assert_eq!(h.server.borrow().list_calls[2].0.len(), 500);
        assert_eq!(h.server.borrow().list_calls[2].0[0], 600);
        assert_eq!(h.server.borrow().list_calls[2].0[499], 1099);

        h.server.borrow_mut().answer_list(&[(600, 2)]);
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 4);
        assert_eq!(h.server.borrow().list_calls[3].0.len(), 200);
        assert_eq!(h.server.borrow().list_calls[3].0[0], 1100);
        assert_eq!(h.server.borrow().list_calls[3].0[199], 1299);

        h.server.borrow_mut().answer_list(&[(1299, 8)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(100)), Some(1));
            assert_eq!(store.frame(UserId(600)), Some(2));
            assert_eq!(store.frame(UserId(1299)), Some(8));
            assert_eq!(store.frame(UserId(1298)), Some(0));
        });
    }

    #[gpui::test]
    fn ensure_dedupes_in_flight_and_fresh_ids(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![1, 2], None)]);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2), UserId(3)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        h.server.borrow_mut().answer_list(&[(1, 5), (2, 6)]);
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(vec![1, 2], None), (vec![3], None)]
        );

        h.server.borrow_mut().answer_list(&[(3, 7)]);
        cx.run_until_parked();

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2), UserId(3)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
    }

    #[gpui::test]
    fn ensure_error_clears_in_flight_and_respects_retry_cooldown(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(10), UserId(20)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        h.server
            .borrow_mut()
            .fail_list(mezon_client::ApiStatusError::NOT_FOUND);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert!(store.in_flight.is_empty());
            assert_eq!(store.frame(UserId(10)), None);
        });

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(10), UserId(20)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        h.advance_clock(ERROR_RETRY_COOLDOWN - Duration::from_secs(1));
        h.store.update(cx, |store, cx| {
            store.ensure([UserId(10)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        h.advance_clock(Duration::from_secs(1));
        h.store.update(cx, |store, cx| {
            store.ensure([UserId(10), UserId(20)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
        h.server.borrow_mut().answer_list(&[(10, 9), (20, -1)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(9));
            assert_eq!(store.frame(UserId(20)), Some(-1));
        });
    }

    #[gpui::test]
    fn ensure_stores_missing_ids_as_zero_and_reports_first_values(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2)], cx);
        });
        cx.run_until_parked();
        h.server.borrow_mut().answer_list(&[(1, 3)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(1)), Some(3));
            assert_eq!(store.frame(UserId(2)), Some(0));
        });
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(1), UserId(2)],
            }]
        );

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(2)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);
    }

    #[gpui::test]
    fn first_realtime_value_is_reported_even_when_zero(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 8,
                frame: 0,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(8)), Some(0));
        });
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(8)],
            }]
        );
    }

    #[gpui::test]
    fn duplicate_realtime_event_is_noop_with_no_notify_or_event(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(7)), Some(5));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert!(h.take_events().is_empty());

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 0,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(7)), Some(0));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 0,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 2);
        assert!(h.take_events().is_empty());
    }

    #[gpui::test]
    fn changed_event_lists_only_changed_ids(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, _| {
            store.cache.insert(
                UserId(1),
                CachedDecoration::fetched_now(Decoration {
                    frame: 5,
                    pro: false,
                    show_pro_badge: false,
                }),
                None,
            );
            store.cache.insert(
                UserId(2),
                CachedDecoration::fetched_now(Decoration {
                    frame: 3,
                    pro: false,
                    show_pro_badge: false,
                }),
                None,
            );
            store.cache.mark_all_stale();
        });
        h.notifies.store(0, Ordering::SeqCst);
        h.take_events();

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2), UserId(3), UserId(4)], cx);
        });
        cx.run_until_parked();
        h.server
            .borrow_mut()
            .answer_list(&[(1, 5), (2, 7), (4, -1)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(1)), Some(5));
            assert_eq!(store.frame(UserId(2)), Some(7));
            assert_eq!(store.frame(UserId(3)), Some(0));
            assert_eq!(store.frame(UserId(4)), Some(-1));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(2), UserId(3), UserId(4)],
            }]
        );
    }

    #[gpui::test]
    fn reset_generation_drops_late_response(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        let save_task = h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2)], cx);
            store.save(9, None, cx)
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);
        assert_eq!(h.server.borrow().update_calls, vec![(9, None)]);

        h.store.update(cx, |store, cx| store.reset(cx));
        h.notifies.store(0, Ordering::SeqCst);
        h.take_events();

        h.server.borrow_mut().answer_list(&[(1, 4), (2, 8)]);
        h.server.borrow_mut().answer_update(7, 9);
        cx.run_until_parked();
        let save_done = Rc::new(Cell::new(false));
        let save_done_flag = save_done.clone();
        let _save_check = cx.update(|cx| {
            cx.spawn(async move |_| {
                let _ = save_task.await;
                save_done_flag.set(true);
            })
        });
        cx.run_until_parked();
        assert!(save_done.get());

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(1)), None);
            assert_eq!(store.frame(UserId(2)), None);
            assert_eq!(store.frame(UserId(7)), None);
            assert_eq!(store.reset_generation, 1);
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 0);
        assert!(h.take_events().is_empty());
    }

    #[gpui::test]
    fn first_connect_keeps_entries_and_later_reconnect_and_lagged_mark_stale_and_refetch_own_id(
        cx: &mut TestAppContext,
    ) {
        let account_holder: Rc<RefCell<Option<Entity<AccountStore>>>> = Rc::new(RefCell::new(None));
        let holder = account_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            let store = AccountStore::init(api, cx);
            store.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id: 42,
                    username: "me".into(),
                    pro_plan: true,
                    ..Default::default()
                });
            });
            *holder.borrow_mut() = Some(store);
        });
        let _ = &account_holder;

        h.store.update(cx, |store, cx| {
            store.cache.insert(
                UserId(42),
                CachedDecoration::fetched_now(Decoration {
                    frame: 5,
                    pro: false,
                    show_pro_badge: true,
                }),
                Some(&UserId(42)),
            );
            store.cache.insert(
                UserId(99),
                CachedDecoration::fetched_now(Decoration {
                    frame: 7,
                    pro: false,
                    show_pro_badge: true,
                }),
                Some(&UserId(42)),
            );
            store.failed_at.insert(UserId(42), h.clock.get());
            let _ = cx;
        });
        h.take_events();

        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert!(store.is_user_fresh(&UserId(42), unix_now()));
            assert!(store.is_user_fresh(&UserId(99), unix_now()));
            assert!(store.failed_at.is_empty());
        });
        assert_eq!(h.take_events(), vec![DecorationEvent::Invalidated]);
        assert!(h.server.borrow().list_calls.is_empty());

        h.api.set_status(ConnectionStatus::Disconnected);
        cx.run_until_parked();
        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(42)), Some(5));
            assert_eq!(store.frame(UserId(99)), Some(7));
            assert!(!store.is_user_fresh(&UserId(42), unix_now()));
            assert!(!store.is_user_fresh(&UserId(99), unix_now()));
        });
        assert_eq!(h.take_events(), vec![DecorationEvent::Invalidated]);
        assert_eq!(h.server.borrow().list_calls, vec![(vec![42], None)]);

        h.server.borrow_mut().answer_list(&[(42, 11)]);
        cx.run_until_parked();
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(42)],
            }]
        );

        for _ in 0..1025 {
            h.api
                .publish_event(RealtimeEvent::Unhandled(realtime::envelope::Message::Ping(
                    realtime::Ping::default(),
                )));
        }
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert!(!store.is_user_fresh(&UserId(42), unix_now()));
        });
        assert_eq!(h.take_events(), vec![DecorationEvent::Invalidated]);
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(vec![42], None), (vec![42], None)]
        );
        h.server.borrow_mut().answer_list(&[(42, 12)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(42)), Some(12));
        });

        h.api.set_status(ConnectionStatus::Disconnected);
        cx.run_until_parked();
        h.store.update(cx, |store, cx| {
            store.reset(cx);
            store.cache.insert(
                UserId(99),
                CachedDecoration::fetched_now(Decoration {
                    frame: 7,
                    pro: false,
                    show_pro_badge: true,
                }),
                None,
            );
        });
        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert!(store.is_user_fresh(&UserId(99), unix_now()));
        });
    }

    #[gpui::test]
    fn clan_roster_load_boundary_ensures_only_pro_members(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = clan_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            let store = ClanMembersStore::init(api, cx);
            *holder.borrow_mut() = Some(store);
        });
        let clan_members = clan_holder.borrow().clone().unwrap();

        clan_members.update(cx, |store, cx| {
            let member = |id, pro_plan| ClanMember {
                user: User {
                    id: UserId(id),
                    username: format!("u{id}"),
                    pro_plan,
                    ..Default::default()
                },
                ..Default::default()
            };
            store.seed_members_for_test(
                crate::ids::ClanId(10),
                vec![member(10, true), member(11, false), member(12, true)],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: crate::ids::ClanId(10),
            });
        });
        cx.run_until_parked();

        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);
        h.server.borrow_mut().answer_list(&[(10, 4), (12, -1)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(4));
            assert_eq!(store.frame(UserId(11)), None);
            assert_eq!(store.frame(UserId(12)), Some(-1));
        });
    }

    #[gpui::test]
    fn group_and_account_load_boundaries_and_save(cx: &mut TestAppContext) {
        let account_holder: Rc<RefCell<Option<Entity<AccountStore>>>> = Rc::new(RefCell::new(None));
        let group_holder: Rc<RefCell<Option<Entity<GroupMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let a_holder = account_holder.clone();
        let g_holder = group_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *a_holder.borrow_mut() = Some(AccountStore::init(api.clone(), cx));
            *g_holder.borrow_mut() = Some(GroupMembersStore::init(api, cx));
        });
        let account_store = account_holder.borrow().clone().unwrap();
        let group_store = group_holder.borrow().clone().unwrap();

        account_store.update(cx, |store, cx| {
            store.account = Some(UserAccount {
                user_id: 50,
                pro_plan: false,
                ..Default::default()
            });
            cx.emit(AccountEvent::AccountLoaded);
        });
        cx.run_until_parked();
        assert!(h.server.borrow().list_calls.is_empty());

        account_store.update(cx, |store, cx| {
            store.account.as_mut().unwrap().pro_plan = true;
            cx.emit(AccountEvent::AccountLoaded);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![50], None)]);
        h.server.borrow_mut().answer_list(&[(50, 2)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(50)), Some(2));
        });

        group_store.update(cx, |store, cx| {
            let member = |id| GroupMember {
                user: User {
                    id: UserId(id),
                    username: format!("g{id}"),
                    ..Default::default()
                },
                online: false,
            };
            store.seed_members_for_test(crate::ids::ChannelId(77), vec![member(60), member(61)]);
            cx.emit(GroupMembersEvent::Changed {
                channel_id: crate::ids::ChannelId(77),
            });
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(vec![50], None), (vec![60, 61], None)]
        );
        h.server.borrow_mut().answer_list(&[(60, 8)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(60)), Some(8));
            assert_eq!(store.frame(UserId(61)), Some(0));
        });

        h.take_events();
        let save_task = h.store.update(cx, |store, cx| store.save(15, None, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().update_calls, vec![(15, None)]);
        h.server.borrow_mut().answer_update(50, 15);
        cx.run_until_parked();
        drop(save_task);
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(50)), Some(15));
        });
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(50)],
            }]
        );
    }

    fn test_clan_member(id: i64, pro_plan: bool) -> ClanMember {
        ClanMember {
            user: User {
                id: UserId(id),
                username: format!("u{id}"),
                pro_plan,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[gpui::test]
    fn clan_fetch_zeros_absent_pro_and_cached_but_skips_uncached_non_pro(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = clan_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *holder.borrow_mut() = Some(ClanMembersStore::init(api, cx));
        });
        let clan_members = clan_holder.borrow().clone().unwrap();

        h.store.update(cx, |store, _| {
            store.cache.insert(
                UserId(13),
                CachedDecoration::fetched_now(Decoration {
                    frame: 5,
                    pro: false,
                    show_pro_badge: true,
                }),
                None,
            );
            store.cache.mark_all_stale();
        });
        h.notifies.store(0, Ordering::SeqCst);
        h.take_events();

        clan_members.update(cx, |store, cx| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(11, false),
                    test_clan_member(12, true),
                    test_clan_member(13, false),
                ],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: ClanId(10),
            });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);

        h.server.borrow_mut().answer_list(&[(10, 4)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(4));
            assert_eq!(store.frame(UserId(11)), None);
            assert_eq!(store.frame(UserId(12)), Some(0));
            assert_eq!(store.frame(UserId(13)), Some(0));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(10), UserId(12), UserId(13)],
            }]
        );

        h.store.update(cx, |store, cx| {
            store.clan_cache.mark_all_stale();
            store.cache.mark_all_stale();
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
        h.server.borrow_mut().answer_list(&[(10, 4)]);
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert!(h.take_events().is_empty());
    }

    #[gpui::test]
    fn fresh_clan_ensures_only_missing_pro_ids(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = clan_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *holder.borrow_mut() = Some(ClanMembersStore::init(api, cx));
        });
        let clan_members = clan_holder.borrow().clone().unwrap();

        clan_members.update(cx, |store, cx| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(11, false),
                    test_clan_member(12, true),
                ],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: ClanId(10),
            });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);
        h.server.borrow_mut().answer_list(&[(10, 4)]);
        cx.run_until_parked();

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        clan_members.update(cx, |store, cx| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(11, false),
                    test_clan_member(12, true),
                    test_clan_member(13, false),
                ],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: ClanId(10),
            });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        clan_members.update(cx, |store, cx| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(11, false),
                    test_clan_member(12, true),
                    test_clan_member(13, false),
                    test_clan_member(14, true),
                ],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: ClanId(10),
            });
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(Vec::new(), Some(10)), (vec![14], None)]
        );
        h.server.borrow_mut().answer_list(&[(14, 8)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(14)), Some(8));
        });
    }

    #[gpui::test]
    fn in_flight_realtime_and_save_win_over_clan_answer(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let account_holder: Rc<RefCell<Option<Entity<AccountStore>>>> = Rc::new(RefCell::new(None));
        let c_holder = clan_holder.clone();
        let a_holder = account_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *c_holder.borrow_mut() = Some(ClanMembersStore::init(api.clone(), cx));
            let account = AccountStore::init(api, cx);
            account.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id: 14,
                    pro_plan: true,
                    ..Default::default()
                });
            });
            *a_holder.borrow_mut() = Some(account);
        });
        let clan_members = clan_holder.borrow().clone().unwrap();
        let _ = &account_holder;

        clan_members.update(cx, |store, _| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(12, true),
                    test_clan_member(14, true),
                ],
            );
        });

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 10,
                frame: 9,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 12,
                frame: 7,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        let save_task = h.store.update(cx, |store, cx| store.save(15, None, cx));
        cx.run_until_parked();
        h.server.borrow_mut().answer_update(14, 15);
        cx.run_until_parked();
        drop(save_task);

        h.server.borrow_mut().answer_list(&[(10, 4)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(9));
            assert_eq!(store.frame(UserId(12)), Some(7));
            assert_eq!(store.frame(UserId(14)), Some(15));
            assert!(store.user_mutation_seq.is_empty());
        });

        h.store.update(cx, |store, cx| {
            store.clan_cache.mark_all_stale();
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        h.server.borrow_mut().answer_list(&[(10, 6)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(6));
        });
    }

    #[gpui::test]
    fn clan_error_retry_pause_is_per_clan_and_dedupes_in_flight(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(20), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(Vec::new(), Some(10)), (Vec::new(), Some(20))]
        );

        h.server
            .borrow_mut()
            .fail_list(mezon_client::ApiStatusError::PERMISSION_DENIED);
        h.server.borrow_mut().answer_list(&[(200, 3)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert!(store.clan_tasks.is_empty());
            assert_eq!(store.frame(UserId(200)), Some(3));
        });

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(30), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![
                (Vec::new(), Some(10)),
                (Vec::new(), Some(20)),
                (Vec::new(), Some(30)),
            ]
        );
        h.server.borrow_mut().answer_list(&[]);
        cx.run_until_parked();

        h.advance_clock(ERROR_RETRY_COOLDOWN - Duration::from_secs(1));
        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 3);

        h.advance_clock(Duration::from_secs(1));
        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 4);
        assert_eq!(h.server.borrow().list_calls[3], (Vec::new(), Some(10)));
        h.server.borrow_mut().answer_list(&[(100, 5)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(100)), Some(5));
        });
    }

    #[gpui::test]
    fn reconnect_drops_in_flight_clan_answer_and_refetches(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![], Some(10))]);

        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();
        h.store.update(cx, |store, cx| {
            assert!(store.clan_tasks.is_empty());
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);

        h.server.borrow_mut().answer_list(&[(5, 9)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(5)), None);
        });

        h.server.borrow_mut().answer_list(&[(5, 3)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(5)), Some(3));
            assert!(store.clan_cache.is_fresh(&ClanId(10), crate::CACHE_TTL));
        });
    }

    #[gpui::test]
    fn reconnect_and_lagged_mark_fetched_clans_stale(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(20), cx);
        });
        cx.run_until_parked();
        h.server.borrow_mut().answer_list(&[(10, 4)]);
        h.server
            .borrow_mut()
            .fail_list(mezon_client::ApiStatusError::NOT_FOUND);
        cx.run_until_parked();

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(20), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);

        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert!(!store.clan_cache.is_fresh(&ClanId(10), crate::CACHE_TTL));
        });

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
            store.ensure_clan(ClanId(20), cx);
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![
                (Vec::new(), Some(10)),
                (Vec::new(), Some(20)),
                (Vec::new(), Some(10)),
                (Vec::new(), Some(20)),
            ]
        );
        h.server.borrow_mut().answer_list(&[(10, 7)]);
        h.server.borrow_mut().answer_list(&[]);
        cx.run_until_parked();

        for _ in 0..1025 {
            h.api
                .publish_event(RealtimeEvent::Unhandled(realtime::envelope::Message::Ping(
                    realtime::Ping::default(),
                )));
        }
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert!(!store.clan_cache.is_fresh(&ClanId(10), crate::CACHE_TTL));
        });
        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 5);
        assert_eq!(h.server.borrow().list_calls[4], (Vec::new(), Some(10)));
    }

    #[gpui::test]
    fn reset_drops_late_clan_answer(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = clan_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *holder.borrow_mut() = Some(ClanMembersStore::init(api, cx));
        });
        let clan_members = clan_holder.borrow().clone().unwrap();
        clan_members.update(cx, |store, _| {
            store.seed_members_for_test(
                ClanId(10),
                vec![test_clan_member(10, true), test_clan_member(12, true)],
            );
        });

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);

        h.store.update(cx, |store, cx| store.reset(cx));
        h.notifies.store(0, Ordering::SeqCst);
        h.take_events();

        h.server.borrow_mut().answer_list(&[(10, 4)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), None);
            assert_eq!(store.frame(UserId(12)), None);
            assert!(!store.clan_cache.is_fresh(&ClanId(10), crate::CACHE_TTL));
            assert_eq!(store.reset_generation, 1);
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 0);
        assert!(h.take_events().is_empty());

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
        h.server.borrow_mut().answer_list(&[(10, 8)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(8));
            assert_eq!(store.frame(UserId(12)), Some(0));
        });
    }

    fn harness_with_account(cx: &mut TestAppContext, user_id: i64) -> Harness {
        Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            let store = AccountStore::init(api, cx);
            store.update(cx, |store, _| {
                store.account = Some(UserAccount {
                    user_id,
                    username: "me".into(),
                    ..Default::default()
                });
            });
        })
    }

    fn temp_cache_path(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mezon-decoration-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("user_decorations.json")
    }

    #[gpui::test]
    fn persisted_entries_load_for_their_owner_for_seven_days_and_are_written_back(
        cx: &mut TestAppContext,
    ) {
        let path = temp_cache_path("load");
        let now = unix_now();
        let day = 24 * 60 * 60;
        write_persisted(
            &path,
            &PersistedDecorations {
                owner: 42,
                entries: vec![
                    (70, 3, true, false, now - 6 * day),
                    (71, 2, false, true, now - 8 * day),
                    (42, 9, true, true, now),
                ],
            },
        );
        let h = harness_with_account(cx, 42);
        h.store
            .update(cx, |store, cx| store.enable_persistence(path.clone(), cx));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(70)), Some(3));
            assert_eq!(store.pro(UserId(70)), Some(true));
            assert_eq!(store.show_pro_badge(UserId(70)), Some(false));
            assert_eq!(store.frame(UserId(71)), None);
            assert_eq!(store.frame(UserId(42)), None);
        });
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(70)],
            }]
        );

        h.store
            .update(cx, |store, cx| store.ensure([UserId(70), UserId(71)], cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![71], None)]);
        h.server.borrow_mut().answer_list(&[(71, 5)]);
        cx.run_until_parked();
        h.store.update(cx, |store, cx| {
            store.upsert_single(
                UserId(42),
                Decoration {
                    frame: 9,
                    pro: true,
                    show_pro_badge: true,
                },
                cx,
            );
        });
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        let mut saved = read_persisted(&path).expect("cache written");
        saved.entries.sort_unstable();
        assert_eq!(saved.owner, 42);
        assert_eq!(saved.entries.len(), 2);
        assert_eq!(saved.entries[0], (70, 3, true, false, now - 6 * day));
        assert_eq!(saved.entries[1].0, 71);
        assert_eq!(saved.entries[1].1, 5);
        assert!(!saved.entries[1].3);

        h.store.update(cx, |store, cx| {
            if let Some(cached) = store.cache.get_mut(&UserId(70)) {
                cached.fetched_unix = now - 8 * day;
            }
            store.ensure([UserId(70)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[1], (vec![70], None));
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[gpui::test]
    fn persisted_entries_of_another_owner_are_dropped_and_reset_deletes_the_file(
        cx: &mut TestAppContext,
    ) {
        let path = temp_cache_path("owner");
        write_persisted(
            &path,
            &PersistedDecorations {
                owner: 7,
                entries: vec![(70, 3, true, true, unix_now())],
            },
        );
        let h = harness_with_account(cx, 42);
        h.store
            .update(cx, |store, cx| store.enable_persistence(path.clone(), cx));
        cx.run_until_parked();
        h.store
            .read_with(cx, |store, _| assert_eq!(store.frame(UserId(70)), None));
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(
            read_persisted(&path),
            Some(PersistedDecorations {
                owner: 42,
                entries: Vec::new(),
            })
        );

        h.store.update(cx, |store, cx| {
            store.upsert_single(
                UserId(70),
                Decoration {
                    frame: 4,
                    pro: true,
                    show_pro_badge: true,
                },
                cx,
            );
            store.reset(cx);
        });
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        assert!(!path.exists());

        h.store.update(cx, |store, cx| {
            store.upsert_single(
                UserId(71),
                Decoration {
                    frame: 1,
                    pro: false,
                    show_pro_badge: true,
                },
                cx,
            );
        });
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        assert!(!path.exists());
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[gpui::test]
    fn a_launch_without_new_fetches_leaves_the_file_alone_and_cached_entries_win_the_merge(
        cx: &mut TestAppContext,
    ) {
        let path = temp_cache_path("idle");
        let now = unix_now();
        let file = PersistedDecorations {
            owner: 42,
            entries: vec![
                (70, 3, true, true, now),
                (71, 2, false, true, now - 8 * 24 * 60 * 60),
            ],
        };
        write_persisted(&path, &file);
        let h = harness_with_account(cx, 42);
        h.store
            .update(cx, |store, cx| store.enable_persistence(path.clone(), cx));
        cx.run_until_parked();
        cx.executor().advance_clock(PERSIST_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(read_persisted(&path), Some(file));

        h.store.update(cx, |store, cx| {
            store.cache.insert(
                UserId(72),
                CachedDecoration::fetched_now(Decoration {
                    frame: 1,
                    pro: false,
                    show_pro_badge: true,
                }),
                None,
            );
            store.merge_persisted(UserId(42), vec![(72, 6, true, false, now)], cx);
        });
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(72)), Some(1));
            assert_eq!(store.pro(UserId(72)), Some(false));
        });
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[gpui::test]
    fn entries_fetched_while_the_file_loads_are_written_with_the_loaded_ones(
        cx: &mut TestAppContext,
    ) {
        let path = temp_cache_path("during");
        let now = unix_now();
        write_persisted(
            &path,
            &PersistedDecorations {
                owner: 42,
                entries: vec![(70, 3, true, true, now)],
            },
        );
        let h = harness_with_account(cx, 42);
        h.store.update(cx, |store, cx| {
            store.enable_persistence(path.clone(), cx);
            store.upsert_single(
                UserId(73),
                Decoration {
                    frame: 2,
                    pro: true,
                    show_pro_badge: false,
                },
                cx,
            );
        });
        cx.run_until_parked();
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        let mut saved = read_persisted(&path).expect("cache written");
        saved.entries.sort_unstable();
        assert_eq!(
            saved
                .entries
                .iter()
                .map(|entry| entry.0)
                .collect::<Vec<_>>(),
            vec![70, 73]
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[gpui::test]
    fn another_account_loading_without_reset_drops_the_previous_accounts_entries(
        cx: &mut TestAppContext,
    ) {
        let path = temp_cache_path("switch");
        let owned_by_42 = PersistedDecorations {
            owner: 42,
            entries: vec![(70, 3, true, true, unix_now())],
        };
        write_persisted(&path, &owned_by_42);
        let h = harness_with_account(cx, 42);
        h.store
            .update(cx, |store, cx| store.enable_persistence(path.clone(), cx));
        cx.run_until_parked();
        h.store
            .read_with(cx, |store, _| assert_eq!(store.frame(UserId(70)), Some(3)));
        h.take_events();

        h.store.update(cx, |store, cx| {
            store.clan_cache.insert(ClanId(10), (), None);
            store.failed_at.insert(UserId(71), h.clock.get());
            store.load_persisted(UserId(43), cx);
        });
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(70)), None);
            assert!(!store.clan_cache.is_fresh(&ClanId(10), crate::CACHE_TTL));
            assert!(store.failed_at.is_empty());
        });
        assert_eq!(h.take_events(), vec![DecorationEvent::Invalidated]);
        cx.run_until_parked();
        cx.executor().advance_clock(PERSIST_DEBOUNCE);
        cx.run_until_parked();
        assert_eq!(
            read_persisted(&path),
            Some(PersistedDecorations {
                owner: 43,
                entries: Vec::new(),
            })
        );

        write_persisted(&path, &owned_by_42);
        h.store.update(cx, |store, cx| {
            store.load_persisted(UserId(42), cx);
            store.load_persisted(UserId(43), cx);
        });
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.persist_owner, Some(UserId(43)));
            assert_eq!(store.frame(UserId(70)), None);
        });
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[gpui::test]
    fn dm_list_changes_request_only_an_unresolved_open_dm_peer_once(cx: &mut TestAppContext) {
        type Stores = (Entity<DirectMessageStore>, Entity<MessagesStore>);
        let holders: Rc<RefCell<Option<Stores>>> = Rc::new(RefCell::new(None));
        let holder = holders.clone();
        let h = Harness::build(cx, move |cx| {
            let cfg = crate::config::AppConfig::dev_defaults();
            crate::config::AppConfig::init_global(Arc::new(cfg), cx);
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::clan::ClanList::init(api.clone(), cx);
            crate::channel::ChannelList::init(api.clone(), cx);
            let dms = DirectMessageStore::init(api.clone(), cx);
            *holder.borrow_mut() = Some((dms, MessagesStore::init(api, cx)));
        });
        let (dms, messages) = holders.borrow().clone().unwrap();

        dms.update(cx, |store, cx| {
            for (channel_id, mode, sender_id, ts) in [(901, 4, 70, 200), (902, 3, 72, 100)] {
                store.insert_from_message(
                    &api::ChannelMessage {
                        channel_id,
                        mode,
                        sender_id,
                        display_name: format!("u{sender_id}"),
                        create_time_seconds: ts,
                        ..Default::default()
                    },
                    false,
                    true,
                    cx,
                );
            }
            cx.emit(DirectEvent::Changed { channel_id: None });
            cx.emit(DirectEvent::Changed {
                channel_id: Some(ChannelId(901)),
            });
        });
        cx.run_until_parked();
        assert!(h.server.borrow().list_calls.is_empty());

        messages.update(cx, |store, cx| store.open_direct(ChannelId(901), 3, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![70], None)]);
        h.server.borrow_mut().answer_list_with_pro(&[(70, 3, true)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(70)), Some(3));
            assert_eq!(store.pro(UserId(70)), Some(true));
        });

        messages.update(cx, |store, cx| store.open_direct(ChannelId(902), 2, cx));
        cx.run_until_parked();
        messages.update(cx, |store, cx| store.open_direct(ChannelId(901), 3, cx));
        cx.run_until_parked();
        dms.update(cx, |_, cx| {
            cx.emit(DirectEvent::Changed { channel_id: None });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);

        messages.update(cx, |store, cx| store.open_direct(ChannelId(903), 3, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);
        dms.update(cx, |store, cx| {
            for (channel_id, sender_id) in [(903, 74), (904, 75)] {
                store.insert_from_message(
                    &api::ChannelMessage {
                        channel_id,
                        mode: 4,
                        sender_id,
                        display_name: format!("u{sender_id}"),
                        create_time_seconds: 300,
                        ..Default::default()
                    },
                    false,
                    true,
                    cx,
                );
            }
        });
        cx.run_until_parked();
        assert_eq!(
            h.server.borrow().list_calls,
            vec![(vec![70], None), (vec![74], None)]
        );
        h.server.borrow_mut().answer_list(&[(74, 2)]);
        cx.run_until_parked();
        dms.update(cx, |_, cx| {
            cx.emit(DirectEvent::Changed { channel_id: None });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 2);
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(74)), Some(2));
            assert_eq!(store.frame(UserId(75)), None);
        });

        let insert_dm = |dms: &Entity<DirectMessageStore>,
                         channel_id: i64,
                         mode: i32,
                         sender_id: i64,
                         cx: &mut TestAppContext| {
            dms.update(cx, |store, cx| {
                store.insert_from_message(
                    &api::ChannelMessage {
                        channel_id,
                        mode,
                        sender_id,
                        display_name: format!("u{sender_id}"),
                        create_time_seconds: 400,
                        ..Default::default()
                    },
                    false,
                    true,
                    cx,
                );
            });
            cx.run_until_parked();
        };

        messages.update(cx, |store, cx| store.open_direct(ChannelId(906), 3, cx));
        cx.run_until_parked();
        insert_dm(&dms, 906, 4, 76, cx);
        assert_eq!(h.server.borrow().list_calls.len(), 3);
        assert_eq!(h.server.borrow().list_calls[2], (vec![76], None));
        h.server
            .borrow_mut()
            .fail_list(mezon_client::ApiStatusError::NOT_FOUND);
        cx.run_until_parked();
        h.advance_clock(ERROR_RETRY_COOLDOWN + Duration::from_secs(1));
        dms.update(cx, |_, cx| {
            cx.emit(DirectEvent::Changed {
                channel_id: Some(ChannelId(901)),
            });
            cx.emit(DirectEvent::Changed { channel_id: None });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 3);

        h.store
            .update(cx, |store, _| store.cache.mark_stale(&UserId(70)));
        messages.update(cx, |store, cx| store.open_direct(ChannelId(907), 3, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 3);
        insert_dm(&dms, 907, 4, 70, cx);
        assert_eq!(h.server.borrow().list_calls[3], (vec![70], None));
        h.server.borrow_mut().answer_list_with_pro(&[(70, 3, true)]);
        cx.run_until_parked();

        messages.update(cx, |store, cx| store.open_direct(ChannelId(908), 3, cx));
        cx.run_until_parked();
        messages.update(cx, |store, cx| store.open_direct(ChannelId(901), 3, cx));
        cx.run_until_parked();
        insert_dm(&dms, 908, 4, 78, cx);
        messages.update(cx, |store, cx| store.open_direct(ChannelId(909), 2, cx));
        cx.run_until_parked();
        insert_dm(&dms, 909, 3, 79, cx);
        assert_eq!(h.server.borrow().list_calls.len(), 4);
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(78)), None);
            assert_eq!(store.frame(UserId(79)), None);
            assert_eq!(store.unresolved_open_dm, None);
        });
    }

    #[gpui::test]
    fn pro_parsed_from_user_ids_clan_update_and_event_payloads(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(1), UserId(2)], cx);
        });
        cx.run_until_parked();
        h.server.borrow_mut().answer_list_with_pro(&[(1, 4, true)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(1)), Some(4));
            assert_eq!(store.pro(UserId(1)), Some(true));
            assert_eq!(store.frame(UserId(2)), Some(0));
            assert_eq!(store.pro(UserId(2)), Some(false));
            assert_eq!(store.pro(UserId(0)), None);
            assert_eq!(store.pro(UserId(-1)), None);
            assert_eq!(store.pro(UserId(99)), None);
        });

        h.store.update(cx, |store, cx| {
            store.ensure_clan(ClanId(10), cx);
        });
        cx.run_until_parked();
        h.server
            .borrow_mut()
            .answer_list_with_pro(&[(10, 0, true), (11, 2, false)]);
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(0));
            assert_eq!(store.pro(UserId(10)), Some(true));
            assert_eq!(store.frame(UserId(11)), Some(2));
            assert_eq!(store.pro(UserId(11)), Some(false));
        });

        let save_task = h
            .store
            .update(cx, |store, cx| store.save(7, Some(false), cx));
        cx.run_until_parked();
        h.server
            .borrow_mut()
            .answer_update_full(50, 7, true, Some(false));
        cx.run_until_parked();
        drop(save_task);
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(50)), Some(7));
            assert_eq!(store.pro(UserId(50)), Some(true));
            assert_eq!(store.show_pro_badge(UserId(50)), Some(false));
        });

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 60,
                frame: 3,
                pro_plan: true,
                show_pro_badge: Some(false),
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(60)), Some(3));
            assert_eq!(store.pro(UserId(60)), Some(true));
            assert_eq!(store.show_pro_badge(UserId(60)), Some(false));
        });
    }

    #[gpui::test]
    fn pro_flip_with_same_frame_emits_changed_and_notifies(cx: &mut TestAppContext) {
        let h = Harness::new(cx);

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: false,
                show_pro_badge: None,
            },
        ));
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: true,
                show_pro_badge: Some(true),
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(7)), Some(5));
            assert_eq!(store.pro(UserId(7)), Some(true));
            assert_eq!(store.show_pro_badge(UserId(7)), Some(true));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: true,
                show_pro_badge: Some(true),
            },
        ));
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 2);
        assert!(h.take_events().is_empty());

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: true,
                show_pro_badge: Some(false),
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(7)), Some(5));
            assert_eq!(store.pro(UserId(7)), Some(true));
            assert_eq!(store.show_pro_badge(UserId(7)), Some(false));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 3);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 5,
                pro_plan: false,
                show_pro_badge: Some(false),
            },
        ));
        cx.run_until_parked();
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(7)), Some(5));
            assert_eq!(store.pro(UserId(7)), Some(false));
            assert_eq!(store.show_pro_badge(UserId(7)), Some(false));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 4);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(7)],
            }]
        );
    }

    #[gpui::test]
    fn absent_clan_candidate_sets_frame_zero_and_pro_false(cx: &mut TestAppContext) {
        let clan_holder: Rc<RefCell<Option<Entity<ClanMembersStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = clan_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            *holder.borrow_mut() = Some(ClanMembersStore::init(api, cx));
        });
        let clan_members = clan_holder.borrow().clone().unwrap();

        h.store.update(cx, |store, _| {
            store.cache.insert(
                UserId(13),
                CachedDecoration::fetched_now(Decoration {
                    frame: 4,
                    pro: true,
                    show_pro_badge: true,
                }),
                None,
            );
            store.cache.mark_all_stale();
        });
        h.notifies.store(0, Ordering::SeqCst);
        h.take_events();

        clan_members.update(cx, |store, cx| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(10, true),
                    test_clan_member(11, false),
                    test_clan_member(12, true),
                    test_clan_member(13, false),
                ],
            );
            cx.emit(ClanMembersEvent::Changed {
                clan_id: ClanId(10),
            });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(Vec::new(), Some(10))]);

        h.server.borrow_mut().answer_list_with_pro(&[(10, 0, true)]);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(10)), Some(0));
            assert_eq!(store.pro(UserId(10)), Some(true));
            assert_eq!(store.frame(UserId(11)), None);
            assert_eq!(store.pro(UserId(11)), None);
            assert_eq!(store.frame(UserId(12)), Some(0));
            assert_eq!(store.pro(UserId(12)), Some(false));
            assert_eq!(store.frame(UserId(13)), Some(0));
            assert_eq!(store.pro(UserId(13)), Some(false));
        });
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert_eq!(
            h.take_events(),
            vec![DecorationEvent::Changed {
                user_ids: vec![UserId(10), UserId(12), UserId(13)],
            }]
        );
    }

    #[gpui::test]
    fn message_pages_and_new_messages_never_ask_for_their_senders(cx: &mut TestAppContext) {
        let messages_holder: Rc<RefCell<Option<Entity<MessagesStore>>>> =
            Rc::new(RefCell::new(None));
        let holder = messages_holder.clone();
        let h = Harness::build(cx, move |cx| {
            let cfg = crate::config::AppConfig::dev_defaults();
            crate::config::AppConfig::init_global(Arc::new(cfg), cx);
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::clan::ClanList::init(api.clone(), cx);
            crate::channel::ChannelList::init(api.clone(), cx);
            *holder.borrow_mut() = Some(MessagesStore::init(api, cx));
        });
        let messages = messages_holder.borrow().clone().unwrap();

        let make_api_msg = |message_id: i64, sender_id: i64| mezon_client::transport::ApiMessage {
            message_id,
            content: "hi".to_string(),
            content_tokens: mezon_client::transport::ApiMessageContent::default(),
            content_raw: String::new(),
            code: 0,
            sender_id,
            sender_name: format!("u{sender_id}"),
            sender_username: String::new(),
            avatar: "a.png".to_string(),
            create_time: 1_700_000_000,
            update_time: 0,
            hide_editted: false,
            attachments: Vec::new(),
            references: Vec::new(),
            reactions: Vec::new(),
            entity_mentions: Vec::new(),
            topic_id: 0,
        };
        messages.update(cx, |store, cx| {
            store.append_topic_message(500, make_api_msg(1001, 20), false, Vec::new(), false, cx);
            store.append_topic_message(500, make_api_msg(1002, 30), false, Vec::new(), false, cx);
            store.open_direct(ChannelId(500), 3, cx);
        });
        cx.run_until_parked();
        h.api
            .publish_event(RealtimeEvent::ChannelMessage(api::ChannelMessage {
                channel_id: 500,
                mode: 4,
                message_id: 1003,
                sender_id: 40,
                display_name: "u40".to_string(),
                avatar: "a.png".to_string(),
                create_time_seconds: 1_700_000_010,
                ..Default::default()
            }));
        cx.run_until_parked();
        assert!(h.server.borrow().list_calls.is_empty());
    }

    #[gpui::test]
    fn by_user_id_skips_people_a_loaded_roster_knows_are_not_pro_and_the_own_account_unless_pro(
        cx: &mut TestAppContext,
    ) {
        type Stores = (
            Entity<AccountStore>,
            Entity<ClanMembersStore>,
            Entity<GroupMembersStore>,
            Entity<DirectMessageStore>,
            Entity<MessagesStore>,
        );
        let holders: Rc<RefCell<Option<Stores>>> = Rc::new(RefCell::new(None));
        let holder = holders.clone();
        let h = Harness::build(cx, move |cx| {
            let cfg = crate::config::AppConfig::dev_defaults();
            crate::config::AppConfig::init_global(Arc::new(cfg), cx);
            let api = Arc::new(AppApi::new(
                Arc::new(mezon_client::TransportClient::new(String::new())),
                String::new(),
            ));
            crate::clan::ClanList::init(api.clone(), cx);
            crate::channel::ChannelList::init(api.clone(), cx);
            *holder.borrow_mut() = Some((
                AccountStore::init(api.clone(), cx),
                ClanMembersStore::init(api.clone(), cx),
                GroupMembersStore::init(api.clone(), cx),
                DirectMessageStore::init(api.clone(), cx),
                MessagesStore::init(api, cx),
            ));
        });
        let (account, clan_members, groups, dms, messages) = holders.borrow().clone().unwrap();

        account.update(cx, |store, _| {
            store.account = Some(UserAccount {
                user_id: 50,
                pro_plan: false,
                ..Default::default()
            });
        });
        clan_members.update(cx, |store, _| {
            store.seed_members_for_test(
                ClanId(10),
                vec![
                    test_clan_member(50, false),
                    test_clan_member(70, false),
                    test_clan_member(71, true),
                ],
            );
        });

        groups.update(cx, |store, cx| {
            let member = |id| GroupMember {
                user: User {
                    id: UserId(id),
                    username: format!("g{id}"),
                    ..Default::default()
                },
                online: false,
            };
            store.seed_members_for_test(
                ChannelId(77),
                vec![member(50), member(70), member(71), member(72)],
            );
            cx.emit(GroupMembersEvent::Changed {
                channel_id: ChannelId(77),
            });
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls, vec![(vec![71, 72], None)]);
        h.server.borrow_mut().answer_list(&[]);
        cx.run_until_parked();

        dms.update(cx, |store, cx| {
            for (channel_id, sender_id) in [(901, 70), (903, 73)] {
                store.insert_from_message(
                    &api::ChannelMessage {
                        channel_id,
                        mode: 4,
                        sender_id,
                        display_name: format!("u{sender_id}"),
                        create_time_seconds: 200,
                        ..Default::default()
                    },
                    false,
                    true,
                    cx,
                );
            }
        });
        cx.run_until_parked();
        messages.update(cx, |store, cx| store.open_direct(ChannelId(901), 3, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);
        messages.update(cx, |store, cx| store.open_direct(ChannelId(903), 3, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[1], (vec![73], None));
        h.server.borrow_mut().answer_list(&[]);
        cx.run_until_parked();

        h.store.update(cx, |store, cx| {
            store.ensure([UserId(71), UserId(74), UserId(50)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[2], (vec![74], None));
        h.server.borrow_mut().answer_list(&[]);
        cx.run_until_parked();

        account.update(cx, |store, _| {
            store.account.as_mut().unwrap().pro_plan = true;
        });
        h.store
            .update(cx, |store, cx| store.ensure([UserId(50)], cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[3], (vec![50], None));
        h.server.borrow_mut().answer_list(&[(50, 6)]);
        cx.run_until_parked();

        account.update(cx, |store, _| {
            store.account.as_mut().unwrap().pro_plan = false;
        });
        h.store.update(cx, |store, cx| {
            store.cache.mark_stale(&UserId(50));
            store.ensure([UserId(50)], cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 4);
        h.store.update(cx, |store, cx| store.ensure_own(cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[4], (vec![50], None));
        h.server.borrow_mut().answer_list(&[(50, 6)]);
        cx.run_until_parked();

        h.store.update(cx, |store, cx| {
            store.cache.mark_stale(&UserId(50));
            store.restart_fetches(cx);
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 5);
        account.update(cx, |store, _| {
            store.account.as_mut().unwrap().pro_plan = true;
        });
        h.store.update(cx, |store, cx| store.restart_fetches(cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls[5], (vec![50], None));
    }

    #[gpui::test]
    fn save_reports_not_found_when_server_omits_requested_show_pro_badge(cx: &mut TestAppContext) {
        let h = Harness::new(cx);
        let save_task = h
            .store
            .update(cx, |store, cx| store.save(7, Some(false), cx));
        cx.run_until_parked();
        h.server.borrow_mut().answer_update_full(50, 7, true, None);
        let result = Rc::new(RefCell::new(None));
        let slot = result.clone();
        let _waiter = cx.update(|cx| {
            cx.spawn(async move |_| {
                *slot.borrow_mut() = Some(save_task.await);
            })
        });
        cx.run_until_parked();
        let err = result
            .borrow_mut()
            .take()
            .expect("save finished")
            .unwrap_err();
        let status = mezon_client::api_status_from_error(&err).expect("api status");
        assert_eq!(status.code, mezon_client::ApiStatusError::NOT_FOUND);
        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(50)), Some(7));
            assert_eq!(store.show_pro_badge(UserId(50)), Some(false));
        });
    }
}
