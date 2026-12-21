use vosu_osu_model::enums::GameState;

/// Tells from osu!'s own clock whether the current play has begun.
///
/// While a play loads, osu! counts through its new score object before clearing it, and holds
/// the clock at the lead-in or at zero. The score is the player's once the clock runs past
/// zero. A retry takes the clock back to the lead-in, so it is a new play here too.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PlayClock {
    playing: bool,
    /// Latest time past zero in this play.
    time: Option<f64>,
    ran: bool,
}

impl PlayClock {
    pub(super) fn observe(&mut self, status: i64, time: f64) {
        let was_playing = std::mem::replace(
            &mut self.playing,
            status == i64::from(GameState::Play.value()),
        );
        if !self.playing {
            // The last capture of a play can see the next screen; its score still stands.
            return;
        }
        if !was_playing || time <= 0.0 {
            self.time = None;
            self.ran = false;
        }
        if time > 0.0 {
            self.ran |= self.time.is_some_and(|previous| time > previous);
            self.time = Some(time);
        }
    }

    /// The clock has run past zero in this play.
    pub(super) fn ran(&self) -> bool {
        self.ran
    }

    /// The clock stands past zero but has not been seen running: vosu attached to a paused
    /// play, or this is its first capture.
    pub(super) fn stands_past_zero(&self) -> bool {
        !self.ran && self.time.is_some()
    }
}
