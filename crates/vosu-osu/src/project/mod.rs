//! osu! publication infrastructure. Pointer names are namespace prefix plus
//! PascalCase schema path: `OsuBeatmapTimeLive` is `vosu.osu/beatmap/time/live`;
//! core namespaces omit `Osu`. Arrays and infrequently changing groups are whole
//! values. `dirty` tracks source dependencies before the diff sink encodes them.
mod beatmap;
mod common;
mod dirty;
mod internal;
mod keys;
mod leaderboard;
mod performance;
mod play;
mod pointers;
mod profile;
mod result;
mod room;
mod session;
mod settings;
mod sink;
mod skin;
mod status_map;
mod tourney;
pub use pointers::{OsuPointer, Source};
pub use sink::{DiffSink, LastValues, ProjectionSink};
use std::sync::Arc;
use vosu_osu_model::{enums::ClientType, launch::InstanceSettings};
use vosu_osu_state::StateBundleSnapshot;
use vosu_plugin_api::PublishBatchWriter;

#[derive(Clone)]
pub(crate) struct StableTourney {
    pub revision: u64,
    pub bytes: Arc<[u8]>,
    pub availability: &'static str,
}
pub struct SessionFacts {
    pub client: ClientType,
    pub settings: InstanceSettings,
    pub foreground: Option<bool>,
}

pub type Projection = fn(&StateBundleSnapshot, &SessionFacts, &mut dyn ProjectionSink);
// Each projection unit extends this list without changing publication mechanics.
// A `static` guarantees one canonical slice address for default fast-path dispatch.
static PROJECTIONS: [Projection; 3] = [common::project, play::project, settings::project_all];
#[derive(Default)]
/// Session-owned caches for stateful projections, retained across samples.
pub struct Caches {
    skin: skin::SkinCache,
    tourney: tourney::AvailabilityCache,
    pub(crate) stable_tourney: Option<StableTourney>,
}
impl Caches {
    pub(crate) fn take_error(&mut self) -> Option<std::io::Error> {
        self.skin.take_error()
    }
    pub(crate) fn take_tourney_unavailable(&mut self) -> bool {
        self.tourney.take_transition()
    }
}
fn project_stateful_with<S: sink::InternalSink>(
    caches: &mut Caches,
    facts: &SessionFacts,
    snapshot: &StateBundleSnapshot,
    sink: &mut S,
) {
    if sink.wants_ptr(OsuPointer::OsuSkinBuiltin) {
        caches.skin.project_with(facts, snapshot, sink);
    }
    if sink.wants_any(dirty::TOURNEY_ANY_MASK) {
        if sink.wants_ptr(OsuPointer::OsuTourney) {
            caches.tourney.update(snapshot, facts);
        }
        if let Some(aggregate) = caches.stable_tourney.as_ref() {
            sink.emit_value(
                OsuPointer::OsuTourney,
                vosu_plugin_api::PublishValueRef::Cbor(&aggregate.bytes),
            );
            sink.emit_value(
                OsuPointer::OsuTourneyAvailability,
                vosu_plugin_api::PublishValueRef::String(aggregate.availability),
            );
        } else {
            tourney::project_with(snapshot, facts, sink);
        }
    }
}

fn project_default<S: sink::InternalSink>(
    snap: &StateBundleSnapshot,
    facts: &SessionFacts,
    caches: &mut Caches,
    sink: &mut S,
) {
    common::project_with(snap, facts, sink);
    play::project_with(snap, facts, sink);
    settings::project_all_with(snap, facts, sink);
    project_stateful_with(caches, facts, snap, sink);
}

#[derive(Default)]
pub struct Projector {
    pub(crate) last_snapshot: Option<Arc<StateBundleSnapshot>>,
    last: LastValues,
    // None means cold/invalidated: every pointer must be visited on retry.
    dirty: Option<dirty::Dirty>,
}
impl Projector {
    pub fn project(
        &mut self,
        snap: &StateBundleSnapshot,
        facts: &SessionFacts,
        caches: &mut Caches,
        sink: &mut dyn ProjectionSink,
    ) {
        project_default(snap, facts, caches, &mut sink::DynSink(sink));
    }
    pub(crate) fn project_into(
        &mut self,
        snap: &StateBundleSnapshot,
        facts: &SessionFacts,
        writer: &mut PublishBatchWriter,
        projections: &[Projection],
        caches: &mut Caches,
    ) {
        let dirty = self.dirty.unwrap_or(dirty::Dirty::ALL);
        let mut sink = DiffSink::filtered(&mut self.last, writer, dirty);
        if projections.len() == PROJECTIONS.len()
            && std::ptr::eq(projections.as_ptr(), PROJECTIONS.as_ptr())
        {
            project_default(snap, facts, caches, &mut sink);
        } else {
            for project in projections {
                project(snap, facts, &mut sink);
            }
            project_stateful_with(caches, facts, snap, &mut sink);
        }
        self.dirty = Some(dirty::Dirty::ALL);
    }
    // Compare before the publisher replaces last_snapshot with its attempt.
    #[cfg(test)]
    pub(crate) fn prepare(&mut self, snap: &StateBundleSnapshot) {
        self.prepare_with_session(snap, false, false);
    }
    pub(crate) fn prepare_with_session(
        &mut self,
        snap: &StateBundleSnapshot,
        session_dirty: bool,
        tourney_agg_dirty: bool,
    ) {
        if self.dirty.is_some() {
            self.dirty = Some(dirty::Dirty::between_with_session(
                self.last_snapshot.as_deref(),
                snap,
                session_dirty,
                tourney_agg_dirty,
            ));
        }
    }
    pub(crate) fn invalidate(&mut self) {
        self.last.invalidate();
        self.dirty = None;
    }
}
pub(crate) fn projections() -> &'static [Projection] {
    &PROJECTIONS
}
pub(crate) fn stable_tourney(
    manager: Option<&StateBundleSnapshot>,
    clients: &[(f64, &StateBundleSnapshot)],
) -> Vec<u8> {
    tourney::stable::encode(manager, clients)
}

#[cfg(test)]
#[path = "tests/o5_parity.rs"]
mod o5_parity;
#[cfg(test)]
#[path = "tests/o5.rs"]
pub(crate) mod o5_tests;
#[cfg(test)]
#[path = "tests/skin_paths.rs"]
mod skin_paths_tests;
#[cfg(test)]
#[path = "tests/skin.rs"]
mod skin_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "tests/tourney.rs"]
mod tourney_tests;
