use std::f64::consts::E;

use rosu_pp::Beatmap;
use rosu_pp::model::control_point::{EffectPoint, TimingPoint};

#[inline]
pub(super) fn logistic(x: f64, midpoint: f64, mult: f64, max_val: Option<f64>) -> f64 {
    max_val.unwrap_or(1.0) / (1.0 + f64::exp(mult * (midpoint - x)))
}

#[inline]
pub(super) fn logistic_exp(exp: f64, max_val: Option<f64>) -> f64 {
    max_val.unwrap_or(1.0) / (1.0 + f64::exp(exp))
}

#[inline]
pub(super) fn reverse_lerp(x: f64, start: f64, end: f64) -> f64 {
    ((x - start) / (end - start)).clamp(0.0, 1.0)
}

#[inline]
pub(super) fn smootherstep(x: f64, start: f64, end: f64) -> f64 {
    let x = reverse_lerp(x, start, end);
    x * x * x * (x * (6.0 * x - 15.0) + 10.0)
}

#[inline]
pub(super) fn bell_curve(x: f64, mean: f64, width: f64) -> f64 {
    f64::exp(E * -((x - mean).powf(2.0) / width.powf(2.0)))
}

const MARGIN_OF_ERROR: f64 = 5.0;
const MAX_REPETITION_INTERVAL: usize = 16;

static COMMON_RATIOS: [f64; 9] = [1.0, 2.0, 0.5, 3.0, 1.0 / 3.0, 1.5, 2.0 / 3.0, 1.25, 0.8];

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum TaikoHitType {
    Center,
    Rim,
    NonHit,
}

impl TaikoHitType {
    #[inline]
    pub(super) const fn is_hit(self) -> bool {
        !matches!(self, Self::NonHit)
    }
}

#[derive(Copy, Clone, Default)]
pub(super) struct ColorFirstFlags {
    pub(super) mono_idx: u32,
    pub(super) amp_idx: u32,
    pub(super) rhp_rep_interval: u8,
    pub(super) is_mono_first: bool,
    pub(super) is_amp_first: bool,
    pub(super) is_rhp_first: bool,
}

#[derive(Copy, Clone)]
pub(super) struct RhythmGroup {
    pub(super) first_obj: usize,
    pub(super) len: usize,
    pub(super) duration: f64,
    pub(super) hit_object_interval: Option<f64>,
    pub(super) hit_object_interval_ratio: f64,
    pub(super) interval: f64,
    pub(super) pattern_interval_ratio: Option<f64>,
}

#[derive(Copy, Clone)]
pub(super) struct FastTaikoDiffObj {
    pub(super) idx: usize,
    pub(super) start_time: f64,
    pub(super) delta_time: f64,
    pub(super) hit_type: TaikoHitType,
    pub(super) note_idx: usize,
    pub(super) mono_pos: isize,
    pub(super) rhythm_ratio: f64,
    pub(super) effective_bpm: f64,
    pub(super) color_flags: ColorFirstFlags,
    pub(super) first_rhythm_group: Option<u32>,
    pub(super) prev_color_change_start: Option<f64>,
    pub(super) next_color_change_start: Option<f64>,
    pub(super) prev_mono_2_start: Option<f64>,
    pub(super) prev_mono_8_start: Option<f64>,
}

