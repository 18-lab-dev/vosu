use std::cmp::{self, Ordering};

use rosu_map::section::{
    events::BreakPeriod,
    general::GameMode,
    hit_objects::{PathControlPoint, PathType, hit_samples::HitSoundType},
};
use rosu_map::util::{MAX_PARSE_VALUE, Pos};
use rosu_pp::Beatmap;
use rosu_pp::model::{
    control_point::{DifficultyPoint, EffectPoint, TimingPoint},
    hit_object::{HitObject, HitObjectKind, HoldNote, Slider, Spinner},
};

const LATEST_FORMAT_VERSION: i32 = 14;
const DEFAULT_SLIDER_LENIENCY: f32 = 0.7;
const MAX_COORDINATE_VALUE: i32 = 131_072;
const HIT_CIRCLE: i32 = 1;
const HIT_SLIDER: i32 = 1 << 1;
const HIT_NEW_COMBO: i32 = 1 << 2;
const HIT_SPINNER: i32 = 1 << 3;
const HIT_HOLD: i32 = 1 << 7;
const EFFECT_KIAI: i32 = 1 << 0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    General,
    Difficulty,
    Events,
    TimingPoints,
    HitObjects,
    Ignored,
}

impl Section {
    #[inline]
    fn from_line(line: &str) -> Option<Self> {
        let name = line.strip_prefix('[')?.strip_suffix(']')?;
        match name {
            "General" => Some(Self::General),
            "Difficulty" => Some(Self::Difficulty),
            "Events" => Some(Self::Events),
            "TimingPoints" => Some(Self::TimingPoints),
            "HitObjects" => Some(Self::HitObjects),
            "Editor" | "Metadata" | "Colours" | "Variables" | "CatchTheBeat" | "Mania" => {
                Some(Self::Ignored)
            }
            _ => None,
        }
    }
}

#[inline]
fn f64_not_eq(a: f64, b: f64) -> bool {
    (a - b).abs() >= f64::EPSILON
}

#[inline]
fn f32_eq(a: f32, b: f32) -> bool {
    (a - b).abs() <= f32::EPSILON
}

#[inline]
fn trim_end_fast(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 {
        let b = bytes[end - 1];
        if b < 0x80 {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
                end -= 1;
            } else {
                return &s[..end];
            }
        } else {
            return s[..end].trim_end();
        }
    }
    ""
}

#[inline]
fn trim_ascii_fast(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        let b = bytes[start];
        if b < 0x80 {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
                start += 1;
            } else {
                break;
            }
        } else {
            return s[start..].trim();
        }
    }
    trim_end_fast(&s[start..])
}

#[inline]
fn find_comment(line: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(rel) = line[offset..].find('/') {
        let idx = offset + rel;
        if line.as_bytes().get(idx + 1) == Some(&b'/') {
            return Some(idx);
        }
        offset = idx + 1;
    }
    None
}

#[inline]
fn trim_comment_fast(line: &str) -> &str {
    match find_comment(line) {
        Some(idx) => trim_end_fast(&line[..idx]),
        None => line,
    }
}

#[inline]
fn should_skip_line(line: &str) -> bool {
    let Some(&first) = line.as_bytes().first() else {
        return true;
    };
    if first == b'/' {
        return line.starts_with("//");
    }
    if first > b' ' && first < 0x80 {
        return false;
    }
    line.trim_start().starts_with("//")
}

#[inline]
fn split_sign(bytes: &[u8]) -> (bool, &[u8]) {
    match bytes.first() {
        Some(&b'-') => (true, &bytes[1..]),
        Some(&b'+') => (false, &bytes[1..]),
        _ => (false, bytes),
    }
}

#[inline]
fn parse_i32_exact(s: &str) -> Option<i32> {
    let (neg, digits) = split_sign(s.as_bytes());
    if digits.is_empty() {
        return None;
    }
    if digits.len() <= 9 {
        let mut acc: i32 = 0;
        for &b in digits {
            if !b.is_ascii_digit() {
                return None;
            }
            acc = acc * 10 + i32::from(b - b'0');
        }
        return Some(if neg { -acc } else { acc });
    }
    s.parse::<i32>().ok()
}

