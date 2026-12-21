use std::f64::consts::PI;
use std::sync::LazyLock;

use rosu_pp::osu::{OsuDifficultyAttributes, OsuStrains};

use super::aim::{FastAim, StrainPeak};
use super::evaluators::{
    compute_doubletapness, eval_agility, eval_flashlight, eval_flow_aim, eval_rhythm,
    eval_snap_aim, eval_speed, logistic, norm, smootherstep,
};
use super::objects::{NORMALIZED_DIAMETER, NORMALIZED_RADIUS, OsuDiffObj, reverse_lerp};
use crate::fast_pow::{DecayPowCache, OsuAdjDtCache};

const PERFORMANCE_BASE_MULTIPLIER: f64 = 1.12;
const SECTION_LENGTH: f64 = 400.0;
const WEIGHT_TABLE_LEN: usize = 4096;

struct HarmonicWeightTable {
    weights: Box<[f64]>,
    prefix_sums: Box<[f64]>,
}

impl HarmonicWeightTable {
    fn build(numerator: f64) -> Self {
        let mut weights = Vec::with_capacity(WEIGHT_TABLE_LEN);
        let mut prefix_sums = Vec::with_capacity(WEIGHT_TABLE_LEN + 1);
        prefix_sums.push(0.0);
        let mut sum = 0.0;
        for i in 0..WEIGHT_TABLE_LEN {
            let idx = i as f64;
            let harmonic = numerator / (1.0 + idx);
            let weight = (1.0 + harmonic) / (idx.powf(0.9) + 1.0 + harmonic);
            weights.push(weight);
            sum += weight;
            prefix_sums.push(sum);
        }
        Self {
            weights: weights.into_boxed_slice(),
            prefix_sums: prefix_sums.into_boxed_slice(),
        }
    }

    #[inline]
    fn fold_sorted(&self, sorted_desc: &[f64], numerator: f64) -> (f64, f64) {
        let n = sorted_desc.len();
        if n <= WEIGHT_TABLE_LEN {
            let mut diff = 0.0;
            for (&val, &w) in sorted_desc.iter().zip(&self.weights[..n]) {
                diff += val * w;
            }
            return (diff, self.prefix_sums[n]);
        }
        let mut diff = 0.0;
        for (&val, &w) in sorted_desc[..WEIGHT_TABLE_LEN]
            .iter()
            .zip(self.weights.iter())
        {
            diff += val * w;
        }
        let mut wsum = self.prefix_sums[WEIGHT_TABLE_LEN];
        for (offset, &val) in sorted_desc[WEIGHT_TABLE_LEN..].iter().enumerate() {
            let idx = (WEIGHT_TABLE_LEN + offset) as f64;
            let harmonic = numerator / (1.0 + idx);
            let w = (1.0 + harmonic) / (idx.powf(0.9) + 1.0 + harmonic);
            diff += val * w;
            wsum += w;
        }
        (diff, wsum)
    }
}

static SPEED_WEIGHT_TABLE: LazyLock<HarmonicWeightTable> =
    LazyLock::new(|| HarmonicWeightTable::build(20.0));
static READING_WEIGHT_TABLE: LazyLock<HarmonicWeightTable> =
    LazyLock::new(|| HarmonicWeightTable::build(1.0));
static COS_READING_CAP: LazyLock<f64> = LazyLock::new(|| (3.0 * (PI / 6.0)).cos());

#[derive(Copy, Clone)]
pub(crate) struct OsuSkillModFlags {
    pub(crate) fl: bool,
    pub(crate) hd: bool,
    pub(crate) hd_for_opacity: bool,
    pub(crate) td: bool,
    pub(crate) rx: bool,
    pub(crate) ap: bool,
    pub(crate) attraction_strength: Option<f64>,
    pub(crate) deflate_start_scale: Option<f64>,
}

struct FastSpeed {
    has_autopilot: bool,
    has_relax: bool,
    hit_window: f64,
    current_strain: f64,
    compat_current_strain: f64,
    compat_current_section_peak: f64,
    compat_strain_peaks: Vec<f64>,
    object_difficulties: Vec<f64>,
    slider_strains: Vec<f64>,
    doubletap_cache: Vec<f64>,
}

