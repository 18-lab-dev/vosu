use super::{
    Candidate, Failure, MAX_CANDIDATES, MAX_NODES, MAX_SEARCH_WORK, RequirementSite, Snapshot,
};
use vosu_plugin_api::{
    covers,
    manifest::{Capability, PackageKind, Requirement},
};

const INLINE_CAP: usize = 256;
const PROVIDE_INLINE_CAP: usize = 128;
const SMALL_ORDER_CAP: usize = 64;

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

/// Fast version matcher avoiding repeated `parse_capability` heap allocations
/// when a candidate's provided id exactly equals an already-parsed requirement id.
pub(super) enum FastVersionReq {
    Game,
    Any,
    CaretMajor(u64),
    Semver(semver::VersionReq),
}
impl FastVersionReq {
    pub(super) fn for_requirement(requirement: &Requirement) -> Result<Self, Failure> {
        if requirement.id.starts_with("game:") {
            return Ok(Self::Game);
        }
        Self::parse_non_game(&requirement.raw_version).map_err(|_| Failure::InvalidInput)
    }

    pub(super) fn parse_non_game(raw: &str) -> Result<Self, semver::Error> {
        if raw == "*" {
            return Ok(Self::Any);
        }
        if let Some(rest) = raw.strip_prefix('^')
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && (rest.len() == 1 || !rest.starts_with('0'))
            && let Ok(major) = rest.parse::<u64>()
        {
            return Ok(Self::CaretMajor(major));
        }
        Ok(Self::Semver(semver::VersionReq::parse(raw)?))
    }

    #[inline]
    pub(super) fn matches_version(&self, provided_version: &str) -> bool {
        match self {
            Self::Game => provided_version == "*",
            Self::Any => {
                parse_plain_semver_major(provided_version).is_some()
                    || semver::Version::parse(provided_version).is_ok_and(|v| v.pre.is_empty())
            }
            Self::CaretMajor(major) => {
                if let Some(parsed_major) = parse_plain_semver_major(provided_version) {
                    parsed_major == *major
                } else {
                    semver::Version::parse(provided_version)
                        .is_ok_and(|v| v.major == *major && v.pre.is_empty())
                }
            }
            Self::Semver(req) => {
                semver::Version::parse(provided_version).is_ok_and(|v| req.matches(&v))
            }
        }
    }

    #[inline]
    pub(super) fn satisfied_by(
        &self,
        requirement: &Requirement,
        provided_id: &str,
        provided_version: &str,
    ) -> bool {
        if same_str(provided_id, &requirement.id) {
            self.matches_version(provided_version)
        } else {
            covers(provided_id, &requirement.id)
                && requirement.satisfied_by(provided_id, provided_version)
        }
    }
}

#[inline]
fn parse_semver_num(bytes: &[u8], i: &mut usize) -> Option<u64> {
    let first = *bytes.get(*i)?;
    if !first.is_ascii_digit() {
        return None;
    }
    *i += 1;
    if first == b'0' {
        if bytes.get(*i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        return Some(0);
    }
    let mut value = u64::from(first - b'0');
    while let Some(&b) = bytes.get(*i) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        *i += 1;
    }
    Some(value)
}

#[inline]
fn parse_plain_semver_major(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let major = parse_semver_num(bytes, &mut i)?;
    if bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    parse_semver_num(bytes, &mut i)?;
    if bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    parse_semver_num(bytes, &mut i)?;
    (i == bytes.len()).then_some(major)
}

#[inline]
fn same_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.as_bytes().last() == b.as_bytes().last() && a == b
}