#[inline]
fn parse_i32_num(s: &str) -> Option<i32> {
    let n = parse_i32_exact(trim_ascii_fast(s))?;
    (n >= -MAX_PARSE_VALUE).then_some(n)
}

#[inline]
fn parse_f64_with_limits(s: &str, limit: f64) -> Option<f64> {
    let s = trim_ascii_fast(s);
    let (neg, digits) = split_sign(s.as_bytes());
    if !digits.is_empty() && digits.len() <= 15 {
        let mut acc: u64 = 0;
        let mut all_digits = true;
        for &b in digits {
            if !b.is_ascii_digit() {
                all_digits = false;
                break;
            }
            acc = acc * 10 + u64::from(b - b'0');
        }
        if all_digits {
            let n = if neg { -(acc as f64) } else { acc as f64 };
            return (-limit..=limit).contains(&n).then_some(n);
        }
    }
    let n = s.parse::<f64>().ok()?;
    (-limit..=limit).contains(&n).then_some(n)
}

#[inline]
fn parse_f64_num(s: &str) -> Option<f64> {
    parse_f64_with_limits(s, f64::from(MAX_PARSE_VALUE))
}

#[inline]
fn parse_f32_num(s: &str) -> Option<f32> {
    let n = trim_ascii_fast(s).parse::<f32>().ok()?;
    let limit = MAX_PARSE_VALUE as f32;
    (-limit..=limit).contains(&n).then_some(n)
}

#[inline]
fn parse_small_coord_int(s: &str) -> Option<f32> {
    let (neg, digits) = split_sign(s.as_bytes());
    if digits.is_empty() || digits.len() > 6 {
        return None;
    }
    let mut acc: i32 = 0;
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + i32::from(b - b'0');
    }
    let val = if neg { -acc } else { acc };
    ((-MAX_COORDINATE_VALUE..=MAX_COORDINATE_VALUE).contains(&val)).then_some(val as f32)
}

/// Only the formats that osu!lazer writes keep the decimals of a position.
const FIRST_LAZER_VERSION: i32 = 128;

#[inline]
fn parse_coord_f32(s: &str, version: i32) -> Option<f32> {
    let s = trim_ascii_fast(s);
    if let Some(v) = parse_small_coord_int(s) {
        return Some(v);
    }
    let limit = MAX_COORDINATE_VALUE as f32;
    let n: f32 = s.parse().ok().filter(|n| (-limit..=limit).contains(n))?;
    let decimals = version >= FIRST_LAZER_VERSION;
    Some(if decimals { n } else { n as i32 as f32 })
}

#[inline]
fn insert_by_time<T>(points: &mut Vec<T>, point: T, time_of: impl Fn(&T) -> f64) {
    let t = time_of(&point);
    if points
        .last()
        .is_none_or(|last| time_of(last).total_cmp(&t) == Ordering::Less)
    {
        points.push(point);
    } else {
        match points.binary_search_by(|probe| time_of(probe).total_cmp(&t)) {
            Err(i) => points.insert(i, point),
            Ok(i) => points[i] = point,
        }
    }
}

#[inline]
fn last_at_or_before<T>(points: &[T], time: f64, time_of: impl Fn(&T) -> f64) -> Option<&T> {
    if points
        .last()
        .is_some_and(|last| time_of(last).total_cmp(&time) != Ordering::Greater)
    {
        points.last()
    } else if points.is_empty() {
        None
    } else {
        points
            .binary_search_by(|probe| time_of(probe).total_cmp(&time))
            .map_or_else(|i| i.checked_sub(1), Some)
            .map(|i| &points[i])
    }
}