impl FastSpeed {
    fn new(hit_window: f64, flags: OsuSkillModFlags) -> Self {
        Self {
            has_autopilot: flags.ap,
            has_relax: flags.rx,
            hit_window,
            current_strain: 0.0,
            compat_current_strain: 0.0,
            compat_current_section_peak: 0.0,
            compat_strain_peaks: Vec::with_capacity(64),
            object_difficulties: Vec::with_capacity(256),
            slider_strains: Vec::with_capacity(64),
            doubletap_cache: Vec::with_capacity(256),
        }
    }

    fn reset(&mut self) {
        self.current_strain = 0.0;
        self.compat_current_strain = 0.0;
        self.compat_current_section_peak = 0.0;
        self.compat_strain_peaks.clear();
        self.object_difficulties.clear();
        self.slider_strains.clear();
        self.doubletap_cache.clear();
    }

    #[inline]
    fn step_section(&mut self, decay_015: f64) {
        self.compat_strain_peaks
            .push(self.compat_current_section_peak);
        self.compat_current_section_peak = self.compat_current_strain * decay_015;
    }

    fn finish_process(&mut self, curr: &OsuDiffObj, objects: &[OsuDiffObj], decay_03: f64) {
        let total_strain = if self.has_relax {
            0.0
        } else {
            let doubletap = compute_doubletapness(curr, objects.get(curr.idx + 1), self.hit_window);
            self.doubletap_cache.push(doubletap);
            self.current_strain *= decay_03;
            let mut difficulty = eval_speed(curr, doubletap, decay_03);
            if self.has_autopilot {
                difficulty *= 0.5;
            }
            self.current_strain += difficulty * (1.0 - decay_03) * 1.16;
            self.current_strain * eval_rhythm(curr, objects, self.hit_window, &self.doubletap_cache)
        };

        if curr.is_slider {
            self.slider_strains.push(total_strain);
        }
        self.object_difficulties.push(total_strain);
        self.compat_current_section_peak = self.compat_current_section_peak.max(total_strain);
        self.compat_current_strain = total_strain;
    }

    fn eval_metrics(&self, scratch: &mut Vec<f64>) -> (f64, f64, f64, f64) {
        scratch.clear();
        for &v in &self.object_difficulties {
            if v > 0.0 {
                scratch.push(v);
            }
        }
        scratch.sort_unstable_by(|a, b| b.total_cmp(a));
        let (diff_val, weight_sum) = SPEED_WEIGHT_TABLE.fold_sorted(scratch, 20.0);

        let top_strains = if self.object_difficulties.is_empty() || weight_sum == 0.0 {
            0.0
        } else {
            let consistent_top = diff_val / weight_sum;
            if consistent_top == 0.0 {
                0.0
            } else {
                self.object_difficulties
                    .iter()
                    .map(|&v| logistic(v / consistent_top, 0.88, 10.0, Some(1.1)))
                    .sum()
            }
        };

        let top_sliders = if self.slider_strains.is_empty() || weight_sum == 0.0 {
            0.0
        } else {
            let consistent_top = diff_val / weight_sum;
            if consistent_top == 0.0 {
                0.0
            } else {
                self.slider_strains
                    .iter()
                    .map(|&v| logistic(v / consistent_top, 0.88, 10.0, Some(1.1)))
                    .sum()
            }
        };

        let relevant_notes = self
            .object_difficulties
            .iter()
            .copied()
            .reduce(f64::max)
            .filter(|&max| max > 0.0)
            .map_or(0.0, |max| {
                self.object_difficulties
                    .iter()
                    .map(|&v| (1.0 + (-(v / max * 12.0 - 6.0)).exp()).recip())
                    .sum()
            });

        (diff_val, top_strains, top_sliders, relevant_notes)
    }

    fn current_strain_peaks(&self) -> Vec<f64> {
        let mut peaks = Vec::with_capacity(self.compat_strain_peaks.len() + 1);
        peaks.extend_from_slice(&self.compat_strain_peaks);
        peaks.push(self.compat_current_section_peak);
        peaks
    }

    fn into_strain_peaks(mut self) -> Vec<f64> {
        self.compat_strain_peaks
            .push(self.compat_current_section_peak);
        self.compat_strain_peaks
    }
}

