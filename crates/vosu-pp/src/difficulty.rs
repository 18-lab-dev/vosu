use rosu_pp::any::{DifficultyAttributes, Strains};

use crate::{
    DifficultyAttrsData, DifficultyConfig, Error, LiveLazerEngine, ParsedBeatmap, StrainsData,
    configured_difficulty, fast_core::GradualCore,
};

impl LiveLazerEngine {
    fn full_core(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<(rosu_pp::Difficulty, GradualCore), Error> {
        let (difficulty, playable) = configured_difficulty(map, config)?;
        let core = GradualCore::completed(&difficulty, &playable, config.passed_objects);
        Ok((difficulty, core))
    }

    pub fn difficulty(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<DifficultyAttributes, Error> {
        let (_, mut core) = self.full_core(map, config)?;
        core.attributes().ok_or(Error::DifficultyUnavailable)
    }

    pub fn difficulty_data(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<DifficultyAttrsData, Error> {
        let (difficulty, mut core) = self.full_core(map, config)?;
        let inner = core.attributes().ok_or(Error::DifficultyUnavailable)?;
        let mut attrs = DifficultyAttrsData::from_inner(inner);
        attrs.context = Some(difficulty);
        Ok(attrs)
    }

    /// Calculate attributes and strains from one completed difficulty traversal.
    pub fn difficulty_and_strains_data(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<(DifficultyAttrsData, StrainsData), Error> {
        let (difficulty, mut core) = self.full_core(map, config)?;
        let inner = core.attributes().ok_or(Error::DifficultyUnavailable)?;
        let mut attrs = DifficultyAttrsData::from_inner(inner);
        attrs.context = Some(difficulty);
        Ok((attrs, core.into_strains().into()))
    }

    pub fn strains(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<Strains, Error> {
        let (_, core) = self.full_core(map, config)?;
        Ok(core.into_strains())
    }
    pub fn strains_data(
        &self,
        map: &ParsedBeatmap,
        config: &DifficultyConfig,
    ) -> Result<StrainsData, Error> {
        self.strains(map, config).map(Into::into)
    }
}