struct FastParserState {
    version: i32,
    stack_leniency: f32,
    mode: GameMode,
    has_approach_rate: bool,
    hp_drain_rate: f32,
    circle_size: f32,
    overall_difficulty: f32,
    approach_rate: f32,
    slider_multiplier: f64,
    slider_tick_rate: f64,
    breaks: Vec<BreakPeriod>,
    timing_points: Vec<TimingPoint>,
    difficulty_points: Vec<DifficultyPoint>,
    effect_points: Vec<EffectPoint>,
    hit_objects: Vec<HitObject>,
    hit_sounds: Vec<HitSoundType>,
    is_sorted: bool,
    current_combo_index: usize,
    pending_control_points_time: f64,
    pending_timing_point: Option<TimingPoint>,
    pending_difficulty_point: Option<DifficultyPoint>,
    pending_effect_point: Option<EffectPoint>,
    curve_points: Vec<PathControlPoint>,
    vertices: Vec<PathControlPoint>,
    point_ranges: Vec<(usize, usize)>,
}

impl FastParserState {
    fn new(version: i32) -> Self {
        Self {
            version,
            stack_leniency: DEFAULT_SLIDER_LENIENCY,
            mode: GameMode::Osu,
            has_approach_rate: false,
            hp_drain_rate: 5.0,
            circle_size: 5.0,
            overall_difficulty: 5.0,
            approach_rate: 5.0,
            slider_multiplier: 1.4,
            slider_tick_rate: 1.0,
            breaks: Vec::new(),
            timing_points: Vec::with_capacity(4),
            difficulty_points: Vec::new(),
            effect_points: Vec::with_capacity(32),
            hit_objects: Vec::new(),
            hit_sounds: Vec::new(),
            is_sorted: true,
            current_combo_index: 0,
            pending_control_points_time: f64::NEG_INFINITY,
            pending_timing_point: None,
            pending_difficulty_point: None,
            pending_effect_point: None,
            curve_points: Vec::with_capacity(8),
            vertices: Vec::with_capacity(8),
            point_ranges: Vec::with_capacity(8),
        }
    }

    fn flush_pending_points(&mut self) {
        if let Some(point) = self.pending_timing_point.take() {
            insert_by_time(&mut self.timing_points, point, |p| p.time);
        }

        if let Some(point) = self.pending_difficulty_point.take() {
            let existing = last_at_or_before(&self.difficulty_points, point.time, |p| p.time);
            let redundant = match existing {
                Some(existing) => point.is_redundant(existing),
                None => point.is_redundant(&DifficultyPoint::default()),
            };
            if !redundant {
                insert_by_time(&mut self.difficulty_points, point, |p| p.time);
            }
        }

        if let Some(point) = self.pending_effect_point.take() {
            let existing = last_at_or_before(&self.effect_points, point.time, |p| p.time);
            let redundant = match existing {
                Some(existing) => point.is_redundant(existing),
                None => point.is_redundant(&EffectPoint::default()),
            };
            if !redundant {
                insert_by_time(&mut self.effect_points, point, |p| p.time);
            }
        }
    }

    fn parse_general(&mut self, line: &str) {
        let line = trim_comment_fast(line);
        let mut split = line.split(':').map(trim_ascii_fast);
        let key = split.next().unwrap_or_else(|| trim_ascii_fast(line));
        let value = split.next().unwrap_or_default();
        match key {
            "StackLeniency" => {
                if let Some(v) = parse_f32_num(value) {
                    self.stack_leniency = v;
                }
            }
            "Mode" => match value {
                "0" => self.mode = GameMode::Osu,
                "1" => self.mode = GameMode::Taiko,
                "2" => self.mode = GameMode::Catch,
                "3" => self.mode = GameMode::Mania,
                _ => {}
            },
            _ => {}
        }
    }

