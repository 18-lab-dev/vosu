use std::cmp::Ordering;

use rosu_map::section::{
    general::GameMode,
    hit_objects::{BorrowedCurve, CurveBuffers, SliderEvent, SliderEventType, SliderEventsIter},
};
use rosu_pp::Beatmap;
use rosu_pp::catch::{CatchDifficultyAttributes, CatchStrains};
use rosu_pp::model::control_point::{DifficultyPoint, TimingPoint};
use rosu_pp::model::hit_object::{HitObjectKind, HoldNote, Spinner};

use crate::fast_pow::DecayPowCache;

const PLAYFIELD_WIDTH: f32 = 512.0;
const RNG_SEED: i32 = 1337;
const AREA_CATCHER_SIZE: f32 = 106.75;
const ALLOWED_CATCH_RANGE: f32 = 0.8;
const BASE_SPEED: f64 = 1.0;
const BASE_SCORING_DIST: f64 = 100.0;
const DIFFICULTY_MULTIPLIER: f64 = 4.59;
const NORMALIZED_HALF_CATCHER_WIDTH: f32 = 41.0;
const ABSOLUTE_PLAYER_POSITIONING_ERROR: f32 = 16.0;
const DIRECTION_CHANGE_BONUS: f64 = 21.0;
const STRAIN_DECAY_BASE: f64 = 0.2;
const DECAY_WEIGHT: f64 = 0.94;
const SECTION_LENGTH: f64 = 750.0;
const MAX_BANANAS: usize = 100_000;

struct OsuRandom {
    x: u32,
    y: u32,
    z: u32,
    w: u32,
    bit_buf: u32,
    bit_idx: i32,
}

impl OsuRandom {
    const INT_TO_REAL: f64 = 1.0 / (i32::MAX as f64 + 1.0);
    const INT_MASK: u32 = 0x7F_FF_FF_FF;

    const fn new(seed: i32) -> Self {
        Self {
            x: seed as u32,
            y: 842_502_087,
            z: 3_579_807_591,
            w: 273_326_509,
            bit_buf: 0,
            bit_idx: 32,
        }
    }

    const fn gen_unsigned(&mut self) -> u32 {
        let t = self.x ^ (self.x << 11);
        self.x = self.y;
        self.y = self.z;
        self.z = self.w;
        self.w = self.w ^ (self.w >> 19) ^ t ^ (t >> 8);
        self.w
    }

    const fn next_int(&mut self) -> i32 {
        (Self::INT_MASK & self.gen_unsigned()) as i32
    }

    fn next_double(&mut self) -> f64 {
        Self::INT_TO_REAL * f64::from(self.next_int())
    }

    fn next_double_range(&mut self, min: f64, max: f64) -> i32 {
        (min + self.next_double() * (max - min)) as i32
    }

    const fn next_bool(&mut self) -> bool {
        if self.bit_idx == 32 {
            self.bit_buf = self.gen_unsigned();
            self.bit_idx = 1;
        } else {
            self.bit_idx += 1;
            self.bit_buf >>= 1;
        }
        (self.bit_buf & 1) == 1
    }
}

#[derive(Clone, Copy)]
struct PalpableObject {
    x: f32,
    x_offset: f32,
    start_time: f64,
    dist_to_hyper_dash: f32,
    hyper_dash: bool,
}

impl PalpableObject {
    #[inline]
    const fn effective_x(&self) -> f32 {
        self.x + self.x_offset
    }
}

#[derive(Clone, Copy, Default)]
struct GradualObjectCount {
    fruit: bool,
    tiny_droplets: u32,
}

#[derive(Clone, Copy)]
struct CatchDiffObj {
    idx: usize,
    start_time: f64,
    delta_time: f64,
    dist_moved: f32,
    exact_dist_moved: f32,
    strain_time: f64,
    last_hyper_dash: bool,
    last_dist_to_hyper_dash: f32,
}

pub(crate) struct FastCatchGradual {
    idx: usize,
    source_idx: usize,
    clock_rate: f64,
    base_attrs: CatchDifficultyAttributes,
    attrs: CatchDifficultyAttributes,
    count: Vec<GradualObjectCount>,
    diff_objects: Vec<CatchDiffObj>,
    source_steps: Vec<usize>,
    source_object_end_times: Vec<f64>,
    // Movement skill state
    current_strain: f64,
    current_section_peak: f64,
    current_section_end: f64,
    strain_peaks: Vec<f64>,
    peaks_scratch: Vec<f64>,
    decay_pow: DecayPowCache<32, { STRAIN_DECAY_BASE.to_bits() }>,
}