pub(super) fn build_taiko_diff_objects(
    map: &Beatmap,
    clock_rate: f64,
    global_slider_velocity: f64,
) -> (Vec<FastTaikoDiffObj>, Vec<RhythmGroup>) {
    let n_hit_objects = map.hit_objects.len();
    if n_hit_objects < 2 {
        return (Vec::new(), Vec::new());
    }

    let n_diff = n_hit_objects - 2;
    if n_diff == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut objects = Vec::with_capacity(n_diff);
    let mut note_indices = Vec::with_capacity(n_diff);
    let mut center_starts: Vec<f64> = Vec::with_capacity(n_diff / 2 + 1);
    let mut rim_starts: Vec<f64> = Vec::with_capacity(n_diff / 2 + 1);

    let mut last_start = map.hit_objects[1].start_time;
    let mut prev_delta_time: Option<f64> = None;

    for (idx, (h, &sound)) in map.hit_objects[2..]
        .iter()
        .zip(&map.hit_sounds[2..])
        .enumerate()
    {
        let hit_type = if !h.is_circle() {
            TaikoHitType::NonHit
        } else if sound.has_flag(rosu_map::section::hit_objects::hit_samples::HitSoundType::CLAP)
            || sound.has_flag(rosu_map::section::hit_objects::hit_samples::HitSoundType::WHISTLE)
        {
            TaikoHitType::Rim
        } else {
            TaikoHitType::Center
        };

        let delta_time = (h.start_time - last_start) / clock_rate;
        let rhythm_ratio = compute_rhythm_ratio(delta_time, prev_delta_time);
        prev_delta_time = Some(delta_time);
        last_start = h.start_time;

        let start_time = h.start_time / clock_rate;
        let normalized_start_time = start_time * clock_rate;

        let curr_bpm = timing_point_at(&map.timing_points, normalized_start_time)
            .map_or(120.0, TimingPoint::bpm);
        let scroll_speed = effect_point_at(&map.effect_points, normalized_start_time)
            .map_or(EffectPoint::DEFAULT_SCROLL_SPEED, |p| p.scroll_speed);
        let effective_bpm = curr_bpm * (global_slider_velocity * scroll_speed * clock_rate);

        let (note_idx, prev_mono_2_start, prev_mono_8_start) = match hit_type {
            TaikoHitType::Center => {
                let ni = note_indices.len();
                note_indices.push(idx);
                let ci = center_starts.len();
                let p2 = ci.checked_sub(2).map(|k| center_starts[k]);
                let p8 = ci.checked_sub(8).map(|k| center_starts[k]);
                center_starts.push(start_time);
                (ni, p2, p8)
            }
            TaikoHitType::Rim => {
                let ni = note_indices.len();
                note_indices.push(idx);
                let ri = rim_starts.len();
                let p2 = ri.checked_sub(2).map(|k| rim_starts[k]);
                let p8 = ri.checked_sub(8).map(|k| rim_starts[k]);
                rim_starts.push(start_time);
                (ni, p2, p8)
            }
            TaikoHitType::NonHit => (0, None, None),
        };

        objects.push(FastTaikoDiffObj {
            idx,
            start_time,
            delta_time,
            hit_type,
            note_idx,
            mono_pos: 0,
            rhythm_ratio,
            effective_bpm,
            color_flags: ColorFirstFlags::default(),
            first_rhythm_group: None,
            prev_color_change_start: None,
            next_color_change_start: None,
            prev_mono_2_start,
            prev_mono_8_start,
        });
    }

    process_color(&mut objects, &note_indices);
    let rhythm_groups = process_rhythm(&mut objects, &note_indices);

    (objects, rhythm_groups)
}

#[inline]
fn compute_rhythm_ratio(delta_time: f64, prev_delta_time: Option<f64>) -> f64 {
    let Some(prev) = prev_delta_time else {
        return 1.0;
    };
    let actual_ratio = delta_time / prev;
    let mut best_ratio = COMMON_RATIOS[0];
    let mut best_diff = (best_ratio - actual_ratio).abs();
    for &r in &COMMON_RATIOS[1..] {
        let diff = (r - actual_ratio).abs();
        if diff.total_cmp(&best_diff).is_lt() {
            best_diff = diff;
            best_ratio = r;
        }
    }
    best_ratio
}