    fn parse_difficulty(&mut self, line: &str) {
        let line = trim_comment_fast(line);
        let mut split = line.split(':').map(trim_ascii_fast);
        let key = split.next().unwrap_or_else(|| trim_ascii_fast(line));
        let value = split.next().unwrap_or_default();
        match key {
            "HPDrainRate" => {
                if let Some(v) = parse_f32_num(value) {
                    self.hp_drain_rate = v;
                }
            }
            "CircleSize" => {
                if let Some(v) = parse_f32_num(value) {
                    self.circle_size = v;
                }
            }
            "OverallDifficulty" => {
                if let Some(v) = parse_f32_num(value) {
                    self.overall_difficulty = v;
                    if !self.has_approach_rate {
                        self.approach_rate = v;
                    }
                }
            }
            "ApproachRate" => {
                if let Some(v) = parse_f32_num(value) {
                    self.approach_rate = v;
                    self.has_approach_rate = true;
                }
            }
            "SliderMultiplier" => {
                if let Some(v) = parse_f64_num(value) {
                    self.slider_multiplier = v;
                }
            }
            "SliderTickRate" => {
                if let Some(v) = parse_f64_num(value) {
                    self.slider_tick_rate = v;
                }
            }
            _ => {}
        }
    }

    fn parse_events(&mut self, line: &str) {
        let line = trim_comment_fast(line);
        let mut split = line.split(',');
        let Some(kind) = split.next() else {
            return;
        };
        if matches!(kind, "2" | "Break")
            && let (Some(start_str), Some(end_str)) = (split.next(), split.next())
            && let (Some(start_time), Some(end_raw)) =
                (parse_f64_num(start_str), parse_f64_num(end_str))
        {
            self.breaks.push(BreakPeriod {
                start_time,
                end_time: start_time.max(end_raw),
            });
        }
    }

    fn parse_timing_points(&mut self, line: &str) {
        let line = trim_comment_fast(line);
        let mut split = line.split(',');
        let (Some(time_str), Some(beat_len_str)) = (split.next(), split.next()) else {
            return;
        };
        let Some(time) = parse_f64_num(time_str) else {
            return;
        };
        let Ok(beat_len) = trim_ascii_fast(beat_len_str).parse::<f64>() else {
            return;
        };
        let limit = f64::from(MAX_PARSE_VALUE);
        if beat_len.abs() > limit {
            return;
        }
        let speed_multiplier = if beat_len < 0.0 {
            100.0 / -beat_len
        } else {
            1.0
        };
        let numerator = match split.next() {
            Some(v) => match parse_i32_num(v) {
                Some(n) if n >= 1 => n,
                _ => return,
            },
            None => 4,
        };
        let _ = split.next();
        let _ = split.next();
        let _ = split.next();
        let timing_change = split
            .next()
            .is_none_or(|next| next.as_bytes().first() == Some(&b'1'));
        let kiai = match split.next() {
            Some(v) => match parse_i32_exact(v) {
                Some(flags) => (flags & EFFECT_KIAI) != 0,
                None => return,
            },
            None => false,
        };

        if timing_change && beat_len.is_nan() {
            return;
        }
        if f64_not_eq(time, self.pending_control_points_time) {
            self.flush_pending_points();
        }
        self.pending_control_points_time = time;
        if timing_change {
            self.pending_timing_point
                .get_or_insert_with(|| TimingPoint::new(time, beat_len, numerator as u32));
        }
        let difficulty = DifficultyPoint::new(time, beat_len, speed_multiplier);
        let mut effect = EffectPoint::new(time, kiai);
        if matches!(self.mode, GameMode::Taiko | GameMode::Mania) {
            effect.scroll_speed = speed_multiplier.clamp(0.01, 10.0);
        }
        if timing_change {
            self.pending_difficulty_point.get_or_insert(difficulty);
            self.pending_effect_point.get_or_insert(effect);
        } else {
            self.pending_difficulty_point = Some(difficulty);
            self.pending_effect_point = Some(effect);
        }
    }

