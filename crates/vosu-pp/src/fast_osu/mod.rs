mod aim;
mod evaluators;
mod objects;
mod skills;
mod stacking;

use std::cmp;

use rosu_map::section::{events::BreakPeriod, general::GameMode};
use rosu_mods::{GameMod, GameModIntermode, GameModsLegacy};
use rosu_pp::{
    Beatmap, Difficulty, GameMods,
    model::beatmap::BeatmapAttributes,
    osu::{OsuDifficultyAttributes, OsuStrains},
};

use objects::{
    OsuDiffObj, OsuObjMeta, OsuObjMetaKind, OsuReflection, ScalingFactor, build_osu_objects,
};
use skills::{OsuSkillModFlags, OsuSkills};

struct FastLegacyScoreSim {
    hp_od_cs_modded: f64,
    hp_od_cs_nomod: f64,
    breaks: Vec<BreakPeriod>,
    break_idx: usize,
    elapsed_curr_break: Option<i32>,
    break_len_prelim: i32,
    object_count: i32,
    start_time: Option<i32>,
    combo: u32,
    running_factor_sum: f64,
}

impl FastLegacyScoreSim {
    fn new(map: &Beatmap, map_attrs: &BeatmapAttributes) -> Self {
        let nomod = map.attributes().build();
        Self {
            hp_od_cs_modded: f64::from(map_attrs.hp())
                + f64::from(map_attrs.od())
                + f64::from(map_attrs.cs()),
            hp_od_cs_nomod: f64::from(nomod.hp()) + f64::from(nomod.od()) + f64::from(nomod.cs()),
            breaks: map.breaks.clone(),
            break_idx: 0,
            elapsed_curr_break: None,
            break_len_prelim: 0,
            object_count: 0,
            start_time: None,
            combo: 0,
            running_factor_sum: 0.0,
        }
    }

    fn reset(&mut self) {
        self.break_idx = 0;
        self.elapsed_curr_break = None;
        self.break_len_prelim = 0;
        self.object_count = 0;
        self.start_time = None;
        self.combo = 0;
        self.running_factor_sum = 0.0;
    }

    #[inline]
    fn advance_object(&mut self, obj: OsuObjMeta) {
        while let Some(&b) = self.breaks.get(self.break_idx) {
            if b.start_time >= obj.start_time {
                break;
            }
            if b.end_time < obj.start_time {
                self.break_len_prelim += round_time(b.end_time) - round_time(b.start_time);
                self.elapsed_curr_break = None;
                self.break_idx += 1;
            } else {
                let period_end = cmp::min(round_time(b.end_time), round_time(obj.start_time));
                self.elapsed_curr_break = Some(period_end - round_time(b.start_time));
                break;
            }
        }
        self.object_count += 1;
        self.start_time
            .get_or_insert_with(|| round_time(obj.start_time));

        match obj.kind {
            OsuObjMetaKind::Circle | OsuObjMetaKind::Spinner { .. } => {
                self.running_factor_sum += f64::from(self.combo.saturating_sub(1)) * 12.0;
                self.combo += 1;
            }
            OsuObjMetaKind::Slider { nested_len, .. } => {
                self.combo += 1 + nested_len;
                self.running_factor_sum += f64::from(self.combo.saturating_sub(1)) * 12.0;
            }
        }
    }

    #[inline]
    fn score_multiplier(&self, obj_start_time: f64, nomod: bool) -> f64 {
        let start_time = self
            .start_time
            .unwrap_or_else(|| round_time(obj_start_time));
        let end_time = round_time(obj_start_time);
        let break_len = self.break_len_prelim + self.elapsed_curr_break.unwrap_or(0);
        let drain_len = (end_time - start_time - break_len) / 1000;
        let object_to_drain_ratio = if drain_len != 0 {
            (f64::from(self.object_count) / f64::from(drain_len) * 8.0).clamp(0.0, 16.0)
        } else {
            16.0
        };
        let base = if nomod {
            self.hp_od_cs_nomod
        } else {
            self.hp_od_cs_modded
        };
        f64::from(((base + object_to_drain_ratio) / 38.0 * 5.0).round_ties_even() as i32)
    }

