use super::{
    Candidate, Failure, MAX_CANDIDATES, MAX_NODES, MAX_SEARCH_WORK, RequirementSite, Snapshot,
};
use vosu_plugin_api::{
    covers,
    manifest::{Capability, PackageKind, Requirement},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    Catalog(usize),
    Installed(usize),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub consumer: Node,
    /// None is a built-in, deliberately not a reference-counted graph node.
    pub provider: Option<Node>,
    pub requirement: Requirement,
    pub optional: bool,
}
#[derive(Debug)]
pub struct Resolution {
    /// Candidate indices, in dependency-first order. Empty on every error.
    pub adds: Vec<usize>,
    pub edges: Vec<Edge>,
    pub errors: Vec<Failure>,
}
pub(super) struct Task {
    pub consumer: Node,
    /// Moved into `edges[k]` while solved at `k < cursor`, and restored on backtrack.
    pub requirement: Option<Requirement>,
}
#[derive(Clone, Copy)]
struct ProvideEntry<'a> {
    id: &'a str,
    rank: u32,
    cand: u32,
    prov: u32,
}
struct ProvideIndex<'a> {
    entries: Vec<ProvideEntry<'a>>,
    min_dots: usize,
}
impl<'a> ProvideIndex<'a> {
    fn build(snapshot: &Snapshot<'a>, ranked: Option<&[usize]>) -> Self {
        let len = snapshot.candidates.len();
        let mut entries = Vec::with_capacity(len);
        let mut min_dots = usize::MAX;
        for rank in 0..len {
            let cand = ranked.map_or(rank, |order| order[rank]);
            let candidate = &snapshot.candidates[cand];
            if candidate.kind != PackageKind::Plugin {
                continue;
            }
            for (prov, capability) in candidate.entry.provides.iter().enumerate() {
                let dots = capability.id.bytes().filter(|&b| b == b'.').count();
                min_dots = min_dots.min(dots);
                entries.push(ProvideEntry {
                    id: &capability.id,
                    rank: rank as u32,
                    cand: cand as u32,
                    prov: prov as u32,
                });
            }
        }
        // Stable sort preserves ascending rank order within each capability id.
        entries.sort_by(|a, b| a.id.cmp(b.id));
        Self { entries, min_dots }
    }

