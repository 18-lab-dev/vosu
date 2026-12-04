mod preprocess;
mod skills;

use rosu_map::section::general::GameMode;
use rosu_mods::GameMod;
use rosu_pp::{
    Beatmap, Difficulty, GameMods,
    model::hit_object::{HitObject, HitObjectKind, HoldNote, Spinner},
    taiko::{TaikoDifficultyAttributes, TaikoStrains},
};

use preprocess::{FastTaikoDiffObj, RhythmGroup, build_taiko_diff_objects};
use skills::FastTaikoSkills;

pub(crate) struct FastTaikoGradual {
    source_idx: usize,
    skill_idx: usize,
    is_relax: bool,
    base_attrs: TaikoDifficultyAttributes,
    attrs: TaikoDifficultyAttributes,
    diff_objects: Vec<FastTaikoDiffObj>,
    rhythm_groups: Vec<RhythmGroup>,
    skills: FastTaikoSkills,
    source_is_hit: Vec<bool>,
    object_end_times: Vec<f64>,
}

impl FastTaikoGradual {
    pub(crate) fn new(difficulty: &Difficulty, map: &Beatmap, need_end_times: bool) -> Self {
        debug_assert_eq!(map.mode, GameMode::Taiko);
        let inspected = difficulty.clone().inspect();
        let mods = &inspected.mods;
        let clock_rate = inspected.clock_rate.unwrap_or_else(|| mods.clock_rate());

        let hit_windows = map
            .attributes()
            .difficulty(difficulty)
            .build()
            .hit_windows();
        let great_hit_window = hit_windows.od_great.unwrap_or(0.0);
        let ok_hit_window = hit_windows.od_ok.unwrap_or(0.0);

        let mut global_slider_velocity = map.slider_multiplier;
        if mods.hr() {
            global_slider_velocity *= 1.4 * 4.0 / 3.0;
        } else if mods.ez() {
            global_slider_velocity *= 0.8;
        }
        if let Some(scroll_speed) = taiko_scroll_speed(mods) {
            global_slider_velocity *= f64::from(scroll_speed as f32);
        }

        let (diff_objects, rhythm_groups) =
            build_taiko_diff_objects(map, clock_rate, global_slider_velocity);
        let skills = FastTaikoSkills::new(map.is_convert, great_hit_window);
        let base_attrs = TaikoDifficultyAttributes {
            great_hit_window,
            ok_hit_window,
            is_convert: map.is_convert,
            ..Default::default()
        };

        let source_is_hit: Vec<bool> = map.hit_objects.iter().map(HitObject::is_circle).collect();
        let object_end_times = if need_end_times {
            map.hit_objects.iter().map(hit_object_end_time).collect()
        } else {
            Vec::new()
        };

        Self {
            source_idx: 0,
            skill_idx: 0,
            is_relax: mods.rx(),
            attrs: base_attrs.clone(),
            base_attrs,
            diff_objects,
            rhythm_groups,
            skills,
            source_is_hit,
            object_end_times,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.source_idx = 0;
        self.skill_idx = 0;
        self.attrs = self.base_attrs.clone();
        self.skills.reset();
    }

    pub(crate) fn object_end_times(&self) -> &[f64] {
        &self.object_end_times
    }

    pub(crate) fn advance_source(&mut self) -> bool {
        self.skip_source(1) == 1
    }

    pub(crate) fn skip_source(&mut self, count: usize) -> usize {
        let take = count.min(self.source_is_hit.len().saturating_sub(self.source_idx));
        let end = self.source_idx + take;
        for src in self.source_idx..end {
            if src >= 2 {
                let curr = &self.diff_objects[self.skill_idx];
                self.skill_idx += 1;
                self.skills
                    .process(curr, &self.diff_objects, &self.rhythm_groups);
            }
            if self.source_is_hit[src] {
                self.attrs.max_combo += 1;
            }
        }
        self.source_idx = end;
        take
    }

    pub(crate) fn skip_source_to_end(&mut self) {
        let remaining = self.source_is_hit.len().saturating_sub(self.source_idx);
        self.skip_source(remaining);
    }

    pub(crate) fn attributes(&mut self) -> TaikoDifficultyAttributes {
        let mut attrs = self.attrs.clone();
        self.skills.eval(&mut attrs, self.is_relax);
        attrs
    }

    pub(crate) fn current_strains(&self) -> TaikoStrains {
        self.skills.current_strains()
    }

    pub(crate) fn into_strains(self) -> TaikoStrains {
        self.skills.into_strains()
    }
}

fn hit_object_end_time(h: &HitObject) -> f64 {
    match &h.kind {
        HitObjectKind::Circle | HitObjectKind::Slider(_) => h.start_time,
        HitObjectKind::Spinner(Spinner { duration })
        | HitObjectKind::Hold(HoldNote { duration }) => h.start_time + *duration,
    }
}

fn taiko_scroll_speed(mods: &GameMods) -> Option<f64> {
    let GameMods::Lazer(mods) = mods else {
        return None;
    };
    mods.iter()
        .find_map(|m| match m {
            GameMod::DifficultyAdjustTaiko(da) => Some(da.scroll_speed),
            _ => None,
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::FastTaikoGradual;
    use crate::differential::CompareBits;
    use rosu_pp::{Beatmap, Difficulty, any::DifficultyAttributes};

    #[test]
    fn fast_taiko_matches_rosu_pp_step_by_step_across_mods() {
        let src = b"osu file format v14\n[General]\nMode: 1\n[Difficulty]\nOverallDifficulty: 7\nSliderMultiplier: 1.6\n[TimingPoints]\n0,400,4,1,0,100,1,0\n2000,-50,4,1,0,100,0,0\n[HitObjects]\n256,192,1000,1,0,0:0:0:0:\n256,192,1100,1,2,0:0:0:0:\n256,192,1200,1,0,0:0:0:0:\n256,192,1300,1,8,0:0:0:0:\n256,192,1400,1,0,0:0:0:0:\n256,192,1500,1,0,0:0:0:0:\n256,192,1600,1,8,0:0:0:0:\n256,192,1700,1,8,0:0:0:0:\n256,192,1800,2,0,L|350:192,1,100\n256,192,2200,1,0,0:0:0:0:\n256,192,2350,1,2,0:0:0:0:\n256,192,2500,1,0,0:0:0:0:\n256,192,2800,8,0,3200\n256,192,3500,1,0,0:0:0:0:\n256,192,3600,1,0,0:0:0:0:\n256,192,3700,1,2,0:0:0:0:\n";
        let map = Beatmap::from_bytes(src).unwrap();
        for mod_bits in [0_u32, 2, 16, 64, 128, 16 + 64] {
            let diff = Difficulty::new().mods(mod_bits);
            let mut rosu = rosu_pp::GradualDifficulty::new(diff.clone(), &map);
            let mut fast = FastTaikoGradual::new(&diff, &map, true);
            assert_eq!(fast.object_end_times(), rosu.object_end_times());
            while rosu.advance() {
                assert!(fast.advance_source());
                let Some(DifficultyAttributes::Taiko(expected)) = rosu.attributes() else {
                    panic!("expected taiko");
                };
                fast.attributes().compare_bits(&expected, "taiko prefix");
                let rosu_pp::any::Strains::Taiko(expected_strains) = rosu.current_strains() else {
                    panic!("expected taiko strains");
                };
                assert_eq!(fast.current_strains(), expected_strains);
            }
            assert!(!fast.advance_source());
            fast.reset();
            fast.skip_source_to_end();
            let Some(DifficultyAttributes::Taiko(expected_final)) = rosu.attributes() else {
                panic!("expected taiko");
            };
            fast.attributes()
                .compare_bits(&expected_final, "taiko final");
        }
    }
}
