//! Performance table and graph; DiffSink retains whole-value encodings.
use super::play::{array, field, map, text};
use super::{OsuPointer as P, sink::InternalSink};
#[cfg(test)]
use super::{ProjectionSink, sink::DynSink};
use vosu_osu_model::fix_decimals;
use vosu_osu_state::StateBundleSnapshot;

#[cfg(test)]
pub(super) fn project(s: &StateBundleSnapshot, sink: &mut dyn ProjectionSink) {
    project_with(s, &mut DynSink(sink));
}

pub(super) fn project_with<S: InternalSink>(s: &StateBundleSnapshot, sink: &mut S) {
    sink.emit_cbor(P::OsuPerformanceAccuracy, |b| {
        map(b, 11);
        for (key, n) in [
            ("90", 90),
            ("91", 91),
            ("92", 92),
            ("93", 93),
            ("94", 94),
            ("95", 95),
            ("96", 96),
            ("97", 97),
            ("98", 98),
            ("99", 99),
            ("100", 100),
        ] {
            field(
                b,
                key,
                &fix_decimals(s.regular.beatmap.pp_acc.get(&n).copied().unwrap_or(0.0)),
            );
        }
    });
    sink.emit_cbor(P::OsuPerformanceGraph, |b| {
        let graph = &s.regular.beatmap.graph;
        map(b, 3);
        field(b, "primary", &graph.primary);
        text(b, "series");
        array(b, graph.series.len());
        for series in &graph.series {
            map(b, 2);
            field(b, "name", series.name.as_str());
            field(b, "data", &series.data);
        }
        field(b, "xaxis", &graph.x_axis);
    });
}