struct FastReading {
    has_hidden: bool,
    has_touch_device: bool,
    has_relax: bool,
    has_autopilot: bool,
    attraction_strength: Option<f64>,
    od_mult: f64,
    current_strain: f64,
    current_section_peak: f64,
    strain_peaks: Vec<f64>,
    object_difficulties: Vec<f64>,
    object_start_times: Vec<f64>,
    dist_factors: Vec<f64>,
    long_interval_factors: Vec<f64>,
    stack_factors: Vec<f64>,
    alt_diffs: Vec<f64>,
    cached_preempt: Option<(u64, f64)>,
}

impl FastReading {
    const READING_WINDOW_SIZE: f64 = 3_000.0;
    const DISTANCE_INFLUENCE_THRESHOLD: f64 = NORMALIZED_DIAMETER as f64 * 1.5;
    const SKILL_MULTIPLIER: f64 = 2.5;
    const STRAIN_DECAY_BASE: f64 = 0.8;
    const REDUCED_DIFFICULTY_DURATION: f64 = 60_000.0;

    fn new(flags: OsuSkillModFlags, overall_difficulty: f64) -> Self {
        Self {
            has_hidden: flags.hd_for_opacity,
            has_touch_device: flags.td,
            has_relax: flags.rx,
            has_autopilot: flags.ap,
            attraction_strength: flags.attraction_strength,
            od_mult: 0.825 + overall_difficulty.max(0.0).powf(2.2) / 1_125.0,
            current_strain: 0.0,
            current_section_peak: 0.0,
            strain_peaks: Vec::with_capacity(64),
            object_difficulties: Vec::with_capacity(256),
            object_start_times: Vec::with_capacity(256),
            dist_factors: Vec::with_capacity(256),
            long_interval_factors: Vec::with_capacity(256),
            stack_factors: Vec::with_capacity(256),
            alt_diffs: Vec::with_capacity(256),
            cached_preempt: None,
        }
    }

    fn reset(&mut self) {
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.strain_peaks.clear();
        self.object_difficulties.clear();
        self.object_start_times.clear();
        self.dist_factors.clear();
        self.long_interval_factors.clear();
        self.stack_factors.clear();
        self.alt_diffs.clear();
        self.cached_preempt = None;
    }

    #[inline]
    fn step_section(&mut self, decay_015: f64) {
        self.strain_peaks.push(self.current_section_peak);
        self.current_section_peak = self.current_strain * decay_015;
    }

    fn finish_process(&mut self, curr: &OsuDiffObj, objects: &[OsuDiffObj], adj_decay_08: f64) {
        self.object_start_times.push(curr.start_time);
        self.dist_factors.push(smootherstep(
            curr.lazy_jump_dist,
            15.0,
            Self::DISTANCE_INFLUENCE_THRESHOLD,
        ));
        self.long_interval_factors
            .push(1.0 - reverse_lerp(curr.adjusted_delta_time, 200.0, 2_000.0));
        self.stack_factors.push(smootherstep(
            curr.lazy_jump_dist,
            0.0,
            NORMALIZED_RADIUS as f64,
        ));
        self.alt_diffs.push(PI);
        if curr.idx >= 3 {
            let k = curr.idx - 3;
            if let (Some(prev_a), Some(a0), Some(a1), Some(a2)) = (
                objects[k].angle,
                objects[k + 1].angle,
                objects[k + 2].angle,
                curr.angle,
            ) {
                let raw = (a1 - prev_a).abs() + (a2 - a0).abs();
                let weight = reverse_lerp(prev_a.min(a0).to_degrees(), 20.0, 5.0)
                    * reverse_lerp(prev_a.max(a0).to_degrees(), 60.0, 120.0);
                self.alt_diffs[k] = PI + (0.1 * raw - PI) * weight;
            }
        }

        let decay = if curr.delta_time.to_bits() == curr.adjusted_delta_time.to_bits() {
            adj_decay_08
        } else {
            Self::STRAIN_DECAY_BASE.powf(curr.delta_time / 1_000.0)
        };
        self.current_strain *= decay;

        let mut difficulty = self.evaluate_difficulty(curr, objects, adj_decay_08);
        if self.has_touch_device {
            difficulty = difficulty.powf(0.89);
        }
        if let Some(strength) = self.attraction_strength {
            difficulty *= 1.0 - strength;
        }
        if self.has_relax {
            difficulty *= 0.4;
        }
        if self.has_autopilot {
            difficulty *= 0.1;
        }
        difficulty *= self.od_mult;
        self.current_strain += difficulty * (1.0 - decay) * Self::SKILL_MULTIPLIER;
        self.object_difficulties.push(self.current_strain);
        self.current_section_peak = self.current_section_peak.max(self.current_strain);
    }

