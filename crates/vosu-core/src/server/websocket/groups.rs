//! Filter-plan hashing and pre-grouped client snapshots for broadcast passes.
use super::*;

/// Upper bounds for sharing filtered payloads between clients within one
/// broadcast pass. Retained under `#[cfg(test)]` for the bounded-cache unit
/// tests now that live dispatch pre-groups equal plans per pass with O(1)
/// retained payload memory.
#[cfg(test)]
pub(super) const MAX_SHARED_PROJECTIONS: usize = 64;
#[cfg(test)]
pub(super) const MAX_SHARED_PROJECTION_BYTES: usize = 1 << 20;

/// A client's requested filter list with a hash precomputed when the filters
/// are set, so plan grouping compares plans without rehashing them.
pub(super) struct FilterPlan {
    pub(super) filters: Vec<Filter>,
    pub(super) hash: u64,
}

impl FilterPlan {
    pub(super) fn new(filters: Vec<Filter>) -> Self {
        let mut hasher = DefaultHasher::new();
        filters.hash(&mut hasher);
        Self {
            hash: hasher.finish(),
            filters,
        }
    }
}

/// Filtered payloads encoded from one captured snapshot. It lives only for a
/// single broadcast pass, so every reused payload belongs to that generation.
#[cfg(test)]
#[derive(Default)]
pub(super) struct SharedProjections {
    /// Each entry's plan hash, kept apart so a miss scans contiguous words
    /// rather than every plan behind its `Arc`.
    pub(super) hashes: Vec<u64>,
    pub(super) entries: Vec<(Arc<FilterPlan>, Option<Bytes>)>,
    pub(super) bytes: usize,
}

#[cfg(test)]
impl SharedProjections {
    pub(super) fn encode(
        &mut self,
        snapshot: &dyn StateSnapshot,
        plan: &Arc<FilterPlan>,
    ) -> Option<Bytes> {
        if let Some((_, payload)) = self
            .hashes
            .iter()
            .zip(&self.entries)
            .find(|(hash, (candidate, _))| **hash == plan.hash && candidate.filters == plan.filters)
            .map(|(_, entry)| entry)
        {
            return payload.clone();
        }
        let payload = snapshot.encode_filtered(&plan.filters).ok();
        let size = payload.as_ref().map_or(0, Bytes::len);
        if self.entries.len() < MAX_SHARED_PROJECTIONS
            && self.bytes.saturating_add(size) <= MAX_SHARED_PROJECTION_BYTES
        {
            self.bytes += size;
            self.hashes.push(plan.hash);
            self.entries.push((Arc::clone(plan), payload.clone()));
        }
        payload
    }
}

pub(super) struct GroupedClient {
    pub(super) client: Arc<Client>,
    pub(super) plan_version: u64,
}

pub(super) struct SharedGroup {
    pub(super) plan: Arc<FilterPlan>,
    pub(super) clients: Box<[GroupedClient]>,
}

pub(super) struct UniqueClient {
    pub(super) client: Arc<Client>,
    pub(super) plan: Arc<FilterPlan>,
    pub(super) plan_version: u64,
}

/// Immutable per-plan partition of connected state clients, rebuilt only on
/// connect, disconnect, or filter-plan change so broadcast passes avoid hash
/// lookups, per-client `ArcSwap` loads, and deep filter comparisons.
#[derive(Default)]
pub(super) struct ClientGroups {
    pub(super) total: usize,
    pub(super) plain: Box<[GroupedClient]>,
    pub(super) shared: Box<[SharedGroup]>,
    pub(super) unique: Box<[UniqueClient]>,
}

impl ClientGroups {
    pub(super) fn has_state_clients(&self) -> bool {
        !self.plain.is_empty() || !self.shared.is_empty() || !self.unique.is_empty()
    }

    pub(super) fn all_state_clients(&self) -> impl Iterator<Item = &Arc<Client>> {
        self.plain
            .iter()
            .map(|entry| &entry.client)
            .chain(
                self.shared
                    .iter()
                    .flat_map(|group| group.clients.iter().map(|entry| &entry.client)),
            )
            .chain(self.unique.iter().map(|entry| &entry.client))
    }
}

/// Partitions `clients` into plain, shared-plan, and unique-plan slices for
/// lock-free broadcast passes. Callers hold `HubInner::clients`.
pub(super) fn build_groups(clients: &HashMap<ClientId, Arc<Client>>) -> ClientGroups {
    let total = clients.len();
    let mut plain = Vec::new();
    let mut filtered: Vec<(Arc<FilterPlan>, Vec<GroupedClient>)> = Vec::new();
    let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
    for client in clients.values() {
        if !client.publishes_state {
            continue;
        }
        let plan_version = client.plan_version.load(Ordering::Acquire);
        let plan = client.filters.load_full();
        let entry = GroupedClient {
            client: Arc::clone(client),
            plan_version,
        };
        if plan.filters.is_empty() {
            plain.push(entry);
            continue;
        }
        let indices = buckets.entry(plan.hash).or_default();
        if let Some(&idx) = indices
            .iter()
            .find(|&&idx| filtered[idx].0.filters == plan.filters)
        {
            filtered[idx].1.push(entry);
        } else {
            let idx = filtered.len();
            filtered.push((plan, vec![entry]));
            indices.push(idx);
        }
    }
    let mut shared = Vec::new();
    let mut unique = Vec::new();
    for (plan, mut members) in filtered {
        if members.len() > 1 {
            shared.push(SharedGroup {
                plan,
                clients: members.into_boxed_slice(),
            });
        } else if let Some(entry) = members.pop() {
            unique.push(UniqueClient {
                client: entry.client,
                plan,
                plan_version: entry.plan_version,
            });
        }
    }
    ClientGroups {
        total,
        plain: plain.into_boxed_slice(),
        shared: shared.into_boxed_slice(),
        unique: unique.into_boxed_slice(),
    }
}