    #[inline]
    fn current_combo_score(&self, obj_start_time: f64) -> f64 {
        let mult = self.score_multiplier(obj_start_time, true);
        let combo_score = self.running_factor_sum * mult;
        i64::from(combo_score as i32) as f64
    }
}

#[inline]
const fn round_time(time: f64) -> i32 {
    time.round_ties_even() as i32
}

#[derive(Default)]
struct FastNestedScore {
    n_sliders: usize,
    n_repeats: usize,
    amount_of_small_ticks: usize,
    spinner_score: f64,
    object_count: usize,
}

impl FastNestedScore {
    fn reset(&mut self) {
        *self = Self::default();
    }

    #[inline]
    fn advance_object(&mut self, obj: OsuObjMeta) {
        self.object_count += 1;
        match obj.kind {
            OsuObjMetaKind::Circle => {}
            OsuObjMetaKind::Slider { repeats, ticks, .. } => {
                self.n_sliders += 1;
                self.n_repeats += repeats as usize;
                self.amount_of_small_ticks += ticks as usize;
            }
            OsuObjMetaKind::Spinner { duration } => {
                self.spinner_score += calculate_spinner_score(duration);
            }
        }
    }

    #[inline]
    fn calculate(&self) -> f64 {
        let amount_of_big_ticks = self.n_sliders * 2 + self.n_repeats;
        let slider_score =
            amount_of_big_ticks as f64 * 30.0 + self.amount_of_small_ticks as f64 * 10.0;
        (slider_score + self.spinner_score) / self.object_count as f64
    }
}

fn calculate_spinner_score(duration: f64) -> f64 {
    const MAXIMUM_ROTATIONS_PER_SECOND: f64 = 477.0 / 60.0;
    const MINIMUM_ROTATIONS_PER_SECOND: f64 = 3.0;
    let seconds_duration = duration / 1000.0;
    let total_half_spins_possible = (seconds_duration * MAXIMUM_ROTATIONS_PER_SECOND * 2.0) as i32;
    let half_spins_required_for_completion =
        (seconds_duration * MINIMUM_ROTATIONS_PER_SECOND) as i32;
    let half_spins_required_before_bonus = half_spins_required_for_completion + 3;
    let full_spins = total_half_spins_possible / 2;
    let mut score = i64::from(100 * full_spins);
    let mut bonus_spins = (total_half_spins_possible - half_spins_required_before_bonus) / 2;
    bonus_spins = cmp::max(bonus_spins - full_spins / 2, 0);
    score += i64::from(1000 * bonus_spins);
    score as f64
}

pub(crate) struct OsuGradual {
    idx: usize,
    skill_idx: usize,
    base_attrs: OsuDifficultyAttributes,
    attrs: OsuDifficultyAttributes,
    skills: OsuSkills,
    osu_metas: Vec<OsuObjMeta>,
    diff_objects: Vec<OsuDiffObj>,
    score_sim: FastLegacyScoreSim,
    nested_score: FastNestedScore,
    object_end_times: Vec<f64>,
}

