use crate::{
    BeatmapState, DifficultyAttrsData, DifficultyConfig, Error, LiveLazerEngine, LiveScoreState,
    ParsedBeatmap, PerformanceAttrsData, Ruleset, ScoreInfoData, ScoreTotals, StrainsData,
    accuracy_with_score_totals, configured,
    fast_core::GradualCore,
    performance::{
        PlayablePerformanceContext, calculate_performance_attrs_fast,
        calculate_performance_data_fast,
    },
};
use rosu_pp::any::{DifficultyAttributes, PerformanceAttributes};
use std::sync::{
    Arc, RwLock, RwLockReadGuard,
    atomic::{AtomicU64, Ordering},
};

pub struct GradualDifficulty {
    shared: Arc<RwLock<BeatmapState>>,
    shared_generation: Arc<AtomicU64>,
    captured_generation: u64,
    mode: Ruleset,
    classic: bool,
    playable_context: PlayablePerformanceContext,
    config: DifficultyConfig,
    core: GradualCore,
    core_map: Arc<rosu_pp::Beatmap>,
    core_difficulty: rosu_pp::Difficulty,
    processed: usize,
    current: Option<DifficultyAttributes>,
}
impl GradualDifficulty {
    fn state(&self) -> RwLockReadGuard<'_, BeatmapState> {
        self.shared.read().unwrap_or_else(|p| p.into_inner())
    }

    fn is_state_fresh(&self) -> bool {
        self.shared_generation.load(Ordering::Acquire) == self.captured_generation
    }

    fn map(&self) -> ParsedBeatmap {
        ParsedBeatmap::from_state(self.state().clone())
    }

    fn scoring_context(&self) -> (Ruleset, bool) {
        if self.is_state_fresh() {
            (self.mode, self.classic)
        } else {
            let state = self.state();
            (state.mode, state.classic_scoring())
        }
    }

    fn current_score_totals(&self) -> Result<ScoreTotals, Error> {
        match self.current.as_ref() {
            Some(inner) => Ok(ScoreTotals::from_difficulty(inner)),
            None if self.processed == 0 => Ok(ScoreTotals::default()),
            None => Err(Error::DifficultyUnavailable),
        }
    }

    fn reset_core(&mut self) {
        self.core.reset(&self.core_difficulty, &self.core_map);
    }

    fn refresh_current(&mut self) {
        self.current = self.core.attributes();
    }

    fn process_n(&mut self, count: usize) {
        if count == 0 {
            return;
        }

        self.core.skip_batch(count);
        self.processed += count;
        self.refresh_current();
    }

    pub fn advance(&mut self) -> bool {
        if !self.core.advance() {
            return false;
        }

        self.processed += 1;
        self.refresh_current();
        true
    }

    pub fn skip(&mut self, count: i32) -> usize {
        let before = self.processed;

        if count >= 0 {
            let count = (count as usize).min(
                self.core
                    .object_end_times()
                    .len()
                    .saturating_sub(self.processed),
            );
            self.process_n(count);
        } else {
            let target = self.processed.saturating_sub(count.unsigned_abs() as usize);
            self.reset_core();
            self.processed = 0;
            self.current = None;
            self.process_n(target);
        }

        self.processed.abs_diff(before)
    }

    pub fn skip_to_end(&mut self) -> usize {
        let count = self
            .core
            .object_end_times()
            .len()
            .saturating_sub(self.processed);
        if count != 0 {
            self.core.skip_batch_to_end();
            self.processed += count;
            self.refresh_current();
        }
        count
    }

    pub fn skip_to_time(&mut self, time: f64) -> usize {
        let before = self.processed;
        let ends = self.core.object_end_times();
        let target = if time.is_nan() {
            ends.len()
        } else {
            self.processed
                + ends[self.processed..]
                    .iter()
                    .take_while(|end| **end <= time)
                    .count()
        };

        self.process_n(target.saturating_sub(self.processed));
        self.processed - before
    }

    pub fn rewind(&mut self) {
        self.reset_core();
        self.processed = 0;
        self.current = None;
    }

    pub const fn processed_objects(&self) -> usize {
        self.processed
    }

    pub fn current(&self) -> Option<&DifficultyAttributes> {
        self.current.as_ref()
    }
    pub fn create_difficulty_attrs(&mut self) -> Result<DifficultyAttrsData, Error> {
        if self.processed == 0 {
            let mode = if self.is_state_fresh() {
                self.mode
            } else {
                self.state().mode
            };
            return Ok(DifficultyAttrsData {
                mode,
                ..Default::default()
            });
        }

        self.current
            .clone()
            .map(|inner| {
                let mut attrs = DifficultyAttrsData::from_inner(inner);
                attrs.context = Some(self.core_difficulty.clone());
                attrs
            })
            .ok_or(Error::DifficultyUnavailable)
    }
    pub fn get_current_strains(&self) -> Result<StrainsData, Error> {
        let mode = if self.is_state_fresh() {
            self.mode
        } else {
            self.state().mode
        };
        if mode == Ruleset::Osu && self.processed < self.core.object_end_times().len() {
            return Err(Error::DifficultyUnavailable);
        }

        Ok(self.core.current_strains().into())
    }
    pub fn performance(&mut self, state: LiveScoreState) -> Result<PerformanceAttributes, Error> {
        let score = ScoreInfoData::from(state);
        if self.is_state_fresh() {
            let attrs = self.current.clone().ok_or(Error::DifficultyUnavailable)?;
            return calculate_performance_attrs_fast(
                self.mode,
                &self.playable_context,
                self.core_difficulty
                    .clone()
                    .passed_objects(self.processed as u32),
                attrs,
                score,
            );
        }
        let map = self.map();
        let attrs = self.create_difficulty_attrs()?;
        LiveLazerEngine.performance_inner(
            &map,
            &DifficultyConfig {
                passed_objects: Some(self.processed as u32),
                ..self.config.clone()
            },
            Some(attrs.inner_for(map.mode())?),
            score,
        )
    }
    pub fn performance_from_score(
        &mut self,
        score: ScoreInfoData,
    ) -> Result<PerformanceAttrsData, Error> {
        if self.is_state_fresh() {
            let attrs = self.current.clone().ok_or(Error::DifficultyUnavailable)?;
            return calculate_performance_data_fast(
                self.mode,
                &self.playable_context,
                self.core_difficulty
                    .clone()
                    .passed_objects(self.processed as u32),
                attrs,
                score,
            );
        }
        let map = self.map();
        let attrs = self.create_difficulty_attrs()?;
        LiveLazerEngine.performance_data_from_attrs(
            &map,
            &DifficultyConfig {
                passed_objects: Some(self.processed as u32),
                ..self.config.clone()
            },
            &attrs,
            score,
        )
    }
    pub fn create_progressive_score(&mut self, target: f64) -> Result<ScoreInfoData, Error> {
        let (mode, classic) = self.scoring_context();
        let totals = self.current_score_totals()?;
        crate::simulate_score(mode, totals, target, classic)
    }
    pub fn calculate_progressive_accuracy(&self, score: ScoreInfoData) -> Result<f64, Error> {
        let (mode, classic) = self.scoring_context();
        let totals = self.current_score_totals()?;
        accuracy_with_score_totals(mode, score, classic, totals)
    }
}
impl LiveLazerEngine {
    pub fn gradual_difficulty(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<GradualDifficulty, Error> {
        let no_passed = DifficultyConfig {
            passed_objects: None,
            ..config.clone()
        };
        let (perf_state, core_difficulty, core_map) = configured(map, &no_passed)?;
        let playable_context =
            PlayablePerformanceContext::new(&perf_state, &core_map, &core_difficulty, &no_passed);
        let core = GradualCore::new(core_difficulty.clone(), &core_map, true);
        let captured_generation = map.generation.load(Ordering::Acquire);

        Ok(GradualDifficulty {
            shared: Arc::clone(&map.shared),
            shared_generation: Arc::clone(&map.generation),
            captured_generation,
            mode: map.state.mode,
            classic: map.state.classic_scoring(),
            playable_context,
            config: config.clone(),
            core,
            core_map,
            core_difficulty,
            processed: 0,
            current: None,
        })
    }
}
