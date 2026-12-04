use std::borrow::Cow;

use rosu_map::{
    section::{
        general::GameMode,
        hit_objects::{
            BorrowedCurve, CurveBuffers, PathControlPoint, SliderEvent, SliderEventType,
            SliderEventsIter,
        },
    },
    util::Pos,
};
use rosu_pp::Beatmap;
use rosu_pp::model::{
    control_point::{DifficultyPoint, TimingPoint},
    hit_object::{HitObjectKind, HoldNote, Spinner},
};

use super::stacking::{csharp_sort_by, old_stacking, stacking};

pub(crate) const PLAYFIELD_BASE_SIZE: Pos = Pos::new(512.0, 384.0);
pub(crate) const NORMALIZED_RADIUS: i32 = 50;
pub(crate) const NORMALIZED_DIAMETER: i32 = NORMALIZED_RADIUS * 2;
pub(crate) const MIN_DELTA_TIME: f64 = 25.0;
const OBJECT_RADIUS: f32 = 64.0;
const PREEMPT_MIN: f64 = 450.0;
const BASE_SCORING_DIST: f32 = 100.0;
const BROKEN_GAMEFIELD_ROUNDING_ALLOWANCE: f32 = 1.00041;
pub(super) const STACK_DISTANCE: f32 = 3.0;
const ASSUMED_SLIDER_RADIUS: f32 = NORMALIZED_RADIUS as f32 * 1.8;
const HD_FADE_IN_DURATION_MULTIPLIER: f64 = 0.4;
const HD_FADE_OUT_DURATION_MULTIPLIER: f64 = 0.3;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum OsuReflection {
    None,
    Vertical,
    Horizontal,
    Both,
}

#[derive(Copy, Clone)]
pub(crate) struct ScalingFactor {
    pub(crate) factor: f32,
    pub(crate) radius: f64,
    pub(crate) scale: f32,
}

impl ScalingFactor {
    pub(crate) fn new(cs: f32) -> Self {
        let scale =
            (f64::from(1.0_f32) - f64::from(0.7_f32) * ((f64::from(cs) - 5.0) / 5.0)) as f32 / 2.0
                * BROKEN_GAMEFIELD_ROUNDING_ALLOWANCE;
        let radius = f64::from(OBJECT_RADIUS * scale);
        let factor = NORMALIZED_RADIUS as f32 / radius as f32;
        Self {
            factor,
            radius,
            scale,
        }
    }