    fn convert_path_str(&mut self, point_str: &str, offset: Pos) -> bool {
        // Successfully parsed segments survive a later segment error, just
        // as in rosu-map. Only taking the finished path drains these points.
        self.point_ranges.clear();
        let mut start = 0;
        let bytes = point_str.as_bytes();
        for (idx, &b) in bytes.iter().enumerate() {
            if b == b'|' {
                self.point_ranges.push((start, idx));
                start = idx + 1;
            }
        }
        self.point_ranges.push((start, bytes.len()));

        let total = self.point_ranges.len();
        let mut start_idx = 0;
        let mut end_idx = 0;
        let mut first = true;

        while {
            end_idx += 1;
            end_idx < total
        } {
            let (s, e) = self.point_ranges[end_idx];
            let Some(&first_b) = bytes.get(s).filter(|_| s < e) else {
                return false;
            };
            if !first_b.is_ascii_alphabetic() {
                continue;
            }
            let end_point = self
                .point_ranges
                .get(end_idx + 1)
                .map(|&(ps, pe)| &point_str[ps..pe]);
            if !self.convert_points(point_str, start_idx, end_idx, end_point, first, offset) {
                return false;
            }
            start_idx = end_idx;
            first = false;
        }

        if end_idx > start_idx
            && !self.convert_points(point_str, start_idx, end_idx, None, first, offset)
        {
            return false;
        }
        true
    }

    fn convert_points(
        &mut self,
        point_str: &str,
        range_start: usize,
        range_end: usize,
        end_point: Option<&str>,
        first: bool,
        offset: Pos,
    ) -> bool {
        #[inline]
        fn read_point(value: &str, version: i32, start_pos: Pos) -> Option<PathControlPoint> {
            let mut v = value.split(':');
            let x = parse_coord_f32(v.next()?, version)?;
            let y = parse_coord_f32(v.next()?, version)?;
            Some(PathControlPoint::new(Pos::new(x, y) - start_pos))
        }

        #[inline]
        fn is_linear(p0: Pos, p1: Pos, p2: Pos) -> bool {
            f32_eq((p1.y - p0.y) * (p2.x - p0.x), (p1.x - p0.x) * (p2.y - p0.y))
        }

        if range_start >= range_end {
            return false;
        }
        let (fs, fe) = self.point_ranges[range_start];
        let mut path_type = PathType::new_from_str(&point_str[fs..fe]);

        let read_offset = usize::from(first);
        let readable_points = range_end - range_start - 1;
        let end_point_len = usize::from(end_point.is_some());

        self.vertices.clear();
        self.vertices
            .reserve(read_offset + readable_points + end_point_len);

        if first {
            self.vertices.push(PathControlPoint::default());
        }

        for &(ps, pe) in &self.point_ranges[(range_start + 1)..range_end] {
            let Some(pt) = read_point(&point_str[ps..pe], self.version, offset) else {
                return false;
            };
            self.vertices.push(pt);
        }

        if let Some(end_pt) = end_point {
            let Some(pt) = read_point(end_pt, self.version, offset) else {
                return false;
            };
            self.vertices.push(pt);
        }

        if path_type == PathType::PERFECT_CURVE {
            if let [a, b, c] = self.vertices.as_slice() {
                if is_linear(a.pos, b.pos, c.pos) {
                    path_type = PathType::LINEAR;
                }
            } else {
                path_type = PathType::BEZIER;
            }
        }

        let Some(first_vert) = self.vertices.first_mut() else {
            return false;
        };
        first_vert.path_type = Some(path_type);

        let mut start_idx = 0;
        let mut end_idx = 0;
        let limit = self.vertices.len() - end_point_len;

        while {
            end_idx += 1;
            end_idx < limit
        } {
            if self.vertices[end_idx].pos != self.vertices[end_idx - 1].pos {
                continue;
            }
            if path_type == PathType::CATMULL && end_idx > 1 {
                continue;
            }
            if end_idx == limit - 1 {
                continue;
            }
            self.vertices[end_idx - 1].path_type = Some(path_type);
            self.curve_points.extend(&self.vertices[start_idx..end_idx]);
            start_idx = end_idx + 1;
        }

        if end_idx > start_idx {
            self.curve_points.extend(&self.vertices[start_idx..end_idx]);
        }

        true
    }