impl FastCatchGradual {
    pub(crate) fn new(
        map: &Beatmap,
        cs: f32,
        preempt: f64,
        clock_rate: f64,
        horizontal_reflection: bool,
        hr_offsets: bool,
    ) -> Self {
        debug_assert_eq!(map.mode, GameMode::Catch);
        let base_attrs = CatchDifficultyAttributes {
            preempt,
            is_convert: map.is_convert,
            ..Default::default()
        };

        let mut palpable_objects = Vec::with_capacity(map.hit_objects.len());
        let mut source_steps = Vec::with_capacity(map.hit_objects.len());
        let mut source_object_end_times = Vec::with_capacity(map.hit_objects.len());
        let mut stream_ctx = JuiceStreamCtx {
            curve_bufs: CurveBuffers::default(),
            ticks_buf: Vec::new(),
            pending_count: GradualObjectCount::default(),
            count_all: Vec::with_capacity(map.hit_objects.len()),
            stream_palpable: Vec::with_capacity(16),
        };
        let mut rng = OsuRandom::new(RNG_SEED);
        let mut last_pos = None;
        let mut last_start_time = 0.0;
        let mut is_sorted = true;

        for h in &map.hit_objects {
            match &h.kind {
                HitObjectKind::Circle => {
                    stream_ctx.pending_count.fruit = true;
                    let c = std::mem::take(&mut stream_ctx.pending_count);
                    stream_ctx.count_all.push(c);
                    let mut x_offset = 0.0;
                    if hr_offsets {
                        apply_hr_offset(
                            h.pos.x,
                            &mut x_offset,
                            h.start_time,
                            &mut last_pos,
                            &mut last_start_time,
                            &mut rng,
                        );
                    }
                    if is_sorted
                        && palpable_objects.last().is_some_and(|p: &PalpableObject| {
                            p.start_time.total_cmp(&h.start_time) == Ordering::Greater
                        })
                    {
                        is_sorted = false;
                    }
                    palpable_objects.push(PalpableObject {
                        x: h.pos.x,
                        x_offset,
                        start_time: h.start_time,
                        dist_to_hyper_dash: 0.0,
                        hyper_dash: false,
                    });
                    source_object_end_times.push(h.start_time);
                }
                HitObjectKind::Slider(slider) => {
                    stream_ctx.stream_palpable.clear();
                    let (end_time, rng_ticks) =
                        build_juice_stream(h.pos, h.start_time, slider, map, &mut stream_ctx);
                    if hr_offsets {
                        let final_pos =
                            h.pos.x + slider.control_points.last().map_or(0.0, |cp| cp.pos.x);
                        last_pos = Some(final_pos);
                        last_start_time = h.start_time;
                        for _ in 0..rng_ticks {
                            let _ = rng.next_int();
                        }
                    }
                    for obj in stream_ctx.stream_palpable.drain(..) {
                        if is_sorted
                            && palpable_objects.last().is_some_and(|p| {
                                p.start_time.total_cmp(&obj.start_time) == Ordering::Greater
                            })
                        {
                            is_sorted = false;
                        }
                        palpable_objects.push(obj);
                    }
                    source_object_end_times.push(end_time);
                }
                HitObjectKind::Spinner(Spinner { duration })
                | HitObjectKind::Hold(HoldNote { duration }) => {
                    let end_time = h.start_time + *duration;
                    if hr_offsets {
                        let n_bananas = count_bananas(h.start_time, end_time);
                        for _ in 0..n_bananas {
                            let _ = rng.next_double();
                            let _ = rng.next_int();
                            let _ = rng.next_int();
                            let _ = rng.next_int();
                        }
                    }
                    source_object_end_times.push(end_time);
                }
            }
            source_steps.push(stream_ctx.count_all.len());
        }

        let count_all = stream_ctx.count_all;

        if horizontal_reflection {
            for h in &mut palpable_objects {
                h.x = PLAYFIELD_WIDTH - h.x;
                h.x_offset = -h.x_offset;
            }
        }

        if !is_sorted {
            palpable_objects.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
        }

        initialize_hyper_dash(cs, &mut palpable_objects);
        let diff_objects = create_diff_objects(clock_rate, cs, &palpable_objects);

        Self {
            idx: 0,
            source_idx: 0,
            clock_rate,
            attrs: base_attrs.clone(),
            base_attrs,
            count: count_all,
            diff_objects,
            source_steps,
            source_object_end_times,
            current_strain: 0.0,
            current_section_peak: 0.0,
            current_section_end: 0.0,
            strain_peaks: Vec::with_capacity(256),
            peaks_scratch: Vec::with_capacity(256),
            decay_pow: DecayPowCache::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.idx = 0;
        self.source_idx = 0;
        self.attrs = self.base_attrs.clone();
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.current_section_end = 0.0;
        self.strain_peaks.clear();
        self.decay_pow.clear();
    }

    pub(crate) fn source_object_end_times(&self) -> &[f64] {
        &self.source_object_end_times
    }

    pub(crate) fn advance_source(&mut self) -> bool {
        if self.source_idx >= self.source_steps.len() {
            return false;
        }
        let target = self.source_steps[self.source_idx];
        self.advance_palpable_to(target);
        self.source_idx += 1;
        true
    }

    pub(crate) fn skip_source(&mut self, count: usize) {
        let take = count.min(self.source_steps.len().saturating_sub(self.source_idx));
        if take == 0 {
            return;
        }
        let source_end = self.source_idx + take;
        let target = self.source_steps[source_end - 1];
        self.advance_palpable_to(target);
        self.source_idx = source_end;
    }

    pub(crate) fn skip_source_to_end(&mut self) {
        let remaining = self.source_steps.len().saturating_sub(self.source_idx);
        self.skip_source(remaining);
    }

    fn advance_palpable_to(&mut self, target: usize) {
        let target = target.min(self.count.len());
        if target <= self.idx {
            return;
        }
        if self.idx == 0 {
            self.add_count(self.count[0]);
            self.idx = 1;
        }
        while self.idx < target {
            let diff_idx = self.idx - 1;
            self.process_movement(diff_idx);
            self.add_count(self.count[self.idx]);
            self.idx += 1;
        }
    }

    #[inline]
    fn add_count(&mut self, c: GradualObjectCount) {
        if c.fruit {
            self.attrs.n_fruits += 1;
        } else {
            self.attrs.n_droplets += 1;
        }
        self.attrs.n_tiny_droplets += c.tiny_droplets;
    }

    fn process_movement(&mut self, diff_idx: usize) {
        let curr = self.diff_objects[diff_idx];
        if curr.idx == 0 {
            self.current_section_end = (curr.start_time / SECTION_LENGTH).ceil() * SECTION_LENGTH;
        }
        while curr.start_time > self.current_section_end {
            self.strain_peaks.push(self.current_section_peak);
            let prev_start_time = if diff_idx > 0 {
                self.diff_objects[diff_idx - 1].start_time
            } else {
                0.0
            };
            self.current_section_peak = self.current_strain
                * self
                    .decay_pow
                    .decay(self.current_section_end - prev_start_time);
            self.current_section_end += SECTION_LENGTH;
        }
        self.current_strain *= self.decay_pow.decay(curr.delta_time);
        self.current_strain += evaluate_movement(curr, &self.diff_objects, self.clock_rate);
        self.current_section_peak = self.current_section_peak.max(self.current_strain);
    }

    pub(crate) fn attributes(&mut self) -> CatchDifficultyAttributes {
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

        let mut attrs = self.attrs.clone();
        attrs.stars = difficulty.sqrt() * DIFFICULTY_MULTIPLIER;
        attrs
    }

    pub(crate) fn current_strains(&self) -> CatchStrains {
        let mut movement = Vec::with_capacity(self.strain_peaks.len() + 1);
        movement.extend_from_slice(&self.strain_peaks);
        movement.push(self.current_section_peak);
        CatchStrains { movement }
    }

    pub(crate) fn into_strains(mut self) -> CatchStrains {
        self.strain_peaks.push(self.current_section_peak);
        CatchStrains {
            movement: self.strain_peaks,
        }
    }
}

fn calculate_catch_width(cs: f32) -> f32 {
    let scale = ((f64::from(1.0_f32) - f64::from(0.7_f32) * ((f64::from(cs) - 5.0) / 5.0)) as f32
        / 2.0)
        * 2.0;
    AREA_CATCHER_SIZE * scale.abs() * ALLOWED_CATCH_RANGE
}

fn get_precision_adjusted_beat_len(slider_velocity_multiplier: f64, beat_len: f64) -> f64 {
    let slider_velocity_as_beat_len = -100.0 / slider_velocity_multiplier;
    let bpm_multiplier = if slider_velocity_as_beat_len < 0.0 {
        f64::from(((-slider_velocity_as_beat_len) as f32).clamp(10.0, 10_000.0)) / 100.0
    } else {
        1.0
    };
    beat_len * bpm_multiplier
}

fn legacy_path_progress(time: f64, start_time: f64, duration: f64, span_count: usize) -> f64 {
    let span_progress = ((time - start_time) / duration).clamp(0.0, 1.0) * span_count as f64;
    let span_idx = span_progress.floor() as usize;
    if span_idx == span_count {
        return (span_count % 2) as f64;
    }
    let progress = span_progress - span_idx as f64;
    if span_idx.is_multiple_of(2) {
        progress
    } else {
        1.0 - progress
    }
}

struct JuiceStreamCtx {
    curve_bufs: CurveBuffers,
    ticks_buf: Vec<SliderEvent>,
    pending_count: GradualObjectCount,
    count_all: Vec<GradualObjectCount>,
    stream_palpable: Vec<PalpableObject>,
}

fn build_juice_stream(
    effective_pos: rosu_map::util::Pos,
    start_time: f64,
    slider: &rosu_pp::model::hit_object::Slider,
    map: &Beatmap,
    ctx: &mut JuiceStreamCtx,
) -> (f64, usize) {
    let beat_len = timing_point_at(&map.timing_points, start_time)
        .map_or(TimingPoint::DEFAULT_BEAT_LEN, |point| point.beat_len);
    let slider_velocity = difficulty_point_at(&map.difficulty_points, start_time)
        .map_or(DifficultyPoint::DEFAULT_SLIDER_VELOCITY, |point| {
            point.slider_velocity
        });

    let path = BorrowedCurve::new_legacy_with_offset(
        GameMode::Catch,
        &slider.control_points,
        slider.expected_dist,
        effective_pos,
        &mut ctx.curve_bufs,
    );
    let velocity = BASE_SCORING_DIST * map.slider_multiplier
        / get_precision_adjusted_beat_len(slider_velocity, beat_len);
    let scoring_dist = velocity * beat_len;
    let tick_dist_multiplier = if map.version < 8 {
        slider_velocity.recip()
    } else {
        1.0
    };
    let tick_dist = scoring_dist / map.slider_tick_rate * tick_dist_multiplier;

    let span_count = slider.span_count() as f64;
    let duration = span_count * path.dist() / velocity;
    let span_duration = duration / span_count;
    let legacy_start_time = start_time.trunc();
    let legacy_duration = (start_time + duration).trunc() - legacy_start_time;

    let events = SliderEventsIter::new(
        start_time,
        span_duration,
        velocity,
        tick_dist,
        path.dist(),
        slider.span_count() as i32,
        &mut ctx.ticks_buf,
    );

    let mut last_event_time: Option<f64> = None;
    let mut rng_ticks = 0usize;

    for e in events {
        if let Some(prev_time) = last_event_time {
            let mut tiny_droplets = 0u32;
            let since_last_tick = e.time.trunc() - prev_time.trunc();
            if since_last_tick > 80.0 {
                let mut time_between_tiny = since_last_tick;
                while time_between_tiny > 100.0 {
                    time_between_tiny /= 2.0;
                }
                let mut t = time_between_tiny;
                while t < since_last_tick - 1.0 {
                    tiny_droplets += 1;
                    t += time_between_tiny;
                }
            }
            ctx.pending_count.tiny_droplets += tiny_droplets;
            rng_ticks += tiny_droplets as usize;
        }

        last_event_time = Some(e.time);
        match e.kind {
            SliderEventType::Tick => {
                ctx.count_all.push(std::mem::take(&mut ctx.pending_count));
                rng_ticks += 1;
            }
            SliderEventType::Head | SliderEventType::Repeat | SliderEventType::Tail => {
                ctx.pending_count.fruit = true;
                ctx.count_all.push(std::mem::take(&mut ctx.pending_count));
            }
            SliderEventType::LastTick => continue,
        }
        let nested_time = e.time.trunc();
        let progress = legacy_path_progress(
            nested_time,
            legacy_start_time,
            legacy_duration,
            slider.span_count(),
        );
        ctx.stream_palpable.push(PalpableObject {
            x: path.position_at(progress).x,
            x_offset: 0.0,
            start_time: nested_time,
            dist_to_hyper_dash: 0.0,
            hyper_dash: false,
        });
    }

    (start_time + duration, rng_ticks)
}

fn count_bananas(start_time: f64, end_time: f64) -> usize {
    let start_i32 = start_time as i32;
    let end_i32 = end_time as i32;
    let mut spacing = (i64::from(end_i32) - i64::from(start_i32)) as f32;
    while spacing > 100.0 {
        spacing /= 2.0;
    }
    if spacing <= 0.0 {
        return 0;
    }
    let end_f32 = end_i32 as f32;
    let mut time = start_i32 as f32;
    let mut count = 0;
    while time <= end_f32 {
        if count == MAX_BANANAS {
            break;
        }
        let next_time = time + spacing;
        count += 1;
        if next_time <= time {
            break;
        }
        time = next_time;
    }
    count
}

fn apply_hr_offset(
    x: f32,
    x_offset: &mut f32,
    start_time: f64,
    last_pos: &mut Option<f32>,
    last_start_time: &mut f64,
    rng: &mut OsuRandom,
) {
    let mut offset_pos = x;
    let last_pos_ref = match last_pos {
        Some(pos) if pos.abs() >= f32::EPSILON => pos,
        Some(_) | None => {
            *last_pos = Some(offset_pos);
            *last_start_time = start_time;
            return;
        }
    };
    let pos_diff = offset_pos - *last_pos_ref;
    let time_diff = (start_time - *last_start_time) as i32;
    if time_diff > 1000 {
        *last_pos = Some(offset_pos);
        *last_start_time = start_time;
        return;
    }
    if pos_diff.abs() <= f32::EPSILON {
        let right = rng.next_bool();
        let rand =
            (rng.next_double_range(0.0, (f64::from(time_diff) / 4.0).max(0.0)) as f32).min(20.0);
        if right {
            if offset_pos + rand <= PLAYFIELD_WIDTH {
                offset_pos += rand;
            } else {
                offset_pos -= rand;
            }
        } else if offset_pos - rand >= 0.0 {
            offset_pos -= rand;
        } else {
            offset_pos += rand;
        }
        *x_offset = offset_pos - x;
        return;
    }
    if pos_diff.abs() < (time_diff / 3) as f32 {
        if pos_diff > 0.0 {
            if offset_pos + pos_diff < PLAYFIELD_WIDTH {
                offset_pos += pos_diff;
            }
        } else if offset_pos + pos_diff > 0.0 {
            offset_pos += pos_diff;
        }
    }
    *x_offset = offset_pos - x;
    *last_pos = Some(offset_pos);
    *last_start_time = start_time;
}

fn initialize_hyper_dash(cs: f32, palpable_objects: &mut [PalpableObject]) {
    let mut half_catcher_width = f64::from(calculate_catch_width(cs) / 2.0);
    half_catcher_width /= f64::from(ALLOWED_CATCH_RANGE);

    let mut last_dir = 0;
    let mut last_excess = half_catcher_width;

    for i in 0..palpable_objects.len().saturating_sub(1) {
        let next = palpable_objects[i + 1];
        let curr = palpable_objects[i];

        let this_dir = if next.effective_x() > curr.effective_x() {
            1
        } else {
            -1
        };

        let time_to_next = f64::from(
            (next.start_time as i32 - curr.start_time as i32) as f32 - 1000.0 / 60.0 / 4.0,
        );
        let dist_to_next = f64::from((next.effective_x() - curr.effective_x()).abs())
            - if last_dir == this_dir {
                last_excess
            } else {
                half_catcher_width
            };
        let dist_to_hyper = (time_to_next * BASE_SPEED - dist_to_next) as f32;

        if dist_to_hyper < 0.0 {
            palpable_objects[i].hyper_dash = true;
            last_excess = half_catcher_width;
        } else {
            palpable_objects[i].dist_to_hyper_dash = dist_to_hyper;
            last_excess = f64::from(dist_to_hyper).clamp(0.0, half_catcher_width);
        }
        last_dir = this_dir;
    }
}

fn create_diff_objects(
    clock_rate: f64,
    cs: f32,
    palpable_objects: &[PalpableObject],
) -> Vec<CatchDiffObj> {
    if palpable_objects.len() < 2 {
        return Vec::new();
    }
    let mut half_catcher_width = calculate_catch_width(cs) * 0.5;
    half_catcher_width *= 1.0 - ((cs - 5.5).max(0.0) * 0.0625);
    let scaling_factor = NORMALIZED_HALF_CATCHER_WIDTH / half_catcher_width;
    let term = NORMALIZED_HALF_CATCHER_WIDTH - ABSOLUTE_PLAYER_POSITIONING_ERROR;

    let mut diff_objects = Vec::with_capacity(palpable_objects.len() - 1);
    let mut last_object = palpable_objects[0];
    let mut last_player_pos: Option<f32> = None;

    for (idx, &hit_object) in palpable_objects[1..].iter().enumerate() {
        let normalized_pos = hit_object.effective_x() * scaling_factor;
        let last_normalized_pos = last_object.effective_x() * scaling_factor;
        let start_time = hit_object.start_time / clock_rate;
        let delta_time = (hit_object.start_time - last_object.start_time) / clock_rate;
        let strain_time = delta_time.max(40.0);

        let prev_player = last_player_pos.unwrap_or(last_normalized_pos);
        let mut player_pos = prev_player.clamp(normalized_pos - term, normalized_pos + term);
        let dist_moved = player_pos - prev_player;
        let exact_dist_moved = normalized_pos - prev_player;
        if last_object.hyper_dash {
            player_pos = normalized_pos;
        }

        diff_objects.push(CatchDiffObj {
            idx,
            start_time,
            delta_time,
            dist_moved,
            exact_dist_moved,
            strain_time,
            last_hyper_dash: last_object.hyper_dash,
            last_dist_to_hyper_dash: last_object.dist_to_hyper_dash,
        });

        last_object = hit_object;
        last_player_pos = Some(player_pos);
    }

    diff_objects
}

#[inline]
fn evaluate_movement(curr: CatchDiffObj, diff_objects: &[CatchDiffObj], clock_rate: f64) -> f64 {
    let catch_last_obj = curr.idx.checked_sub(1).map(|i| diff_objects[i]);
    let catch_last_last_obj = curr.idx.checked_sub(2).map(|i| diff_objects[i]);

    let weighted_strain_time = curr.strain_time + 13.0 + (3.0 / clock_rate);
    let abs_dist_moved = f64::from(curr.dist_moved.abs());
    let mut dist_addition = if abs_dist_moved == 0.0 {
        0.0
    } else {
        abs_dist_moved.powf(1.3) / 510.0
    };
    let sqrt_strain = weighted_strain_time.sqrt();
    let last_strain_time = catch_last_obj.map_or(0.0, |obj| obj.strain_time);

    if curr.dist_moved.abs() > 0.1 {
        let last_dist_moved = catch_last_obj.map_or(0.0, |obj| obj.dist_moved);
        if curr.idx >= 1
            && last_dist_moved.abs() > 0.1
            && curr.dist_moved.signum() != last_dist_moved.signum()
        {
            let bonus_factor = f64::from(curr.dist_moved.abs().min(50.0) / 50.0);
            let anti_flow_factor = f64::from(last_dist_moved.abs().min(70.0) / 70.0).max(0.38);
            dist_addition += DIRECTION_CHANGE_BONUS / (last_strain_time + 16.0).sqrt()
                * bonus_factor
                * anti_flow_factor
                * (1.0 - (weighted_strain_time / 1000.0).powf(3.0)).max(0.0);
        }

        dist_addition +=
            12.5 * f64::from(
                curr.dist_moved
                    .abs()
                    .min(NORMALIZED_HALF_CATCHER_WIDTH * 2.0),
            ) / f64::from(NORMALIZED_HALF_CATCHER_WIDTH * 6.0)
                / sqrt_strain;
    }

    let mut linear_spacing_count = 0;
    if curr.dist_moved != 0.0 {
        let curr_sign = curr.dist_moved.signum();
        let curr_spacing = (f64::from(curr.dist_moved) / curr.strain_time).abs();
        for &prev in diff_objects[curr.idx.saturating_sub(10)..curr.idx]
            .iter()
            .rev()
        {
            if curr_sign != prev.dist_moved.signum() || prev.dist_moved == 0.0 {
                break;
            }
            let prev_spacing = (f64::from(prev.dist_moved) / prev.strain_time).abs();
            let relative_difference = (curr_spacing / prev_spacing - 1.0).abs();
            if relative_difference > 0.05 {
                break;
            }
            linear_spacing_count += 1;
        }
    }

    dist_addition *= 0.7_f64.powi(linear_spacing_count);

    if curr.last_dist_to_hyper_dash <= 20.0 && !curr.last_hyper_dash {
        dist_addition *= 1.0
            + 5.7
                * f64::from((20.0 - curr.last_dist_to_hyper_dash) / 20.0)
                * ((curr.strain_time * clock_rate).min(265.0) / 265.0).powf(1.5);
    }

    let last_exact_dist_moved = catch_last_obj.map_or(0.0, |obj| obj.exact_dist_moved);
    let last_last_exact_dist_moved = catch_last_last_obj.map_or(0.0, |obj| obj.exact_dist_moved);
    let last_last_strain_time = catch_last_last_obj.map_or(0.0, |obj| obj.strain_time);

    if curr.idx >= 2
        && curr.exact_dist_moved.abs() <= NORMALIZED_HALF_CATCHER_WIDTH * 2.0
        && curr.exact_dist_moved == -last_exact_dist_moved
        && last_exact_dist_moved == -last_last_exact_dist_moved
        && curr.strain_time == last_strain_time
        && last_strain_time == last_last_strain_time
    {
        dist_addition = 0.0;
    }

    dist_addition / weighted_strain_time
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

#[cfg(test)]
mod tests {
    use super::FastCatchGradual;
    use rosu_pp::{Beatmap, Difficulty, any::DifficultyAttributes};

    #[test]
    fn fast_catch_matches_rosu_pp_with_streams_hr_and_spinners() {
        let src = b"osu file format v14\n[General]\nMode: 2\n[Difficulty]\nCircleSize: 4.5\nApproachRate: 9\nSliderMultiplier: 1.8\nSliderTickRate: 2\n[TimingPoints]\n0,400,4,1,0,100,1,0\n1500,-50,4,1,0,100,0,0\n[HitObjects]\n64,192,1000,1,0,0:0:0:0:\n448,192,1300,2,0,B|256:192|64:192,2,320\n64,192,2200,1,0,0:0:0:0:\n64,192,2400,1,0,0:0:0:0:\n256,192,2600,8,0,3200\n400,192,3500,1,0,0:0:0:0:\n";
        let map = Beatmap::from_bytes(src).unwrap();
        for (mods, hr_off) in [(0_u32, false), (16_u32, true), (64_u32, false)] {
            let diff = Difficulty::new().mods(mods);
            let attrs = map.attributes().difficulty(&diff).build();
            let inspected = diff.clone().inspect();
            let clock = inspected
                .clock_rate
                .unwrap_or_else(|| inspected.mods.clock_rate());
            let mut rosu = rosu_pp::GradualDifficulty::new(diff, &map);
            let mut fast = FastCatchGradual::new(
                &map,
                attrs.cs(),
                attrs.hit_windows().ar.unwrap_or(0.0),
                clock,
                false,
                hr_off,
            );
            assert_eq!(fast.source_object_end_times(), rosu.object_end_times());
            while rosu.advance() {
                assert!(fast.advance_source());
                let Some(DifficultyAttributes::Catch(expected)) = rosu.attributes() else {
                    panic!("expected catch");
                };
                assert_eq!(fast.attributes(), expected);
                let rosu_pp::any::Strains::Catch(expected_strains) = rosu.current_strains() else {
                    panic!("expected catch strains");
                };
                assert_eq!(fast.current_strains(), expected_strains);
            }
            assert!(!fast.advance_source());
        }
    }
}