fn process_color(objects: &mut [FastTaikoDiffObj], note_indices: &[usize]) {
    if objects.is_empty() {
        return;
    }

    // 1. MonoStreaks: contiguous ranges of `objects`.
    let mut mono_streaks: Vec<(usize, usize)> = Vec::with_capacity(objects.len() / 2 + 1);
    let mut ms_start = 0usize;
    for i in 1..objects.len() {
        let curr = &objects[i];
        let same_as_prev_note = curr
            .note_idx
            .checked_sub(1)
            .and_then(|ni| note_indices.get(ni))
            .is_some_and(|&prev_obj_idx| objects[prev_obj_idx].hit_type == curr.hit_type);
        if !same_as_prev_note {
            mono_streaks.push((ms_start, i));
            ms_start = i;
        }
    }
    mono_streaks.push((ms_start, objects.len()));

    // Assign mono_pos and prev/next color change start times.
    for &(start, end) in &mono_streaks {
        let first_note_idx = objects[start].note_idx;
        let last_note_idx = objects[end - 1].note_idx;
        let prev_cc = first_note_idx
            .checked_sub(1)
            .and_then(|ni| note_indices.get(ni))
            .map(|&oi| objects[oi].start_time);
        let next_cc = note_indices
            .get(last_note_idx + 1)
            .map(|&oi| objects[oi].start_time);

        for (offset, obj) in objects[start..end].iter_mut().enumerate() {
            obj.mono_pos = offset as isize;
            obj.prev_color_change_start = prev_cc;
            obj.next_color_change_start = next_cc;
        }
    }

    // 2. AlternatingMonoPatterns: contiguous ranges of `mono_streaks`.
    let mut amps: Vec<(usize, usize)> = Vec::with_capacity(mono_streaks.len() / 2 + 1);
    let mut amp_start = 0usize;
    let mut prev_run_len = mono_streaks[0].1 - mono_streaks[0].0;
    for (i, &(s, e)) in mono_streaks.iter().enumerate().skip(1) {
        let run_len = e - s;
        if run_len != prev_run_len {
            amps.push((amp_start, i));
            amp_start = i;
        }
        prev_run_len = run_len;
    }
    amps.push((amp_start, mono_streaks.len()));

    let amp_is_rep = |a: usize, b: usize| -> bool {
        let (a_s, a_e) = amps[a];
        let (b_s, b_e) = amps[b];
        let a_ms0 = mono_streaks[a_s];
        let b_ms0 = mono_streaks[b_s];
        (a_ms0.1 - a_ms0.0) == (b_ms0.1 - b_ms0.0)
            && (a_e - a_s) == (b_e - b_s)
            && objects[a_ms0.0].hit_type == objects[b_ms0.0].hit_type
    };

    // 3. RepeatingHitPatterns: contiguous ranges of `amps`.
    let mut rhps: Vec<(usize, usize)> = Vec::with_capacity(amps.len());
    let mut pos = 0usize;
    while pos < amps.len() {
        let start = pos;
        if pos + 2 < amps.len() && amp_is_rep(pos, pos + 2) {
            while pos + 2 < amps.len() && amp_is_rep(pos, pos + 2) {
                pos += 1;
            }
            pos += 2;
        } else {
            pos += 1;
        }
        rhps.push((start, pos));
    }

    let rhp_is_rep = |a: usize, b: usize| -> bool {
        let (a_s, a_e) = rhps[a];
        let (b_s, b_e) = rhps[b];
        if (a_e - a_s) != (b_e - b_s) {
            return false;
        }
        let check = (a_e - a_s).min(2);
        for k in 0..check {
            let a_ms0 = mono_streaks[amps[a_s + k].0];
            let b_ms0 = mono_streaks[amps[b_s + k].0];
            if (a_ms0.1 - a_ms0.0) != (b_ms0.1 - b_ms0.0) {
                return false;
            }
        }
        true
    };

    // 4. Compute repetition intervals & record hierarchy indices on first hit objects.
    for (rhp_idx, &(amp_s, amp_e)) in rhps.iter().enumerate() {
        let mut rep_interval = MAX_REPETITION_INTERVAL + 1;
        let max_back = rhp_idx.min(MAX_REPETITION_INTERVAL - 1);
        for interval in 1..=max_back {
            if rhp_is_rep(rhp_idx, rhp_idx - interval) {
                rep_interval = interval;
                break;
            }
        }
        let rep_u8 = rep_interval as u8;
        let rhp_first_obj = mono_streaks[amps[amp_s].0].0;
        objects[rhp_first_obj].color_flags.is_rhp_first = true;
        objects[rhp_first_obj].color_flags.rhp_rep_interval = rep_u8;

        for (amp_local_idx, &(ms_s, ms_e)) in amps[amp_s..amp_e].iter().enumerate() {
            let amp_first_obj = mono_streaks[ms_s].0;
            objects[amp_first_obj].color_flags.is_amp_first = true;
            objects[amp_first_obj].color_flags.amp_idx = amp_local_idx as u32;
            objects[amp_first_obj].color_flags.rhp_rep_interval = rep_u8;

            for (ms_local_idx, &(obj_s, _)) in mono_streaks[ms_s..ms_e].iter().enumerate() {
                let flags = &mut objects[obj_s].color_flags;
                flags.is_mono_first = true;
                flags.mono_idx = ms_local_idx as u32;
                flags.amp_idx = amp_local_idx as u32;
                flags.rhp_rep_interval = rep_u8;
            }
        }
    }
}

fn next_group_end(start: usize, len: usize, interval_at: &impl Fn(usize) -> f64) -> usize {
    let mut i = start + 1;
    while i < len.saturating_sub(1) {
        let curr_iv = interval_at(i);
        let next_iv = interval_at(i + 1);
        let diff = (curr_iv - next_iv).abs();
        if diff > MARGIN_OF_ERROR || diff.is_nan() {
            if next_iv > curr_iv + MARGIN_OF_ERROR {
                i += 1;
            }
            return i;
        }
        i += 1;
    }
    if len > 2 && i < len && (interval_at(len - 1) - interval_at(len - 2)).abs() <= MARGIN_OF_ERROR
    {
        i += 1;
    }
    i
}

fn group_ranges_by_interval(len: usize, interval_at: impl Fn(usize) -> f64) -> Vec<(usize, usize)> {
    let mut ranges = Vec::with_capacity(len / 2 + 1);
    let mut i = 0usize;
    while i < len {
        let end = next_group_end(i, len, &interval_at);
        ranges.push((i, end));
        i = end;
    }
    ranges
}