    fn range_for(&self, id: &str) -> std::ops::Range<usize> {
        let start = self.entries.partition_point(|e| e.id < id);
        let mut end = start;
        while end < self.entries.len() && self.entries[end].id == id {
            end += 1;
        }
        start..end
    }
}
enum Eligibility {
    Unknown,
    Ok,
    Err(Box<Failure>),
}
struct OrderScratch {
    next: Vec<u32>,
    provider_slot: Vec<u16>,
    path: Vec<usize>,
}
pub(super) struct Search<'s, 'a> {
    pub snapshot: &'s Snapshot<'a>,
    pub selected: Vec<Node>,
    pub edges: Vec<Edge>,
    pub(super) has_installed: bool,
    tasks: Vec<Task>,
    ranked_len: usize,
    provides: ProvideIndex<'a>,
    eligible: Vec<Eligibility>,
    catalog_slot: Vec<u16>,
    installed_slot: Vec<u16>,
    adds: Vec<usize>,
    order_scratch: OrderScratch,
    work: usize,
}
impl Node {
    pub fn id<'a>(self, snapshot: &Snapshot<'a>) -> &'a str {
        match self {
            Self::Catalog(i) => &snapshot.candidates[i].entry.id,
            Self::Installed(i) => snapshot.installed[i].manifest.fields().id,
        }
    }
    pub fn kind(self, snapshot: &Snapshot<'_>) -> PackageKind {
        match self {
            Self::Catalog(i) => snapshot.candidates[i].kind,
            Self::Installed(i) => snapshot.installed[i].manifest.kind(),
        }
    }
    pub(super) fn requirements<'a>(
        self,
        snapshot: &Snapshot<'a>,
        optional: bool,
    ) -> &'a [Capability] {
        match self {
            Self::Catalog(i) => {
                let entry = snapshot.candidates[i].entry;
                if optional {
                    &entry.optional
                } else {
                    &entry.requires
                }
            }
            Self::Installed(i) => {
                let fields = snapshot.installed[i].manifest.fields();
                if optional {
                    fields.optional
                } else {
                    fields.requires
                }
            }
        }
    }
    pub(super) fn satisfies(self, snapshot: &Snapshot<'_>, requirement: &Requirement) -> bool {
        match self {
            Self::Catalog(i) => snapshot.candidates[i].entry.provides.iter().any(|p| {
                covers(&p.id, &requirement.id) && requirement.satisfied_by(&p.id, &p.version)
            }),
            Self::Installed(i) => {
                snapshot.installed[i]
                    .manifest
                    .fields()
                    .provides
                    .iter()
                    .any(|p| {
                        covers(&p.id, &requirement.id)
                            && requirement.satisfied_by(&p.id, &p.version)
                    })
            }
        }
    }
}
/// Requested identities explicitly update their installed counterparts. Every
/// other installed consumer is a pinned root, including dependency-only plugins.
pub fn resolve(snapshot: &Snapshot<'_>, requests: &[super::Request<'_>]) -> Resolution {
    let result = run(snapshot, requests);
    match result {
        Ok((adds, edges)) => Resolution {
            adds,
            edges,
            errors: Vec::new(),
        },
        Err(error) => Resolution {
            adds: Vec::new(),
            edges: Vec::new(),
            errors: vec![error],
        },
    }
}
fn run(
    snapshot: &Snapshot<'_>,
    requests: &[super::Request<'_>],
) -> Result<(Vec<usize>, Vec<Edge>), Failure> {
    if snapshot.candidates.len() > MAX_CANDIDATES
        || snapshot.installed.len() > MAX_NODES
        || requests.len() > MAX_NODES
    {
        return Err(Failure::ResolutionLimit);
    }
    let ranked = if snapshot.candidates.len() > 1 {
        let mut prev = snapshot.candidates[0].rank();
        let mut sorted = true;
        for candidate in &snapshot.candidates[1..] {
            let key = candidate.rank();
            if key < prev {
                sorted = false;
                break;
            }
            prev = key;
        }
        if sorted {
            None
        } else {
            let keys: Vec<_> = snapshot.candidates.iter().map(Candidate::rank).collect();
            let mut order: Vec<usize> = (0..snapshot.candidates.len()).collect();
            order.sort_by_key(|&i| keys[i]);
            Some(order)
        }
    } else {
        None
    };
    let provides = ProvideIndex::build(snapshot, ranked.as_deref());
    let mut eligible = Vec::with_capacity(snapshot.candidates.len());
    eligible.resize_with(snapshot.candidates.len(), || Eligibility::Unknown);
    let initial_cap = snapshot.candidates.len().min(32);
    let mut search = Search {
        snapshot,
        selected: Vec::with_capacity(initial_cap),
        edges: Vec::with_capacity(initial_cap),
        has_installed: false,
        tasks: Vec::with_capacity(initial_cap),
        ranked_len: snapshot.candidates.len(),
        provides,
        eligible,
        catalog_slot: vec![u16::MAX; snapshot.candidates.len()],
        installed_slot: vec![u16::MAX; snapshot.installed.len()],
        adds: Vec::with_capacity(initial_cap),
        order_scratch: OrderScratch {
            next: Vec::new(),
            provider_slot: Vec::new(),
            path: Vec::new(),
        },
        work: 0,
    };
    for request in requests {
        let i = snapshot
            .candidates
            .iter()
            .position(|c| {
                c.kind == request.kind && c.entry.id == request.id && c.source == request.source
            })
            .ok_or(Failure::RequestedUnavailable)?;
        search.check_eligible(i).map_err(Clone::clone)?;
        search.select(Node::Catalog(i))?;
    }
    for (i, installed) in snapshot.installed.iter().enumerate() {
        let fields = installed.manifest.fields();
        if !requests
            .iter()
            .any(|r| r.kind == installed.manifest.kind() && r.id == fields.id)
        {
            search.select(Node::Installed(i))?;
            search.has_installed = true;
        }
    }
    search.search(0)?;
    // Preserve exact work accounting of the final post-search order pass.
    search.charge_acyclic_order_work()?;
    Ok((search.adds, search.edges))
}
impl<'a> Search<'_, 'a> {
    pub(super) fn tick(&mut self) -> Result<(), Failure> {
        self.tick_by(1)
    }
    fn tick_by(&mut self, units: usize) -> Result<(), Failure> {
        self.work = self.work.saturating_add(units);
        if self.work > MAX_SEARCH_WORK {
            Err(Failure::ResolutionLimit)
        } else {
            Ok(())
        }
    }
    fn check_eligible(&mut self, i: usize) -> Result<(), &Failure> {
        if matches!(self.eligible[i], Eligibility::Unknown) {
            self.eligible[i] = match self.snapshot.candidates[i].eligibility(self.snapshot) {
                Ok(()) => Eligibility::Ok,
                Err(error) => Eligibility::Err(Box::new(error)),
            };
        }
        match &self.eligible[i] {
            Eligibility::Ok => Ok(()),
            Eligibility::Err(error) => Err(error),
            Eligibility::Unknown => unreachable!(),
        }
    }
    fn slot_of(&self, node: Node) -> u16 {
        match node {
            Node::Catalog(i) => self.catalog_slot[i],
            Node::Installed(i) => self.installed_slot[i],
        }
    }
    fn set_slot(&mut self, node: Node, slot: u16) {
        match node {
            Node::Catalog(i) => self.catalog_slot[i] = slot,
            Node::Installed(i) => self.installed_slot[i] = slot,
        }
    }
    fn select(&mut self, node: Node) -> Result<(), Failure> {
        if self.slot_of(node) != u16::MAX {
            return Ok(());
        }
        if self.selected.len() >= MAX_NODES {
            return Err(Failure::ResolutionLimit);
        }
        let node_kind = node.kind(self.snapshot);
        let node_id = node.id(self.snapshot);
        if self.selected.iter().any(|other| {
            other.kind(self.snapshot) == node_kind && other.id(self.snapshot) == node_id
        }) {
            return Err(Failure::InvalidInput);
        }
        let slot = self.selected.len() as u16;
        self.selected.push(node);
        self.set_slot(node, slot);
        for cap in node.requirements(self.snapshot, false) {
            self.tick()?;
            if self.tasks.len() >= super::MAX_REQUIREMENTS {
                return Err(Failure::ResolutionLimit);
            }
            self.tasks.push(Task {
                consumer: node,
                requirement: Some(
                    Requirement::parse(&cap.id, &cap.version).map_err(|_| Failure::InvalidInput)?,
                ),
            });
        }
        Ok(())
    }
    fn search(&mut self, cursor: usize) -> Result<(), Failure> {
        let edges = self.edges.len();
        let result = self.search_inner(cursor);
        if result.is_err() {
            for (offset, edge) in self.edges.drain(edges..).enumerate() {
                if !edge.optional {
                    let task_idx = edges + offset;
                    if task_idx < self.tasks.len() {
                        self.tasks[task_idx].requirement = Some(edge.requirement);
                    }
                }
            }
        }
        result
    }
    fn search_inner(&mut self, mut cursor: usize) -> Result<(), Failure> {
        while cursor < self.tasks.len() {
            self.tick()?;
            let consumer = self.tasks[cursor].consumer;
            if self.snapshot.builtins.satisfies(
                self.tasks[cursor]
                    .requirement
                    .as_ref()
                    .expect("active task requirement"),
            ) {
                let requirement = self.tasks[cursor]
                    .requirement
                    .take()
                    .expect("active task requirement");
                self.edges.push(Edge {
                    consumer,
                    provider: None,
                    requirement,
                    optional: false,
                });
                cursor += 1;
                continue;
            }
            // Installed versions are pinned, not catalog alternatives. Their
            // requirements were already enqueued as kept roots.
            if self.has_installed
                && let Some(provider) = self.selected.iter().copied().find(|n| {
                    matches!(n, Node::Installed(_))
                        && n.satisfies(
                            self.snapshot,
                            self.tasks[cursor]
                                .requirement
                                .as_ref()
                                .expect("active task requirement"),
                        )
                })
            {
                let requirement = self.tasks[cursor]
                    .requirement
                    .take()
                    .expect("active task requirement");
                self.edges.push(Edge {
                    consumer,
                    provider: Some(provider),
                    requirement,
                    optional: false,
                });
                cursor += 1;
                continue;
            }
            let mut failure = None;
            let mut conflicting = Vec::new();
            let mut ticked_ranks = 0usize;
            let mut last_matched_rank = None;

            // Collect matching prefix ranges from the provide index. In the common
            // case (at most one covering prefix exists), iterate the slice directly
            // with zero allocation.
            let mut single_range: Option<std::ops::Range<usize>> = None;
            let mut merged: Vec<ProvideEntry<'a>> = Vec::new();
            if !self.provides.entries.is_empty() {
                let req_id = self.tasks[cursor]
                    .requirement
                    .as_ref()
                    .expect("active task requirement")
                    .id
                    .as_str();
                let mut prefix = req_id;
                let mut dots = prefix.bytes().filter(|&b| b == b'.').count();
                loop {
                    if dots < self.provides.min_dots {
                        break;
                    }
                    let range = self.provides.range_for(prefix);
                    if !range.is_empty() {
                        if !merged.is_empty() {
                            merged.extend_from_slice(&self.provides.entries[range]);
                        } else if let Some(first) = single_range.take() {
                            merged.reserve(first.len() + range.len());
                            merged.extend_from_slice(&self.provides.entries[first]);
                            merged.extend_from_slice(&self.provides.entries[range]);
                        } else {
                            single_range = Some(range);
                        }
                    }
                    let Some(dot) = prefix.rfind('.') else {
                        break;
                    };
                    prefix = &prefix[..dot];
                    dots -= 1;
                }
                if !merged.is_empty() {
                    merged.sort_unstable_by_key(|e| (e.rank, e.prov));
                }
            }

            let (single_start, count) = if !merged.is_empty() {
                (0, merged.len())
            } else if let Some(range) = single_range {
                (range.start, range.len())
            } else {
                (0, 0)
            };

            for idx in 0..count {
                let entry = if !merged.is_empty() {
                    merged[idx]
                } else {
                    self.provides.entries[single_start + idx]
                };
                let rank = entry.rank as usize;
                if last_matched_rank == Some(rank) {
                    continue;
                }
                let i = entry.cand as usize;
                let provide = &self.snapshot.candidates[i].entry.provides[entry.prov as usize];
                if !self.tasks[cursor]
                    .requirement
                    .as_ref()
                    .expect("active task requirement")
                    .satisfied_by(&provide.id, &provide.version)
                {
                    continue;
                }
                last_matched_rank = Some(rank);
                self.tick_by(rank + 1 - ticked_ranks)?;
                ticked_ranks = rank + 1;

                if let Err(error) = self.check_eligible(i) {
                    failure.get_or_insert_with(|| error.clone());
                    continue;
                }
                let provider = Node::Catalog(i);
                let provider_id = &self.snapshot.candidates[i].entry.id;
                if let Some(assigned) = self.selected.iter().copied().find(|n| {
                    n.kind(self.snapshot) == PackageKind::Plugin
                        && n.id(self.snapshot) == provider_id
                        && *n != provider
                }) {
                    if !conflicting.contains(&assigned) {
                        conflicting.push(assigned);
                    }
                    continue;
                }
                let selected = self.selected.len();
                let tasks = self.tasks.len();
                let edges = self.edges.len();
                self.select(provider)?;
                let requirement = self.tasks[cursor]
                    .requirement
                    .take()
                    .expect("active task requirement");
                self.edges.push(Edge {
                    consumer,
                    provider: Some(provider),
                    requirement,
                    optional: false,
                });
                match self.search(cursor + 1) {
                    Ok(()) => return Ok(()),
                    Err(Failure::ResolutionLimit) => return Err(Failure::ResolutionLimit),
                    Err(error) => {
                        failure = Some(error);
                    }
                }
                let popped = self.edges.pop().expect("pushed catalog edge");
                self.tasks[cursor].requirement = Some(popped.requirement);
                self.edges.truncate(edges);
                for removed in self.selected.drain(selected..) {
                    match removed {
                        Node::Catalog(ci) => self.catalog_slot[ci] = u16::MAX,
                        Node::Installed(ii) => self.installed_slot[ii] = u16::MAX,
                    }
                }
                self.tasks.truncate(tasks);
            }
            self.tick_by(self.ranked_len - ticked_ranks)?;
            let active_req = self.tasks[cursor]
                .requirement
                .as_ref()
                .expect("active task requirement");
            if !conflicting.is_empty() {
                // Include kept consumers even when their tasks have not yet
                // been visited; diagnostics must not depend on frontier order.
                let mut sites: Vec<_> = (0..self.tasks.len())
                    .filter_map(|k| {
                        let req = self.tasks[k]
                            .requirement
                            .as_ref()
                            .unwrap_or_else(|| &self.edges[k].requirement);
                        conflicting
                            .iter()
                            .any(|n| n.satisfies(self.snapshot, req))
                            .then(|| self.site(self.tasks[k].consumer, req))
                    })
                    .collect();
                sites.push(self.site(consumer, active_req));
                return Err(Failure::Conflict(sites));
            }
            return Err(
                failure.unwrap_or_else(|| Failure::Missing(self.site(consumer, active_req)))
            );
        }
        // A complete required assignment must also have a valid dependency DAG.
        self.order_into_adds()?;
        let edges = self.edges.len();
        self.resolve_optional()?;
        if self.edges.len() == edges {
            self.charge_acyclic_order_work()?;
            Ok(())
        } else {
            let result = self.order_into_adds();
            if result.is_err() {
                self.edges.truncate(edges);
            }
            result
        }
    }
    pub(super) fn site(&self, consumer: Node, requirement: &Requirement) -> RequirementSite {
        RequirementSite {
            consumer: consumer.id(self.snapshot).to_owned(),
            capability: requirement.id.clone(),
            range: requirement.raw_version.clone(),
        }
    }
    fn charge_acyclic_order_work(&mut self) -> Result<(), Failure> {
        let v = self.selected.len();
        let e = self.edges.len();
        let e_non_builtin = self
            .edges
            .iter()
            .filter(|edge| edge.provider.is_some())
            .count();
        let units = v
            .saturating_add(v.saturating_mul(e))
            .saturating_add(e_non_builtin);
        self.tick_by(units)
    }
    fn order_into_adds(&mut self) -> Result<(), Failure> {
        let v = self.selected.len();
        let e = self.edges.len();
        let mut head = [u32::MAX; MAX_NODES];
        let mut state = [0u8; MAX_NODES];
        let mut stack_pos = [0u16; MAX_NODES];

        self.order_scratch.next.clear();
        self.order_scratch.next.resize(e, u32::MAX);
        self.order_scratch.provider_slot.clear();
        self.order_scratch.provider_slot.resize(e, u16::MAX);
        self.order_scratch.path.clear();
        self.adds.clear();

        // Prepend in reverse edge order so traversing head -> next visits
        // each consumer's outgoing non-builtin edges in ascending edge index.
        for ei in (0..e).rev() {
            let Some(provider) = self.edges[ei].provider else {
                continue;
            };
            let consumer_slot = self.slot_of(self.edges[ei].consumer) as usize;
            let provider_slot = self.slot_of(provider);
            self.order_scratch.provider_slot[ei] = provider_slot;
            self.order_scratch.next[ei] = head[consumer_slot];
            head[consumer_slot] = ei as u32;
        }

        for slot in 0..v {
            self.visit_slot(slot, &head, &mut state, &mut stack_pos)?;
        }
        Ok(())
    }
    fn visit_slot(
        &mut self,
        slot: usize,
        head: &[u32; MAX_NODES],
        state: &mut [u8; MAX_NODES],
        stack_pos: &mut [u16; MAX_NODES],
    ) -> Result<(), Failure> {
        self.tick()?;
        if state[slot] == 2 {
            return Ok(());
        }
        state[slot] = 1;
        stack_pos[slot] = self.order_scratch.path.len() as u16;
        let mut ticked_edges = 0usize;
        let mut cursor = head[slot];
        while cursor != u32::MAX {
            let ei = cursor as usize;
            cursor = self.order_scratch.next[ei];
            self.tick_by(ei + 1 - ticked_edges)?;
            ticked_edges = ei + 1;
            let provider_slot = self.order_scratch.provider_slot[ei] as usize;
            self.order_scratch.path.push(ei);
            if state[provider_slot] == 1 {
                let start = stack_pos[provider_slot] as usize;
                let cycle = self.order_scratch.path[start..]
                    .iter()
                    .map(|&idx| self.site(self.edges[idx].consumer, &self.edges[idx].requirement))
                    .collect();
                return Err(Failure::Cycle(cycle));
            }
            self.visit_slot(provider_slot, head, state, stack_pos)?;
            self.order_scratch.path.pop();
        }
        self.tick_by(self.edges.len() - ticked_edges)?;
        state[slot] = 2;
        if let Node::Catalog(i) = self.selected[slot] {
            self.adds.push(i);
        }
        Ok(())
    }
}
