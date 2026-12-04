use std::collections::VecDeque;

use super::evaluators::{logistic, logistic_exp, norm};
use super::objects::OsuDiffObj;
use super::skills::OsuSkillModFlags;
use crate::fast_pow::DecayPowCache;

#[derive(Clone, Copy)]
pub(super) struct StrainPeak {
    value: f64,
    length: f64,
}

pub(super) struct FastAim {
    pub(super) has_autopilot: bool,
    has_relax: bool,
    has_touch_device: bool,
    attraction_strength: Option<f64>,
    od_mult: f64,
    current_strain: f64,
    current_section_peak: f64,
    current_section_begin: f64,
    current_section_end: f64,
    strain_peaks: Vec<StrainPeak>,
    fixed_current_section_peak: f64,
    fixed_strain_peaks: Vec<f64>,
    total_length: f64,
    queued_strains: VecDeque<(f64, f64)>,
    object_strains: Vec<f64>,
    slider_strains: Vec<f64>,
    section_decay_02: DecayPowCache<16, { 0.2_f64.to_bits() }>,
}

impl FastAim {
    const DECAY_WEIGHT: f64 = 0.9;
    const MAX_SECTION_LENGTH: f64 = 400.0;
    const MAX_STORED_LENGTH: f64 = 11.0 / (1.0 - Self::DECAY_WEIGHT);
    const REDUCED_SECTION_TIME: f64 = 4_000.0;
    const REDUCED_STRAIN_BASELINE: f64 = 0.727;