fn normalized_second_delta(
    note_slice: &[usize],
    objects: &[FastTaikoDiffObj],
    scratch: &mut Vec<f64>,
) -> f64 {
    let target = objects[note_slice[1]].delta_time;
    let target_bits = target.to_bits();
    scratch.clear();
    for &oi in note_slice {
        let dt = objects[oi].delta_time;
        if let Err(pos) = scratch.binary_search_by(|probe| probe.total_cmp(&dt)) {
            scratch.insert(pos, dt);
        }
    }
    let mut cluster_start = 0usize;
    while cluster_start < scratch.len() {
        let base = scratch[cluster_start];
        let mut cluster_end = cluster_start + 1;
        while cluster_end < scratch.len() && (scratch[cluster_end] - base).abs() <= MARGIN_OF_ERROR
        {
            cluster_end += 1;
        }
        let cluster = &scratch[cluster_start..cluster_end];
        if cluster.iter().any(|v| v.to_bits() == target_bits) {
            let mid = cluster.len() / 2;
            let median = if cluster.len().is_multiple_of(2) {
                (cluster[mid - 1] + cluster[mid]) / 2.0
            } else {
                cluster[mid]
            };
            return median.round_ties_even();
        }
        cluster_start = cluster_end;
    }
    target.round_ties_even()
}

fn process_rhythm(objects: &mut [FastTaikoDiffObj], note_indices: &[usize]) -> Vec<RhythmGroup> {
    if note_indices.is_empty() {
        return Vec::new();
    }

    let rg_ranges =
        group_ranges_by_interval(note_indices.len(), |k| objects[note_indices[k]].delta_time);
    let mut rhythm_groups: Vec<RhythmGroup> = Vec::with_capacity(rg_ranges.len());
    let mut dt_scratch: Vec<f64> = Vec::with_capacity(16);

    for (start, end) in rg_ranges {
        let slice = &note_indices[start..end];
        let first_obj = slice[0];
        let last_obj = slice[slice.len() - 1];
        let duration = objects[last_obj].start_time - objects[first_obj].start_time;

        let prev_rg = rhythm_groups.last();
        let hit_object_interval = if slice.len() > 1 {
            let modal_delta = normalized_second_delta(slice, objects, &mut dt_scratch);
            if let Some(prev_delta) = prev_rg.and_then(|p| p.hit_object_interval)
                && (modal_delta - prev_delta).abs() <= MARGIN_OF_ERROR
            {
                Some(prev_delta)
            } else {
                Some(modal_delta)
            }
        } else {
            None
        };

        let hit_object_interval_ratio = match (
            prev_rg.and_then(|p| p.hit_object_interval),
            hit_object_interval,
        ) {
            (Some(prev_iv), Some(curr_iv)) => curr_iv / prev_iv,
            _ => 1.0,
        };

        let interval = if let Some(prev) = prev_rg {
            let prev_start = objects[prev.first_obj].start_time;
            let curr_start = objects[first_obj].start_time;
            if (curr_start - prev_start).abs() <= MARGIN_OF_ERROR {
                0.0
            } else {
                curr_start - prev_start
            }
        } else {
            f64::INFINITY
        };

        let rg_idx = rhythm_groups.len() as u32;
        objects[first_obj].first_rhythm_group = Some(rg_idx);
        rhythm_groups.push(RhythmGroup {
            first_obj,
            len: slice.len(),
            duration,
            hit_object_interval,
            hit_object_interval_ratio,
            interval,
            pattern_interval_ratio: None,
        });
    }

    let pg_ranges = group_ranges_by_interval(rhythm_groups.len(), |k| rhythm_groups[k].interval);
    let mut prev_pg_interval: Option<f64> = None;
    for (pg_start, pg_end) in pg_ranges {
        let group_iv = if pg_end - pg_start > 1 {
            rhythm_groups[pg_start + 1].interval
        } else {
            rhythm_groups[pg_start].interval
        };
        let ratio = prev_pg_interval.map_or(1.0, |prev| group_iv / prev);
        prev_pg_interval = Some(group_iv);
        rhythm_groups[pg_start].pattern_interval_ratio = Some(ratio);
    }

    rhythm_groups
}

fn timing_point_at(points: &[TimingPoint], time: f64) -> Option<&TimingPoint> {
    let i = points
        .binary_search_by(|probe| probe.time.total_cmp(&time))
        .unwrap_or_else(|i| i.saturating_sub(1));
    points.get(i)
}

fn effect_point_at(points: &[EffectPoint], time: f64) -> Option<&EffectPoint> {
    points
        .binary_search_by(|probe| probe.time.total_cmp(&time))
        .map_or_else(|i| i.checked_sub(1), Some)
        .map(|i| &points[i])
}
