use std::cmp;
use std::f64::consts::{E, PI};

use rosu_pp::taiko::{TaikoDifficultyAttributes, TaikoStrains};

use super::preprocess::{
    ColorFirstFlags, FastTaikoDiffObj, RhythmGroup, bell_curve, logistic, logistic_exp,
    reverse_lerp, smootherstep,
};
use crate::fast_pow::{DecayPairCache, PureF64Cache};

const SECTION_LENGTH: f64 = 400.0;
const DECAY_WEIGHT: f64 = 0.9;
const DIFFICULTY_MULTIPLIER: f64 = 0.084_375;
const RHYTHM_SKILL_MULTIPLIER: f64 = 0.770 * DIFFICULTY_MULTIPLIER;
const READING_SKILL_MULTIPLIER: f64 = 0.100 * DIFFICULTY_MULTIPLIER;
const COLOR_SKILL_MULTIPLIER: f64 = 0.375 * DIFFICULTY_MULTIPLIER;
const STAMINA_SKILL_MULTIPLIER: f64 = 0.445 * DIFFICULTY_MULTIPLIER;

struct SkillBuf {
    current_strain: f64,
    current_section_peak: f64,
    strain_peaks: Vec<f64>,
    object_strains: Vec<f64>,
}

impl SkillBuf {
    fn new(track_objects: bool) -> Self {
        Self {
            current_strain: 0.0,
            current_section_peak: 0.0,
            strain_peaks: Vec::with_capacity(256),
            object_strains: if track_objects {
                Vec::with_capacity(256)
            } else {
                Vec::new()
            },
        }
    }

    fn reset(&mut self) {
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.strain_peaks.clear();
        self.object_strains.clear();
    }

    #[inline]
    fn step_section(&mut self, decay: f64) {
        self.strain_peaks.push(self.current_section_peak);
        self.current_section_peak = self.current_strain * decay;
    }

    #[inline]
    fn push_strain(&mut self, val: f64, track_objects: bool) {
        self.current_section_peak = self.current_section_peak.max(val);
        if track_objects {
            self.object_strains.push(val);
        }
    }

    fn difficulty_value(&self, scratch: &mut Vec<f64>) -> f64 {
        scratch.clear();
        for &p in &self.strain_peaks {
            if p > 0.0 {
                scratch.push(p);
            }
        }
        if self.current_section_peak > 0.0 {
            scratch.push(self.current_section_peak);
        }
        scratch.sort_unstable_by(|a, b| b.total_cmp(a));
        let mut difficulty = 0.0;
        let mut weight = 1.0;
        for &strain in scratch.iter() {
            difficulty += strain * weight;
            weight *= DECAY_WEIGHT;
        }
        difficulty
    }

    fn current_peaks(&self) -> Vec<f64> {
        let mut peaks = Vec::with_capacity(self.strain_peaks.len() + 1);
        peaks.extend_from_slice(&self.strain_peaks);
        peaks.push(self.current_section_peak);
        peaks
    }

    fn into_peaks(mut self) -> Vec<f64> {
        self.strain_peaks.push(self.current_section_peak);
        self.strain_peaks
    }
}

pub(super) struct FastTaikoSkills {
    is_convert: bool,
    great_hit_window: f64,
    shared_section_end: f64,
    rhythm: SkillBuf,
    reading: SkillBuf,
    reading_inner_strain: f64,
    color: SkillBuf,
    stamina: SkillBuf,
    single_color_stamina: SkillBuf,
    peaks_scratch: Vec<f64>,
    combined_scratch: Vec<f64>,
    decay_cache: DecayPairCache<32, { 0.4_f64.to_bits() }, { 0.8_f64.to_bits() }>,
    ratio_cache: PureF64Cache<16>,
}