    fn parse_hit_objects(&mut self, line: &str) {
        let line = trim_comment_fast(line);
        let mut split = line.split(',');
        let (Some(x), Some(y), Some(start_time), Some(kind_str), Some(sound_str)) = (
            split.next(),
            split.next(),
            split.next(),
            split.next(),
            split.next(),
        ) else {
            return;
        };

        let (Some(px), Some(py), Some(start_time), Some(hit_object_type), Some(sound_i32)) = (
            parse_coord_f32(x, self.version),
            parse_coord_f32(y, self.version),
            parse_f64_num(start_time),
            parse_i32_exact(trim_ascii_fast(kind_str)),
            parse_i32_exact(trim_ascii_fast(sound_str)),
        ) else {
            return;
        };
        // Like osu!stable and osu!, move objects back into the playfield.
        let pos = Pos {
            x: px.clamp(0.0, 512.0),
            y: py.clamp(0.0, 512.0),
        };
        let mut sound = HitSoundType::from((sound_i32 & 0xFF) as u8);

        let is_slider = hit_object_type & (HIT_CIRCLE | HIT_SLIDER) == HIT_SLIDER;
        let mut parse_custom_sound = |bank_info: Option<&str>| -> bool {
            let Some(s) = bank_info.filter(|s| !s.is_empty()) else {
                return true;
            };
            if s == "0:0:0:0:" {
                return true;
            }
            let mut fields = s.split(':');
            // osu! reads only the two banks of a slider's own sample info.
            let numbers = if is_slider { 2 } else { 4 };
            for index in 0..4 {
                if let Some(f) = fields.next()
                    && index < numbers
                    && parse_i32_num(f).is_none()
                {
                    return false;
                }
            }
            if let Some(filename) = fields.next()
                && !filename.is_empty()
            {
                sound &= !HitSoundType::NORMAL;
            }
            true
        };

        let kind = if (hit_object_type & HIT_CIRCLE) != 0 {
            if !parse_custom_sound(split.next()) {
                return;
            }
            HitObjectKind::Circle
        } else if (hit_object_type & HIT_SLIDER) != 0 {
            let (Some(point_str), Some(repeat_str)) = (split.next(), split.next()) else {
                return;
            };
            let Some(repeats_i32) = parse_i32_num(repeat_str) else {
                return;
            };
            if repeats_i32 > 9000 {
                return;
            }
            let repeats = cmp::max(0, repeats_i32 - 1) as usize;
            let mut len = None;
            if let Some(next) = split.next() {
                let Some(parsed_len) = parse_f64_with_limits(next, f64::from(MAX_COORDINATE_VALUE))
                else {
                    return;
                };
                let new_len = parsed_len.max(0.0);
                if f64_not_eq(new_len, 0.0) {
                    len = Some(new_len);
                }
            }
            let node_sounds_str = split.next();
            let _ = split.next(); // node banks
            if !parse_custom_sound(split.next()) {
                return;
            }
            let mut node_sounds = vec![sound; repeats + 2].into_boxed_slice();
            if let Some(sounds) = node_sounds_str {
                for (parsed, slot) in sounds.split('|').zip(node_sounds.iter_mut()) {
                    *slot = parse_i32_exact(parsed).map_or_else(HitSoundType::default, |n| {
                        HitSoundType::from((n & 0xFF) as u8)
                    });
                }
            }
            if !self.convert_path_str(point_str, pos) {
                return;
            }
            let mut control_points = Vec::with_capacity(self.curve_points.len());
            control_points.append(&mut self.curve_points);
            HitObjectKind::Slider(Slider {
                expected_dist: len,
                repeats,
                control_points: control_points.into_boxed_slice(),
                node_sounds,
            })
        } else if (hit_object_type & HIT_SPINNER) != 0 {
            let Some(end_time) = split.next().and_then(parse_f64_num) else {
                return;
            };
            if !parse_custom_sound(split.next()) {
                return;
            }
            HitObjectKind::Spinner(Spinner {
                duration: (end_time - start_time).max(0.0),
            })
        } else if (hit_object_type & HIT_HOLD) != 0 {
            let end_time = if let Some(s) = split.next().filter(|s| !s.is_empty()) {
                // O2Jam conversions write `end,sample` instead of `end:sample`.
                let (end_str, bank_info) = s.split_once(':').unwrap_or((s, ""));
                if !parse_custom_sound(Some(bank_info)) {
                    return;
                }
                let Some(parsed_end) = parse_f64_num(end_str) else {
                    return;
                };
                parsed_end.max(start_time)
            } else {
                start_time
            };
            HitObjectKind::Hold(HoldNote {
                duration: end_time - start_time,
            })
        } else {
            return;
        };

        let new_combo = (hit_object_type & HIT_NEW_COMBO) != 0;
        let index_in_current_combo = if new_combo {
            self.current_combo_index = 0;
            0
        } else {
            self.current_combo_index
        };
        self.current_combo_index = self.current_combo_index.saturating_add(1);
        if self.is_sorted
            && self
                .hit_objects
                .last()
                .is_some_and(|prev| prev.start_time.total_cmp(&start_time) == Ordering::Greater)
        {
            self.is_sorted = false;
        }
        self.hit_objects.push(HitObject {
            pos,
            start_time,
            new_combo,
            index_in_current_combo,
            kind,
        });
        self.hit_sounds.push(sound);
    }

