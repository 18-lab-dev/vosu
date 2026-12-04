//! Bounded, per-instance stack caches for bit-exact repeated transcendental
//! evaluations within a single beatmap calculation.

#[inline]
const fn hash_f64_bits(bits: u64) -> usize {
    let mixed = bits ^ (bits >> 32);
    (mixed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize
}

/// Fixed-size direct-mapped cache for `base.powf(dt_ms / 1_000.0)`.
/// The type carries the base's bits, matching the oracle's compile-time
/// constant evaluation and keeping elapsed time as the only lookup key.
///
/// Key `0_u64` is the empty sentinel; `dt_ms == 0.0` (both `+0.0` and `-0.0`)
/// returns `1.0` directly before bit lookup so `0_u64` never collides.
#[derive(Clone, Copy)]
pub(crate) struct DecayPowCache<const N: usize, const BASE: u64> {
    entries: [(u64, f64); N],
}

impl<const N: usize, const BASE: u64> DecayPowCache<N, BASE> {
    #[inline]
    pub(crate) const fn new() -> Self {
        const { assert!(N.is_power_of_two() && N <= 64) };
        Self {
            entries: [(0, 0.0); N],
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.entries = [(0, 0.0); N];
    }

    #[inline]
    pub(crate) fn decay(&mut self, dt_ms: f64) -> f64 {
        if dt_ms == 0.0 {
            return 1.0;
        }
        let bits = dt_ms.to_bits();
        let slot = &mut self.entries[hash_f64_bits(bits) & (N - 1)];
        if slot.0 == bits {
            return slot.1;
        }
        let val = f64::from_bits(BASE).powf(dt_ms / 1_000.0);
        *slot = (bits, val);
        val
    }
}

/// Fixed-size direct-mapped cache for simultaneous `(base_a.powf(dt / 1000), base_b.powf(dt / 1000))`.
#[derive(Clone, Copy)]
pub(crate) struct DecayPairCache<const N: usize, const A: u64, const B: u64> {
    entries: [(u64, f64, f64); N],
}

impl<const N: usize, const A: u64, const B: u64> DecayPairCache<N, A, B> {
    #[inline]
    pub(crate) const fn new() -> Self {
        const { assert!(N.is_power_of_two() && N <= 64) };
        Self {
            entries: [(0, 0.0, 0.0); N],
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.entries = [(0, 0.0, 0.0); N];
    }

    #[inline]
    pub(crate) fn decay_pair(&mut self, dt_ms: f64) -> (f64, f64) {
        if dt_ms == 0.0 {
            return (1.0, 1.0);
        }
        let bits = dt_ms.to_bits();
        let slot = &mut self.entries[hash_f64_bits(bits) & (N - 1)];
        if slot.0 == bits {
            return (slot.1, slot.2);
        }
        let dt_s = dt_ms / 1_000.0;
        let a = f64::from_bits(A).powf(dt_s);
        let b = f64::from_bits(B).powf(dt_s);
        *slot = (bits, a, b);
        (a, b)
    }
}

/// Cached per-`adjusted_delta_time` transcendental values shared across all osu! skills.
///
/// `adjusted_delta_time` is always `>= 25.0`, so its bit pattern is never `0_u64`.
#[derive(Clone, Copy)]
pub(crate) struct OsuAdjDtValues {
    pub(crate) decay_02: f64,
    pub(crate) decay_03: f64,
    pub(crate) decay_08: f64,
    pub(crate) snap_denom: f64,
    pub(crate) dt_pow_145: f64,
}

#[derive(Clone, Copy)]
struct OsuAdjDtSlot {
    bits: u64,
    values: OsuAdjDtValues,
}

impl OsuAdjDtSlot {
    const EMPTY: Self = Self {
        bits: 0,
        values: OsuAdjDtValues {
            decay_02: 0.0,
            decay_03: 0.0,
            decay_08: 0.0,
            snap_denom: 0.0,
            dt_pow_145: 0.0,
        },
    };
}

pub(crate) struct OsuAdjDtCache<const N: usize> {
    entries: [OsuAdjDtSlot; N],
}

impl<const N: usize> OsuAdjDtCache<N> {
    #[inline]
    pub(crate) const fn new() -> Self {
        const { assert!(N.is_power_of_two() && N <= 64) };
        Self {
            entries: [OsuAdjDtSlot::EMPTY; N],
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.entries = [OsuAdjDtSlot::EMPTY; N];
    }

    #[inline]
    pub(crate) fn get_or_compute(&mut self, adj_dt: f64) -> OsuAdjDtValues {
        let bits = adj_dt.to_bits();
        debug_assert_ne!(bits, 0);
        let slot = &mut self.entries[hash_f64_bits(bits) & (N - 1)];
        if slot.bits == bits {
            return slot.values;
        }
        let dt_s = adj_dt / 1_000.0;
        let values = OsuAdjDtValues {
            decay_02: 0.2_f64.powf(dt_s),
            decay_03: 0.3_f64.powf(dt_s),
            decay_08: 0.8_f64.powf(dt_s),
            snap_denom: 1.0 - 0.03_f64.powf(dt_s.powf(0.65)),
            dt_pow_145: adj_dt.powf(1.45),
        };
        *slot = OsuAdjDtSlot { bits, values };
        values
    }
}

/// Fixed-size direct-mapped cache for general pure `f64 -> f64` evaluators where
/// `EMPTY` uses a distinct sentinel tag (`bool` valid flag or non-zero bit check).
#[derive(Clone, Copy)]
pub(crate) struct PureF64Cache<const N: usize> {
    entries: [(bool, u64, f64); N],
}

impl<const N: usize> PureF64Cache<N> {
    #[inline]
    pub(crate) const fn new() -> Self {
        const { assert!(N.is_power_of_two() && N <= 64) };
        Self {
            entries: [(false, 0, 0.0); N],
        }
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.entries = [(false, 0, 0.0); N];
    }

    #[inline]
    pub(crate) fn get_or_insert(&mut self, x: f64, f: impl FnOnce(f64) -> f64) -> f64 {
        let bits = x.to_bits();
        let slot = &mut self.entries[hash_f64_bits(bits) & (N - 1)];
        if slot.0 && slot.1 == bits {
            return slot.2;
        }
        let val = f(x);
        *slot = (true, bits, val);
        val
    }
}

#[cfg(test)]
mod tests {
    use super::{DecayPairCache, DecayPowCache, OsuAdjDtCache, PureF64Cache};

    #[test]
    fn decay_pow_cache_is_bit_exact_across_special_values() {
        let mut cache = DecayPowCache::<16, { 0.125_f64.to_bits() }>::new();
        for &dt in &[
            0.0,
            -0.0,
            25.0,
            100.0,
            150.0,
            200.0,
            333.333_333_333_333_3,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let expected = 0.125_f64.powf(dt / 1_000.0);
            assert_eq!(cache.decay(dt).to_bits(), expected.to_bits());
            assert_eq!(cache.decay(dt).to_bits(), expected.to_bits());
        }
        assert!(cache.decay(f64::NAN).is_nan());
        cache.clear();
        assert_eq!(cache.decay(100.0).to_bits(), 0.125_f64.powf(0.1).to_bits());
    }

    #[test]
    fn decay_pair_and_osu_cache_are_bit_exact() {
        let mut pair = DecayPairCache::<16, { 0.4_f64.to_bits() }, { 0.8_f64.to_bits() }>::new();
        for &dt in &[0.0, -0.0, 50.0, 125.0, 250.0, 500.0] {
            let (a, b) = pair.decay_pair(dt);
            assert_eq!(a.to_bits(), 0.4_f64.powf(dt / 1_000.0).to_bits());
            assert_eq!(b.to_bits(), 0.8_f64.powf(dt / 1_000.0).to_bits());
            assert_eq!(pair.decay_pair(dt), (a, b));
        }

        let mut osu = OsuAdjDtCache::<16>::new();
        for &dt in &[25.0, 75.0, 150.0, 300.0] {
            let v1 = osu.get_or_compute(dt);
            let v2 = osu.get_or_compute(dt);
            assert_eq!(v1.decay_02.to_bits(), 0.2_f64.powf(dt / 1_000.0).to_bits());
            assert_eq!(v1.decay_03.to_bits(), 0.3_f64.powf(dt / 1_000.0).to_bits());
            assert_eq!(v1.decay_08.to_bits(), 0.8_f64.powf(dt / 1_000.0).to_bits());
            assert_eq!(
                v1.snap_denom.to_bits(),
                (1.0 - 0.03_f64.powf((dt / 1_000.0).powf(0.65))).to_bits()
            );
            assert_eq!(v1.dt_pow_145.to_bits(), dt.powf(1.45).to_bits());
            assert_eq!(v1.snap_denom.to_bits(), v2.snap_denom.to_bits());
        }

        let mut pure = PureF64Cache::<16>::new();
        assert_eq!(pure.get_or_insert(0.0, |x| x + 1.0), 1.0);
        assert_eq!(pure.get_or_insert(0.0, |_| 99.0), 1.0);
        pure.clear();
        assert_eq!(pure.get_or_insert(0.0, |x| x + 2.0), 2.0);
    }
}