impl FastTaikoSkills {
    pub(super) fn new(is_convert: bool, great_hit_window: f64) -> Self {
        Self {
            is_convert,
            great_hit_window,
            shared_section_end: 0.0,
            rhythm: SkillBuf::new(true),
            reading: SkillBuf::new(true),
            reading_inner_strain: 0.0,
            color: SkillBuf::new(true),
            stamina: SkillBuf::new(true),
            single_color_stamina: SkillBuf::new(false),
            peaks_scratch: Vec::with_capacity(256),
            combined_scratch: Vec::with_capacity(256),
            decay_cache: DecayPairCache::new(),
            ratio_cache: PureF64Cache::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.shared_section_end = 0.0;
        self.rhythm.reset();
        self.reading.reset();
        self.reading_inner_strain = 0.0;
        self.color.reset();
        self.stamina.reset();
        self.single_color_stamina.reset();
        self.decay_cache.clear();
        self.ratio_cache.clear();
    }

    pub(super) fn process(
        &mut self,
        curr: &FastTaikoDiffObj,
        objects: &[FastTaikoDiffObj],
        rhythm_groups: &[RhythmGroup],
    ) {
        if curr.idx == 0 {
            self.shared_section_end = (curr.start_time / SECTION_LENGTH).ceil() * SECTION_LENGTH;
        }
        let prev_start_time = curr
            .idx
            .checked_sub(1)
            .map_or(0.0, |i| objects[i].start_time);

        while curr.start_time > self.shared_section_end {
            let (decay_04, decay_08) = self
                .decay_cache
                .decay_pair(self.shared_section_end - prev_start_time);
            self.rhythm.step_section(decay_04);
            self.reading.step_section(decay_04);
            self.color.step_section(decay_08);
            self.stamina.step_section(decay_04);
            self.single_color_stamina
                .strain_peaks
                .push(self.single_color_stamina.current_section_peak);
            self.single_color_stamina.current_section_peak = 0.0;
            self.shared_section_end += SECTION_LENGTH;
        }

        let (decay_04, decay_08) = self.decay_cache.decay_pair(curr.delta_time);

        // Evaluate stamina ONCE (shared by rhythm, stamina, single_color_stamina).
        let stamina_eval = eval_stamina(curr, objects);

        // 1. Rhythm (StrainDecaySkill, base 0.4, mult 1.0)
        self.rhythm.current_strain *= decay_04;
        let rhythm_val = if let Some(rg_idx) = curr.first_rhythm_group {
            eval_rhythm(
                rg_idx as usize,
                rhythm_groups,
                objects,
                self.great_hit_window,
                &mut self.ratio_cache,
            ) * logistic(stamina_eval - 0.5, 1.0 / 15.0, 50.0, None)
        } else {
            0.0
        };
        self.rhythm.current_strain += rhythm_val;
        self.rhythm.push_strain(self.rhythm.current_strain, true);

        // 2. Reading (StrainDecaySkill, base 0.4, mult 1.0, plus inner reading strain)
        self.reading.current_strain *= decay_04;
        let reading_val = if curr.hit_type.is_hit() {
            self.reading_inner_strain *=
                logistic(curr.mono_pos as f64, 4.0, -1.0 / 25.0, Some(0.5)) + 0.5;
            self.reading_inner_strain *= 0.4;
            self.reading_inner_strain += eval_reading(curr);
            self.reading_inner_strain
        } else {
            0.0
        };
        self.reading.current_strain += reading_val;
        self.reading.push_strain(self.reading.current_strain, true);

        // 3. Color (StrainDecaySkill, base 0.8, mult 0.12)
        self.color.current_strain *= decay_08;
        let color_base = eval_color_base(curr.color_flags);
        let color_val = if color_base == 0.0 {
            0.0
        } else {
            color_base * consistent_ratio_penalty(curr, objects)
        };
        self.color.current_strain += color_val * 0.12;
        self.color.push_strain(self.color.current_strain, true);

        // 4. Stamina & SingleColorStamina (StrainSkill, base 0.4, mult 1.1)
        let base_stamina_diff = stamina_eval * 1.1;
        let mono_length_bonus = if self.is_convert {
            1.0
        } else {
            1.0 + 0.5 * reverse_lerp(curr.mono_pos as f64, 5.0, 20.0)
        };

        self.stamina.current_strain *= decay_04;
        self.stamina.current_strain += base_stamina_diff * mono_length_bonus;
        self.stamina.push_strain(self.stamina.current_strain, true);

        self.single_color_stamina.current_strain *= decay_04;
        self.single_color_stamina.current_strain += base_stamina_diff;
        let single_color_val = logistic_exp(
            -(curr.mono_pos - 10) as f64 / 2.0,
            Some(self.single_color_stamina.current_strain),
        );
        self.single_color_stamina
            .push_strain(single_color_val, false);
    }

    pub(super) fn eval(&mut self, attrs: &mut TaikoDifficultyAttributes, is_relax: bool) {
        let rhythm_diff_val = self.rhythm.difficulty_value(&mut self.peaks_scratch);
        let reading_diff_val = self.reading.difficulty_value(&mut self.peaks_scratch);
        let color_diff_val = self.color.difficulty_value(&mut self.peaks_scratch);
        let stamina_diff_val = self.stamina.difficulty_value(&mut self.peaks_scratch);
        let single_color_diff_val = self
            .single_color_stamina
            .difficulty_value(&mut self.peaks_scratch);

        let rhythm_skill = rhythm_diff_val * RHYTHM_SKILL_MULTIPLIER;
        let reading_skill = reading_diff_val * READING_SKILL_MULTIPLIER;
        let color_skill = color_diff_val * COLOR_SKILL_MULTIPLIER;
        let stamina_skill = stamina_diff_val * STAMINA_SKILL_MULTIPLIER;
        let mono_stamina_rating = single_color_diff_val * STAMINA_SKILL_MULTIPLIER;
        let mono_stamina_factor = if stamina_skill.abs() >= f64::EPSILON {
            (mono_stamina_rating / stamina_skill).powf(5.0)
        } else {
            1.0
        };

        let stamina_difficult_strains =
            count_top_weighted_strains(&self.stamina.object_strains, stamina_diff_val);
        let pattern_multiplier = (stamina_skill * color_skill).powf(0.10);
        let strain_length_bonus =
            1.0 + 0.15 * reverse_lerp(stamina_difficult_strains, 1000.0, 1555.0);

        let (combined_rating, consistency_factor) = self.combined_difficulty_value(
            is_relax,
            attrs.is_convert,
            pattern_multiplier,
            strain_length_bonus,
        );
        let star_rating = rescale(combined_rating * 1.4);

        let skill_rating =
            star_rating / (rhythm_skill + reading_skill + color_skill + stamina_skill);
        let rhythm_difficulty = rhythm_skill * skill_rating;
        let reading_difficulty = reading_skill * skill_rating;
        let color_difficulty = color_skill * skill_rating;
        let stamina_difficulty = stamina_skill * skill_rating;

        attrs.rhythm = rhythm_difficulty;
        attrs.reading = reading_difficulty;
        attrs.color = color_difficulty;
        attrs.stamina = stamina_difficulty;
        attrs.mono_stamina_factor = mono_stamina_factor;
        attrs.mechanical_difficulty = color_difficulty + stamina_difficulty;
        attrs.consistency_factor = consistency_factor;
        attrs.stars = star_rating;
    }

    fn combined_difficulty_value(
        &mut self,
        is_relax: bool,
        is_convert: bool,
        pattern_multiplier: f64,
        strain_length_bonus: f64,
    ) -> (f64, f64) {
        let params = CombineParams {
            pattern_multiplier,
            color_mult: if is_relax {
                0.0
            } else {
                COLOR_SKILL_MULTIPLIER
            },
            strain_length_bonus,
            stamina_div: if is_convert || is_relax { 1.5 } else { 1.0 },
        };

        // 1. Section peaks (including current_section_peak at end).
        let n_peaks = self.rhythm.strain_peaks.len();
        self.peaks_scratch.clear();
        for i in 0..n_peaks {
            let p = combine_one(
                self.rhythm.strain_peaks[i],
                self.reading.strain_peaks[i],
                self.color.strain_peaks[i],
                self.stamina.strain_peaks[i],
                params,
            );
            if p > 0.0 {
                self.peaks_scratch.push(p);
            }
        }
        let last_p = combine_one(
            self.rhythm.current_section_peak,
            self.reading.current_section_peak,
            self.color.current_section_peak,
            self.stamina.current_section_peak,
            params,
        );
        if last_p > 0.0 {
            self.peaks_scratch.push(last_p);
        }

        if self.peaks_scratch.is_empty() {
            return (0.0, 0.0);
        }

        self.peaks_scratch.sort_unstable_by(|a, b| b.total_cmp(a));
        let mut difficulty = 0.0;
        let mut weight = 1.0;
        for &strain in &self.peaks_scratch {
            difficulty += strain * weight;
            weight *= DECAY_WEIGHT;
        }

        // 2. Object strains for consistency factor.
        let n_obj = self.rhythm.object_strains.len();
        self.combined_scratch.clear();
        let mut sum = 0.0;
        for i in 0..n_obj {
            let p = combine_one(
                self.rhythm.object_strains[i],
                self.reading.object_strains[i],
                self.color.object_strains[i],
                self.stamina.object_strains[i],
                params,
            );
            if p > 0.0 {
                sum += p;
                self.combined_scratch.push(p);
            }
        }

        if self.combined_scratch.is_empty() {
            return (0.0, 0.0);
        }

        let len = self.combined_scratch.len();
        let take = cmp::min(1 + len / 20, len);
        self.combined_scratch
            .select_nth_unstable_by(take - 1, |a, b| b.total_cmp(a));
        let largest = &mut self.combined_scratch[..take];
        largest.sort_unstable_by(|a, b| b.total_cmp(a));
        let top_avg = largest.iter().sum::<f64>() / take as f64;
        let consistency = sum / (top_avg * len as f64);

        (difficulty, consistency)
    }

    pub(super) fn current_strains(&self) -> TaikoStrains {
        TaikoStrains {
            color: self.color.current_peaks(),
            reading: self.reading.current_peaks(),
            rhythm: self.rhythm.current_peaks(),
            stamina: self.stamina.current_peaks(),
            single_color_stamina: self.single_color_stamina.current_peaks(),
        }
    }

    pub(super) fn into_strains(self) -> TaikoStrains {
        TaikoStrains {
            color: self.color.into_peaks(),
            reading: self.reading.into_peaks(),
            rhythm: self.rhythm.into_peaks(),
            stamina: self.stamina.into_peaks(),
            single_color_stamina: self.single_color_stamina.into_peaks(),
        }
    }
}

#[derive(Copy, Clone)]
struct CombineParams {
    pattern_multiplier: f64,
    color_mult: f64,
    strain_length_bonus: f64,
    stamina_div: f64,
}

#[inline]
fn pow_nonzero(x: f64, p: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x.powf(p) }
}

