use super::*;

/// How long a tick waits for the first calculation of a map, mode and mods. Nearly every map
/// finishes well inside it, so its values publish together with its identity.
const MAP_BUDGET: Duration = Duration::from_millis(50);
/// How long a tick waits once that map is loaded and only its live values change.
const LIVE_BUDGET: Duration = Duration::from_millis(5);

/// The state a calculation was started for.
pub(super) struct CalculationTarget {
    status: i64,
    key: StateCalculationKey,
    mods: CalculateMods,
    mp3_length: Option<f64>,
    play_time: f64,
    reset_generation: u64,
}

/// A calculation that outlasted its budget. No other starts until it ends: the state it would
/// use is always read afresh from the newest tick, so nothing queues behind it.
pub(in super::super) struct RunningCalculation {
    pub(super) target: CalculationTarget,
    pub(super) future: StateCalculationFuture,
}

pub(super) type OverdueCalculation = (
    CalculationTarget,
    Result<StateCalculationResult, StateWorkerError>,
);

impl StateBundle {
    pub(in super::super) fn calculation_key(
        &self,
        mode: i64,
        mods: &CalculateMods,
    ) -> Option<StateCalculationKey> {
        Some(StateCalculationKey {
            instance_generation: self.generation,
            reset_epoch: self.reset_epoch,
            checksum: self.menu.checksum.clone()?,
            mode,
            mods_checksum: mods.checksum.clone(),
        })
    }

    pub(in super::super) fn apply_calculation(
        &mut self,
        result: StateCalculationResult,
        expected: &StateCalculationKey,
        mods: &CalculateMods,
    ) -> CalculationApplyOutcome {
        if &result.key != expected {
            return CalculationApplyOutcome::Mismatched;
        }
        let applied =
            result.beatmap.is_some() || result.gameplay.is_some() || result.result.is_some();
        let retry_state_key = result
            .beatmap
            .as_ref()
            .is_some_and(|update| update.retry_state_key);
        if let Some(update) = result.beatmap {
            if !update.event_only && !update.graph_event_only {
                self.beatmap.checksum = Some(expected.checksum.clone());
                self.beatmap.mode = update.original_mode.or(Some(expected.mode));
                self.beatmap.mods = mods.clone();
                self.beatmap.first_object_time = update.first_object_time;
                self.beatmap.full_pp = update.full_pp;
                if self.calculate_pp
                    && let Some(pp_acc) = update.pp_acc
                {
                    self.beatmap.pp_acc = pp_acc;
                }
                if self.source == ClientType::Stable
                    && let Some(background_filename) = update.background_filename.as_ref()
                {
                    self.menu.background_filename = Some(background_filename.clone());
                }
                self.beatmap.source_key = update.source_key;
                self.beatmap.parsed = update.parsed;
                self.beatmap.graph = update.graph;
                self.beatmap.graph_mp3_length = update.graph_mp3_length;
            } else if update.graph_event_only {
                self.beatmap.graph = update.graph;
                self.beatmap.graph_mp3_length = update.graph_mp3_length;
            }
            self.beatmap.event_status = update.event_status;
        }
        if let Some(gameplay) = result.gameplay {
            self.gameplay.calculated = gameplay;
            self.beatmap.attributes = Some(gameplay);
        }
        if let Some(result) = result.result {
            self.result_screen.pp = result.pp;
            self.result_screen.fc_pp = result.fc_pp;
        }
        if applied && retry_state_key {
            CalculationApplyOutcome::AppliedRetryable
        } else if applied {
            CalculationApplyOutcome::Applied
        } else {
            CalculationApplyOutcome::MatchedEmpty
        }
    }

    fn start_calculation(
        &self,
        snapshot: &RawRegularSnapshot,
        status: i64,
        calculation_mode: i64,
        calculation_mods: &CalculateMods,
        key: &StateCalculationKey,
        entry: Option<Arc<StateBundleSnapshot>>,
    ) -> (Arc<StateBundleSnapshot>, StateCalculationFuture) {
        let phase = if status == GameState::Play.value() as i64 {
            CalculationPhase::Gameplay
        } else if status == GameState::ResultScreen.value() as i64 {
            CalculationPhase::Result
        } else if status == GameState::Edit.value() as i64 {
            CalculationPhase::Editor
        } else {
            CalculationPhase::Menu
        };
        let entry = entry.unwrap_or_else(|| self.materialize_current());
        let current = self.materialize_current_reusing(Some(&entry));
        let game_folder = PathBuf::from(&self.global.game_folder);
        let songs_folder = PathBuf::from(&self.global.songs_folder);
        let menu_folder = self.menu.folder.clone();
        let filename = self.menu.filename.clone();
        let beatmap_path = menu_folder
            .as_deref()
            .zip(filename.as_deref())
            .map_or_else(PathBuf::new, |(folder, filename)| {
                songs_folder.join(folder).join(filename)
            });
        let input = CalculationInput {
            game_folder,
            songs_folder,
            menu_folder,
            filename,
            beatmap_path,
            checksum: key.checksum.clone(),
            mode: calculation_mode,
            mods: calculation_mods.clone(),
            client_scoring: self.source,
        };
        let request = StateCalculationRequest {
            key: key.clone(),
            input,
            phase,
            entry,
            current: Arc::clone(&current),
            mods: calculation_mods.clone(),
            calculate_pp: self.calculate_pp,
            play_time: self.global.play_time,
            calculation_reset_generation: self.calculation_reset_generation,
            gameplay: snapshot.gameplay().and_then(ready).cloned(),
            result: snapshot.result_screen().and_then(ready).cloned(),
        };
        (current, self.calculation.calculate(request))
    }

