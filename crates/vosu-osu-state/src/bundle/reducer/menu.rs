use super::*;

impl StateBundle {
    pub(super) fn apply_regular_menu(&mut self, snapshot: &RawRegularSnapshot) -> bool {
        if let Some(menu_read) = snapshot.menu() {
            match menu_read {
                Ok(ReadStatus::NotReady) => return false,
                Ok(ReadStatus::Ready(RawMenu::Full(full))) if full.filename.is_empty() => {
                    // A dummy selection has no file. Clear the old identity so even
                    // reselecting the same map gets a full read and fresh calculation.
                    if self.menu.checksum.is_some() {
                        self.beatmap = BeatmapPPState::default();
                        self.gameplay.reset(false, self.source);
                        self.result_screen = ResultScreenState::default();
                        self.reset_precise_epoch();
                        self.mark_calculation_reset();
                        self.calculation_failures = 0;
                        self.previous_state_key.clear();
                        self.previous_mp3_length = None;
                    }
                    self.menu = MenuState {
                        gamemode: Some(full.gamemode),
                        ranked_status: Some(full.ranked_status),
                        resource_generation: self.menu.resource_generation,
                        ..MenuState::default()
                    };
                }
                Ok(ReadStatus::Ready(raw_menu)) => {
                    self.menu.apply(
                        raw_menu,
                        self.is_tourney_manager || self.is_tourney_spectator,
                        Instant::now(),
                    );
                }
                _ => {}
            }
        }
        if let Some(read) = snapshot.mp3_length().and_then(ready) {
            self.menu.mp3_length = Some(*read);
        }
        true
    }
}
