use rosu_map::section::general::GameMode;
use rosu_mods::{GameMod, generated_mods::DifficultyAdjustCatch};
use rosu_pp::{
    Beatmap, Difficulty, GameMods,
    any::{DifficultyAttributes, Strains},
};

use crate::fast_catch::FastCatchGradual;
use crate::fast_mania::FastManiaGradual;
use crate::fast_osu::OsuGradual;
use crate::fast_taiko::FastTaikoGradual;

pub(crate) enum GradualCore {
    Rosu(Box<rosu_pp::GradualDifficulty>),
    Osu(Box<OsuGradual>),
    Taiko(Box<FastTaikoGradual>),
    Catch(Box<FastCatchGradual>),
    Mania(Box<FastManiaGradual>),
}

impl GradualCore {
    pub(crate) fn new(difficulty: Difficulty, map: &Beatmap, need_end_times: bool) -> Self {
        match map.mode {
            GameMode::Mania => {
                let inspected = difficulty.clone().inspect();
                if !inspected.mods.ho()
                    && !inspected.mods.invert()
                    && random_seed(&inspected.mods).is_none()
                {
                    let clock_rate = inspected
                        .clock_rate
                        .unwrap_or_else(|| inspected.mods.clock_rate());
                    let passed = inspected.passed_objects.map_or(usize::MAX, |n| n as usize);
                    return Self::Mania(Box::new(FastManiaGradual::new(
                        map,
                        clock_rate,
                        passed,
                        need_end_times,
                    )));
                }
                Self::Rosu(Box::new(rosu_pp::GradualDifficulty::new(difficulty, map)))
            }
            GameMode::Catch => {
                let inspected = difficulty.clone().inspect();
                let clock_rate = inspected
                    .clock_rate
                    .unwrap_or_else(|| inspected.mods.clock_rate());
                let map_attrs = map.attributes().difficulty(&difficulty).build();
                let hr_offsets = inspected
                    .hardrock_offsets
                    .unwrap_or_else(|| hardrock_offsets(&inspected.mods));
                let horizontal_reflection = is_catch_horizontal_reflection(&inspected.mods);
                Self::Catch(Box::new(FastCatchGradual::new(
                    map,
                    map_attrs.cs(),
                    map_attrs.hit_windows().ar.unwrap_or(0.0),
                    clock_rate,
                    horizontal_reflection,
                    hr_offsets,
                    inspected.mods.rotten_fruits(),
                )))
            }
            GameMode::Osu => Self::Osu(Box::new(OsuGradual::new(&difficulty, map))),
            GameMode::Taiko => {
                let inspected = difficulty.clone().inspect();
                if random_seed(&inspected.mods).is_none() {
                    return Self::Taiko(Box::new(FastTaikoGradual::new(
                        &difficulty,
                        map,
                        need_end_times,
                    )));
                }
                Self::Rosu(Box::new(rosu_pp::GradualDifficulty::new(difficulty, map)))
            }
        }
    }

    pub(crate) fn completed(
        difficulty: &Difficulty,
        map: &Beatmap,
        passed_objects: Option<u32>,
    ) -> Self {
        let mut core = Self::new(difficulty.clone(), map, passed_objects.is_some());
        core.finish(passed_objects);
        core
    }

    pub(crate) fn finish(&mut self, passed_objects: Option<u32>) {
        if let Some(passed_objects) = passed_objects {
            self.skip_batch((passed_objects as usize).min(self.object_end_times().len()));
        } else {
            self.skip_batch_to_end();
        }
    }

    pub(crate) fn reset(&mut self, difficulty: &Difficulty, map: &Beatmap) {
        match self {
            Self::Rosu(core) => {
                **core = rosu_pp::GradualDifficulty::new(difficulty.clone(), map);
            }
            Self::Osu(core) => core.reset(),
            Self::Taiko(core) => core.reset(),
            Self::Catch(core) => core.reset(),
            Self::Mania(core) => core.reset(),
        }
    }

    pub(crate) fn advance(&mut self) -> bool {
        match self {
            Self::Rosu(core) => core.advance(),
            Self::Osu(core) => core.advance(),
            Self::Taiko(core) => core.advance_source(),
            Self::Catch(core) => core.advance_source(),
            Self::Mania(core) => core.advance_source(),
        }
    }