    pub(super) fn new(flags: OsuSkillModFlags, overall_difficulty: f64) -> Self {
        Self {
            has_autopilot: flags.ap,
            has_relax: flags.rx,
            has_touch_device: flags.td,
            attraction_strength: flags.attraction_strength,
            od_mult: 0.985 + overall_difficulty.max(0.0).powi(2) / 4_000.0,
            current_strain: 0.0,
            current_section_peak: 0.0,
            current_section_begin: 0.0,
            current_section_end: 0.0,
            strain_peaks: Vec::with_capacity(256),
            fixed_current_section_peak: 0.0,
            fixed_strain_peaks: Vec::with_capacity(256),
            total_length: 0.0,
            queued_strains: VecDeque::with_capacity(32),
            object_strains: Vec::with_capacity(256),
            slider_strains: Vec::with_capacity(64),
            section_decay_02: DecayPowCache::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.current_strain = 0.0;
        self.current_section_peak = 0.0;
        self.current_section_begin = 0.0;
        self.current_section_end = 0.0;
        self.strain_peaks.clear();
        self.fixed_current_section_peak = 0.0;
        self.fixed_strain_peaks.clear();
        self.total_length = 0.0;
        self.queued_strains.clear();
        self.object_strains.clear();
        self.slider_strains.clear();
        self.section_decay_02.clear();
    }

    #[inline]
    pub(super) fn combine_eval(&self, snap: f64, agility: f64, mut flow: f64) -> f64 {
        let mut combined = norm(1.2, [snap, agility]);
        let ratio = flow / combined;
        let p_snap = if ratio == 0.0 {
            0.0
        } else if ratio.is_nan() {
            1.0
        } else {
            logistic_exp(-7.27 * ratio.ln(), None)
        };
        if self.has_touch_device {
            combined = norm(1.2, [snap.powf(0.89), agility]);
        }
        if self.has_relax {
            combined *= 0.75;
            flow *= 0.6;
        }
        let mut total = (combined * p_snap + flow * (1.0 - p_snap)) * 1.12;
        if let Some(strength) = self.attraction_strength {
            total *= 1.0 - strength;
        }
        total * self.od_mult
    }

    #[inline]
    pub(super) fn step_fixed_section(&mut self, decay_015: f64) {
        self.fixed_strain_peaks
            .push(self.fixed_current_section_peak);
        self.fixed_current_section_peak = self.current_strain * decay_015;
    }

    pub(super) fn finish_process(
        &mut self,
        curr: &OsuDiffObj,
        prev_start_time: f64,
        adj_diff: f64,
        decay_02: f64,
    ) {
        if curr.idx == 0 {
            self.current_section_begin = curr.start_time;
            self.current_section_end = self.current_section_begin + Self::MAX_SECTION_LENGTH;
        } else {
            while curr.start_time > self.current_section_end {
                self.save_current_peak(self.current_section_end - self.current_section_begin);
                self.current_section_begin = self.current_section_end;
                let decay = self
                    .section_decay_02
                    .decay(self.current_section_begin - prev_start_time);
                if let Some((strain, start_time)) = self.queued_strains.pop_front() {
                    self.current_section_end = start_time + Self::MAX_SECTION_LENGTH;
                    self.current_section_peak = (self.current_strain * decay).max(strain);
                } else {
                    self.current_section_end =
                        self.current_section_begin + Self::MAX_SECTION_LENGTH;
                    self.current_section_peak = self.current_strain * decay;
                }
            }
        }

        let strain = if self.has_autopilot {
            0.0
        } else {
            self.current_strain *= decay_02;
            self.current_strain += adj_diff * (1.0 - decay_02);
            if curr.is_slider {
                self.slider_strains.push(self.current_strain);
            }
            self.current_strain
        };

        self.fixed_current_section_peak = self.fixed_current_section_peak.max(strain);

        if curr.idx == 0 {
            self.current_section_peak = strain;
        } else if strain > self.current_section_peak {
            self.queued_strains.clear();
            self.save_current_peak(curr.start_time - self.current_section_begin);
            self.current_section_begin = curr.start_time;
            self.current_section_end = self.current_section_begin + Self::MAX_SECTION_LENGTH;
            self.current_section_peak = strain;
        } else {
            while self
                .queued_strains
                .back()
                .is_some_and(|&(value, _)| value < strain)
            {
                self.queued_strains.pop_back();
            }
            self.queued_strains.push_back((strain, curr.start_time));
        }

        self.object_strains.push(strain);
    }

    fn save_current_peak(&mut self, length: f64) {
        let peak = StrainPeak {
            value: self.current_section_peak,
            length: length.round_ties_even(),
        };
        let index = self
            .strain_peaks
            .binary_search_by(|other| other.value.total_cmp(&peak.value).reverse())
            .unwrap_or_else(|i| i);
        self.strain_peaks.insert(index, peak);
        self.total_length += peak.length;
        while self.total_length > Self::MAX_STORED_LENGTH * Self::MAX_SECTION_LENGTH {
            let removed = self
                .strain_peaks
                .pop()
                .expect("stored strain length exceeds retained peaks");
            self.total_length -= removed.length;
        }
    }

    pub(super) fn difficulty_value(&self, scratch: &mut Vec<StrainPeak>) -> f64 {
        scratch.clear();
        scratch.extend_from_slice(&self.strain_peaks);
        let cur_peak = StrainPeak {
            value: self.current_section_peak,
            length: (self.current_section_end - self.current_section_begin).round_ties_even(),
        };
        let index = scratch
            .binary_search_by(|other| other.value.total_cmp(&cur_peak.value).reverse())
            .unwrap_or_else(|i| i);
        scratch.insert(index, cur_peak);
        let mut total_len = self.total_length + cur_peak.length;
        while total_len > Self::MAX_STORED_LENGTH * Self::MAX_SECTION_LENGTH {
            if let Some(removed) = scratch.pop() {
                total_len -= removed.length;
            } else {
                break;
            }
        }
        scratch.retain(|p| p.value > 0.0);

        let mut time = 0.0;
        let mut skip = 0;
        while skip < scratch.len() && time < Self::REDUCED_SECTION_TIME {
            let strain = scratch[skip];
            let mut added = 0.0;
            while added < strain.length {
                let scale = (1.0
                    + 9.0 * ((time + added) / Self::REDUCED_SECTION_TIME).clamp(0.0, 1.0))
                .log10();
                scratch.push(StrainPeak {
                    value: strain.value
                        * (Self::REDUCED_STRAIN_BASELINE
                            + (1.0 - Self::REDUCED_STRAIN_BASELINE) * scale),
                    length: 20.0_f64.min(strain.length - added),
                });
                added += 20.0;
            }
            time += strain.length;
            skip += 1;
        }

        let reduced = &mut scratch[skip..];
        reduced.sort_unstable_by(|a, b| b.value.total_cmp(&a.value));

        let mut difficulty = 0.0;
        let mut acc_time = 0.0;
        let mut prev_decay = 1.0;
        for peak in reduced.iter() {
            let end = acc_time + peak.length / Self::MAX_SECTION_LENGTH;
            let end_decay = Self::DECAY_WEIGHT.powf(end);
            difficulty += peak.value * (prev_decay - end_decay);
            acc_time = end;
            prev_decay = end_decay;
        }

        difficulty / (1.0 - Self::DECAY_WEIGHT)
    }

    pub(super) fn count_top_weighted_strains(&self, difficulty: f64) -> f64 {
        let consistent = difficulty * (1.0 - Self::DECAY_WEIGHT);
        if consistent == 0.0 {
            return self.object_strains.len() as f64;
        }
        self.object_strains
            .iter()
            .map(|&v| logistic(v / consistent, 0.88, 10.0, Some(1.1)))
            .sum()
    }

    pub(super) fn count_top_weighted_sliders(&self, difficulty: f64) -> f64 {
        let consistent = difficulty * (1.0 - Self::DECAY_WEIGHT);
        if consistent == 0.0 {
            return 0.0;
        }
        self.slider_strains
            .iter()
            .map(|&v| logistic(v / consistent, 0.88, 10.0, Some(1.1)))
            .sum()
    }

    pub(super) fn get_difficult_sliders(&self) -> f64 {
        self.slider_strains
            .iter()
            .copied()
            .reduce(f64::max)
            .filter(|&max| max > 0.0)
            .map_or(0.0, |max| {
                self.slider_strains
                    .iter()
                    .map(|&v| (1.0 + (-(v / max * 12.0 - 6.0)).exp()).recip())
                    .sum()
            })
    }

    pub(super) fn current_strain_peaks(&self) -> Vec<f64> {
        let mut peaks = Vec::with_capacity(self.fixed_strain_peaks.len() + 1);
        peaks.extend_from_slice(&self.fixed_strain_peaks);
        peaks.push(self.fixed_current_section_peak);
        peaks
    }

    pub(super) fn into_strain_peaks(mut self) -> Vec<f64> {
        self.fixed_strain_peaks
            .push(self.fixed_current_section_peak);
        self.fixed_strain_peaks
    }
}