impl OsuGradual {
    pub(crate) fn new(difficulty: &Difficulty, map: &Beatmap) -> Self {
        debug_assert_eq!(map.mode, GameMode::Osu);
        let inspected = difficulty.clone().inspect();
        let mods = &inspected.mods;
        let clock_rate = inspected.clock_rate.unwrap_or_else(|| mods.clock_rate());

        let map_attrs = map.attributes().difficulty(difficulty).build();
        let hit_windows = map_attrs.hit_windows();
        let scaling_factor = ScalingFactor::new(map_attrs.cs());
        let great_hit_window = hit_windows.od_great.unwrap_or(0.0);
        let time_preempt = (hit_windows.ar.unwrap_or(0.0) * clock_rate) as i32 as f64;

        let base_attrs = OsuDifficultyAttributes {
            ar: map_attrs.apply_clock_rate().ar,
            hp: f64::from(map_attrs.hp()),
            great_hit_window,
            ok_hit_window: hit_windows.od_ok.unwrap_or(0.0),
            meh_hit_window: hit_windows.od_meh.unwrap_or(0.0),
            ..Default::default()
        };

        let reflection = osu_reflection(mods);
        let freeze_frame = has_freeze_frame(mods);
        let (osu_metas, mut diff_objects, object_end_times) = build_osu_objects(
            map,
            &scaling_factor,
            reflection,
            time_preempt,
            freeze_frame,
            clock_rate,
            2.0 * great_hit_window,
        );
        if inspected.passed_objects == Some(0) {
            diff_objects.clear();
        }

        let flags = skill_mod_flags(mods);
        let skills = OsuSkills::new(
            flags,
            scaling_factor.radius,
            great_hit_window,
            map.hit_objects.len(),
        );
        let score_sim = FastLegacyScoreSim::new(map, &map_attrs);

        Self {
            idx: 0,
            skill_idx: 0,
            attrs: base_attrs.clone(),
            base_attrs,
            skills,
            osu_metas,
            diff_objects,
            score_sim,
            nested_score: FastNestedScore::default(),
            object_end_times,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.idx = 0;
        self.skill_idx = 0;
        self.attrs = self.base_attrs.clone();
        self.skills.reset();
        self.score_sim.reset();
        self.nested_score.reset();
    }

    pub(crate) fn object_end_times(&self) -> &[f64] {
        &self.object_end_times
    }

    pub(crate) fn advance(&mut self) -> bool {
        self.skip(1) == 1
    }

    pub(crate) fn skip(&mut self, count: usize) -> usize {
        let take = count.min(self.osu_metas.len().saturating_sub(self.idx));
        let end = self.idx + take;

        for &meta in &self.osu_metas[self.idx..end] {
            self.score_sim.advance_object(meta);
            self.nested_score.advance_object(meta);
            self.attrs.max_combo += 1;
            match meta.kind {
                OsuObjMetaKind::Circle => self.attrs.n_circles += 1,
                OsuObjMetaKind::Slider {
                    large_ticks,
                    nested_len,
                    ..
                } => {
                    self.attrs.n_sliders += 1;
                    self.attrs.n_large_ticks += large_ticks;
                    self.attrs.max_combo += nested_len;
                }
                OsuObjMetaKind::Spinner { .. } => self.attrs.n_spinners += 1,
            }
        }

        if take > 0 {
            let last_meta = self.osu_metas[end - 1];
            self.attrs.maximum_legacy_combo_score =
                self.score_sim.current_combo_score(last_meta.start_time);
            self.attrs.legacy_score_base_multiplier =
                self.score_sim.score_multiplier(last_meta.start_time, false);
            self.attrs.nested_score_per_object = self.nested_score.calculate();
        }

        if take > 0 {
            // Stepping object by object reaches the latest end among them, not that of the last
            // one: a slider or spinner can outlast the objects after it.
            let batch_end_time = self.object_end_times[self.idx..end]
                .iter()
                .fold(f64::NEG_INFINITY, |latest, &end_time| latest.max(end_time));
            while let Some(curr) = self.diff_objects.get(self.skill_idx)
                && curr.base_end_time <= batch_end_time
            {
                self.skills.process(curr, &self.diff_objects);
                self.skill_idx += 1;
            }
        }

        self.idx = end;
        take
    }

    pub(crate) fn skip_to_end(&mut self) {
        let remaining = self.osu_metas.len().saturating_sub(self.idx);
        self.skip(remaining);
    }

    pub(crate) fn attributes(&mut self) -> OsuDifficultyAttributes {
        let mut attrs = self.attrs.clone();
        self.skills.eval(&mut attrs);
        attrs
    }

    pub(crate) fn current_strains(&self) -> OsuStrains {
        self.skills.current_strains()
    }

    pub(crate) fn into_strains(self) -> OsuStrains {
        self.skills.into_strains()
    }
}

fn osu_reflection(mods: &GameMods) -> OsuReflection {
    match mods {
        GameMods::Lazer(mods) => mods
            .iter()
            .find_map(|m| match m {
                GameMod::HardRockOsu(_) => Some(OsuReflection::Vertical),
                GameMod::MirrorOsu(mr) => match mr.reflection.as_deref() {
                    None => Some(OsuReflection::Horizontal),
                    Some("1") => Some(OsuReflection::Vertical),
                    Some("2") => Some(OsuReflection::Both),
                    Some(_) => Some(OsuReflection::None),
                },
                GameMod::MirrorCatch(_) => Some(OsuReflection::Horizontal),
                _ => None,
            })
            .unwrap_or(OsuReflection::None),
        GameMods::Intermode(mods) => {
            if mods.contains(GameModIntermode::HardRock) {
                OsuReflection::Vertical
            } else {
                OsuReflection::None
            }
        }
        GameMods::Legacy(mods) => {
            if mods.contains(GameModsLegacy::HardRock) {
                OsuReflection::Vertical
            } else {
                OsuReflection::None
            }
        }
    }
}

fn has_freeze_frame(mods: &GameMods) -> bool {
    match mods {
        GameMods::Lazer(mods) => mods.iter().any(|m| matches!(m, GameMod::FreezeFrameOsu(_))),
        GameMods::Intermode(mods) => mods.contains(GameModIntermode::FreezeFrame),
        GameMods::Legacy(_) => false,
    }
}

fn skill_mod_flags(mods: &GameMods) -> OsuSkillModFlags {
    let hd = mods.hd();
    let hd_only_fade_approach_circles = match mods {
        GameMods::Lazer(lazer) => lazer
            .iter()
            .find_map(|m| match m {
                GameMod::HiddenOsu(hd) => Some(hd.only_fade_approach_circles),
                _ => None,
            })
            .flatten(),
        _ => None,
    };
    let attraction_strength = match mods {
        GameMods::Lazer(lazer) => lazer
            .iter()
            .find_map(|m| match m {
                GameMod::MagnetisedOsu(mg) => Some(mg.attraction_strength),
                _ => None,
            })
            .flatten(),
        _ => None,
    };
    let deflate_start_scale = match mods {
        GameMods::Lazer(lazer) => lazer
            .iter()
            .find_map(|m| match m {
                GameMod::DeflateOsu(df) => Some(df.start_scale),
                _ => None,
            })
            .flatten(),
        _ => None,
    };
    OsuSkillModFlags {
        fl: mods.fl(),
        hd,
        hd_for_opacity: hd && hd_only_fade_approach_circles != Some(true),
        td: mods.td(),
        rx: mods.rx(),
        ap: mods.ap(),
        attraction_strength,
        deflate_start_scale,
    }
}

#[cfg(test)]
mod tests {
    use super::OsuGradual;
    use rosu_pp::{Beatmap, Difficulty, any::DifficultyAttributes};

