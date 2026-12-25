//! Recognising lazer's results screens and reading the score they show.
use super::*;

/// The `Bindable` field a results screen keeps its shown score in.
enum ShownScore {
    /// `ResultsScreen.SelectedScore`, a `Bindable<ScoreInfo>`.
    Selected(usize),
    /// `SoloResultsScreenV2.score`, a `Bindable<IScoreInfo>`: the value may be another type.
    Interface(usize),
}

impl LazerMemory {
    pub(super) fn check_result(&self, address: usize) -> Result<bool, MemoryError> {
        Ok(self.results_screen(address)?.is_some())
    }

    fn results_screen(&self, address: usize) -> Result<Option<ShownScore>, MemoryError> {
        if address == 0 {
            return Ok(None);
        }
        let solo = &self.offsets.osu_game_screens_ranking_solo_results_screen;
        if self.screen_ptr(address, solo.api_k_backing_field)? == self.api()?
            && self.has_logo(address)?
        {
            return Ok(Some(ShownScore::Selected(solo.selected_score)));
        }
        let Some(v2) = self.offsets.solo_results_v2() else {
            return Ok(None);
        };
        // The signature alone also fits the matchmaking queue screen, and the difficulty cache
        // alone could be read from the object after a smaller screen. Both together are exact.
        let cache = self.screen_ptr(address, v2.difficulty_cache)?;
        Ok((cache != 0
            && cache == self.root(GameRoot::DifficultyCache)?
            && self.has_logo(address)?
            && self.method_table_signature(address)? == v2.method_table)
            .then_some(ShownScore::Interface(v2.score)))
    }

    fn has_logo(&self, screen: usize) -> Result<bool, MemoryError> {
        let logo = self
            .offsets
            .osu_game_screens_osu_screen
            .logo_k_backing_field;
        Ok(self.screen_ptr(screen, logo)? == self.root(GameRoot::OsuLogo)?)
    }

    /// The first word of an object's MethodTable, as the offset generator measures it.
    fn method_table_signature(&self, object: usize) -> Result<usize, MemoryError> {
        self.ptr(self.ptr(object)?)
    }

    pub(super) fn shown_result(&self) -> MemoryRead<ResultScreen> {
        let (field, any_type) = match self.results_screen(self.current_screen)? {
            None => return self.not_ready(),
            Some(ShownScore::Selected(field)) => (field, false),
            Some(ShownScore::Interface(field)) => (field, true),
        };
        let bindable = self.screen_ptr(self.current_screen, field)?;
        let score = self.ptr(add(bindable, 0x20)?)?;
        if score == 0 {
            return self.not_ready();
        }
        let o = &self.offsets.osu_game_scoring_score_info;
        if any_type && self.method_table_signature(score)? != o.method_table {
            // Every other type keeps its fields elsewhere.
            return Ok(ReadStatus::Unsupported(
                "Lazer: the results screen shows a score that is not a ScoreInfo",
            ));
        }
        let id = self
            .process
            .read_i64(add(score, o.online_id_k_backing_field)?)?
            .max(
                self.process
                    .read_i64(add(score, o.legacy_online_id_k_backing_field)?)?,
            ) as f64;
        let date = net_date(&self.process, add(score, o.date_k_backing_field + 8)?)?;
        Ok(ReadStatus::Ready(self.result_from_score(score, id, date)?))
    }
}