    /// Takes the calculation left running by an earlier tick if it has ended.
    pub(super) fn take_overdue_calculation(
        &mut self,
        context: &mut Context<'_>,
    ) -> Option<OverdueCalculation> {
        let running = self.running_calculation.as_mut()?;
        let Poll::Ready(result) = running.future.as_mut().poll(context) else {
            return None;
        };
        let running = self.running_calculation.take()?;
        Some((running.target, result))
    }

    /// Applies an overdue result unless the map, mode, mods or play it was for is over.
    pub(super) fn settle_overdue_calculation(
        &mut self,
        target: CalculationTarget,
        result: Result<StateCalculationResult, StateWorkerError>,
    ) -> Result<(), StateWorkerError> {
        let (mode, mods) = self.current_mode_mods_ref(self.global.status);
        let current = target.reset_generation == self.calculation_reset_generation
            && target.key.reset_epoch == self.reset_epoch
            && self.menu.checksum.as_ref() == Some(&target.key.checksum)
            && mode == target.key.mode
            && mods.checksum == target.key.mods_checksum;
        if current {
            self.settle_calculation(target, result)?;
        }
        Ok(())
    }

    /// Starts this tick's calculation, unless an earlier one is still running, with the state it
    /// starts from and the time the tick may wait for it.
    ///
    /// Not part of an async function: whatever one holds while waiting is allocated every tick.
    pub(super) fn begin_calculation(
        &mut self,
        snapshot: &RawRegularSnapshot,
        pending: PendingRegularCalculation,
    ) -> Option<(Arc<StateBundleSnapshot>, RunningCalculation, Duration)> {
        let PendingRegularCalculation {
            status,
            mode,
            mods,
            key,
            entry,
        } = pending;
        if self.running_calculation.is_some() {
            self.drop_other_map_values(&key);
            return None;
        }
        let budget = if self.map_values_match(&key) {
            LIVE_BUDGET
        } else {
            MAP_BUDGET
        };
        let (current, future) = self.start_calculation(snapshot, status, mode, &mods, &key, entry);
        let target = CalculationTarget {
            status,
            key,
            mods,
            mp3_length: self.menu.mp3_length,
            play_time: self.global.play_time,
            reset_generation: self.calculation_reset_generation,
        };
        Some((current, RunningCalculation { target, future }, budget))
    }

    /// Leaves a calculation running once its budget is spent, so that the values read from the
    /// game still publish with this tick.
    pub(super) fn defer_calculation(&mut self, running: RunningCalculation) {
        self.drop_other_map_values(&running.target.key);
        self.running_calculation = Some(running);
    }

    fn map_values_match(&self, key: &StateCalculationKey) -> bool {
        helpers::state_key_matches(
            &self.previous_state_key,
            &key.checksum,
            key.mode,
            &key.mods_checksum,
        )
    }

    /// Clears the values calculated for another map, mode or mods, so that none of them
    /// publishes under the identity in `key`.
    fn drop_other_map_values(&mut self, key: &StateCalculationKey) {
        if self.map_values_match(key) || self.previous_state_key.is_empty() {
            return;
        }
        self.beatmap = BeatmapPPState::default();
        self.gameplay.calculated = ProgressiveAttributes::default();
        self.result_screen.pp = 0.0;
        self.result_screen.fc_pp = 0.0;
        self.previous_state_key.clear();
        self.previous_mp3_length = None;
    }

    /// Returns whether the result changed the published values.
    pub(super) fn settle_calculation(
        &mut self,
        target: CalculationTarget,
        result: Result<StateCalculationResult, StateWorkerError>,
    ) -> Result<bool, StateWorkerError> {
        match result {
            Ok(result) => {
                let outcome = self.apply_calculation(result, &target.key, &target.mods);
                let applied = matches!(
                    outcome,
                    CalculationApplyOutcome::Applied | CalculationApplyOutcome::AppliedRetryable
                );
                if applied {
                    self.calculation_failures = 0;
                }
                if outcome == CalculationApplyOutcome::Applied {
                    helpers::write_state_key(
                        &mut self.previous_state_key,
                        &target.key.checksum,
                        target.key.mode,
                        &target.key.mods_checksum,
                    );
                    self.previous_mp3_length = target.mp3_length;
                    if target.status == GameState::Edit.value() as i64 {
                        self.previous_time = target.play_time;
                    }
                }
                Ok(applied)
            }
            Err(StateWorkerError::Transition(message)) => {
                self.calculation_failures = self.calculation_failures.saturating_add(1);
                if self.calculation_failures <= 10 {
                    tracing::debug!(
                        source = ?self.source,
                        failures = self.calculation_failures,
                        error = %message,
                        "state calculation failed; map values are unavailable"
                    );
                } else if self.calculation_failures == 11 {
                    tracing::error!(
                        source = ?self.source,
                        failures = self.calculation_failures,
                        error = %message,
                        "state calculation repeatedly failed; map values are unavailable"
                    );
                }
                let had_values = !self.previous_state_key.is_empty();
                self.drop_other_map_values(&target.key);
                Ok(had_values && self.previous_state_key.is_empty())
            }
            Err(error) => Err(error),
        }
    }
}