#[inline]
fn combine_one(
    mut rhythm: f64,
    mut reading: f64,
    mut color: f64,
    mut stamina: f64,
    params: CombineParams,
) -> f64 {
    rhythm *= RHYTHM_SKILL_MULTIPLIER;
    rhythm *= params.pattern_multiplier;
    color *= params.color_mult;
    reading *= READING_SKILL_MULTIPLIER;
    stamina *= STAMINA_SKILL_MULTIPLIER;
    stamina *= params.strain_length_bonus;
    stamina /= params.stamina_div;
    let mech_sum = pow_nonzero(color, 1.5) + pow_nonzero(stamina, 1.5);
    let mech = if mech_sum == 0.0 {
        0.0
    } else {
        mech_sum.powf(1.5_f64.recip())
    };
    let total_sum = pow_nonzero(mech, 2.0) + pow_nonzero(rhythm, 2.0) + pow_nonzero(reading, 2.0);
    if total_sum == 0.0 {
        0.0
    } else {
        total_sum.powf(2.0_f64.recip())
    }
}

#[inline]
fn eval_stamina(curr: &FastTaikoDiffObj, objects: &[FastTaikoDiffObj]) -> f64 {
    if !curr.hit_type.is_hit() {
        return 0.0;
    }
    let Some(prev_idx) = curr.idx.checked_sub(2) else {
        return 0.5;
    };
    let prev_start = objects[prev_idx].start_time;
    let two_fingers = curr
        .prev_color_change_start
        .is_some_and(|s| curr.start_time - s < 300.0)
        || curr
            .next_color_change_start
            .is_some_and(|s| s - curr.start_time < 300.0);
    let prev_mono_start = if two_fingers {
        curr.prev_mono_2_start
    } else {
        curr.prev_mono_8_start
    };
    let mut strain = 0.5;
    if let Some(mono_start) = prev_mono_start {
        strain += 20.0 / (curr.start_time - mono_start).max(1.0)
            + 0.5 * (20.0 / (curr.start_time - prev_start).max(1.0));
    }
    strain
}