    #[inline]
    pub(crate) fn stack_offset(&self, stack_height: i32) -> Pos {
        let off = stack_height as f32 * self.scale * -6.4;
        Pos::new(off, off)
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum NestedKind {
    Repeat,
    Tail,
    Tick,
}

#[derive(Copy, Clone)]
pub(super) struct NestedObj {
    pub(super) pos: Pos,
    pub(super) start_time: f64,
    pub(super) kind: NestedKind,
}

pub(super) struct TempSlider {
    pub(super) end_time: f64,
    pub(super) lazy_path_end_offset: Pos,
    pub(super) nested_objects: Vec<NestedObj>,
}

impl TempSlider {
    pub(super) fn tail_pos(&self) -> Option<Pos> {
        self.nested_objects
            .iter()
            .rfind(|n| n.kind == NestedKind::Tail)
            .map(|n| n.pos)
    }

    pub(super) fn repeat_count(&self) -> usize {
        self.nested_objects
            .iter()
            .filter(|n| n.kind == NestedKind::Repeat)
            .count()
    }
}

pub(super) enum TempKind {
    Circle,
    Slider(TempSlider),
    Spinner { duration: f64 },
}

pub(super) struct TempOsuObj {
    pub(super) pos: Pos,
    pub(super) time_preempt: f64,
    pub(super) start_time: f64,
    pub(super) stack_height: i32,
    pub(super) stack_offset: Pos,
    pub(super) kind: TempKind,
}

impl TempOsuObj {
    #[inline]
    pub(super) fn is_circle(&self) -> bool {
        matches!(self.kind, TempKind::Circle)
    }
    #[inline]
    pub(super) fn is_slider(&self) -> bool {
        matches!(self.kind, TempKind::Slider(_))
    }
    #[inline]
    pub(super) fn is_spinner(&self) -> bool {
        matches!(self.kind, TempKind::Spinner { .. })
    }
    #[inline]
    pub(super) fn end_time(&self) -> f64 {
        match &self.kind {
            TempKind::Circle => self.start_time,
            TempKind::Slider(s) => s.end_time,
            TempKind::Spinner { duration } => self.start_time + *duration,
        }
    }
    #[inline]
    pub(super) fn stacked_pos(&self) -> Pos {
        Pos::new(
            self.pos.x + self.stack_offset.x,
            self.pos.y + self.stack_offset.y,
        )
    }
    #[inline]
    pub(super) fn end_pos(&self) -> Pos {
        match &self.kind {
            TempKind::Circle | TempKind::Spinner { .. } => self.pos,
            TempKind::Slider(s) => s.tail_pos().unwrap_or_default(),
        }
    }
    #[inline]
    pub(super) fn stacked_end_pos(&self) -> Pos {
        self.end_pos() + self.stack_offset
    }
}

/// Compact per-source-object metadata retained for score simulation & gradual stepping.
#[derive(Copy, Clone)]
pub(crate) struct OsuObjMeta {
    pub(crate) start_time: f64,
    pub(crate) kind: OsuObjMetaKind,
}

#[derive(Copy, Clone)]
pub(crate) enum OsuObjMetaKind {
    Circle,
    Slider {
        large_ticks: u32,
        nested_len: u32,
        repeats: u32,
        ticks: u32,
    },
    Spinner {
        duration: f64,
    },
}

/// Contiguous, pointer-free osu! difficulty object.
#[derive(Copy, Clone)]
pub(crate) struct OsuDiffObj {
    pub(crate) idx: usize,
    pub(crate) start_time: f64,
    pub(crate) delta_time: f64,
    pub(crate) end_time: f64,
    pub(crate) base_start_time: f64,
    pub(crate) base_end_time: f64,
    pub(crate) base_time_preempt: f64,
    pub(crate) fade_in_start_time: f64,
    pub(crate) fade_in_duration: f64,
    pub(crate) stacked_pos: Pos,
    pub(crate) stacked_end_pos: Pos,
    pub(crate) is_slider: bool,
    pub(crate) is_spinner: bool,
    pub(crate) repeat_count: usize,
    pub(crate) adjusted_delta_time: f64,
    pub(crate) jump_dist: f64,
    pub(crate) lazy_jump_dist: f64,
    pub(crate) min_jump_time: f64,
    pub(crate) travel_dist: f64,
    pub(crate) travel_time: f64,
    pub(crate) lazy_end_pos: Option<Pos>,
    pub(crate) lazy_travel_dist: f64,
    pub(crate) lazy_travel_time: f64,
    pub(crate) angle: Option<f64>,
    pub(crate) normalized_vector_angle: Option<f64>,
    pub(crate) small_circle_bonus: f64,
    pub(crate) hit_window_great: f64,
    pub(crate) time_preempt: f64,
    pub(crate) radius: f64,
}

impl OsuDiffObj {
    #[inline]
    pub(crate) fn opacity_at(&self, time: f64, hidden: bool) -> f64 {
        if time > self.base_start_time {
            return 0.0;
        }
        if hidden {
            let hidden_fade_in = if self.is_slider {
                self.fade_in_duration
            } else {
                self.base_time_preempt * HD_FADE_IN_DURATION_MULTIPLIER
            };
            let fade_out_start_time = self.fade_in_start_time + hidden_fade_in;
            let fade_out_duration = self.base_time_preempt * HD_FADE_OUT_DURATION_MULTIPLIER;

            ((time - self.fade_in_start_time) / self.fade_in_duration)
                .clamp(0.0, 1.0)
                .min(1.0 - ((time - fade_out_start_time) / fade_out_duration).clamp(0.0, 1.0))
        } else {
            ((time - self.fade_in_start_time) / self.fade_in_duration).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub(crate) fn end_cursor_pos(&self) -> Pos {
        self.lazy_end_pos.unwrap_or(self.stacked_pos)
    }
}

pub(crate) fn build_osu_objects(
    map: &Beatmap,
    scaling_factor: &ScalingFactor,
    reflection: OsuReflection,
    time_preempt: f64,
    freeze_frame: bool,
    clock_rate: f64,
    hit_window_great_2x: f64,
) -> (Vec<OsuObjMeta>, Vec<OsuDiffObj>, Vec<f64>) {
    let n = map.hit_objects.len();
    let mut curve_bufs = CurveBuffers::default();
    let mut ticks_buf = Vec::new();
    let mut reflected_points: Vec<PathControlPoint> = Vec::new();
    let mut last_new_combo_time = 0.0;

    let mut temp_objects = Vec::with_capacity(n);
    for h in &map.hit_objects {
        if h.new_combo {
            last_new_combo_time = h.start_time;
        }
        let obj_preempt = time_preempt
            + if freeze_frame {
                h.start_time - last_new_combo_time
            } else {
                0.0
            };
        let kind = match &h.kind {
            HitObjectKind::Circle => TempKind::Circle,
            HitObjectKind::Slider(slider) => TempKind::Slider(build_temp_slider(
                h.start_time,
                slider,
                map,
                reflection,
                &mut curve_bufs,
                &mut ticks_buf,
                &mut reflected_points,
            )),
            HitObjectKind::Spinner(Spinner { duration })
            | HitObjectKind::Hold(HoldNote { duration }) => TempKind::Spinner {
                duration: *duration,
            },
        };
        temp_objects.push(TempOsuObj {
            pos: h.pos,
            time_preempt: obj_preempt,
            start_time: h.start_time,
            stack_height: 0,
            stack_offset: Pos::default(),
            kind,
        });
    }

    for obj in &mut temp_objects {
        match reflection {
            OsuReflection::None => {}
            OsuReflection::Vertical => obj.pos.y = PLAYFIELD_BASE_SIZE.y - obj.pos.y,
            OsuReflection::Horizontal => obj.pos.x = PLAYFIELD_BASE_SIZE.x - obj.pos.x,
            OsuReflection::Both => {
                obj.pos.x = PLAYFIELD_BASE_SIZE.x - obj.pos.x;
                obj.pos.y = PLAYFIELD_BASE_SIZE.y - obj.pos.y;
            }
        }
        if let TempKind::Slider(s) = &mut obj.kind {
            for nested in &mut s.nested_objects {
                nested.pos = obj.pos + nested.pos;
            }
        }
    }

    let stack_threshold = f64::from((time_preempt as f32) * map.stack_leniency);
    if map.version >= 6 {
        stacking(&mut temp_objects, stack_threshold);
    } else {
        old_stacking(&mut temp_objects, stack_threshold);
    }

    for h in &mut temp_objects {
        h.stack_offset = scaling_factor.stack_offset(h.stack_height);
    }

    let mut metas = Vec::with_capacity(n);
    let mut end_times = Vec::with_capacity(n);
    for h in &temp_objects {
        let end_time = h.end_time();
        end_times.push(end_time);
        let kind = match &h.kind {
            TempKind::Circle => OsuObjMetaKind::Circle,
            TempKind::Slider(s) => {
                let mut repeats = 0u32;
                let mut ticks = 0u32;
                for nested in &s.nested_objects {
                    match nested.kind {
                        NestedKind::Repeat => repeats += 1,
                        NestedKind::Tick => ticks += 1,
                        NestedKind::Tail => {}
                    }
                }
                OsuObjMetaKind::Slider {
                    large_ticks: repeats + ticks,
                    nested_len: s.nested_objects.len() as u32,
                    repeats,
                    ticks,
                }
            }
            TempKind::Spinner { duration } => OsuObjMetaKind::Spinner {
                duration: *duration,
            },
        };
        metas.push(OsuObjMeta {
            start_time: h.start_time,
            kind,
        });
    }

    let diff_objects = create_diff_objects(
        &temp_objects,
        clock_rate,
        scaling_factor,
        hit_window_great_2x,
    );

    (metas, diff_objects, end_times)
}

fn build_temp_slider(
    start_time: f64,
    slider: &rosu_pp::model::hit_object::Slider,
    map: &Beatmap,
    reflection: OsuReflection,
    curve_bufs: &mut CurveBuffers,
    ticks_buf: &mut Vec<SliderEvent>,
    reflected_points: &mut Vec<PathControlPoint>,
) -> TempSlider {
    let beat_len = timing_point_at(&map.timing_points, start_time)
        .map_or(TimingPoint::DEFAULT_BEAT_LEN, |p| p.beat_len);
    let (slider_velocity, generate_ticks) = difficulty_point_at(&map.difficulty_points, start_time)
        .map_or(
            (
                DifficultyPoint::DEFAULT_SLIDER_VELOCITY,
                DifficultyPoint::DEFAULT_GENERATE_TICKS,
            ),
            |p| (p.slider_velocity, p.generate_ticks),
        );

    let pts: &[PathControlPoint] = match reflection {
        OsuReflection::None => &slider.control_points,
        OsuReflection::Vertical => {
            reflected_points.clear();
            reflected_points.extend(slider.control_points.iter().map(|p| {
                let mut q = *p;
                q.pos = Pos::new(q.pos.x, -q.pos.y);
                q
            }));
            reflected_points.as_slice()
        }
        OsuReflection::Horizontal => {
            reflected_points.clear();
            reflected_points.extend(slider.control_points.iter().map(|p| {
                let mut q = *p;
                q.pos = Pos::new(-q.pos.x, q.pos.y);
                q
            }));
            reflected_points.as_slice()
        }
        OsuReflection::Both => {
            reflected_points.clear();
            reflected_points.extend(slider.control_points.iter().map(|p| {
                let mut q = *p;
                q.pos = Pos::new(-q.pos.x, -q.pos.y);
                q
            }));
            reflected_points.as_slice()
        }
    };

    let path = BorrowedCurve::new(GameMode::Osu, pts, slider.expected_dist, curve_bufs);
    let span_count = slider.span_count() as f64;
    let velocity = f64::from(BASE_SCORING_DIST) * map.slider_multiplier
        / get_precision_adjusted_beat_len(slider_velocity, beat_len);
    let scoring_dist = velocity * beat_len;
    let end_time = start_time + span_count * path.dist() / velocity;
    let duration = end_time - start_time;
    let span_duration = duration / span_count;
    let tick_dist_multiplier = if map.version < 8 {
        slider_velocity.recip()
    } else {
        1.0
    };
    let tick_dist = if generate_ticks {
        scoring_dist / map.slider_tick_rate * tick_dist_multiplier
    } else {
        f64::INFINITY
    };

    let events = SliderEventsIter::new(
        start_time,
        span_duration,
        velocity,
        tick_dist,
        path.dist(),
        slider.span_count() as i32,
        ticks_buf,
    );

    let end_progress = if slider.span_count().is_multiple_of(2) {
        0.0
    } else {
        1.0
    };
    let end_path_pos = path.position_at(end_progress);

    let mut nested_objects = Vec::new();
    let mut strictly_sorted = true;
    let mut prev_t = f64::NEG_INFINITY;
    for e in events {
        let obj = match e.kind {
            SliderEventType::Tick => NestedObj {
                pos: path.position_at(e.path_progress),
                start_time: e.time,
                kind: NestedKind::Tick,
            },
            SliderEventType::Repeat => NestedObj {
                pos: path.position_at(e.path_progress),
                start_time: start_time + f64::from(e.span_idx + 1) * span_duration,
                kind: NestedKind::Repeat,
            },
            SliderEventType::Tail => NestedObj {
                pos: end_path_pos,
                start_time: e.time,
                kind: NestedKind::Tail,
            },
            SliderEventType::Head | SliderEventType::LastTick => continue,
        };
        if !prev_t.total_cmp(&obj.start_time).is_lt() {
            strictly_sorted = false;
        }
        prev_t = obj.start_time;
        nested_objects.push(obj);
    }

    if !strictly_sorted {
        csharp_sort_by(&mut nested_objects, |a, b| {
            a.start_time.total_cmp(&b.start_time)
        });
    }

    // Precompute lazy slider path offset while `BorrowedCurve` is alive!
    let mut tracking_end_time = (start_time + duration - 36.0).max(start_time + duration / 2.0);
    if let Some(tick) = nested_objects
        .iter()
        .rfind(|n| n.kind == NestedKind::Tick)
        .filter(|tick| tick.start_time > tracking_end_time)
    {
        tracking_end_time = tick.start_time;
    }
    let lazy_travel_time = tracking_end_time - start_time;
    let mut end_time_min = lazy_travel_time / span_duration;
    if end_time_min % 2.0 >= 1.0 {
        end_time_min = 1.0 - end_time_min % 1.0;
    } else {
        end_time_min %= 1.0;
    }
    let lazy_path_end_offset = path.position_at(end_time_min);

    TempSlider {
        end_time,
        lazy_path_end_offset,
        nested_objects,
    }
}

fn create_diff_objects(
    temp_objects: &[TempOsuObj],
    clock_rate: f64,
    scaling_factor: &ScalingFactor,
    hit_window_great: f64,
) -> Vec<OsuDiffObj> {
    if temp_objects.len() < 2 {
        return Vec::new();
    }
    let small_circle_bonus = (1.0 + (30.0 - scaling_factor.radius) / 70.0).max(1.0);
    let mut diff_objects: Vec<OsuDiffObj> = Vec::with_capacity(temp_objects.len() - 1);

    for idx in 0..(temp_objects.len() - 1) {
        let last_obj = &temp_objects[idx];
        let curr_obj = &temp_objects[idx + 1];
        let delta_time = (curr_obj.start_time - last_obj.start_time) / clock_rate;
        let start_time = curr_obj.start_time / clock_rate;
        let end_time = curr_obj.end_time() / clock_rate;
        let adjusted_delta_time = delta_time.max(MIN_DELTA_TIME);
        let fade_in_start_time = curr_obj.start_time - curr_obj.time_preempt;
        let fade_in_duration = 400.0 * (curr_obj.time_preempt / PREEMPT_MIN).min(1.0);
        let repeat_count = match &curr_obj.kind {
            TempKind::Slider(s) => s.repeat_count(),
            _ => 0,
        };

        let mut obj = OsuDiffObj {
            idx,
            start_time,
            delta_time,
            end_time,
            base_start_time: curr_obj.start_time,
            base_end_time: curr_obj.end_time(),
            base_time_preempt: curr_obj.time_preempt,
            fade_in_start_time,
            fade_in_duration,
            stacked_pos: curr_obj.stacked_pos(),
            stacked_end_pos: curr_obj.stacked_end_pos(),
            is_slider: curr_obj.is_slider(),
            is_spinner: curr_obj.is_spinner(),
            repeat_count,
            adjusted_delta_time,
            jump_dist: 0.0,
            lazy_jump_dist: 0.0,
            min_jump_time: adjusted_delta_time,
            travel_dist: 0.0,
            travel_time: 0.0,
            lazy_end_pos: None,
            lazy_travel_dist: 0.0,
            lazy_travel_time: 0.0,
            angle: None,
            normalized_vector_angle: None,
            small_circle_bonus,
            hit_window_great,
            time_preempt: curr_obj.time_preempt / clock_rate,
            radius: scaling_factor.radius,
        };

        if let TempKind::Slider(slider) = &curr_obj.kind {
            compute_slider_cursor_pos(&mut obj, curr_obj, slider, scaling_factor.radius);
            obj.travel_dist = obj.lazy_travel_dist * (repeat_count as f64).powf(0.3).max(1.0);
            obj.travel_time = (obj.lazy_travel_time / clock_rate).max(MIN_DELTA_TIME);
        }

        if !curr_obj.is_spinner() && !last_obj.is_spinner() {
            let sf = scaling_factor.factor;
            let last_diff = idx.checked_sub(1).map(|i| diff_objects[i]);
            let last_last_diff = idx.checked_sub(2).map(|i| diff_objects[i]);

            let last_cursor_pos =
                last_diff.map_or_else(|| last_obj.stacked_pos(), |d| d.end_cursor_pos());
            obj.jump_dist = f64::from((last_obj.stacked_pos() - obj.stacked_pos).length() * sf);
            obj.lazy_jump_dist = f64::from((obj.stacked_pos - last_cursor_pos).length() * sf);

            if let Some(last_diff) = last_diff {
                if last_obj.is_slider() {
                    let last_travel_time =
                        (last_diff.lazy_travel_time / clock_rate).max(MIN_DELTA_TIME);
                    obj.min_jump_time =
                        (obj.adjusted_delta_time - last_travel_time).max(MIN_DELTA_TIME);
                }

                if let Some(last_last_diff) = last_last_diff
                    && !last_last_diff.is_spinner
                {
                    let last_last_cursor_pos = last_last_diff.end_cursor_pos();
                    let angle_last_cursor_pos =
                        if last_diff.is_slider && last_diff.travel_dist > 0.0 {
                            last_obj.stacked_pos()
                        } else {
                            last_cursor_pos
                        };
                    let angle = calculate_angle(
                        obj.stacked_pos,
                        angle_last_cursor_pos,
                        last_last_cursor_pos,
                    );
                    let vector = obj.stacked_pos - angle_last_cursor_pos;
                    obj.normalized_vector_angle =
                        Some(f64::from(vector.y.abs()).atan2(f64::from(vector.x.abs())));

                    let slider_last_last_pos = if let TempKind::Slider(slider) = &last_obj.kind
                        && last_diff.travel_dist > 0.0
                    {
                        slider
                            .nested_objects
                            .len()
                            .checked_sub(2)
                            .and_then(|i| slider.nested_objects.get(i))
                            .map_or_else(
                                || last_obj.stacked_pos(),
                                |nested| nested.pos + last_obj.stack_offset,
                            )
                    } else {
                        last_last_cursor_pos
                    };
                    let slider_angle =
                        calculate_angle(obj.stacked_pos, last_cursor_pos, slider_last_last_pos);
                    obj.angle = Some(angle.min(slider_angle));
                }
            }
        }

        diff_objects.push(obj);
    }

    diff_objects
}

fn compute_slider_cursor_pos(
    obj: &mut OsuDiffObj,
    curr_obj: &TempOsuObj,
    slider: &TempSlider,
    radius: f64,
) {
    let pos = curr_obj.pos;
    let stack_offset = curr_obj.stack_offset;
    let start_time = curr_obj.start_time;
    let duration = slider.end_time - start_time;

    let mut nested_objects = Cow::Borrowed(slider.nested_objects.as_slice());
    let mut tracking_end_time = (start_time + duration - 36.0).max(start_time + duration / 2.0);

    let last_real_tick = nested_objects
        .iter()
        .enumerate()
        .rfind(|(_, n)| n.kind == NestedKind::Tick);

    if let Some((idx, tick)) =
        last_real_tick.filter(|(_, tick)| tick.start_time > tracking_end_time)
    {
        tracking_end_time = tick.start_time;
        nested_objects.to_mut()[idx..].rotate_left(1);
    }

    obj.lazy_travel_time = tracking_end_time - start_time;
    let nested_objects = nested_objects.as_ref();

    let mut lazy_end_pos = pos + stack_offset + slider.lazy_path_end_offset;
    let mut curr_cursor_pos = pos + stack_offset;
    let scaling_factor = f64::from(NORMALIZED_RADIUS) / radius;

    for (curr_movement_obj, i) in nested_objects.iter().zip(1..) {
        let mut curr_movement = curr_movement_obj.pos + stack_offset - curr_cursor_pos;
        let mut curr_movement_len = scaling_factor * f64::from(curr_movement.length());
        let mut required_movement = f64::from(ASSUMED_SLIDER_RADIUS);

        if i == nested_objects.len() {
            let lazy_movement = lazy_end_pos - curr_cursor_pos;
            if lazy_movement.length() < curr_movement.length() {
                curr_movement = lazy_movement;
            }
            curr_movement_len = scaling_factor * f64::from(curr_movement.length());
        } else if curr_movement_obj.kind == NestedKind::Repeat {
            required_movement = f64::from(NORMALIZED_RADIUS);
        }

        if curr_movement_len > required_movement {
            curr_cursor_pos += curr_movement
                * ((curr_movement_len - required_movement) / curr_movement_len) as f32;
            curr_movement_len *= (curr_movement_len - required_movement) / curr_movement_len;
            obj.lazy_travel_dist += curr_movement_len;
        }

        if i == nested_objects.len() {
            lazy_end_pos = curr_cursor_pos;
        }
    }

    obj.lazy_end_pos = Some(lazy_end_pos);
}

#[inline]
fn calculate_angle(current: Pos, last: Pos, last_last: Pos) -> f64 {
    let v1 = last_last - last;
    let v2 = current - last;
    let dot = v1.dot(v2);
    let det = v1.x * v2.y - v1.y * v2.x;
    f64::from(det).atan2(f64::from(dot)).abs()
}

#[inline]
pub(crate) fn reverse_lerp(x: f64, start: f64, end: f64) -> f64 {
    ((x - start) / (end - start)).clamp(0.0, 1.0)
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