pub(super) struct Task {
    pub consumer: Node,
    /// Moved into `edges[k]` while solved at `k < cursor`, and restored on backtrack.
    pub requirement: Option<Requirement>,
    pub fast_req: FastVersionReq,
}
#[derive(Clone, Copy)]
struct ProvideEntry<'a> {
    id: &'a str,
    rank: u16,
    cand: u16,
    prov: u32,
}
const EMPTY_PROVIDE: ProvideEntry<'static> = ProvideEntry {
    id: "",
    rank: 0,
    cand: 0,
    prov: 0,
};
struct ProvideStorage<'a> {
    inline: [ProvideEntry<'a>; PROVIDE_INLINE_CAP],
    inline_len: usize,
    heap: Vec<ProvideEntry<'a>>,
}
impl<'a> ProvideStorage<'a> {
    fn new() -> Self {
        Self {
            inline: [EMPTY_PROVIDE; PROVIDE_INLINE_CAP],
            inline_len: 0,
            heap: Vec::new(),
        }
    }
    #[inline]
    fn as_slice(&self) -> &[ProvideEntry<'a>] {
        if self.heap.is_empty() {
            &self.inline[..self.inline_len]
        } else {
            self.heap.as_slice()
        }
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [ProvideEntry<'a>] {
        if self.heap.is_empty() {
            &mut self.inline[..self.inline_len]
        } else {
            self.heap.as_mut_slice()
        }
    }
    #[inline]
    fn push(&mut self, entry: ProvideEntry<'a>) {
        if self.heap.is_empty() {
            if self.inline_len < PROVIDE_INLINE_CAP {
                self.inline[self.inline_len] = entry;
                self.inline_len += 1;
            } else {
                self.heap = Vec::with_capacity(PROVIDE_INLINE_CAP * 2);
                self.heap.extend_from_slice(&self.inline);
                self.heap.push(entry);
            }
        } else {
            self.heap.push(entry);
        }
    }
}
struct ProvideIndex<'a> {
    entries: ProvideStorage<'a>,
    min_dots: usize,
    lcp_len: usize,
}
impl<'a> ProvideIndex<'a> {
    fn build(snapshot: &Snapshot<'a>, ranked: Option<&[usize]>) -> Self {
        let len = snapshot.candidates.len();
        let mut entries = ProvideStorage::new();
        let mut min_dots = usize::MAX;
        let mut prev_id = "";
        let mut sorted = true;
        for rank in 0..len {
            let cand = ranked.map_or(rank, |order| order[rank]);
            let candidate = &snapshot.candidates[cand];
            if candidate.kind != PackageKind::Plugin {
                continue;
            }
            for (prov, capability) in candidate.entry.provides.iter().enumerate() {
                let id = capability.id.as_str();
                if id < prev_id {
                    sorted = false;
                }
                prev_id = id;
                let dots = id.bytes().filter(|&b| b == b'.').count();
                min_dots = min_dots.min(dots);
                entries.push(ProvideEntry {
                    id,
                    rank: rank as u16,
                    cand: cand as u16,
                    prov: prov as u32,
                });
            }
        }
        if !sorted {
            // Stable sort preserves ascending rank order within each capability id.
            entries.as_mut_slice().sort_by(|a, b| a.id.cmp(b.id));
        }
        let slice = entries.as_slice();
        let lcp_len = if let (Some(first), Some(last)) = (slice.first(), slice.last()) {
            first
                .id
                .as_bytes()
                .iter()
                .zip(last.id.as_bytes())
                .take_while(|(a, b)| a == b)
                .count()
        } else {
            0
        };
        Self {
            entries,
            min_dots,
            lcp_len,
        }
    }

    #[inline]
    fn as_slice(&self) -> &[ProvideEntry<'a>] {
        self.entries.as_slice()
    }