#[inline]
fn eval_reading(curr: &FastTaikoDiffObj) -> f64 {
    let effective_bpm = curr.effective_bpm.max(1.0);
    let mid_velocity_diff = 0.5 * logistic(effective_bpm, 420.0, 1.0 / 12.0, None);
    let expected_delta_time = 21_000.0 / effective_bpm;
    let object_density = expected_delta_time / curr.delta_time.max(1.0);
    let density_penalty = logistic(object_density, 0.925, 15.0, None);
    let high_velocity_diff = (1.0 - 0.33 * density_penalty)
        * logistic(
            effective_bpm,
            560.0 + 8.0 * density_penalty,
            (1.0 + 0.5 * density_penalty) / 16.0,
            None,
        );
    mid_velocity_diff + high_velocity_diff
}

#[inline]
fn consistent_ratio_penalty(curr: &FastTaikoDiffObj, objects: &[FastTaikoDiffObj]) -> f64 {
    let mut consistent_ratio_count = 0i32;
    let mut total_ratio_count = 0.0;
    let mut recent = [0.0_f64; 2];
    let mut recent_len = 0usize;

    if let Some(prev_idx) = curr.idx.checked_sub(2) {
        let prev = &objects[prev_idx];
        let mut step = |a: &FastTaikoDiffObj, b: &FastTaikoDiffObj| -> bool {
            if a.idx <= 1 {
                return false;
            }
            let r_a = a.rhythm_ratio;
            let r_b = b.rhythm_ratio;
            recent[recent_len] = r_a;
            recent_len += 1;
            if (1.0 - r_a / r_b).abs() <= 0.01 {
                consistent_ratio_count += 1;
                total_ratio_count += r_a;
                return false;
            }
            true
        };
        if step(curr, prev) {
            let _ = step(prev, prev);
        }
    }

    if consistent_ratio_count > 0 {
        return 1.0 - total_ratio_count / f64::from(consistent_ratio_count + 1) * 0.8;
    }
    if recent_len <= 1 {
        return 1.0;
    }
    let avg = (recent[0] + recent[1]) / 2.0;
    let max_dev = (recent[0] - avg).abs().max((recent[1] - avg).abs());
    0.7 + 0.3 * smootherstep(max_dev, 0.0, 1.0)
}

