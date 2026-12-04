use std::cmp;
use std::sync::LazyLock;

use super::objects::{
    MIN_DELTA_TIME, NORMALIZED_DIAMETER, NORMALIZED_RADIUS, OsuDiffObj, reverse_lerp,
};

static COS_90_DEG: LazyLock<f64> = LazyLock::new(|| (8.0 * 11.25_f64.to_radians()).cos());
static COS_90_DEG_45: LazyLock<f64> = LazyLock::new(|| (2.0 * 45_f64.to_radians()).cos());

#[inline]
pub(crate) fn smoothstep(x: f64, start: f64, end: f64) -> f64 {
    let x = reverse_lerp(x, start, end);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
pub(crate) fn smootherstep(x: f64, start: f64, end: f64) -> f64 {
    let x = reverse_lerp(x, start, end);
    x * x * x * (x * (6.0 * x - 15.0) + 10.0)
}

#[inline]
pub(crate) fn logistic(x: f64, midpoint: f64, mult: f64, max_val: Option<f64>) -> f64 {
    max_val.unwrap_or(1.0) / (1.0 + f64::exp(mult * (midpoint - x)))
}

#[inline]
pub(crate) fn logistic_exp(exp: f64, max_val: Option<f64>) -> f64 {
    max_val.unwrap_or(1.0) / (1.0 + f64::exp(exp))
}

#[inline]
pub(crate) fn norm<const N: usize>(p: f64, values: [f64; N]) -> f64 {
    let mut sum = 0.0;
    for x in values {
        if x != 0.0 {
            sum += x.powf(p);
        }
    }
    if sum == 0.0 { 0.0 } else { sum.powf(p.recip()) }
}

#[inline]
fn smoothstep_bell_curve(x: f64, mean: f64, width: f64) -> f64 {
    let mut new_x = x - mean;
    new_x = if new_x > 0.0 {
        width - new_x
    } else {
        width + new_x
    };
    smoothstep(new_x, 0.0, width)
}

#[inline]
fn milliseconds_to_bpm(ms: f64, delimiter: Option<i32>) -> f64 {
    60_000.0 / (ms * f64::from(delimiter.unwrap_or(4)))
}

#[inline]
fn bpm_to_milliseconds(bpm: f64, delimiter: Option<i32>) -> f64 {
    60_000.0 / f64::from(delimiter.unwrap_or(4)) / bpm
}

#[inline]
pub(crate) fn eval_agility(
    curr: &OsuDiffObj,
    objects: &[OsuDiffObj],
    decay_02: f64,
    scb_pow_15: f64,
) -> f64 {
    if curr.is_spinner {
        return 0.0;
    }
    const CAP: f64 = NORMALIZED_DIAMETER as f64 * 1.2;
    let travel = curr
        .idx
        .checked_sub(1)
        .map_or(0.0, |i| objects[i].lazy_travel_dist);
    let scaled = (travel + curr.lazy_jump_dist).min(CAP) / CAP;
    scaled * 1000.0 / curr.adjusted_delta_time * scb_pow_15 / (1.0 - decay_02)
}

#[inline]
fn angle_wideness(angle: f64) -> f64 {
    smoothstep(angle, 40_f64.to_radians(), 140_f64.to_radians())
}

#[inline]
fn calc_angle_acuteness(angle: f64) -> f64 {
    smoothstep(angle, 140_f64.to_radians(), 40_f64.to_radians())
}

#[inline]
fn flow_overlap(first: &OsuDiffObj, second: &OsuDiffObj) -> f64 {
    let distance = f64::from((first.stacked_pos - second.stacked_pos).length());
    (1.0 - ((distance - first.radius).max(0.0) / first.radius).powi(2)).clamp(0.0, 1.0)
}

pub(crate) fn eval_flow_aim(
    curr: &OsuDiffObj,
    objects: &[OsuDiffObj],
    sliders: bool,
    scb_sqrt: f64,
) -> f64 {
    if curr.is_spinner || curr.idx <= 1 {
        return 0.0;
    }
    let last = &objects[curr.idx - 1];
    let last_last = &objects[curr.idx - 2];
    if last.is_spinner {
        return 0.0;
    }
    let curr_dist = if sliders {
        curr.lazy_jump_dist
    } else {
        curr.jump_dist
    };
    let prev_dist = if sliders {
        last.lazy_jump_dist
    } else {
        last.jump_dist
    };
    let mut curr_vel = curr_dist / curr.adjusted_delta_time;
    if last.is_slider && sliders {
        curr_vel =
            curr_vel.max((last.lazy_travel_dist + curr.lazy_jump_dist) / curr.adjusted_delta_time);
    }
    let prev_vel = prev_dist / last.adjusted_delta_time;
    let mut difficulty = curr_vel * scb_sqrt;
    let delta_diff = curr.adjusted_delta_time.max(last.adjusted_delta_time)
        - curr.adjusted_delta_time.min(last.adjusted_delta_time);
    difficulty *= 1.0 + (delta_diff / 50.0).powi(4).min(0.25);
    if let Some((curr_angle, last_angle)) = curr.angle.zip(last.angle) {
        let angle = ((curr_angle - last_angle).abs() / 2.0).sin() * 180.0;
        difficulty *= 0.8 + (angle / (curr.adjusted_delta_time * 0.1) / 270.0).sqrt();
    }
    let mut overlap_weight = 1.0;
    if curr.idx > 2 {
        overlap_weight = 1.0
            - flow_overlap(curr, last)
                * flow_overlap(curr, last_last)
                * flow_overlap(last, last_last);
    }
    if let Some(angle) = curr.angle {
        difficulty += curr_vel * calc_angle_acuteness(angle) * overlap_weight;
    }
    if prev_vel.max(curr_vel) != 0.0 {
        if sliders {
            curr_vel = curr_dist / curr.adjusted_delta_time;
        }
        let ratio = smoothstep(
            (prev_vel - curr_vel).abs() / prev_vel.max(curr_vel),
            0.0,
            1.0,
        );
        let buff = (NORMALIZED_DIAMETER as f64 * 1.25
            / curr.adjusted_delta_time.min(last.adjusted_delta_time))
        .min((prev_vel - curr_vel).abs());
        difficulty += buff * ratio * overlap_weight * 0.52;
    }
    if curr.is_slider && sliders {
        difficulty += curr.travel_dist / curr.travel_time;
    }
    difficulty.powf(1.45) * smootherstep(curr_dist, 0.0, NORMALIZED_RADIUS as f64)
}

fn vector_repetition(curr: &OsuDiffObj, last: &OsuDiffObj, objects: &[OsuDiffObj]) -> f64 {
    let Some((curr_angle, last_angle)) = curr.angle.zip(last.angle) else {
        return 1.0;
    };
    let max_vec_rad = 11.25_f64.to_radians();
    let cos_90 = *COS_90_DEG;
    let mut count = 0.0;
    for index in 0..6 {
        let Some(prev_idx) = curr.idx.checked_sub(index + 1) else {
            break;
        };
        let prev = &objects[prev_idx];
        if curr.adjusted_delta_time.max(prev.adjusted_delta_time)
            > 1.1 * curr.adjusted_delta_time.min(prev.adjusted_delta_time)
        {
            break;
        }
        if let Some((a, b)) = prev
            .normalized_vector_angle
            .zip(curr.normalized_vector_angle)
        {
            let diff = (b - a).abs();
            count += if diff >= max_vec_rad || diff.is_nan() {
                cos_90
            } else {
                (8.0 * diff).cos()
            };
        }
    }
    let vector = (0.5 / count).min(1.0).powi(2);
    let stack = smootherstep(curr.lazy_jump_dist, 0.0, NORMALIZED_DIAMETER as f64);
    let angle_scaled = (curr_angle - last_angle).abs() * stack;
    let max_adj_rad = 45_f64.to_radians();
    let adjusted = if angle_scaled >= max_adj_rad || angle_scaled.is_nan() {
        *COS_90_DEG_45
    } else {
        (2.0 * angle_scaled).cos()
    };
    let base = 1.0 - 0.15 * calc_angle_acuteness(last_angle) * adjusted;
    (base + (1.0 - base) * vector * 0.5 * stack).powi(2)
}

#[inline]
fn pow_unit_18(x: f64) -> f64 {
    if x == 0.0 {
        0.0
    } else if x == 1.0 {
        1.0
    } else {
        x.powf(1.8)
    }
}

pub(crate) fn eval_snap_aim(
    curr: &OsuDiffObj,
    objects: &[OsuDiffObj],
    sliders: bool,
    curr_dt_pow: f64,
    prev_dt_pow: f64,
    snap_denom: f64,
) -> f64 {
    if curr.is_spinner || curr.idx <= 1 {
        return 0.0;
    }
    let last = &objects[curr.idx - 1];
    if last.is_spinner {
        return 0.0;
    }
    const RADIUS: f64 = NORMALIZED_RADIUS as f64;
    const DIAMETER: f64 = NORMALIZED_DIAMETER as f64;
    let curr_dist = if sliders {
        curr.lazy_jump_dist
    } else {
        curr.jump_dist
    };
    let prev_dist = if sliders {
        last.lazy_jump_dist
    } else {
        last.jump_dist
    };
    let mut curr_vel = curr_dist / curr.adjusted_delta_time;
    if last.is_slider && sliders {
        curr_vel =
            curr_vel.max((last.lazy_travel_dist + curr.lazy_jump_dist) / curr.adjusted_delta_time);
    }
    let prev_vel = prev_dist / last.adjusted_delta_time;
    let mut difficulty = curr_vel * vector_repetition(curr, last, objects);
    if let Some((curr_angle, last_angle)) = curr.angle.zip(last.angle) {
        let influence = curr_vel.min(prev_vel);
        let mut acute = 0.0;
        if curr.adjusted_delta_time.max(last.adjusted_delta_time)
            < 1.25 * curr.adjusted_delta_time.min(last.adjusted_delta_time)
        {
            acute = calc_angle_acuteness(curr_angle);
            acute *= 0.08 + 0.92 * (1.0 - acute.min(calc_angle_acuteness(last_angle).powi(3)));
            acute *= influence
                * smootherstep(
                    milliseconds_to_bpm(curr.adjusted_delta_time, Some(2)),
                    300.0,
                    400.0,
                )
                * smootherstep(curr_dist, 0.0, DIAMETER * 2.0);
        }
        let mut wide = angle_wideness(curr_angle);
        wide *= 0.25 + 0.75 * (1.0 - wide.min(angle_wideness(last_angle).powi(3)));
        let mut wide_curr = curr_dist / curr_dt_pow;
        let wide_prev = prev_dist / prev_dt_pow;
        if last.is_slider && sliders {
            wide_curr = wide_curr.max((last.lazy_travel_dist + curr.lazy_jump_dist) / curr_dt_pow);
        }
        wide *= wide_curr.min(wide_prev);
        if let Some(last_2_idx) = curr.idx.checked_sub(3) {
            let last_2 = &objects[last_2_idx];
            let distance = f64::from((last_2.stacked_pos - last.stacked_pos).length());
            if distance < 1.0 {
                wide *= 1.0 - 0.55 * (1.0 - distance);
            }
        }
        difficulty += (acute * 2.41).max(wide * 9.67);
        let wiggle = influence
            * smootherstep(curr_dist, RADIUS, DIAMETER)
            * pow_unit_18(reverse_lerp(curr_dist, DIAMETER * 3.0, DIAMETER))
            * smootherstep(curr_angle, 110_f64.to_radians(), 60_f64.to_radians())
            * smootherstep(prev_dist, RADIUS, DIAMETER)
            * pow_unit_18(reverse_lerp(prev_dist, DIAMETER * 3.0, DIAMETER))
            * smootherstep(last_angle, 110_f64.to_radians(), 60_f64.to_radians());
        difficulty += wiggle * 1.02;
    }
    if prev_vel.max(curr_vel) != 0.0 {
        if sliders {
            curr_vel = curr_dist / curr.adjusted_delta_time;
        }
        let ratio = smoothstep(
            (prev_vel - curr_vel).abs() / prev_vel.max(curr_vel),
            0.0,
            1.0,
        );
        let buff = (DIAMETER * 1.25 / curr.adjusted_delta_time.min(last.adjusted_delta_time))
            .min((prev_vel - curr_vel).abs());
        let rhythm = (curr.adjusted_delta_time.min(last.adjusted_delta_time)
            / curr.adjusted_delta_time.max(last.adjusted_delta_time))
        .powi(2);
        difficulty += buff * ratio * rhythm * 0.9;
    }
    if curr.is_slider && sliders {
        let bonus = curr.travel_dist / curr.travel_time;
        difficulty += (if bonus < 1.0 { bonus } else { bonus.powf(0.75) }) * 1.5;
    }
    difficulty * curr.small_circle_bonus / snap_denom
}

#[inline]
pub(crate) fn compute_doubletapness(
    curr: &OsuDiffObj,
    next: Option<&OsuDiffObj>,
    hit_window: f64,
) -> f64 {
    let Some(next) = next else {
        return 0.0;
    };
    let curr_dt = curr.delta_time.max(1.0);
    let next_dt = next.delta_time.max(1.0);
    let delta_diff = (next_dt - curr_dt).abs();
    if delta_diff <= curr_dt || curr.lazy_jump_dist >= NORMALIZED_DIAMETER as f64 {
        return 0.0;
    }
    let speed_ratio = curr_dt / curr_dt.max(delta_diff);
    let window_ratio = (curr_dt / hit_window).min(1.0).powi(5);
    let dist_factor = reverse_lerp(
        curr.lazy_jump_dist,
        NORMALIZED_DIAMETER as f64,
        NORMALIZED_RADIUS as f64,
    )
    .powi(2);
    1.0 - speed_ratio.powf(dist_factor * (1.0 - window_ratio))
}

#[inline]
pub(crate) fn eval_speed(curr: &OsuDiffObj, doubletap: f64, decay_03: f64) -> f64 {
    if curr.is_spinner {
        return 0.0;
    }
    let mut strain_time = curr.adjusted_delta_time;
    let doubletap_feasibility = 1.0 - doubletap;
    strain_time /= ((strain_time / curr.hit_window_great) / 0.93).clamp(0.92, 1.0);
    let speed_bonus = if milliseconds_to_bpm(strain_time, None) > 200.0 {
        0.75 * ((bpm_to_milliseconds(200.0, None) - strain_time) / 40.0).powi(2)
    } else {
        0.0
    };
    let difficulty = (1.0 + speed_bonus) * 1_000.0 / strain_time;
    let high_bpm_bonus = 1.0 / (1.0 - decay_03);
    difficulty * high_bpm_bonus * doubletap_feasibility
}

#[derive(Copy, Clone)]
struct RhythmIsland {
    delta_difference_eps: f64,
    delta: i32,
    delta_count: i32,
}

impl RhythmIsland {
    #[inline]
    fn new(delta: i32, delta_difference_eps: f64) -> Self {
        Self {
            delta_difference_eps,
            delta: cmp::max(delta, MIN_DELTA_TIME as i32),
            delta_count: 1,
        }
    }

    #[inline]
    fn add_delta(&mut self, delta: i32) {
        if self.delta == i32::MAX {
            self.delta = cmp::max(delta, MIN_DELTA_TIME as i32);
        }
        self.delta_count += 1;
    }

    #[inline]
    fn is_similar_polarity(&self, other: &Self) -> bool {
        self.delta_count > 1
            && other.delta_count > 1
            && f64::from((self.delta - other.delta).abs()) < self.delta_difference_eps
            && self.delta_count % 2 == other.delta_count % 2
    }

    #[inline]
    fn eq_island(&self, other: &Self) -> bool {
        f64::from((self.delta - other.delta).abs()) < self.delta_difference_eps
            && self.delta_count == other.delta_count
    }
}

#[derive(Copy, Clone)]
struct IslandCount {
    island: RhythmIsland,
    occurrences: usize,
}

#[inline]
fn rhythm_effective_difficulty(delta_difference_ratio: f64) -> f64 {
    let fraction = delta_difference_ratio - delta_difference_ratio.trunc();
    1.0 + 26.0 * smoothstep_bell_curve(fraction, 0.5, 0.5).min(0.5)
}

#[inline]
fn compute_rhythm_effective_diff(
    curr_obj: &OsuDiffObj,
    prev_obj: &OsuDiffObj,
    curr_delta: f64,
    prev_delta: f64,
    delta_difference: f64,
    delta_difference_eps: f64,
) -> f64 {
    let delta_difference_ratio = prev_delta.max(curr_delta) / prev_delta.min(curr_delta);
    let difference_multiplier = (2.0 - delta_difference_ratio / 8.0).clamp(0.0, 1.0);
    let window_penalty =
        ((delta_difference - delta_difference_eps) / delta_difference_eps).clamp(0.0, 1.0);
    let mut effective_difficulty = rhythm_effective_difficulty(delta_difference_ratio)
        * window_penalty
        * difference_multiplier;

    if prev_obj.is_slider {
        let slider_lazy_end_delta = curr_obj.min_jump_time;
        let slider_lazy_ratio =
            slider_lazy_end_delta.max(curr_delta) / slider_lazy_end_delta.min(curr_delta);
        let slider_real_end_delta = (curr_obj.start_time - prev_obj.end_time).max(MIN_DELTA_TIME);
        let slider_real_ratio =
            slider_real_end_delta.max(curr_delta) / slider_real_end_delta.min(curr_delta);
        let slider_effective_difficulty = rhythm_effective_difficulty(slider_lazy_ratio)
            .min(rhythm_effective_difficulty(slider_real_ratio));
        effective_difficulty = effective_difficulty.min(slider_effective_difficulty);
    }
    effective_difficulty
}

pub(crate) fn eval_rhythm(
    curr: &OsuDiffObj,
    diff_objects: &[OsuDiffObj],
    hit_window: f64,
    doubletap_cache: &[f64],
) -> f64 {
    const HISTORY_TIME_MAX: f64 = 5_000.0;
    const HISTORY_OBJECTS_MAX: usize = 32;
    const RHYTHM_OVERALL_MULTIPLIER: f64 = 0.95;

    if curr.is_spinner {
        return 0.0;
    }

    let mut rhythm_complexity_sum = 0.0;
    let delta_difference_eps = hit_window * 0.3;
    let mut island = RhythmIsland::new(i32::MAX, delta_difference_eps);
    let mut previous_island = RhythmIsland::new(i32::MAX, delta_difference_eps);
    let mut islands = [IslandCount {
        island,
        occurrences: 0,
    }; HISTORY_OBJECTS_MAX];
    let mut islands_len = 0usize;
    let mut start_difficulty = 0.0;
    let mut first_delta_switch = false;
    let historical_note_count = cmp::min(curr.idx, HISTORY_OBJECTS_MAX);
    let mut rhythm_start = 0;

    while rhythm_start + 2 < historical_note_count
        && curr
            .idx
            .checked_sub(rhythm_start + 1)
            .is_some_and(|i| curr.start_time - diff_objects[i].start_time < HISTORY_TIME_MAX)
    {
        rhythm_start += 1;
    }

    if let Some(prev_prev_idx) = curr.idx.checked_sub(rhythm_start + 2) {
        let mut prev_obj = &diff_objects[prev_prev_idx + 1];
        let mut prev_prev_obj = &diff_objects[prev_prev_idx];

        for i in (1..=rhythm_start).rev() {
            let Some(curr_obj_idx) = curr.idx.checked_sub(i) else {
                break;
            };
            let curr_obj = &diff_objects[curr_obj_idx];
            if curr_obj.is_spinner {
                continue;
            }

            let time_decay =
                (HISTORY_TIME_MAX - (curr.start_time - curr_obj.start_time)) / HISTORY_TIME_MAX;
            let note_decay = (historical_note_count - i) as f64 / historical_note_count as f64;
            let curr_historical_decay = note_decay.min(time_decay);
            let curr_delta = curr_obj.delta_time.max(1e-7);
            let prev_delta = prev_obj.delta_time.max(1e-7);
            let delta_difference = (prev_delta - curr_delta).abs();

            if island.delta == i32::MAX {
                island = RhythmIsland::new(curr_delta as i32, delta_difference_eps);
            }

            if delta_difference < delta_difference_eps {
                island.add_delta(curr_delta as i32);
            }

            if first_delta_switch {
                if delta_difference > delta_difference_eps {
                    let mut effective_difficulty = compute_rhythm_effective_diff(
                        curr_obj,
                        prev_obj,
                        curr_delta,
                        prev_delta,
                        delta_difference,
                        delta_difference_eps,
                    );
                    if curr_obj.is_slider {
                        effective_difficulty *= 0.5;
                    }
                    if island.is_similar_polarity(&previous_island) {
                        effective_difficulty *= 0.5;
                    }
                    if prev_prev_obj.delta_time.max(1e-7) > prev_delta + delta_difference_eps
                        && prev_delta > curr_delta + delta_difference_eps
                    {
                        effective_difficulty *= 0.125;
                    }
                    if previous_island.delta_count == island.delta_count {
                        effective_difficulty *= 0.5;
                    }
                    if prev_delta > curr_delta + delta_difference_eps {
                        effective_difficulty *= 0.65;
                    }

                    if let Some(existing) = islands[..islands_len]
                        .iter_mut()
                        .find(|entry| entry.island.eq_island(&island))
                    {
                        if previous_island.eq_island(&island) {
                            existing.occurrences += 1;
                        }
                        let power = logistic(f64::from(island.delta), 58.33, 0.24, Some(2.75));
                        effective_difficulty *= (3.0 / existing.occurrences as f64)
                            .min((existing.occurrences as f64).recip().powf(power));
                    } else if island.delta_count > 0 && islands_len < HISTORY_OBJECTS_MAX {
                        islands[islands_len] = IslandCount {
                            island,
                            occurrences: 1,
                        };
                        islands_len += 1;
                    }

                    let doubletap = if prev_obj.idx + 1 == curr_obj.idx {
                        doubletap_cache[prev_obj.idx]
                    } else {
                        compute_doubletapness(prev_obj, Some(curr_obj), hit_window)
                    };
                    effective_difficulty *= 1.0 - doubletap * 0.75;

                    if island.delta_count > 1 {
                        rhythm_complexity_sum += (effective_difficulty * start_difficulty).sqrt()
                            * curr_historical_decay;
                    } else {
                        rhythm_complexity_sum += 0.7 * curr_historical_decay;
                    }

                    start_difficulty = effective_difficulty;
                    if prev_delta + delta_difference_eps < curr_delta {
                        first_delta_switch = false;
                    }
                    previous_island = island;
                    island = RhythmIsland::new(curr_delta as i32, delta_difference_eps);
                }
            } else if prev_delta > curr_delta + delta_difference_eps {
                let mut effective_difficulty = compute_rhythm_effective_diff(
                    curr_obj,
                    prev_obj,
                    curr_delta,
                    prev_delta,
                    delta_difference,
                    delta_difference_eps,
                );
                first_delta_switch = true;
                if curr_obj.is_slider {
                    effective_difficulty *= 0.6;
                }
                if prev_obj.is_slider {
                    effective_difficulty *= 0.6;
                }
                start_difficulty = effective_difficulty;
                island = RhythmIsland::new(curr_delta as i32, delta_difference_eps);
            }

            prev_prev_obj = prev_obj;
            prev_obj = curr_obj;
        }
    }

    rhythm_complexity_sum *= reverse_lerp(f64::from(island.delta_count), 22.0, 3.0);
    (4.0 + rhythm_complexity_sum * RHYTHM_OVERALL_MULTIPLIER).sqrt() / 2.0
}

pub(crate) fn eval_flashlight(
    curr: &OsuDiffObj,
    diff_objects: &[OsuDiffObj],
    scaling_factor: f64,
    hidden_for_opacity: bool,
    has_hidden_mod: bool,
) -> f64 {
    if curr.is_spinner {
        return 0.0;
    }
    let mut small_dist_nerf = 1.0;
    let mut cumulative_strain_time = 0.0;
    let mut result = 0.0;
    let mut last_obj = curr;
    let mut angle_repeat_count = 0.0;

    for i in 0..cmp::min(curr.idx, 10) {
        let Some(prev_idx) = curr.idx.checked_sub(i + 1) else {
            break;
        };
        let curr_obj = &diff_objects[prev_idx];
        cumulative_strain_time += last_obj.adjusted_delta_time;

        if !curr_obj.is_spinner {
            let jump_dist = f64::from((curr.stacked_pos - curr_obj.stacked_end_pos).length());
            if i == 0 {
                small_dist_nerf = (jump_dist / 75.0).min(1.0);
            }
            let stack_nerf = ((curr_obj.lazy_jump_dist / scaling_factor) / 25.0).min(1.0);
            let opacity_bonus =
                1.0 + 0.4 * (1.0 - curr.opacity_at(curr_obj.base_start_time, hidden_for_opacity));
            result +=
                stack_nerf * opacity_bonus * scaling_factor * jump_dist / cumulative_strain_time;
            if let Some((curr_obj_angle, osu_curr_angle)) = curr_obj.angle.zip(curr.angle)
                && (curr_obj_angle - osu_curr_angle).abs() < 0.02
            {
                angle_repeat_count += (1.0 - 0.1 * i as f64).max(0.0);
            }
        }
        last_obj = curr_obj;
    }

    result = (small_dist_nerf * result).powf(2.0);
    if has_hidden_mod {
        result *= 1.2;
    }
    result *= 0.2 + 0.8 / (angle_repeat_count + 1.0);

    let mut slider_bonus = 0.0;
    if curr.is_slider {
        let pixel_travel_dist = curr.lazy_travel_dist / scaling_factor;
        slider_bonus = ((pixel_travel_dist / curr.travel_time - 0.5).max(0.0)).powf(0.5);
        slider_bonus *= pixel_travel_dist;
        if curr.repeat_count > 0 {
            slider_bonus /= (curr.repeat_count + 1) as f64;
        }
    }
    result + slider_bonus * 1.3
}