    pub(crate) fn skip_batch(&mut self, count: usize) {
        match self {
            Self::Rosu(core) => core.skip_batch(count),
            Self::Osu(core) => {
                let _ = core.skip(count);
            }
            Self::Taiko(core) => {
                let _ = core.skip_source(count);
            }
            Self::Catch(core) => core.skip_source(count),
            Self::Mania(core) => core.skip_source(count),
        }
    }

    pub(crate) fn skip_batch_to_end(&mut self) {
        match self {
            Self::Rosu(core) => core.skip_batch_to_end(),
            Self::Osu(core) => core.skip_to_end(),
            Self::Taiko(core) => core.skip_source_to_end(),
            Self::Catch(core) => core.skip_source_to_end(),
            Self::Mania(core) => core.skip_source_to_end(),
        }
    }

    pub(crate) fn attributes(&mut self) -> Option<DifficultyAttributes> {
        match self {
            Self::Rosu(core) => core.attributes(),
            Self::Osu(core) => Some(DifficultyAttributes::Osu(core.attributes())),
            Self::Taiko(core) => Some(DifficultyAttributes::Taiko(core.attributes())),
            Self::Catch(core) => Some(DifficultyAttributes::Catch(core.attributes())),
            Self::Mania(core) => Some(DifficultyAttributes::Mania(core.attributes())),
        }
    }

    pub(crate) fn current_strains(&self) -> Strains {
        match self {
            Self::Rosu(core) => core.current_strains(),
            Self::Osu(core) => Strains::Osu(core.current_strains()),
            Self::Taiko(core) => Strains::Taiko(core.current_strains()),
            Self::Catch(core) => Strains::Catch(core.current_strains()),
            Self::Mania(core) => Strains::Mania(core.current_strains()),
        }
    }

    pub(crate) fn into_strains(self) -> Strains {
        match self {
            Self::Rosu(core) => core.current_strains(),
            Self::Osu(core) => Strains::Osu(core.into_strains()),
            Self::Taiko(core) => Strains::Taiko(core.into_strains()),
            Self::Catch(core) => Strains::Catch(core.into_strains()),
            Self::Mania(core) => Strains::Mania(core.into_strains()),
        }
    }

    pub(crate) fn object_end_times(&self) -> &[f64] {
        match self {
            Self::Rosu(core) => core.object_end_times(),
            Self::Osu(core) => core.object_end_times(),
            Self::Taiko(core) => core.object_end_times(),
            Self::Catch(core) => core.source_object_end_times(),
            Self::Mania(core) => core.object_end_times(),
        }
    }
}

fn random_seed(mods: &GameMods) -> Option<i32> {
    let GameMods::Lazer(mods) = mods else {
        return None;
    };
    mods.iter()
        .find_map(|m| match m {
            GameMod::RandomTaiko(m) => m.seed,
            GameMod::RandomMania(m) => m.seed,
            _ => None,
        })
        .map(|seed| seed as i32)
}

fn hardrock_offsets(mods: &GameMods) -> bool {
    let custom = match mods {
        GameMods::Lazer(mods) => mods.iter().find_map(|m| match m {
            GameMod::DifficultyAdjustCatch(DifficultyAdjustCatch {
                hard_rock_offsets, ..
            }) => *hard_rock_offsets,
            _ => None,
        }),
        GameMods::Intermode(_) | GameMods::Legacy(_) => None,
    };
    custom.unwrap_or_else(|| mods.hr())
}

fn is_catch_horizontal_reflection(mods: &GameMods) -> bool {
    match mods {
        GameMods::Lazer(mods) => mods
            .iter()
            .find_map(|m| match m {
                GameMod::HardRockOsu(_) => Some(false),
                // Catch only handles the Horizontal variant in convert_objects.
                GameMod::MirrorOsu(mr) => Some(mr.reflection.is_none()),
                GameMod::MirrorCatch(_) => Some(true),
                _ => None,
            })
            .unwrap_or(false),
        GameMods::Intermode(_) | GameMods::Legacy(_) => false,
    }
}
