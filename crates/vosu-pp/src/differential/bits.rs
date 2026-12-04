use rosu_pp::any::{DifficultyAttributes, PerformanceAttributes, Strains};
use rosu_pp::catch::{CatchDifficultyAttributes, CatchPerformanceAttributes, CatchStrains};
use rosu_pp::mania::{ManiaDifficultyAttributes, ManiaPerformanceAttributes, ManiaStrains};
use rosu_pp::osu::{OsuDifficultyAttributes, OsuPerformanceAttributes, OsuStrains};
use rosu_pp::taiko::{TaikoDifficultyAttributes, TaikoPerformanceAttributes, TaikoStrains};

pub(crate) trait CompareBits {
    fn compare_bits(&self, expected: &Self, context: &str);
}

impl CompareBits for f64 {
    fn compare_bits(&self, expected: &Self, context: &str) {
        // NaN payloads are unspecified by Rust; signed zero is not.
        if !(self.is_nan() && expected.is_nan()) {
            assert_eq!(
                self.to_bits(),
                expected.to_bits(),
                "{context}: {self:?} != {expected:?}"
            );
        }
    }
}

impl<T: CompareBits> CompareBits for Option<T> {
    fn compare_bits(&self, expected: &Self, context: &str) {
        match (self, expected) {
            (Some(actual), Some(expected)) => actual.compare_bits(expected, context),
            (None, None) => {}
            _ => panic!("{context}: option presence changed"),
        }
    }
}

impl<T: CompareBits> CompareBits for [T] {
    fn compare_bits(&self, expected: &Self, context: &str) {
        assert_eq!(self.len(), expected.len(), "{context}: length");
        for (index, (actual, expected)) in self.iter().zip(expected).enumerate() {
            actual.compare_bits(expected, &format!("{context}[{index}]"));
        }
    }
}

impl<T: CompareBits> CompareBits for Vec<T> {
    fn compare_bits(&self, expected: &Self, context: &str) {
        self.as_slice().compare_bits(expected, context);
    }
}

macro_rules! exact {
    ($($ty:ty),+) => {$(
        impl CompareBits for $ty {
            fn compare_bits(&self, expected: &Self, context: &str) {
                assert_eq!(self, expected, "{context}");
            }
        }
    )+};
}
exact!(u32, bool);

macro_rules! fields {
    ($($ty:ident { $($field:ident),+ $(,)? })+) => {$(
        impl CompareBits for $ty {
            fn compare_bits(&self, expected: &Self, context: &str) {
                // Exhaustive destructuring makes new oracle fields a compile error.
                let Self { $($field),+ } = self;
                $($field.compare_bits(&expected.$field, &format!("{context}.{}", stringify!($field)));)+
            }
        }
    )+};
}
fields! {
    OsuDifficultyAttributes {
        aim, aim_difficult_slider_count, speed, flashlight, reading, slider_factor,
        aim_top_weighted_slider_factor, speed_top_weighted_slider_factor, speed_note_count,
        aim_difficult_strain_count, speed_difficult_strain_count, reading_difficult_note_count,
        nested_score_per_object, legacy_score_base_multiplier, maximum_legacy_combo_score,
        ar, great_hit_window, ok_hit_window, meh_hit_window, hp, n_circles, n_sliders,
        n_large_ticks, n_spinners, stars, max_combo,
    }
    TaikoDifficultyAttributes {
        stamina, rhythm, color, reading, great_hit_window, ok_hit_window, mono_stamina_factor,
        mechanical_difficulty, consistency_factor, stars, max_combo, is_convert,
    }
    CatchDifficultyAttributes { stars, preempt, n_fruits, n_droplets, n_tiny_droplets, is_convert }
    ManiaDifficultyAttributes { stars, n_objects, n_hold_notes, max_combo, is_convert }
    OsuPerformanceAttributes {
        difficulty, pp, pp_acc, pp_aim, pp_flashlight, pp_speed, pp_reading, effective_miss_count,
        speed_deviation, combo_based_estimated_miss_count, score_based_estimated_miss_count,
        aim_estimated_slider_breaks, speed_estimated_slider_breaks,
    }
    TaikoPerformanceAttributes { difficulty, pp, pp_acc, pp_difficulty, estimated_unstable_rate }
    CatchPerformanceAttributes { difficulty, pp }
    ManiaPerformanceAttributes { difficulty, pp, pp_difficulty }
    OsuStrains { aim, aim_no_sliders, speed, flashlight, reading }
    TaikoStrains { color, reading, rhythm, stamina, single_color_stamina }
    CatchStrains { movement }
    ManiaStrains { strains }
    HitWindows { miss, meh, ok, good, great, perfect }
    PerformanceAttrsData { pp, aim, flashlight, speed, reading, accuracy, effective_miss_count,
        estimated_unstable_rate, speed_deviation, pp_difficulty }
}

use crate::{HitWindows, PerformanceAttrsData};

macro_rules! variants {
    ($($ty:ident),+) => {$(
        impl CompareBits for $ty {
            fn compare_bits(&self, expected: &Self, context: &str) {
                match self {
                    Self::Osu(actual) => match expected {
                        Self::Osu(expected) => actual.compare_bits(expected, context),
                        _ => panic!("{context}: expected osu! result"),
                    },
                    Self::Taiko(actual) => match expected {
                        Self::Taiko(expected) => actual.compare_bits(expected, context),
                        _ => panic!("{context}: expected taiko result"),
                    },
                    Self::Catch(actual) => match expected {
                        Self::Catch(expected) => actual.compare_bits(expected, context),
                        _ => panic!("{context}: expected catch result"),
                    },
                    Self::Mania(actual) => match expected {
                        Self::Mania(expected) => actual.compare_bits(expected, context),
                        _ => panic!("{context}: expected mania result"),
                    },
                }
            }
        }
    )+};
}
variants!(DifficultyAttributes, PerformanceAttributes, Strains);