    fn evaluate_difficulty(
        &mut self,
        curr: &OsuDiffObj,
        objects: &[OsuDiffObj],
        adj_decay_08: f64,
    ) -> f64 {
        if curr.is_spinner || curr.idx == 0 {
            return 0.0;
        }

        let velocity = (curr.lazy_jump_dist / curr.adjusted_delta_time).max(1.0);

        let mut current_density = 0.0;
        for next in &objects[(curr.idx + 1)..] {
            let dt = next.start_time - curr.start_time;
            if dt > Self::READING_WINDOW_SIZE
                || curr.start_time < next.start_time - next.time_preempt
            {
                break;
            }
            current_density += next.opacity_at(curr.base_start_time, false) * Self::time_nerf(dt);
        }

        let mut past_influence = 0.0;
        let min_prev_time = curr.start_time - curr.time_preempt;
        for prev in objects[..curr.idx].iter().rev() {
            let dt = curr.start_time - prev.start_time;
            if dt > Self::READING_WINDOW_SIZE || prev.start_time < min_prev_time {
                break;
            }
            past_influence += curr.opacity_at(prev.base_start_time, false)
                * self.dist_factors[prev.idx]
                * Self::time_nerf(dt);
        }

        let angle_nerf = self.constant_angle_nerf(curr, objects);

        let mut future_influence = current_density.sqrt();
        if let Some(next) = objects.get(curr.idx + 1) {
            future_influence *= smootherstep(
                next.lazy_jump_dist,
                15.0,
                Self::DISTANCE_INFLUENCE_THRESHOLD,
            );
        }

        let sum_inf = past_influence + future_influence;
        let density = if sum_inf == 0.0 {
            0.0
        } else {
            let raw_density = sum_inf.powf(1.7) * 0.4 * angle_nerf * velocity;
            if raw_density <= 2.5 {
                0.0
            } else {
                (raw_density - 2.5).powf(0.45) * 2.4
            }
        };

        let preempt_bits = curr.time_preempt.to_bits();
        let preempt_base = match self.cached_preempt {
            Some((bits, base)) if bits == preempt_bits => base,
            _ => {
                let base = ((500.0 - curr.time_preempt + (curr.time_preempt - 500.0).abs()) / 2.0)
                    .powf(2.5)
                    / 140_000.0;
                self.cached_preempt = Some((preempt_bits, base));
                base
            }
        };
        let preempt = preempt_base * (angle_nerf * velocity);

        let hidden = if self.has_hidden {
            let preempt_factor = curr.time_preempt.powf(2.2) * 0.01;
            let density_factor = (current_density + past_influence).powf(3.3) * 3.0;
            let mut hidden =
                ((preempt_factor + density_factor) * angle_nerf * velocity * 0.01).powf(0.4) * 0.28;
            let prev = &objects[curr.idx - 1];
            if curr.lazy_jump_dist == 0.0
                && curr.opacity_at(prev.base_start_time, true) == 0.0
                && prev.start_time > curr.start_time - curr.time_preempt
            {
                hidden += 0.28 * 2_500.0 / curr.adjusted_delta_time.powf(1.5);
            }
            hidden
        } else {
            0.0
        };

        norm(1.5, [preempt, hidden, density]) / (1.0 - adj_decay_08)
    }

    fn constant_angle_nerf(&self, curr: &OsuDiffObj, objects: &[OsuDiffObj]) -> f64 {
        let Some(current_angle) = curr.angle else {
            return 1.0;
        };
        const CAP_RAD: f64 = PI / 6.0;
        let cos_cap = *COS_READING_CAP;
        let mut count = 0.0;
        let mut index = 0usize;
        let mut current_time_gap = 0.0;

        while current_time_gap < 2_000.0 {
            let Some(prev_idx) = curr.idx.checked_sub(index + 1) else {
                break;
            };
            let previous = &objects[prev_idx];
            if let Some(previous_angle) = previous.angle {
                let angle_difference = (current_angle - previous_angle).abs();
                let alternating_difference = if index >= 2 {
                    self.alt_diffs[prev_idx]
                } else {
                    PI
                };
                let scaled =
                    angle_difference.min(alternating_difference) * self.stack_factors[prev_idx];
                let cos_val = if scaled >= CAP_RAD || scaled.is_nan() {
                    cos_cap
                } else {
                    (3.0 * scaled).cos()
                };
                count += cos_val * self.long_interval_factors[prev_idx];
            }

            current_time_gap = curr.start_time - previous.start_time;
            index += 1;
        }

        (2.0 / count).clamp(0.2, 1.0)
    }

