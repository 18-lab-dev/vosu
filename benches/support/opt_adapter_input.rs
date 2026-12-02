#[expect(
    dead_code,
    reason = "only the common source snapshot builder is needed"
)]
#[path = "adapter/input.rs"]
mod base;

use std::sync::Arc;
use vosu_osu_model::states::HitErrorArray;
use vosu_osu_state::StateBundleSnapshot;

pub fn delta(index: usize, offset: i64) -> f64 {
    // Binary-exact fractions exercise numeric serialization without platform drift.
    (offset + index as i64 % 63 - 31) as f64 * 0.125
}

pub fn snapshot(score: i64, offset: i64, len: usize) -> Arc<StateBundleSnapshot> {
    let mut state = base::snapshot(score as f64, 41 + offset);
    let state_mut = Arc::get_mut(&mut state).unwrap();
    let regular = Arc::get_mut(&mut state_mut.regular).unwrap();
    regular.global.game_folder = "/not-for-wire/private-game-dir".into();
    regular.gameplay.accuracy = 98.765625;
    let precise = Arc::get_mut(&mut state_mut.precise).unwrap();
    // All four schemas observe the combined history. Precise does NOT read the
    // press/release/key/offset histories, so do not attach 7,500 of those too.
    precise.hit_errors = Arc::new(HitErrorArray {
        all: (0..len).map(|i| delta(i, offset)).collect(),
        ..HitErrorArray::default()
    });
    state
}
