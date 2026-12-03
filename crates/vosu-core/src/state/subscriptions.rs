//! Pure subscription plans. The host validates session visibility before replacement.
use std::collections::HashMap;
use std::sync::Arc;

use vosu_plugin_api::StateEntry;

use super::fast_hash::{FastBuildHasher, hash_str, process_seed};
use super::projector::project_value_at;
use super::{
    Audience, CommitOutcome, DemandSnapshot, InternalGrant, LaneBits, Pointer, SchemaRegistry,
    SessionKey, SessionState, StateValue,
};

pub const MAX_SELECTORS: usize = 256;
pub const MAX_SUBSCRIPTIONS_PER_SUBSCRIBER: usize = 256;
/// Bounds both accumulated demand and the total registry, including surface readers.
pub const MAX_SUBSCRIPTIONS: usize = 1024;
pub const MAX_NAMESPACE_BYTES: usize = 128;

/// Keeps the complete flat DEMAND_CHANGED snapshot below the 1 MiB cap,
/// even at the maximum namespace/pointer lengths.
pub const MAX_DEMAND_SELECTORS: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SubscriberId {
    Plugin(u64),
    Surface(u64),
    Api(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubscribeError {
    #[error("at most 256 selectors are allowed")]
    TooManySelectors,
    #[error("subscription registry capacity reached")]
    TooManySubscriptions,
    #[error("invalid or reserved namespace")]
    InvalidNamespace,
    #[error("duplicate or overlapping selectors")]
    Overlap,
}

struct Subscription {
    seq: u64,
    who: SubscriberId,
    selectors: Vec<(Arc<str>, Pointer)>,
    wire_selectors: Vec<(Arc<str>, Arc<str>)>,
    grant: InternalGrant,
    lanes: LaneBits,
    /// Per-selector lanes, parallel to `selectors`, so a namespace-limited
    /// demand needs no schema lookups on the commit path.
    selector_lanes: Vec<LaneBits>,
}

#[derive(Clone, Copy)]
struct ListenerRef {
    sub_idx: u16,
    sel_idx: u16,
}

impl ListenerRef {
    #[inline]
    fn packed(self) -> u32 {
        (u32::from(self.sub_idx) << 16) | u32::from(self.sel_idx)
    }
}

#[derive(Default)]
enum TrieChildren {
    #[default]
    Empty,
    Small(Vec<(Box<str>, usize)>),
    Map {
        seed: u64,
        entries: Vec<(Box<str>, usize)>,
        /// Power-of-2 open-addressed hash table storing `entry_idx + 1` (0 = empty).
        table: Box<[u32]>,
    },
}

const TRIE_SMALL_LIMIT: usize = 8;

impl TrieChildren {
    #[inline]
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn get(&self, key: &str) -> Option<usize> {
        match self {
            Self::Empty => None,
            Self::Small(entries) => entries
                .iter()
                .find(|(k, _)| k.as_ref() == key)
                .map(|(_, child)| *child),
            Self::Map {
                seed,
                entries,
                table,
            } => {
                let mask = table.len() - 1;
                let mut slot = (hash_str(*seed, key) as usize) & mask;
                loop {
                    let raw = table[slot];
                    if raw == 0 {
                        return None;
                    }
                    let (k, child) = &entries[raw as usize - 1];
                    if k.as_ref() == key {
                        return Some(*child);
                    }
                    slot = (slot + 1) & mask;
                }
            }
        }
    }

    fn insert(&mut self, key: &str, child: usize) {
        match self {
            Self::Empty => {
                *self = Self::Small(vec![(Box::from(key), child)]);
            }
            Self::Small(entries) => {
                entries.push((Box::from(key), child));
                if entries.len() > TRIE_SMALL_LIMIT {
                    let moved = std::mem::take(entries);
                    let seed = process_seed();
                    let table = Self::build_table(seed, &moved);
                    *self = Self::Map {
                        seed,
                        entries: moved,
                        table,
                    };
                }
            }
            Self::Map {
                seed,
                entries,
                table,
            } => {
                let idx = entries.len();
                entries.push((Box::from(key), child));
                if entries.len() * 2 > table.len() {
                    *table = Self::build_table(*seed, entries);
                } else {
                    Self::insert_slot(*seed, table, key, idx);
                }
            }
        }
    }

    fn build_table(seed: u64, entries: &[(Box<str>, usize)]) -> Box<[u32]> {
        let cap = (entries.len() * 2).next_power_of_two().max(16);
        let mut table = vec![0u32; cap].into_boxed_slice();
        for (idx, (k, _)) in entries.iter().enumerate() {
            Self::insert_slot(seed, &mut table, k, idx);
        }
        table
    }

    #[inline]
    fn insert_slot(seed: u64, table: &mut [u32], key: &str, idx: usize) {
        let mask = table.len() - 1;
        let mut slot = (hash_str(seed, key) as usize) & mask;
        while table[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        table[slot] = (idx as u32) + 1;
    }

    fn push_all_children(&self, stack: &mut Vec<usize>) {
        match self {
            Self::Empty => {}
            Self::Small(entries) | Self::Map { entries, .. } => {
                for (_, child) in entries {
                    stack.push(*child);
                }
            }
        }
    }
}

#[derive(Default)]
struct TrieNode {
    listeners: Vec<ListenerRef>,
    children: TrieChildren,
}

#[derive(Default)]
// At most MAX_DEMAND_SELECTORS distinct namespace/pointer pairs per session,
// with at most 32 tokens per pointer. Prefix sharing can only reduce node count.
struct DispatchIndex {
    namespaces: Vec<(Arc<str>, usize)>,
    nodes: Vec<TrieNode>,
}

impl DispatchIndex {
    fn rebuild(&mut self, non_api: &[Subscription]) {
        const { assert!(MAX_SUBSCRIPTIONS <= u16::MAX as usize + 1) };
        const { assert!(MAX_SELECTORS <= u16::MAX as usize + 1) };
        self.namespaces.clear();
        self.nodes.clear();
        for (sub_idx, sub) in non_api.iter().enumerate() {
            let sub_idx = u16::try_from(sub_idx).expect("MAX_SUBSCRIPTIONS fits u16");
            for (sel_idx, (ns, pointer)) in sub.selectors.iter().enumerate() {
                let sel_idx = u16::try_from(sel_idx).expect("MAX_SELECTORS fits u16");
                let mut node_idx =
                    if let Some((_, root)) = self.namespaces.iter().find(|(name, _)| name == ns) {
                        *root
                    } else {
                        let root = self.nodes.len();
                        self.nodes.push(TrieNode::default());
                        self.namespaces.push((Arc::clone(ns), root));
                        root
                    };
                for token in pointer.tokens() {
                    let next = if let Some(child) = self.nodes[node_idx].children.get(token) {
                        child
                    } else {
                        let child = self.nodes.len();
                        self.nodes.push(TrieNode::default());
                        self.nodes[node_idx].children.insert(token, child);
                        child
                    };
                    node_idx = next;
                }
                self.nodes[node_idx]
                    .listeners
                    .push(ListenerRef { sub_idx, sel_idx });
            }
        }
    }

    #[inline]
    fn root_for(&self, ns: &str) -> Option<usize> {
        self.namespaces
            .iter()
            .find(|(name, _)| name.as_ref() == ns)
            .map(|(_, root)| *root)
    }
}

#[derive(Default)]
struct SessionSubs {
    non_api: Vec<Subscription>,
    api: Vec<Subscription>,
    dispatch: DispatchIndex,
}

impl SessionSubs {
    fn iter_all(&self) -> impl Iterator<Item = &Subscription> {
        self.non_api.iter().chain(&self.api)
    }

    fn is_empty(&self) -> bool {
        self.non_api.is_empty() && self.api.is_empty()
    }
}

#[derive(Default)]
pub struct SubscriptionRegistry {
    sessions: HashMap<SessionKey, SessionSubs, FastBuildHasher>,
    subscriber_counts: HashMap<SubscriberId, usize, FastBuildHasher>,
    total_subscriptions: usize,
    next_seq: u64,
}

impl SubscriptionRegistry {
    pub fn replace(
        &mut self,
        reg: &SchemaRegistry,
        who: SubscriberId,
        session: SessionKey,
        selectors: Vec<(Arc<str>, Pointer)>,
        grant: InternalGrant,
    ) -> Result<(), SubscribeError> {
        let is_api = matches!(who, SubscriberId::Api(_));
        let limit = if is_api {
            MAX_DEMAND_SELECTORS
        } else {
            MAX_SELECTORS
        };
        if selectors.len() > limit {
            return Err(SubscribeError::TooManySelectors);
        }
        for (i, (ns, p)) in selectors.iter().enumerate() {
            if ns.is_empty()
                || ns.len() > MAX_NAMESPACE_BYTES
                || ns.as_ref() == super::SESSIONS_NAMESPACE
                || !ns
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            {
                return Err(SubscribeError::InvalidNamespace);
            }
            if selectors[..i]
                .iter()
                .any(|(other, q)| ns == other && p.overlaps(q))
            {
                return Err(SubscribeError::Overlap);
            }
        }
        let existing = self.sessions.get(&session).and_then(|subs| {
            let list = if is_api { &subs.api } else { &subs.non_api };
            list.iter().position(|s| s.who == who)
        });
        if selectors.is_empty() {
            if let Some(i) = existing {
                let subs = self
                    .sessions
                    .get_mut(&session)
                    .expect("existing subscription session");
                if is_api {
                    subs.api.remove(i);
                } else {
                    subs.non_api.remove(i);
                    subs.dispatch.rebuild(&subs.non_api);
                }
                if subs.is_empty() {
                    self.sessions.remove(&session);
                }
                self.decrement_count(who);
            }
            return Ok(());
        }
        if existing.is_none()
            && (self.total_subscriptions >= MAX_SUBSCRIPTIONS
                || self.subscriber_counts.get(&who).copied().unwrap_or(0)
                    >= MAX_SUBSCRIPTIONS_PER_SUBSCRIBER)
        {
            return Err(SubscribeError::TooManySubscriptions);
        }
        let mut demand_keys = Vec::new();
        if let Some(subs) = self.sessions.get(&session) {
            for s in subs.iter_all().filter(|s| s.who != who) {
                demand_keys.extend(s.selectors.iter().map(|(ns, p)| (ns, p.tokens())));
            }
        }
        demand_keys.extend(selectors.iter().map(|(ns, p)| (ns, p.tokens())));
        demand_keys.sort_unstable();
        demand_keys.dedup();
        if demand_keys.len() > MAX_DEMAND_SELECTORS {
            return Err(SubscribeError::TooManySelectors);
        }
        let selector_lanes: Vec<_> = selectors
            .iter()
            .map(|selector| super::demand::compile(reg, std::slice::from_ref(selector)))
            .collect();
        let lanes = selector_lanes
            .iter()
            .fold(LaneBits::default(), |bits, lanes| bits.union(*lanes));
        let wire_selectors = selectors
            .iter()
            .map(|(ns, p)| (Arc::clone(ns), Arc::from(p.to_string())))
            .collect();
        let subs = self.sessions.entry(session).or_default();
        if let Some(i) = existing {
            let list = if is_api {
                &mut subs.api
            } else {
                &mut subs.non_api
            };
            let seq = list[i].seq;
            list[i] = Subscription {
                seq,
                who,
                wire_selectors,
                selectors,
                grant,
                lanes,
                selector_lanes,
            };
            if !is_api {
                subs.dispatch.rebuild(&subs.non_api);
            }
        } else {
            let seq = self.next_seq;
            self.next_seq += 1;
            let subscription = Subscription {
                seq,
                who,
                wire_selectors,
                selectors,
                grant,
                lanes,
                selector_lanes,
            };
            if is_api {
                subs.api.push(subscription);
            } else {
                subs.non_api.push(subscription);
                subs.dispatch.rebuild(&subs.non_api);
            }
            self.total_subscriptions += 1;
            *self.subscriber_counts.entry(who).or_insert(0) += 1;
        }
        Ok(())
    }

    fn decrement_count(&mut self, who: SubscriberId) {
        self.total_subscriptions -= 1;
        if let Some(count) = self.subscriber_counts.get_mut(&who) {
            *count -= 1;
            if *count == 0 {
                self.subscriber_counts.remove(&who);
            }
        }
    }

    pub fn remove_subscriber(&mut self, who: SubscriberId) -> Vec<SessionKey> {
        if !self.subscriber_counts.contains_key(&who) {
            return Vec::new();
        }
        let is_api = matches!(who, SubscriberId::Api(_));
        let mut removed: Vec<(u64, SessionKey)> = Vec::new();
        let mut count_removed = 0usize;
        self.sessions.retain(|&session, subs| {
            let list = if is_api {
                &mut subs.api
            } else {
                &mut subs.non_api
            };
            let before = list.len();
            list.retain(|s| {
                if s.who != who {
                    return true;
                }
                removed.push((s.seq, session));
                false
            });
            let delta = before - list.len();
            if delta > 0 {
                count_removed += delta;
                if !is_api {
                    subs.dispatch.rebuild(&subs.non_api);
                }
            }
            !subs.is_empty()
        });
        self.total_subscriptions -= count_removed;
        self.subscriber_counts.remove(&who);
        if removed.len() > 1 {
            removed.sort_unstable_by_key(|(seq, _)| *seq);
        }
        removed.into_iter().map(|(_, key)| key).collect()
    }

    pub fn remove_session(&mut self, session: SessionKey) -> Vec<SubscriberId> {
        let Some(subs) = self.sessions.remove(&session) else {
            return Vec::new();
        };
        let mut removed: Vec<(u64, SubscriberId)> =
            Vec::with_capacity(subs.non_api.len() + subs.api.len());
        for s in subs.non_api.into_iter().chain(subs.api) {
            self.decrement_count(s.who);
            removed.push((s.seq, s.who));
        }
        if removed.len() > 1 {
            removed.sort_unstable_by_key(|(seq, _)| *seq);
        }
        removed.into_iter().map(|(_, who)| who).collect()
    }

    pub fn demand(&self, session: SessionKey, status: Option<&str>) -> DemandSnapshot {
        let Some(subs) = self.sessions.get(&session) else {
            return DemandSnapshot::default();
        };
        let mut lanes = LaneBits::default();
        let mut selectors = Vec::new();
        for s in subs.iter_all() {
            lanes = lanes.union(s.lanes);
            selectors.extend(s.wire_selectors.iter().cloned());
        }
        selectors.sort_unstable();
        selectors.dedup();
        let (regular, precise) = lanes.effective(matches!(status, Some("play" | "pause")));
        DemandSnapshot {
            regular,
            precise,
            selectors,
        }
    }

    /// Demand restricted to `ns` for a non-owning provider of `ns`
    /// (`docs/v2/plugin-abi.md` §6.7): only its own namespace's selectors,
    /// and the lanes those selectors compile to.
    pub fn namespace_demand(
        &self,
        session: SessionKey,
        status: Option<&str>,
        ns: &str,
    ) -> DemandSnapshot {
        let Some(subs) = self.sessions.get(&session) else {
            return DemandSnapshot::default();
        };
        let mut lanes = LaneBits::default();
        let mut selectors = Vec::new();
        for s in subs.iter_all() {
            for ((name, pointer), selector_lanes) in s.wire_selectors.iter().zip(&s.selector_lanes)
            {
                if name.as_ref() == ns {
                    lanes = lanes.union(*selector_lanes);
                    selectors.push((name.clone(), pointer.clone()));
                }
            }
        }
        selectors.sort_unstable();
        selectors.dedup();
        let (regular, precise) = lanes.effective(matches!(status, Some("play" | "pause")));
        DemandSnapshot {
            regular,
            precise,
            selectors,
        }
    }

    pub fn baseline(
        &self,
        reg: &SchemaRegistry,
        who: SubscriberId,
        state: &SessionState,
    ) -> Vec<StateEntry> {
        let Some(subs) = self.sessions.get(&state.key) else {
            return Vec::new();
        };
        let list = if matches!(who, SubscriberId::Api(_)) {
            &subs.api
        } else {
            &subs.non_api
        };
        list.iter()
            .find(|s| s.who == who)
            .map(|s| {
                s.selectors
                    .iter()
                    .zip(&s.wire_selectors)
                    .map(|((ns, p), (wire_ns, wire_ptr))| {
                        let value = state.get(ns, p).and_then(|v| {
                            project_value_at(
                                reg.hidden_subtrees(ns),
                                v,
                                p.tokens(),
                                Audience::Plugin(&s.grant),
                            )
                        });
                        projected_entry_wire(wire_ns, wire_ptr, value.as_deref())
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn changes(
        &self,
        reg: &SchemaRegistry,
        outcome: &CommitOutcome,
    ) -> Vec<(SubscriberId, Vec<StateEntry>)> {
        let Some(subs) = self.sessions.get(&outcome.current.key) else {
            return Vec::new();
        };
        if subs.non_api.is_empty() || outcome.touched.is_empty() {
            return Vec::new();
        }
        struct NsCache<'a> {
            root: usize,
            prev: Option<&'a StateValue>,
            curr: Option<&'a StateValue>,
            hidden: &'a [Pointer],
            unchanged_root: bool,
        }
        struct Hit<'a> {
            /// Packed `(sub_idx << 16) | sel_idx`.
            key: u32,
            /// `Some(curr)` when exact leaf already verified changed with `hidden.is_empty()`.
            fast_value: Option<Option<&'a StateValue>>,
        }
        let dispatch = &subs.dispatch;
        let mut hits: Vec<Hit<'_>> = Vec::new();
        let mut dfs_stack: Vec<usize> = Vec::new();
        let mut cached_ns: Option<(&str, Option<NsCache<'_>>)> = None;

        for (ns, touched_ptr) in &outcome.touched {
            let ns_str = ns.as_ref();
            let ns_info = match &cached_ns {
                Some((cached, info)) if *cached == ns_str => info.as_ref(),
                _ => {
                    let info = dispatch.root_for(ns_str).map(|root| {
                        let prev = outcome.previous.namespace(ns_str);
                        let curr = outcome.current.namespace(ns_str);
                        let unchanged_root = match (prev, curr) {
                            (None, None) => true,
                            (Some(StateValue::Object(a)), Some(StateValue::Object(b))) => {
                                Arc::ptr_eq(a, b)
                            }
                            _ => false,
                        };
                        NsCache {
                            root,
                            prev,
                            curr,
                            hidden: reg.hidden_subtrees(ns_str),
                            unchanged_root,
                        }
                    });
                    cached_ns = Some((ns_str, info));
                    cached_ns.as_ref().and_then(|(_, info)| info.as_ref())
                }
            };
            let Some(ns_info) = ns_info else {
                continue;
            };
            if ns_info.unchanged_root {
                continue;
            }
            let tokens = touched_ptr.tokens();
            let mut node_idx = ns_info.root;
            let mut reached = true;
            for token in tokens {
                let node = &dispatch.nodes[node_idx];
                for &listener in &node.listeners {
                    hits.push(Hit {
                        key: listener.packed(),
                        fast_value: None,
                    });
                }
                if let Some(next) = node.children.get(token.as_ref()) {
                    node_idx = next;
                } else {
                    reached = false;
                    break;
                }
            }
            if !reached {
                continue;
            }
            let node = &dispatch.nodes[node_idx];
            if !node.listeners.is_empty() {
                let prev_val = ns_info.prev.and_then(|v| v.get(tokens));
                let curr_val = ns_info.curr.and_then(|v| v.get(tokens));
                if !same(prev_val, curr_val) {
                    let fast_value = ns_info.hidden.is_empty().then_some(curr_val);
                    for &listener in &node.listeners {
                        hits.push(Hit {
                            key: listener.packed(),
                            fast_value,
                        });
                    }
                }
            }
            if !node.children.is_empty() {
                dfs_stack.clear();
                node.children.push_all_children(&mut dfs_stack);
                while let Some(child_idx) = dfs_stack.pop() {
                    let child = &dispatch.nodes[child_idx];
                    for &listener in &child.listeners {
                        hits.push(Hit {
                            key: listener.packed(),
                            fast_value: None,
                        });
                    }
                    child.children.push_all_children(&mut dfs_stack);
                }
            }
        }
        if hits.is_empty() {
            return Vec::new();
        }
        if hits.len() > 1 {
            hits.sort_unstable_by_key(|h| (h.key, h.fast_value.is_none()));
            hits.dedup_by_key(|h| h.key);
        }

        let mut out: Vec<(SubscriberId, Vec<StateEntry>)> = Vec::new();
        let mut i = 0;
        while i < hits.len() {
            let sub_idx = (hits[i].key >> 16) as usize;
            let mut end = i + 1;
            while end < hits.len() && ((hits[end].key >> 16) as usize) == sub_idx {
                end += 1;
            }
            let sub = &subs.non_api[sub_idx];
            let run = &hits[i..end];
            let all_fast = run.iter().all(|h| h.fast_value.is_some());
            let mut entries = if all_fast {
                Vec::with_capacity(run.len())
            } else {
                Vec::new()
            };
            for hit in run {
                let sel_idx = (hit.key & 0xFFFF) as usize;
                let (wire_ns, wire_ptr) = &sub.wire_selectors[sel_idx];
                if let Some(curr_val) = hit.fast_value {
                    entries.push(projected_entry_wire(wire_ns, wire_ptr, curr_val));
                    continue;
                }
                let (ns, p) = &sub.selectors[sel_idx];
                let prev_raw = outcome.previous.get(ns, p);
                let curr_raw = outcome.current.get(ns, p);
                if same(prev_raw, curr_raw) {
                    continue;
                }
                let hidden = reg.hidden_subtrees(ns);
                if hidden.is_empty() {
                    entries.push(projected_entry_wire(wire_ns, wire_ptr, curr_raw));
                    continue;
                }
                let previous = prev_raw.and_then(|v| {
                    project_value_at(hidden, v, p.tokens(), Audience::Plugin(&sub.grant))
                });
                let current = curr_raw.and_then(|v| {
                    project_value_at(hidden, v, p.tokens(), Audience::Plugin(&sub.grant))
                });
                if !same(previous.as_deref(), current.as_deref()) {
                    entries.push(projected_entry_wire(wire_ns, wire_ptr, current.as_deref()));
                }
            }
            if !entries.is_empty() {
                out.push((sub.who, entries));
            }
            i = end;
        }
        out
    }
}

/// Change detection preserves IEEE bits without changing StateValue's PartialEq.
/// Recurse through rebuilt containers, retaining the shared-tree fast path.
fn same(a: Option<&StateValue>, b: Option<&StateValue>) -> bool {
    match (a, b) {
        (Some(StateValue::F64(a)), Some(StateValue::F64(b))) => a.to_bits() == b.to_bits(),
        (Some(StateValue::Object(a)), Some(StateValue::Object(b))) => {
            Arc::ptr_eq(a, b)
                || (a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((ka, a), (kb, b))| ka == kb && same(Some(a), Some(b))))
        }
        (Some(StateValue::Array(a)), Some(StateValue::Array(b))) => {
            Arc::ptr_eq(a, b)
                || (a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|(a, b)| same(Some(a), Some(b))))
        }
        _ => a == b,
    }
}

#[inline]
fn projected_entry_wire(
    ns: &Arc<str>,
    pointer: &Arc<str>,
    value: Option<&StateValue>,
) -> StateEntry {
    StateEntry {
        ns: ns.as_ref().to_owned(),
        pointer: pointer.as_ref().to_owned(),
        value: value.map(StateValue::to_cbor_value),
        error: None,
    }
}