    #[inline]
    fn time_nerf(delta_time: f64) -> f64 {
        (2.0 - delta_time / (Self::READING_WINDOW_SIZE / 2.0)).clamp(0.0, 1.0)
    }

    fn eval_metrics(&self, scratch: &mut Vec<f64>) -> (f64, f64) {
        scratch.clear();
        for &v in &self.object_difficulties {
            if v > 0.0 {
                scratch.push(v);
            }
        }
        let reduced_note_count = self.object_start_times.first().map_or(0, |&first| {
            let end = first + Self::REDUCED_DIFFICULTY_DURATION;
            self.object_start_times
                .iter()
                .take_while(|&&start_time| start_time <= end)
                .count()
        });
        if reduced_note_count > 0 {
            let denom = reduced_note_count as f64;
            for (index, difficulty) in scratch.iter_mut().take(reduced_note_count).enumerate() {
                let scale = (1.0 + 9.0 * (index as f64 / denom).clamp(0.0, 1.0)).log10();
                *difficulty *= scale;
            }
        }
        scratch.sort_unstable_by(|a, b| b.total_cmp(a));
        // The reduction scales the first note to zero, and a zero carries no weight.
        while scratch.last() == Some(&0.0) {
            scratch.pop();
        }
        let (diff_val, weight_sum) = READING_WEIGHT_TABLE.fold_sorted(scratch, 1.0);

        let top_notes = if self.object_difficulties.is_empty() || weight_sum == 0.0 {
            0.0
        } else {
            let consistent = diff_val / weight_sum;
            if consistent == 0.0 {
                0.0
            } else {
                self.object_difficulties
                    .iter()
                    .map(|&v| logistic(v / consistent, 1.15, 5.0, Some(1.1)))
                    .sum()
            }
        };
        (diff_val, top_notes)
    }

    fn current_strain_peaks(&self) -> Vec<f64> {
        let mut peaks = Vec::with_capacity(self.strain_peaks.len() + 1);
        peaks.extend_from_slice(&self.strain_peaks);
        peaks.push(self.current_section_peak);
        peaks
    }

    fn into_strain_peaks(mut self) -> Vec<f64> {
        self.strain_peaks.push(self.current_section_peak);
        self.strain_peaks
    }
}

struct FastFlashlight {
    enabled: bool,
    has_hidden: bool,
    hidden_for_opacity: bool,
    has_touch_device: bool,
    has_relax: bool,
    has_autopilot: bool,
    attraction_strength: Option<f64>,
    deflate_mult: f64,
    od_mult: f64,
    scaling_factor: f64,
    total_objects: usize,
    current_strain: f64,
    current_section_peak: f64,
    strain_peaks: Vec<f64>,
}

impl FastFlashlight {
    const SKILL_MULTIPLIER: f64 = 0.058;

    fn new(
        flags: OsuSkillModFlags,
        radius: f64,
        total_objects: usize,
        overall_difficulty: f64,
    ) -> Self {
        let deflate_mult = flags
            .deflate_start_scale
            .map_or(1.0, |s| reverse_lerp(s, 11.0, 1.0).clamp(0.1, 1.0));
        Self {
            enabled: flags.fl,
            has_hidden: flags.hd,
            hidden_for_opacity: flags.hd_for_opacity,
            has_touch_device: flags.td,
            has_relax: flags.rx,
            has_autopilot: flags.ap,
            attraction_strength: flags.attraction_strength,
            deflate_mult,
            od_mult: 0.985 + overall_difficulty.max(0.0).powi(2) / 4_000.0,
            scaling_factor: 52.0 / radius,
            total_objects,
            current_strain: 0.0,
            current_section_peak: 0.0,
            strain_peaks: if flags.fl {
                Vec::with_capacity(64)
            } else {
                Vec::new()
            },
        }
    }

