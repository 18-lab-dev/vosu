use std::cmp::Ordering;

use rosu_map::section::{
    general::GameMode,
    hit_objects::{BorrowedCurve, CurveBuffers},
};
use rosu_pp::Beatmap;
use rosu_pp::mania::{ManiaDifficultyAttributes, ManiaStrains};
use rosu_pp::model::control_point::{DifficultyPoint, TimingPoint};
use rosu_pp::model::hit_object::{HitObjectKind, HoldNote, Spinner};

use crate::fast_pow::DecayPowCache;

const DIFFICULTY_MULTIPLIER: f64 = 0.018;
const INDIVIDUAL_DECAY_BASE: f64 = 0.125;
const OVERALL_DECAY_BASE: f64 = 0.3;
const DECAY_WEIGHT: f64 = 0.9;
const SECTION_LENGTH: f64 = 400.0;
const RELEASE_THRESHOLD: f64 = 30.0;

#[derive(Clone, Copy)]
struct FastManiaObj {
    start_time: f64,
    end_time: f64,
    sort_key: i32,
    column: usize,
    is_circle: bool,
}

#[derive(Default, Clone, Copy)]
struct NoteState {
    curr_combo: u32,
    n_hold_notes: u32,
}

pub(crate) struct FastManiaGradual {
    idx: usize,
    diff_idx: usize,
    clock_rate: f64,
    is_convert: bool,
    object_limit: usize,
    objects: Vec<FastManiaObj>,
    object_end_times: Vec<f64>,
    note_state: NoteState,
    // Strain & running column state
    last_in_col: Vec<Option<(f64, f64)>>,
    max_active_end_time: f64,
    prev_diff_start_time: f64,
    individual_strains: Vec<f64>,
    highest_individual_strain: f64,
    overall_strain: f64,
    current_strain: f64,
    current_section_peak: f64,
    current_section_end: f64,
    strain_peaks: Vec<f64>,
    peaks_scratch: Vec<f64>,
    ind_pow: DecayPowCache<32, { INDIVIDUAL_DECAY_BASE.to_bits() }>,
    ovr_pow: DecayPowCache<32, { OVERALL_DECAY_BASE.to_bits() }>,
}