fn count_top_weighted_strains(object_strains: &[f64], difficulty_value: f64) -> f64 {
    if object_strains.is_empty() {
        return 0.0;
    }
    let consistent_top = difficulty_value / 10.0;
    if consistent_top.abs() <= f64::EPSILON {
        return object_strains.len() as f64;
    }
    object_strains
        .iter()
        .map(|&s| 1.1 / (1.0 + f64::exp(-10.0 * (s / consistent_top - 0.88))))
        .sum()
}

#[inline]
fn eval_color_base(flags: ColorFirstFlags) -> f64 {
    if !flags.is_mono_first && !flags.is_amp_first && !flags.is_rhp_first {
        return 0.0;
    }
    let rhp_eval =
        2.0 * (1.0 - logistic_exp(E * f64::from(flags.rhp_rep_interval) - 2.0 * E, None));
    let amp_eval = if flags.is_mono_first || flags.is_amp_first {
        logistic_exp(E * f64::from(flags.amp_idx) - 2.0 * E, None) * rhp_eval
    } else {
        0.0
    };
    let mut diff = 0.0;
    if flags.is_mono_first {
        diff += logistic_exp(E * f64::from(flags.mono_idx) - 2.0 * E, None) * amp_eval * 0.5;
    }
    if flags.is_amp_first {
        diff += amp_eval;
    }
    if flags.is_rhp_first {
        diff += rhp_eval;
    }
    diff
}

