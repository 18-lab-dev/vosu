//! Filter-plan hashing and pre-grouped client snapshots for broadcast passes.
use super::*;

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