    fn range_for(&self, id: &str) -> std::ops::Range<usize> {
        let slice = self.as_slice();
        if slice.is_empty() {
            return 0..0;
        }
        let lcp = self.lcp_len;
        let id_bytes = id.as_bytes();
        if lcp > 0 && (id_bytes.len() < lcp || id_bytes[..lcp] != slice[0].id.as_bytes()[..lcp]) {
            return 0..0;
        }
        let tail = &id_bytes[lcp..];
        let start = slice.partition_point(|e| &e.id.as_bytes()[lcp..] < tail);
        let mut end = start;
        while end < slice.len() && &slice[end].id.as_bytes()[lcp..] == tail {
            end += 1;
        }
        start..end
    }
}
struct U16Table {
    inline: [u16; INLINE_CAP],
    heap: Vec<u16>,
}
impl U16Table {
    fn filled(len: usize, value: u16) -> Self {
        if len <= INLINE_CAP {
            Self {
                inline: [value; INLINE_CAP],
                heap: Vec::new(),
            }
        } else {
            Self {
                inline: [0; INLINE_CAP],
                heap: vec![value; len],
            }
        }
    }
    #[inline]
    fn get(&self, i: usize) -> u16 {
        if self.heap.is_empty() {
            self.inline[i]
        } else {
            self.heap[i]
        }
    }
    #[inline]
    fn set(&mut self, i: usize, value: u16) {
        if self.heap.is_empty() {
            self.inline[i] = value;
        } else {
            self.heap[i] = value;
        }
    }
}
struct OrderScratch {
    next: Vec<u32>,
    provider_slot: Vec<u16>,
}
pub(super) struct Search<'s, 'a> {
    pub snapshot: &'s Snapshot<'a>,
    pub selected: Vec<Node>,
    pub edges: Vec<Edge>,
    pub(super) has_installed: bool,
    tasks: Vec<Task>,
    ranked_len: usize,
    provides: ProvideIndex<'a>,
    /// 0 = unknown, 1 = eligible, 2 + err_idx = ineligible (index in `eligible_errors`).
    eligible_state: U16Table,
    eligible_errors: Vec<Failure>,
    catalog_slot: U16Table,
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
    pub(super) fn satisfies_fast(
        self,
        snapshot: &Snapshot<'_>,
        requirement: &Requirement,
        fast_req: &FastVersionReq,
    ) -> bool {
        match self {
            Self::Catalog(i) => snapshot.candidates[i]
                .entry
                .provides
                .iter()
                .any(|p| fast_req.satisfied_by(requirement, &p.id, &p.version)),
            Self::Installed(i) => snapshot.installed[i]
                .manifest
                .fields()
                .provides
                .iter()
                .any(|p| fast_req.satisfied_by(requirement, &p.id, &p.version)),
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
    let initial_cap = snapshot.candidates.len().min(32);
    let mut search = Search {
        snapshot,
        selected: Vec::with_capacity(initial_cap),
        edges: Vec::with_capacity(initial_cap),
        has_installed: false,
        tasks: Vec::with_capacity(initial_cap),
        ranked_len: snapshot.candidates.len(),
        provides,
        eligible_state: U16Table::filled(snapshot.candidates.len(), 0),
        eligible_errors: Vec::new(),
        catalog_slot: U16Table::filled(snapshot.candidates.len(), u16::MAX),
        installed_slot: if snapshot.installed.is_empty() {
            Vec::new()
        } else {
            vec![u16::MAX; snapshot.installed.len()]
        },
        adds: Vec::with_capacity(initial_cap),
        order_scratch: OrderScratch {
            next: Vec::new(),
            provider_slot: Vec::new(),
        },
        work: 0,
    };
    for request in requests {
        let i = snapshot
            .candidates
            .iter()
            .position(|c| {
                c.kind == request.kind
                    && same_str(&c.entry.id, request.id)
                    && c.source == request.source
            })
            .ok_or(Failure::RequestedUnavailable)?;
        search.check_eligible(i).map_err(Clone::clone)?;
        search.select(Node::Catalog(i))?;
    }
    for (i, installed) in snapshot.installed.iter().enumerate() {
        let fields = installed.manifest.fields();
        if !requests
            .iter()
            .any(|r| r.kind == installed.manifest.kind() && same_str(r.id, fields.id))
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
        let state = self.eligible_state.get(i);
        if state == 0 {
            match self.snapshot.candidates[i].eligibility(self.snapshot) {
                Ok(()) => {
                    self.eligible_state.set(i, 1);
                    return Ok(());
                }
                Err(error) => {
                    let err_idx = self.eligible_errors.len();
                    self.eligible_errors.push(error);
                    self.eligible_state.set(i, (err_idx + 2) as u16);
                    return Err(&self.eligible_errors[err_idx]);
                }
            }
        }
        if state == 1 {
            Ok(())
        } else {
            Err(&self.eligible_errors[(state - 2) as usize])
        }
    }
    #[inline]
    fn slot_of(&self, node: Node) -> u16 {
        match node {
            Node::Catalog(i) => self.catalog_slot.get(i),
            Node::Installed(i) => self.installed_slot[i],
        }
    }
    #[inline]
    fn set_slot(&mut self, node: Node, slot: u16) {
        match node {
            Node::Catalog(i) => self.catalog_slot.set(i, slot),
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
            other.kind(self.snapshot) == node_kind && same_str(other.id(self.snapshot), node_id)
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
            let requirement =
                Requirement::parse(&cap.id, &cap.version).map_err(|_| Failure::InvalidInput)?;
            let fast_req = FastVersionReq::for_requirement(&requirement)?;
            self.tasks.push(Task {
                consumer: node,
                requirement: Some(requirement),
                fast_req,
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
                        && n.satisfies_fast(
                            self.snapshot,
                            self.tasks[cursor]
                                .requirement
                                .as_ref()
                                .expect("active task requirement"),
                            &self.tasks[cursor].fast_req,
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
            if !self.provides.as_slice().is_empty() {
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
                        let entries = self.provides.as_slice();
                        if !merged.is_empty() {
                            merged.extend_from_slice(&entries[range]);
                        } else if let Some(first) = single_range.take() {
                            merged.reserve(first.len() + range.len());
                            merged.extend_from_slice(&entries[first]);
                            merged.extend_from_slice(&entries[range]);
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
                    self.provides.as_slice()[single_start + idx]
                };
                let rank = entry.rank as usize;
                if last_matched_rank == Some(rank) {
                    continue;
                }
                let i = entry.cand as usize;
                let provide = &self.snapshot.candidates[i].entry.provides[entry.prov as usize];
                let task = &self.tasks[cursor];
                let req = task.requirement.as_ref().expect("active task requirement");
                if !task
                    .fast_req
                    .satisfied_by(req, &provide.id, &provide.version)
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
                let already_selected = self.slot_of(provider) != u16::MAX;
                if !already_selected {
                    let provider_id = &self.snapshot.candidates[i].entry.id;
                    if let Some(assigned) = self.selected.iter().copied().find(|n| {
                        n.kind(self.snapshot) == PackageKind::Plugin
                            && same_str(n.id(self.snapshot), provider_id)
                            && *n != provider
                    }) {
                        if !conflicting.contains(&assigned) {
                            conflicting.push(assigned);
                        }
                        continue;
                    }
                }
                let selected = self.selected.len();
                let tasks = self.tasks.len();
                let edges = self.edges.len();
                if !already_selected {
                    self.select(provider)?;
                }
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
                        Node::Catalog(ci) => self.catalog_slot.set(ci, u16::MAX),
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
        self.adds.clear();

        if v <= SMALL_ORDER_CAP && e <= SMALL_ORDER_CAP {
            let mut head = [u32::MAX; SMALL_ORDER_CAP];
            let mut next = [u32::MAX; SMALL_ORDER_CAP];
            let mut provider_slot = [u16::MAX; SMALL_ORDER_CAP];
            let mut state = [0u8; SMALL_ORDER_CAP];
            let mut stack_pos = [0u16; SMALL_ORDER_CAP];
            let mut path = [0usize; SMALL_ORDER_CAP + 1];
            let mut dfs = DfsState {
                head: &mut head[..v],
                next: &mut next[..e],
                provider_slot: &mut provider_slot[..e],
                state: &mut state[..v],
                stack_pos: &mut stack_pos[..v],
                path: &mut path,
                path_len: 0,
            };
            return self.order_with_dfs(&mut dfs);
        }

        let mut head = [u32::MAX; MAX_NODES];
        let mut state = [0u8; MAX_NODES];
        let mut stack_pos = [0u16; MAX_NODES];
        let mut path = [0usize; MAX_NODES + 1];

        if e <= INLINE_CAP {
            let mut next = [u32::MAX; INLINE_CAP];
            let mut provider_slot = [u16::MAX; INLINE_CAP];
            let mut dfs = DfsState {
                head: &mut head[..v],
                next: &mut next[..e],
                provider_slot: &mut provider_slot[..e],
                state: &mut state[..v],
                stack_pos: &mut stack_pos[..v],
                path: &mut path,
                path_len: 0,
            };
            return self.order_with_dfs(&mut dfs);
        }

        let mut next = std::mem::take(&mut self.order_scratch.next);
        let mut provider_slot = std::mem::take(&mut self.order_scratch.provider_slot);
        next.clear();
        next.resize(e, u32::MAX);
        provider_slot.clear();
        provider_slot.resize(e, u16::MAX);
        let mut dfs = DfsState {
            head: &mut head[..v],
            next: &mut next,
            provider_slot: &mut provider_slot,
            state: &mut state[..v],
            stack_pos: &mut stack_pos[..v],
            path: &mut path,
            path_len: 0,
        };
        let result = self.order_with_dfs(&mut dfs);
        self.order_scratch.next = next;
        self.order_scratch.provider_slot = provider_slot;
        result
    }
    fn order_with_dfs(&mut self, dfs: &mut DfsState<'_>) -> Result<(), Failure> {
        let v = self.selected.len();
        let e = self.edges.len();
        // Prepend in reverse edge order so traversing head -> next visits
        // each consumer's outgoing non-builtin edges in ascending edge index.
        for ei in (0..e).rev() {
            let Some(provider) = self.edges[ei].provider else {
                continue;
            };
            let consumer_slot = self.slot_of(self.edges[ei].consumer) as usize;
            dfs.provider_slot[ei] = self.slot_of(provider);
            dfs.next[ei] = dfs.head[consumer_slot];
            dfs.head[consumer_slot] = ei as u32;
        }
        for slot in 0..v {
            self.visit_slot(slot, dfs)?;
        }
        Ok(())
    }
    fn visit_slot(&mut self, slot: usize, dfs: &mut DfsState<'_>) -> Result<(), Failure> {
        self.tick()?;
        if dfs.state[slot] == 2 {
            return Ok(());
        }
        dfs.state[slot] = 1;
        dfs.stack_pos[slot] = dfs.path_len as u16;
        let mut ticked_edges = 0usize;
        let mut cursor = dfs.head[slot];
        while cursor != u32::MAX {
            let ei = cursor as usize;
            cursor = dfs.next[ei];
            self.tick_by(ei + 1 - ticked_edges)?;
            ticked_edges = ei + 1;
            let provider_slot = dfs.provider_slot[ei] as usize;
            dfs.path[dfs.path_len] = ei;
            dfs.path_len += 1;
            if dfs.state[provider_slot] == 1 {
                let start = dfs.stack_pos[provider_slot] as usize;
                let cycle = dfs.path[start..dfs.path_len]
                    .iter()
                    .map(|&idx| self.site(self.edges[idx].consumer, &self.edges[idx].requirement))
                    .collect();
                return Err(Failure::Cycle(cycle));
            }
            self.visit_slot(provider_slot, dfs)?;
            dfs.path_len -= 1;
        }
        self.tick_by(self.edges.len() - ticked_edges)?;
        dfs.state[slot] = 2;
        if let Node::Catalog(i) = self.selected[slot] {
            self.adds.push(i);
        }
        Ok(())
    }
}

struct DfsState<'a> {
    head: &'a mut [u32],
    next: &'a mut [u32],
    provider_slot: &'a mut [u16],
    state: &'a mut [u8],
    stack_pos: &'a mut [u16],
    path: &'a mut [usize],
    path_len: usize,
}
