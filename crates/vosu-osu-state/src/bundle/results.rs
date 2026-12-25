use super::*;

impl ResultScreenState {
    pub(super) fn apply(&mut self, read: &MemoryRead<RawResultScreen>, source: ClientType) {
        match read {
            Ok(ReadStatus::Ready(raw)) => {
                self.raw = raw.clone();
                self.grade = calculate_grade(
                    source == ClientType::Lazer,
                    &raw.mods.array,
                    raw.mode as i32,
                    raw.accuracy,
                    &raw.statistics,
                );
            }
            // The shown score cannot be read; do not keep publishing an earlier one.
            Ok(ReadStatus::Unsupported(_)) => *self = Self::default(),
            Ok(ReadStatus::NotReady | ReadStatus::Unchanged) | Err(_) => {}
        }
    }
}