    fn reset(&mut self) {
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.strain_peaks.clear();
    }

    #[inline]
    fn step_section(&mut self, decay_015: f64) {
        if !self.enabled {
            return;
        }
        self.strain_peaks.push(self.current_section_peak);
        self.current_section_peak = self.current_strain * decay_015;
    }

    fn finish_process(&mut self, curr: &OsuDiffObj, objects: &[OsuDiffObj]) {
        if !self.enabled {
            return;
        }
        self.current_strain *= 0.15_f64.powf(curr.delta_time / 1_000.0);
        let mut difficulty = eval_flashlight(
            curr,
            objects,
            self.scaling_factor,
            self.hidden_for_opacity,
            self.has_hidden,
        );
        if self.has_touch_device {
            difficulty = difficulty.powf(0.9);
        }
        if let Some(strength) = self.attraction_strength {
            difficulty *= 1.0 - strength;
        }
        if self.deflate_mult != 1.0 {
            difficulty *= self.deflate_mult;
        }
        if self.has_relax {
            difficulty *= 0.7;
        }
        if self.has_autopilot {
            difficulty *= 0.4;
        }
        difficulty *= self.od_mult;
        self.current_strain += difficulty * Self::SKILL_MULTIPLIER;
        self.current_section_peak = self.current_section_peak.max(self.current_strain);
    }

    fn difficulty_value(&self) -> f64 {
        if !self.enabled {
            return 0.0;
        }
        let mut sum: f64 = self.strain_peaks.iter().sum::<f64>() + self.current_section_peak;
        let total = self.total_objects as f64;
        sum *= 0.7
            + 0.1 * (total / 200.0).min(1.0)
            + if self.total_objects > 200 {
                0.2 * ((total - 200.0) / 200.0).min(1.0)
            } else {
                0.0
            };
        sum
    }

    fn current_strain_peaks(&self) -> Vec<f64> {
        if !self.enabled {
            return Vec::new();
        }
        let mut peaks = Vec::with_capacity(self.strain_peaks.len() + 1);
        peaks.extend_from_slice(&self.strain_peaks);
        peaks.push(self.current_section_peak);
        peaks
    }

    fn into_strain_peaks(mut self) -> Vec<f64> {
        if !self.enabled {
            return Vec::new();
        }
        self.strain_peaks.push(self.current_section_peak);
        self.strain_peaks
    }
}

pub(crate) struct OsuSkills {
    shared_section_end: f64,
    scb_pow_15: f64,
    scb_sqrt: f64,
    prev_dt_pow_145: f64,
    aim: FastAim,
    aim_no_sliders: FastAim,
    speed: FastSpeed,
    flashlight: FastFlashlight,
    reading: FastReading,
    aim_scratch: Vec<StrainPeak>,
    f64_scratch: Vec<f64>,
    adj_dt_cache: OsuAdjDtCache<32>,
    section_decay_015: DecayPowCache<16, { 0.15_f64.to_bits() }>,
}

