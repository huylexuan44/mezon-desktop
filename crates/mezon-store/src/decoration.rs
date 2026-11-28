use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::LocalBoxFuture;
use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, Subscription, Task};
use mezon_client::{AppApi, ConnectionStatus, RealtimeEvent};
use mezon_proto::api;

use crate::KeyedCache;
use crate::account::{AccountEvent, AccountStore};
use crate::clan_members::{ClanMembersEvent, ClanMembersStore};
use crate::group_members::{GroupMember, GroupMembersEvent, GroupMembersStore};
use crate::ids::{ClanId, UserId};
use crate::realtime::{RealtimeDispatch, RealtimeKind};

const MAX_CACHED_DECORATIONS: usize = 4096;
const MAX_LIST_BATCH_SIZE: usize = 500;
const ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(15);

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
    Rc<dyn Fn(i32) -> LocalBoxFuture<'static, anyhow::Result<api::UserDecoration>>>;
type Clock = Rc<dyn Fn() -> Instant>;

pub struct DecorationStore {
    cache: KeyedCache<UserId, i32>,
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
        let update_request: UpdateRequest = Rc::new(move |frame| {
            let api = update_api.clone();
            Box::pin(async move { api.update_user_decoration(frame).await })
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
                        .update(cx, |this, cx| this.handle_invalidated(cx))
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
        if let Some(account_store) = AccountStore::try_global(cx) {
            subscriptions.push(cx.subscribe(&account_store, |this, store, event, cx| {
                if !matches!(event, AccountEvent::AccountLoaded) {
                    return;
                }
                let own_pro_id = store
                    .read(cx)
                    .account
                    .as_ref()
                    .filter(|account| account.pro_plan && account.user_id > 0)
                    .map(|account| UserId(account.user_id));
                if let Some(user_id) = own_pro_id {
                    this.ensure([user_id], cx);
                }
            }));
        }
        subscriptions
    }

    pub fn frame(&self, user_id: UserId) -> Option<i32> {
        if user_id.get() <= 0 {
            return None;
        }
        self.cache.get(&user_id).copied()
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.reset_generation = self.reset_generation.wrapping_add(1);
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
        let now = (self.now)();
        for id in ids {
            if id.get() <= 0
                || self.cache.is_fresh(&id, crate::CACHE_TTL)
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

    pub fn save(&mut self, frame: i32, cx: &mut Context<Self>) -> Task<anyhow::Result<()>> {
        let update_request = self.update_request.clone();
        let generation = self.reset_generation;
        cx.spawn(async move |this, cx| {
            let saved = update_request(frame).await?;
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
                this.upsert_single(user_id, saved.frame, cx);
            })?;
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
        let mut chunk = Vec::new();
        while chunk.len() < MAX_LIST_BATCH_SIZE {
            let Some(id) = self.pending.pop_front() else {
                break;
            };
            self.pending_set.remove(&id);
            if id.get() <= 0
                || self.cache.is_fresh(&id, crate::CACHE_TTL)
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
                let returned: HashMap<UserId, i32> = list
                    .decorations
                    .into_iter()
                    .filter(|item| item.user_id > 0)
                    .map(|item| (UserId(item.user_id), item.frame))
                    .collect();
                let own_id = own_user_id(cx);
                let mut changed_ids = Vec::new();
                for &id in chunk {
                    let frame = returned.get(&id).copied().unwrap_or(0);
                    if self.upsert_frame(id, frame, own_id.as_ref()) {
                        changed_ids.push(id);
                    }
                }
                if !changed_ids.is_empty() {
                    cx.emit(DecorationEvent::Changed {
                        user_ids: changed_ids,
                    });
                    cx.notify();
                }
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
        let missing_pro_ids: Vec<UserId> = ClanMembersStore::try_global(cx)
            .map(|store| {
                store
                    .read(cx)
                    .members(clan_id)
                    .into_iter()
                    .filter_map(|member| {
                        let id = member.id();
                        let is_pro = member.user.pro_plan || own_pro_id == Some(id);
                        (is_pro && !self.cache.is_fresh(&id, crate::CACHE_TTL)).then_some(id)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !missing_pro_ids.is_empty() {
            self.ensure(missing_pro_ids, cx);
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
                    if self.upsert_frame(id, item.frame, own_id.as_ref()) {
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
                    if self.upsert_frame(id, 0, own_id.as_ref()) {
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

    fn upsert_frame(&mut self, user_id: UserId, frame: i32, own_id: Option<&UserId>) -> bool {
        let prev = self.cache.get(&user_id).copied();
        self.failed_at.remove(&user_id);
        if prev == Some(frame) {
            self.cache.mark_fetched(&user_id);
            return false;
        }
        self.cache.insert(user_id, frame, own_id);
        true
    }

    fn upsert_single(&mut self, user_id: UserId, frame: i32, cx: &mut Context<Self>) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        if !self.clan_tasks.is_empty() {
            self.user_mutation_seq.insert(user_id, self.mutation_seq);
        }
        let own_id = own_user_id(cx);
        if self.upsert_frame(user_id, frame, own_id.as_ref()) {
            cx.emit(DecorationEvent::Changed {
                user_ids: vec![user_id],
            });
            cx.notify();
        }
    }

    fn handle_event(&mut self, event: &RealtimeEvent, cx: &mut Context<Self>) {
        let RealtimeEvent::UserDecorationUpdated(e) = event else {
            return;
        };
        if e.user_id <= 0 {
            return;
        }
        self.upsert_single(UserId(e.user_id), e.frame, cx);
    }

    fn handle_invalidated(&mut self, cx: &mut Context<Self>) {
        self.cache.mark_all_stale();
        self.failed_at.clear();
        self.clan_cache.mark_all_stale();
        self.clan_failed_at.clear();
        self.clan_tasks.clear();
        cx.emit(DecorationEvent::Invalidated);
        if let Some((own_id, pro_plan)) = own_account_info(cx)
            && (pro_plan || self.cache.contains(&own_id))
        {
            self.ensure([own_id], cx);
        }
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
        update_calls: Vec<i32>,
        update_replies: VecDeque<UpdateReply>,
    }

    impl FakeServer {
        fn answer_list(&mut self, items: &[(i64, i32)]) {
            let reply = self
                .list_replies
                .pop_front()
                .expect("a list request is waiting");
            let decorations = items
                .iter()
                .map(|&(user_id, frame)| api::UserDecoration { user_id, frame })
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
            let reply = self
                .update_replies
                .pop_front()
                .expect("an update request is waiting");
            let _ = reply.send(Ok(api::UserDecoration { user_id, frame }));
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
                let update_request: UpdateRequest = Rc::new(move |frame| {
                    let (tx, rx) = oneshot::channel();
                    let mut srv = update_server.borrow_mut();
                    srv.update_calls.push(frame);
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
            },
        ));
        cx.run_until_parked();
        assert_eq!(h.notifies.load(Ordering::SeqCst), 1);
        assert!(h.take_events().is_empty());

        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 7,
                frame: 0,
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
            store.cache.insert(UserId(1), 5, None);
            store.cache.insert(UserId(2), 3, None);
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
            store.save(9, cx)
        });
        cx.run_until_parked();
        assert_eq!(h.server.borrow().list_calls.len(), 1);
        assert_eq!(h.server.borrow().update_calls, vec![9]);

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
    fn reconnect_and_lagged_mark_stale_emit_invalidated_and_refetch_own_id(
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
            store.cache.insert(UserId(42), 5, Some(&UserId(42)));
            store.cache.insert(UserId(99), 7, Some(&UserId(42)));
            store.failed_at.insert(UserId(42), h.clock.get());
            let _ = cx;
        });
        h.take_events();

        h.api.set_status(ConnectionStatus::Connected);
        cx.run_until_parked();

        h.store.read_with(cx, |store, _| {
            assert_eq!(store.frame(UserId(42)), Some(5));
            assert_eq!(store.frame(UserId(99)), Some(7));
            assert!(!store.cache.is_fresh(&UserId(42), crate::CACHE_TTL));
            assert!(!store.cache.is_fresh(&UserId(99), crate::CACHE_TTL));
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
            assert!(!store.cache.is_fresh(&UserId(42), crate::CACHE_TTL));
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
        let save_task = h.store.update(cx, |store, cx| store.save(15, cx));
        cx.run_until_parked();
        assert_eq!(h.server.borrow().update_calls, vec![15]);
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
            store.cache.insert(UserId(13), 5, None);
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
            },
        ));
        h.api.publish_event(RealtimeEvent::UserDecorationUpdated(
            realtime::UserDecorationUpdatedEvent {
                user_id: 12,
                frame: 7,
            },
        ));
        let save_task = h.store.update(cx, |store, cx| store.save(15, cx));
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
}