impl FastManiaGradual {
    pub(crate) fn new(
        map: &Beatmap,
        clock_rate: f64,
        passed_objects: usize,
        need_end_times: bool,
    ) -> Self {
        debug_assert_eq!(map.mode, GameMode::Mania);
        let total_columns_f32 = map.cs.round_ties_even().max(1.0);
        let total_columns = total_columns_f32 as usize;
        let x_divisor = 512.0 / total_columns_f32;
        let max_col = total_columns_f32 - 1.0;

        let mut objects = Vec::with_capacity(map.hit_objects.len());
        let mut curve_bufs = CurveBuffers::default();
        let mut strictly_sorted = true;
        let mut prev_key = i32::MIN;
        let mut has_prev = false;

        for h in &map.hit_objects {
            let column = (h.pos.x / x_divisor).floor().min(max_col) as usize;
            let (end_time, is_circle) = match &h.kind {
                HitObjectKind::Circle => (h.start_time, true),
                HitObjectKind::Hold(HoldNote { duration })
                | HitObjectKind::Spinner(Spinner { duration }) => (h.start_time + *duration, false),
                HitObjectKind::Slider(slider) => {
                    const BASE_SCORING_DIST: f32 = 100.0;
                    let dist = BorrowedCurve::new(
                        GameMode::Mania,
                        &slider.control_points,
                        slider.expected_dist,
                        &mut curve_bufs,
                    )
                    .dist();
                    let beat_len = timing_point_at(&map.timing_points, h.start_time)
                        .map_or(TimingPoint::DEFAULT_BEAT_LEN, |point| point.beat_len);
                    let slider_velocity = difficulty_point_at(&map.difficulty_points, h.start_time)
                        .map_or(DifficultyPoint::DEFAULT_SLIDER_VELOCITY, |point| {
                            point.slider_velocity
                        });
                    let scoring_dist =
                        f64::from(BASE_SCORING_DIST) * map.slider_multiplier * slider_velocity;
                    let velocity = scoring_dist / beat_len;
                    let duration = (slider.span_count() as f64) * dist / velocity;
                    (h.start_time + duration, false)
                }
            };
            let sort_key = h.start_time.round_ties_even() as i32;
            if has_prev && sort_key <= prev_key {
                strictly_sorted = false;
            }
            prev_key = sort_key;
            has_prev = true;
            objects.push(FastManiaObj {
                start_time: h.start_time,
                end_time,
                sort_key,
                column,
                is_circle,
            });
        }

        if !strictly_sorted {
            osu_legacy_sort_by(&mut objects, |a, b| a.sort_key.cmp(&b.sort_key));
        }

        let object_limit = passed_objects.min(objects.len());
        let object_end_times = if need_end_times {
            objects[..object_limit].iter().map(|o| o.end_time).collect()
        } else {
            Vec::new()
        };

        Self {
            idx: 0,
            diff_idx: 0,
            clock_rate,
            is_convert: map.is_convert,
            object_limit,
            objects,
            object_end_times,
            note_state: NoteState::default(),
            last_in_col: vec![None; total_columns],
            max_active_end_time: f64::NEG_INFINITY,
            prev_diff_start_time: 0.0,
            individual_strains: vec![0.0; total_columns],
            highest_individual_strain: 0.0,
            overall_strain: 1.0,
            current_strain: 0.0,
            current_section_peak: 0.0,
            current_section_end: 0.0,
            strain_peaks: Vec::with_capacity(256),
            peaks_scratch: Vec::with_capacity(256),
            ind_pow: DecayPowCache::new(),
            ovr_pow: DecayPowCache::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.idx = 0;
        self.diff_idx = 0;
        self.note_state = NoteState::default();
        self.last_in_col.fill(None);
        self.max_active_end_time = f64::NEG_INFINITY;
        self.prev_diff_start_time = 0.0;
        self.individual_strains.fill(0.0);
        self.highest_individual_strain = 0.0;
        self.overall_strain = 1.0;
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.current_section_end = 0.0;
        self.strain_peaks.clear();
        self.ind_pow.clear();
        self.ovr_pow.clear();
    }

    pub(crate) fn object_end_times(&self) -> &[f64] {
        &self.object_end_times
    }

    pub(crate) fn advance_source(&mut self) -> bool {
        if self.idx >= self.object_limit {
            return false;
        }
        self.skip_source(1);
        true
    }

    pub(crate) fn skip_source(&mut self, count: usize) {
        let target = self.idx.saturating_add(count).min(self.object_limit);
        if target == self.idx {
            return;
        }

        // Stepping object by object reaches the latest end among them, not that of the last one:
        // a long note can outlast the notes after it.
        let batch_end_time = self.objects[self.idx..target]
            .iter()
            .fold(f64::NEG_INFINITY, |latest, object| {
                latest.max(object.end_time)
            });

        while self.idx < target {
            let object = self.objects[self.idx];
            if object.is_circle {
                self.note_state.curr_combo += 1;
            } else {
                self.note_state.curr_combo +=
                    1 + ((object.end_time - object.start_time) / 100.0) as u32;
                self.note_state.n_hold_notes += 1;
            }
            self.idx += 1;
        }

        let max_diff = self.object_limit.saturating_sub(1);
        while self.diff_idx < max_diff {
            let curr = self.objects[self.diff_idx + 1];
            if curr.end_time > batch_end_time {
                break;
            }
            let end_time_scaled = curr.end_time / self.clock_rate;
            let prev = self.objects[self.diff_idx];
            self.process_diff_object(self.diff_idx, curr, prev, end_time_scaled);
            self.diff_idx += 1;
        }
    }

    pub(crate) fn skip_source_to_end(&mut self) {
        let remaining = self.object_limit.saturating_sub(self.idx);
        self.skip_source(remaining);
    }

    #[inline]
    fn process_diff_object(
        &mut self,
        diff_idx: usize,
        curr: FastManiaObj,
        prev: FastManiaObj,
        end_time: f64,
    ) {
        let start_time = curr.start_time / self.clock_rate;
        let delta_time = (curr.start_time - prev.start_time) / self.clock_rate;
        let column = curr.column;

        if diff_idx == 0 {
            self.current_section_end = (start_time / SECTION_LENGTH).ceil() * SECTION_LENGTH;
        }

        while start_time > self.current_section_end {
            self.strain_peaks.push(self.current_section_peak);
            let dt = self.current_section_end - self.prev_diff_start_time;
            let ind_decay = self.ind_pow.decay(dt);
            let ovr_decay = self.ovr_pow.decay(dt);
            self.current_section_peak =
                self.highest_individual_strain * ind_decay + self.overall_strain * ovr_decay;
            self.current_section_end += SECTION_LENGTH;
        }

        let column_strain_time =
            start_time - self.last_in_col[column].map_or(start_time, |(prev_start, _)| prev_start);

        let (is_overlapping, closest_end_time, hold_factor) =
            if self.max_active_end_time <= start_time + 1.0 && end_time >= start_time {
                (false, 0.0, 1.0)
            } else {
                let mut is_overlapping = false;
                let mut closest_end_time = (end_time - start_time).abs();
                let mut hold_factor = 1.0;

                for &(prev_start, prev_end) in self.last_in_col.iter().flatten() {
                    is_overlapping |= prev_end > start_time + 1.0
                        && end_time > prev_end + 1.0
                        && start_time > prev_start + 1.0;

                    if prev_end > end_time + 1.0 && start_time > prev_start + 1.0 {
                        hold_factor = 1.25;
                    }

                    closest_end_time = closest_end_time.min((end_time - prev_end).abs());
                }
                (is_overlapping, closest_end_time, hold_factor)
            };

        let individual_eval = 2.0 * hold_factor;
        let hold_addition = if is_overlapping {
            1.0 / (1.0 + f64::exp(0.27 * (RELEASE_THRESHOLD - closest_end_time)))
        } else {
            0.0
        };
        let overall_eval = (1.0 + hold_addition) * hold_factor;

        let col_decay = self.ind_pow.decay(column_strain_time);
        let col_strain = &mut self.individual_strains[column];
        *col_strain *= col_decay;
        *col_strain += individual_eval;
        let updated_col_strain = *col_strain;

        self.highest_individual_strain = if delta_time <= 1.0 {
            self.highest_individual_strain.max(updated_col_strain)
        } else {
            updated_col_strain
        };

        self.overall_strain *= self.ovr_pow.decay(delta_time);
        self.overall_strain += overall_eval;

        let strain_val = self.highest_individual_strain + self.overall_strain - self.current_strain;
        if !delta_time.is_finite() {
            self.current_strain *= 1.0_f64.powf(delta_time / 1000.0);
        }
        self.current_strain += strain_val;
        self.current_section_peak = self.current_section_peak.max(self.current_strain);

        self.last_in_col[column] = Some((start_time, end_time));
        if end_time > self.max_active_end_time {
            self.max_active_end_time = end_time;
        }
        self.prev_diff_start_time = start_time;
    }

    pub(crate) fn attributes(&mut self) -> ManiaDifficultyAttributes {
        self.peaks_scratch.clear();
        for &p in &self.strain_peaks {
            if p > 0.0 {
                self.peaks_scratch.push(p);
            }
        }
        if self.current_section_peak > 0.0 {
            self.peaks_scratch.push(self.current_section_peak);
        }
        self.peaks_scratch.sort_unstable_by(|a, b| b.total_cmp(a));

        let mut difficulty = 0.0;
        let mut weight = 1.0;
        for &strain in &self.peaks_scratch {
            difficulty += strain * weight;
            weight *= DECAY_WEIGHT;
        }

        ManiaDifficultyAttributes {
            stars: difficulty * DIFFICULTY_MULTIPLIER,
            max_combo: self.note_state.curr_combo,
            n_objects: self.idx as u32,
            n_hold_notes: self.note_state.n_hold_notes,
            is_convert: self.is_convert,
        }
    }

    pub(crate) fn current_strains(&self) -> ManiaStrains {
        let mut strains = Vec::with_capacity(self.strain_peaks.len() + 1);
        strains.extend_from_slice(&self.strain_peaks);
        strains.push(self.current_section_peak);
        ManiaStrains { strains }
    }

    pub(crate) fn into_strains(mut self) -> ManiaStrains {
        self.strain_peaks.push(self.current_section_peak);
        ManiaStrains {
            strains: self.strain_peaks,
        }
    }
}

fn timing_point_at(points: &[TimingPoint], time: f64) -> Option<&TimingPoint> {
    let i = points
        .binary_search_by(|probe| probe.time.total_cmp(&time))
        .unwrap_or_else(|i| i.saturating_sub(1));
    points.get(i)
}

fn difficulty_point_at(points: &[DifficultyPoint], time: f64) -> Option<&DifficultyPoint> {
    points
        .binary_search_by(|probe| probe.time.total_cmp(&time))
        .map_or_else(|i| i.checked_sub(1), Some)
        .map(|i| &points[i])
}

/// Exact replica of osu!'s `LegacySortHelper` unstable sort used for mania chord ordering.
fn osu_legacy_sort_by<T, F>(keys: &mut [T], comparer: F)
where
    F: Fn(&T, &T) -> Ordering,
{
    if keys.len() < 2 {
        return;
    }
    depth_limited_quick_sort(keys, 0, keys.len() - 1, &comparer, 32);
}

#[inline]
fn swap_if_greater<T, F>(keys: &mut [T], comparer: &F, a: usize, b: usize)
where
    F: Fn(&T, &T) -> Ordering,
{
    if a != b && comparer(&keys[a], &keys[b]).is_gt() {
        keys.swap(a, b);
    }
}

fn heap_sort<T, F>(keys: &mut [T], lo: usize, hi: usize, comparer: &F)
where
    F: Fn(&T, &T) -> Ordering,
{
    let n = hi - lo + 1;
    for i in (1..=n / 2).rev() {
        down_heap(keys, i, n, lo, comparer);
    }
    for i in (2..=n).rev() {
        keys.swap(lo, lo + i - 1);
        down_heap(keys, 1, i - 1, lo, comparer);
    }
}

fn down_heap<T, F>(keys: &mut [T], mut i: usize, n: usize, lo: usize, comparer: &F)
where
    F: Fn(&T, &T) -> Ordering,
{
    while i <= n / 2 {
        let mut child = 2 * i;
        if child < n && comparer(&keys[lo + child - 1], &keys[lo + child]).is_lt() {
            child += 1;
        }
        if !comparer(&keys[lo + i - 1], &keys[lo + child - 1]).is_lt() {
            break;
        }
        keys.swap(lo + i - 1, lo + child - 1);
        i = child;
    }
}

fn depth_limited_quick_sort<T, F>(
    keys: &mut [T],
    mut left: usize,
    mut right: usize,
    comparer: &F,
    mut depth_limit: usize,
) where
    F: Fn(&T, &T) -> Ordering,
{
    loop {
        if depth_limit == 0 {
            heap_sort(keys, left, right, comparer);
            return;
        }

        let mut i = left;
        let mut j = right;
        let middle = i + ((j - i) >> 1);

        swap_if_greater(keys, comparer, i, middle);
        swap_if_greater(keys, comparer, i, j);
        swap_if_greater(keys, comparer, middle, j);

        loop {
            while comparer(&keys[i], &keys[middle]).is_lt() {
                i += 1;
            }
            while comparer(&keys[middle], &keys[j]).is_lt() {
                j -= 1;
            }

            match i.cmp(&j) {
                Ordering::Less => keys.swap(i, j),
                Ordering::Equal => {}
                Ordering::Greater => break,
            }

            i += 1;
            j = j.saturating_sub(1);

            if i > j {
                break;
            }
        }

        depth_limit -= 1;

        if j.saturating_sub(left) <= right - i {
            if left < j {
                depth_limited_quick_sort(keys, left, j, comparer, depth_limit);
            }
            left = i;
        } else {
            if i < right {
                depth_limited_quick_sort(keys, i, right, comparer, depth_limit);
            }
            right = j;
        }

        if left >= right {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FastManiaGradual;
    use rosu_pp::{Beatmap, Difficulty, any::DifficultyAttributes};

    #[test]
    fn fast_mania_matches_rosu_pp_step_by_step_with_chords_and_holds() {
        let src = b"osu file format v14\n[General]\nMode: 3\n[Difficulty]\nCircleSize: 4\nOverallDifficulty: 8\n[TimingPoints]\n0,400,4,1,0,100,1,0\n[HitObjects]\n64,192,1000,1,0,0:0:0:0:\n192,192,1000,128,0,1500:0:0:0:0:\n320,192,1000,1,0,0:0:0:0:\n448,192,1200,1,0,0:0:0:0:\n64,192,1300,128,0,1900:0:0:0:0:\n192,192,1600,1,0,0:0:0:0:\n320,192,1800,1,0,0:0:0:0:\n448,192,2000,1,0,0:0:0:0:\n";
        let map = Beatmap::from_bytes(src).unwrap();
        for clock in [1.0, 1.5, 0.75] {
            let diff = Difficulty::new().clock_rate(clock);
            let mut rosu = rosu_pp::GradualDifficulty::new(diff, &map);
            let mut fast = FastManiaGradual::new(&map, clock, usize::MAX, true);
            assert_eq!(fast.object_end_times(), rosu.object_end_times());
            while rosu.advance() {
                assert!(fast.advance_source());
                let Some(DifficultyAttributes::Mania(expected)) = rosu.attributes() else {
                    panic!("expected mania");
                };
                assert_eq!(fast.attributes(), expected);
                let rosu_pp::any::Strains::Mania(expected_strains) = rosu.current_strains() else {
                    panic!("expected mania strains");
                };
                assert_eq!(fast.current_strains(), expected_strains);
            }
            assert!(!fast.advance_source());
        }
    }
}