impl OsuSkills {
    pub(crate) fn new(
        flags: OsuSkillModFlags,
        radius: f64,
        great_hit_window: f64,
        total_objects: usize,
    ) -> Self {
        let hit_window = 2.0 * great_hit_window;
        let overall_difficulty = (79.5 - great_hit_window) / 6.0;
        let small_circle_bonus = (1.0 + (30.0 - radius) / 70.0).max(1.0);
        Self {
            shared_section_end: 0.0,
            scb_pow_15: small_circle_bonus.powf(1.5),
            scb_sqrt: small_circle_bonus.sqrt(),
            prev_dt_pow_145: 0.0,
            aim: FastAim::new(flags, overall_difficulty),
            aim_no_sliders: FastAim::new(flags, overall_difficulty),
            speed: FastSpeed::new(hit_window, flags),
            flashlight: FastFlashlight::new(flags, radius, total_objects, overall_difficulty),
            reading: FastReading::new(flags, overall_difficulty),
            aim_scratch: Vec::with_capacity(256),
            f64_scratch: Vec::with_capacity(256),
            adj_dt_cache: OsuAdjDtCache::new(),
            section_decay_015: DecayPowCache::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.shared_section_end = 0.0;
        self.prev_dt_pow_145 = 0.0;
        self.aim.reset();
        self.aim_no_sliders.reset();
        self.speed.reset();
        self.flashlight.reset();
        self.reading.reset();
        self.adj_dt_cache.clear();
        self.section_decay_015.clear();
    }

    pub(crate) fn process(&mut self, curr: &OsuDiffObj, objects: &[OsuDiffObj]) {
        if curr.idx == 0 {
            self.shared_section_end = (curr.start_time / SECTION_LENGTH).ceil() * SECTION_LENGTH;
        }
        let prev_start_time = curr
            .idx
            .checked_sub(1)
            .map_or(0.0, |i| objects[i].start_time);

        // Shared 400ms fixed-section stepping (all 5 skills use 0.15_f64.powf for section decay!).
        while curr.start_time > self.shared_section_end {
            let decay_015 = self
                .section_decay_015
                .decay(self.shared_section_end - prev_start_time);
            self.aim.step_fixed_section(decay_015);
            self.aim_no_sliders.step_fixed_section(decay_015);
            self.speed.step_section(decay_015);
            self.flashlight.step_section(decay_015);
            self.reading.step_section(decay_015);
            self.shared_section_end += SECTION_LENGTH;
        }

        let dt_vals = self.adj_dt_cache.get_or_compute(curr.adjusted_delta_time);
        let prev_dt_pow = self.prev_dt_pow_145;
        self.prev_dt_pow_145 = dt_vals.dt_pow_145;

        // Compute aim & aim_no_sliders with shared agility and circle fast-path!
        let decay_02 = dt_vals.decay_02;
        if self.aim.has_autopilot {
            self.aim
                .finish_process(curr, prev_start_time, 0.0, decay_02);
            self.aim_no_sliders
                .finish_process(curr, prev_start_time, 0.0, decay_02);
        } else {
            let agility = eval_agility(curr, objects, decay_02, self.scb_pow_15) * 2.35;
            let same_slider_inputs = !curr.is_slider
                && curr.idx > 1
                && !objects[curr.idx - 1].is_slider
                && curr.lazy_jump_dist.to_bits() == curr.jump_dist.to_bits()
                && objects[curr.idx - 1].lazy_jump_dist.to_bits()
                    == objects[curr.idx - 1].jump_dist.to_bits();

            if same_slider_inputs {
                let snap = eval_snap_aim(
                    curr,
                    objects,
                    true,
                    dt_vals.dt_pow_145,
                    prev_dt_pow,
                    dt_vals.snap_denom,
                ) * 70.9;
                let flow = eval_flow_aim(curr, objects, true, self.scb_sqrt) * 242.0;
                let adj = self.aim.combine_eval(snap, agility, flow);
                self.aim
                    .finish_process(curr, prev_start_time, adj, decay_02);
                self.aim_no_sliders
                    .finish_process(curr, prev_start_time, adj, decay_02);
            } else {
                let snap_s = eval_snap_aim(
                    curr,
                    objects,
                    true,
                    dt_vals.dt_pow_145,
                    prev_dt_pow,
                    dt_vals.snap_denom,
                ) * 70.9;
                let flow_s = eval_flow_aim(curr, objects, true, self.scb_sqrt) * 242.0;
                let adj_s = self.aim.combine_eval(snap_s, agility, flow_s);
                self.aim
                    .finish_process(curr, prev_start_time, adj_s, decay_02);

                let snap_n = eval_snap_aim(
                    curr,
                    objects,
                    false,
                    dt_vals.dt_pow_145,
                    prev_dt_pow,
                    dt_vals.snap_denom,
                ) * 70.9;
                let flow_n = eval_flow_aim(curr, objects, false, self.scb_sqrt) * 242.0;
                let adj_n = self.aim_no_sliders.combine_eval(snap_n, agility, flow_n);
                self.aim_no_sliders
                    .finish_process(curr, prev_start_time, adj_n, decay_02);
            }
        }

        self.speed.finish_process(curr, objects, dt_vals.decay_03);
        self.flashlight.finish_process(curr, objects);
        self.reading.finish_process(curr, objects, dt_vals.decay_08);
    }

    pub(crate) fn eval(&mut self, attrs: &mut OsuDifficultyAttributes) {
        let aim_diff = self.aim.difficulty_value(&mut self.aim_scratch);
        let aim_difficult_strain_count = self.aim.count_top_weighted_strains(aim_diff);
        let difficult_sliders = self.aim.get_difficult_sliders();

        let aim_no_sliders_diff = self.aim_no_sliders.difficulty_value(&mut self.aim_scratch);
        let aim_ns_top_sliders = self
            .aim_no_sliders
            .count_top_weighted_sliders(aim_no_sliders_diff);
        let aim_ns_diff_strains = self
            .aim_no_sliders
            .count_top_weighted_strains(aim_no_sliders_diff);
        let aim_top_weighted_slider_factor =
            aim_ns_top_sliders / (aim_ns_diff_strains - aim_ns_top_sliders).max(1.0);

        let aim_diff_pow = aim_diff.powf(0.63);
        let slider_factor = if aim_diff > 0.0 {
            aim_no_sliders_diff.powf(0.63) / aim_diff_pow
        } else {
            1.0
        };

        let (speed_diff, speed_diff_strains, speed_top_sliders, speed_note_count) =
            self.speed.eval_metrics(&mut self.f64_scratch);
        let (reading_diff, reading_diff_notes) = self.reading.eval_metrics(&mut self.f64_scratch);

        let speed_top_weighted_slider_factor =
            speed_top_sliders / (speed_diff_strains - speed_top_sliders).max(1.0);

        let aim_rating = aim_diff_pow * 0.02275;
        let speed_rating = speed_diff.sqrt() * 0.0675;
        let reading_rating = reading_diff.sqrt() * 0.0675;
        let flashlight_rating = if self.flashlight.enabled {
            self.flashlight.difficulty_value().sqrt() * 0.0675
        } else {
            0.0
        };

        let base_aim = 4.0 * aim_rating.powi(3);
        let base_speed = 4.0 * speed_rating.powi(3);
        let base_fl = 25.0 * flashlight_rating.powf(2.0);
        let base_reading = 4.0 * reading_rating.powi(3);
        let base_cognition = sum_cognition_difficulty(base_reading, base_fl);

        let base_perf =
            (base_aim.powf(1.1) + base_speed.powf(1.1) + base_cognition.powf(1.1)).powf(1.0 / 1.1);
        let star_rating = (base_perf * PERFORMANCE_BASE_MULTIPLIER).cbrt();

        attrs.aim = aim_rating;
        attrs.aim_difficult_slider_count = difficult_sliders;
        attrs.speed = speed_rating;
        attrs.flashlight = flashlight_rating;
        attrs.reading = reading_rating;
        attrs.slider_factor = slider_factor;
        attrs.aim_top_weighted_slider_factor = aim_top_weighted_slider_factor;
        attrs.speed_top_weighted_slider_factor = speed_top_weighted_slider_factor;
        attrs.aim_difficult_strain_count = aim_difficult_strain_count;
        attrs.speed_difficult_strain_count = speed_diff_strains;
        attrs.reading_difficult_note_count = reading_diff_notes;
        attrs.stars = star_rating;
        attrs.speed_note_count = speed_note_count;
    }

    pub(crate) fn current_strains(&self) -> OsuStrains {
        OsuStrains {
            aim: self.aim.current_strain_peaks(),
            aim_no_sliders: self.aim_no_sliders.current_strain_peaks(),
            speed: self.speed.current_strain_peaks(),
            flashlight: self.flashlight.current_strain_peaks(),
            reading: self.reading.current_strain_peaks(),
        }
    }

    pub(crate) fn into_strains(self) -> OsuStrains {
        OsuStrains {
            aim: self.aim.into_strain_peaks(),
            aim_no_sliders: self.aim_no_sliders.into_strain_peaks(),
            speed: self.speed.into_strain_peaks(),
            flashlight: self.flashlight.into_strain_peaks(),
            reading: self.reading.into_strain_peaks(),
        }
    }
}

#[inline]
fn sum_cognition_difficulty(reading: f64, flashlight: f64) -> f64 {
    if reading <= 0.0 {
        return flashlight;
    }
    if flashlight <= 0.0 {
        return reading;
    }
    let flashlight_factor = (flashlight / reading).clamp(0.25, 1.0);
    (reading.powf(1.1) + (flashlight * flashlight_factor).powf(1.1)).powf(1.0 / 1.1)
}