fn eval_rhythm(
    rg_idx: usize,
    rhythm_groups: &[RhythmGroup],
    objects: &[FastTaikoDiffObj],
    great_hit_window: f64,
    ratio_cache: &mut PureF64Cache<16>,
) -> f64 {
    let rg = &rhythm_groups[rg_idx];
    let full_hit_window = great_hit_window * 2.0;
    let interval_penalty = repeated_interval_penalty(rhythm_groups, rg_idx, full_hit_window);
    let gap_penalty = if rg_idx > 0 {
        long_gap_penalty(&rhythm_groups[rg_idx - 1], objects)
    } else {
        1.0
    };

    let mut interval_diff = ratio_cache
        .get_or_insert(rg.hit_object_interval_ratio, ratio_difficulty)
        * interval_penalty;
    if rg.len > 1
        && let Some(prev_iv) = rg_idx
            .checked_sub(1)
            .and_then(|p| rhythm_groups[p].hit_object_interval)
    {
        let expected = prev_iv * rg.len as f64;
        let diff = rg.duration - expected;
        if diff > 0.0 {
            interval_diff *= logistic(diff / full_hit_window, 0.35, 2.0, Some(1.0));
        }
    }
    interval_diff *= logistic(rg.duration / full_hit_window, 0.3, 2.0, Some(1.0));
    let same_rhythm = 10.0 * interval_diff.powf(0.75);
    let same_pattern = rg.pattern_interval_ratio.map_or(0.0, |ratio| {
        1.15 * ratio_cache.get_or_insert(ratio, ratio_difficulty)
    });

    same_rhythm.max(same_pattern) * interval_penalty * gap_penalty
}

fn repeated_interval_penalty(groups: &[RhythmGroup], rg_idx: usize, hit_window: f64) -> f64 {
    let same_interval = |count: usize| -> f64 {
        let mut intervals = [0.0_f64; 4];
        let mut len = 0usize;
        let mut step = 0usize;
        let mut cur = Some(rg_idx);
        while let Some(idx) = cur
            && step < count
        {
            if let Some(iv) = groups[idx].hit_object_interval {
                intervals[len] = iv;
                len += 1;
            }
            cur = idx.checked_sub(1);
            step += 1;
        }
        if len < count {
            return 1.0;
        }
        for i in 0..len {
            for j in (i + 1)..len {
                if (1.0 - intervals[i] / intervals[j]).abs() <= 0.1 {
                    return 0.8;
                }
            }
        }
        1.0
    };

    let long_penalty = same_interval(3);
    let short_penalty = if groups[rg_idx].len < 6 {
        same_interval(4)
    } else {
        1.0
    };
    let duration_penalty = (1.0 - groups[rg_idx].duration * 2.0 / hit_window).max(0.5);
    long_penalty.min(short_penalty) * duration_penalty
}

fn long_gap_penalty(prev: &RhythmGroup, objects: &[FastTaikoDiffObj]) -> f64 {
    let gap_interval = objects[prev.first_obj].delta_time;
    let rhythm_interval = prev.hit_object_interval.unwrap_or(gap_interval);
    let rhythm_length = prev.len as f64;
    let gap_ratio = gap_interval / rhythm_interval.max(1.0);
    let gap_factor = logistic(gap_ratio, 1.75, 20.0, None);
    let length_factor = reverse_lerp(rhythm_length, 8.0, 2.0);
    1.0 - 0.75 * gap_factor * length_factor
}

fn ratio_difficulty(mut ratio: f64) -> f64 {
    ratio = if ratio.is_normal() { ratio } else { 0.0 };
    let mut difficulty = 0.0;
    for i in 1..=8 {
        difficulty += -f64::powf((f64::from(i) * PI * ratio).cos(), 4.0);
    }
    difficulty += 8.0 / (1.0 + ratio);
    difficulty += bell_curve(ratio, 1.0, 0.5);
    difficulty -= bell_curve(ratio, 1.0, 0.3);
    difficulty.max(0.0) / 8.0_f64.sqrt()
}

#[inline]
fn rescale(stars: f64) -> f64 {
    if stars < 0.0 {
        stars
    } else {
        10.43 * (stars / 8.0 + 1.0).ln()
    }
}