    #[test]
    fn fast_osu_matches_rosu_pp_step_by_step_across_mods() {
        let src = b"osu file format v14\n[General]\nMode: 0\nStackLeniency: 0.7\n[Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\nSliderMultiplier: 1.8\nSliderTickRate: 2\n[Events]\n2,2500,3200\n[TimingPoints]\n0,400,4,1,0,100,1,0\n1500,-50,4,1,0,100,0,0\n[HitObjects]\n64,192,1000,1,0,0:0:0:0:\n192,192,1200,2,0,B|256:128|320:192,2,180\n320,192,1800,1,0,0:0:0:0:\n320,192,1950,1,0,0:0:0:0:\n256,192,2100,8,0,2400\n128,256,3500,5,0,0:0:0:0:\n400,100,3700,1,0,0:0:0:0:\n200,300,3900,2,0,L|350:300,1,150\n100,100,4400,1,0,0:0:0:0:\n";
        let map = Beatmap::from_bytes(src).unwrap();
        for mod_bits in [0_u32, 8, 16, 64, 1024, 8 + 16 + 64 + 1024] {
            let diff = Difficulty::new().mods(mod_bits);
            let mut rosu = rosu_pp::GradualDifficulty::new(diff.clone(), &map);
            let mut fast = OsuGradual::new(&diff, &map);
            assert_eq!(fast.object_end_times(), rosu.object_end_times());
            while rosu.advance() {
                assert!(fast.advance());
                let Some(DifficultyAttributes::Osu(expected)) = rosu.attributes() else {
                    panic!("expected osu");
                };
                assert_eq!(fast.attributes(), expected);
                let rosu_pp::any::Strains::Osu(expected_strains) = rosu.current_strains() else {
                    panic!("expected osu strains");
                };
                assert_eq!(fast.current_strains(), expected_strains);
            }
            assert!(!fast.advance());
            // Verify reset() reproduces identical output!
            fast.reset();
            fast.skip_to_end();
            let Some(DifficultyAttributes::Osu(expected_final)) = rosu.attributes() else {
                panic!("expected osu");
            };
            assert_eq!(fast.attributes(), expected_final);
        }
    }
}