    fn finish(mut self) -> Beatmap {
        self.flush_pending_points();

        let hp = self.hp_drain_rate.clamp(0.0, 10.0);
        let cs = if self.mode == GameMode::Mania {
            self.circle_size.clamp(1.0, 18.0)
        } else {
            self.circle_size.clamp(0.0, 10.0)
        };
        let od = self.overall_difficulty.clamp(0.0, 10.0);
        let ar = self.approach_rate.clamp(0.0, 10.0);
        let slider_multiplier = self.slider_multiplier.clamp(0.4, 3.6);
        let slider_tick_rate = self.slider_tick_rate.clamp(0.5, 8.0);

        if !self.is_sorted {
            let mut indices: Vec<usize> = (0..self.hit_objects.len()).collect();
            indices.sort_by(|&a, &b| {
                self.hit_objects[a]
                    .start_time
                    .total_cmp(&self.hit_objects[b].start_time)
            });
            let mut sorted_objects = Vec::with_capacity(self.hit_objects.len());
            let mut sorted_sounds = Vec::with_capacity(self.hit_sounds.len());
            let mut orig_objects: Vec<Option<HitObject>> =
                self.hit_objects.into_iter().map(Some).collect();
            for &idx in &indices {
                if let Some(obj) = orig_objects[idx].take() {
                    sorted_objects.push(obj);
                }
                sorted_sounds.push(self.hit_sounds[idx]);
            }
            self.hit_objects = sorted_objects;
            self.hit_sounds = sorted_sounds;
        }

        Beatmap {
            version: self.version,
            is_convert: false,
            stack_leniency: self.stack_leniency,
            mode: self.mode,
            ar,
            cs,
            hp,
            od,
            slider_multiplier,
            slider_tick_rate,
            breaks: self.breaks,
            timing_points: self.timing_points,
            difficulty_points: self.difficulty_points,
            effect_points: self.effect_points,
            hit_objects: self.hit_objects,
            hit_sounds: self.hit_sounds,
        }
    }
}

pub(crate) fn parse_beatmap_fast(bytes: &[u8]) -> Result<Beatmap, String> {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Beatmap::from_bytes(bytes).map_err(|e| e.to_string());
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let Ok(text) = std::str::from_utf8(body) else {
        return Beatmap::from_bytes(bytes).map_err(|e| e.to_string());
    };

    let mut lines = text.split('\n');
    let mut version = LATEST_FORMAT_VERSION;
    let mut first_section = Section::None;

    for raw in lines.by_ref() {
        let line = trim_end_fast(raw);
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("osu file format v")
            && let Some(parsed) = rest.rsplit('v').next().and_then(parse_i32_num)
        {
            version = parsed;
            break;
        }
        if let Some(sec) = Section::from_line(line) {
            first_section = sec;
        }
        break;
    }

    let mut state = FastParserState::new(version);
    let mut section = first_section;

    if section == Section::None {
        for raw in lines.by_ref() {
            let line = trim_end_fast(raw);
            if line.as_bytes().first() == Some(&b'[')
                && let Some(sec) = Section::from_line(line)
            {
                section = sec;
                break;
            }
        }
    }

    if section == Section::None {
        return Ok(state.finish());
    }

    let est_objects = (text.len() / 48).min(262_144);
    let mut reserved_hit_objects = false;
    let reserve_if_hit_objects =
        |section: Section, state: &mut FastParserState, reserved: &mut bool| {
            if section == Section::HitObjects && !*reserved {
                state.hit_objects.reserve(est_objects);
                state.hit_sounds.reserve(est_objects);
                *reserved = true;
            }
        };
    reserve_if_hit_objects(section, &mut state, &mut reserved_hit_objects);

    for raw in lines {
        let line = trim_end_fast(raw);
        let first_b = line.as_bytes().first().copied();
        if section == Section::Ignored {
            if first_b == Some(b'[')
                && let Some(next) = Section::from_line(line)
            {
                section = next;
                reserve_if_hit_objects(section, &mut state, &mut reserved_hit_objects);
            }
            continue;
        }

        if should_skip_line(line) {
            continue;
        }
        if first_b == Some(b'[')
            && let Some(next) = Section::from_line(line)
        {
            section = next;
            reserve_if_hit_objects(section, &mut state, &mut reserved_hit_objects);
            continue;
        }

        match section {
            Section::HitObjects => state.parse_hit_objects(line),
            Section::TimingPoints => state.parse_timing_points(line),
            Section::General => state.parse_general(line),
            Section::Difficulty => state.parse_difficulty(line),
            Section::Events => state.parse_events(line),
            Section::None | Section::Ignored => {}
        }
    }

    Ok(state.finish())
}

#[cfg(test)]
mod tests {
    use super::parse_beatmap_fast;
    use rosu_pp::Beatmap;

    #[test]
    fn fast_parser_matches_rosu_pp_on_diverse_inputs() {
        let samples: &[&[u8]] = &[
            b"",
            b"\xEF\xBB\xBFosu file format v14\r\n[General]\r\nMode: 0\r\nStackLeniency: 0.5\r\n[Difficulty]\r\nHPDrainRate:6\r\nCircleSize:4.5\r\nOverallDifficulty:8.5\r\nSliderMultiplier:1.8\r\nSliderTickRate:2\r\n[Events]\r\n0,0,\"bg.jpg\"\r\n2,5000,7000\r\n[TimingPoints]\r\n0,500,4,2,1,80,1,0\r\n1000,-50,4,2,1,80,0,1\r\n1000,-25,4,2,1,80,0,0\r\n[HitObjects]\r\n256,192,2000,1,0,0:0:0:0:\r\n64,192,1000,5,2,0:0:0:0:hit.wav\r\n128,128,1500,2,0,B|200:128|200:128|256:256,2,140.5,2|0|4,0:0|0:0|0:0,0:0:0:0:\r\n256,192,3000,8,0,4500,0:0:0:0:\r\n64,192,4000,128,0,4800:0:0:0:0:\r\n",
            b"[General]\nMode: 3\n[Difficulty]\nCircleSize: 7\nApproachRate: 9\nOverallDifficulty: 8\n[TimingPoints]\n0,400,4,1,0,100,1,0\n500,-100,4,1,0,100,0,1\n[HitObjects]\n36,192,1000,1,0,0:0:0:0:\n109,192,1000,128,0,1400:0:0:0:0:\n",
            b"osu file format v9\n[General]\nMode: 1 // comment\n[HitObjects]\n256,192,100,2,0,P|300:192|350:192,1,100\n256,192,200,2,0,P|300:100|350:192,1,100\n256,192,300,2,0,C|300:100|300:100|350:192,1,100\n",
        ];
        for sample in samples {
            let expected = Beatmap::from_bytes(sample).unwrap();
            let actual = parse_beatmap_fast(sample).unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod parse_tests;
