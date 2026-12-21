//! Shared configuration for every `prop_*` property test in the workspace.
//!
//! All `prop_*` tests should run with [`vosu_proptest_config`] so case
//! counts, RNG seeding and failure persistence stay consistent: a fixed seed
//! for deterministic CI runs, `PROPTEST_CASES` honoured through proptest's
//! own environment handling, and a `VOSU_PROPTEST_RANDOM=1` escape hatch for
//! the nightly workflow to explore with a fresh seed and a much larger case
//! count.

use proptest::prelude::ProptestConfig;
use proptest::test_runner::{FileFailurePersistence, RngSeed};

pub mod wait;

/// Shared JSON.stringify boundary vectors for the independent core/model writers.
pub const ECMA_NUMBER_CASES: &[(f64, &str)] = &[
    (0.0, "0"),
    (-0.0, "0"),
    (f64::NAN, "null"),
    (f64::INFINITY, "null"),
    (f64::NEG_INFINITY, "null"),
    (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
    (-1.0, "-1"),
    (1.0, "1"),
    (42.0, "42"),
    (f64::from_bits(1), "5e-324"),
    (f64::MAX, "1.7976931348623157e+308"),
    (1e-7, "1e-7"),
    (1e-6, "0.000001"),
    (1e20, "100000000000000000000"),
    (1e21, "1e+21"),
    (1_000_000_000_000_000_128.0, "1000000000000000100"),
    (-1e20, "-100000000000000000000"),
];

/// Awaits a test future with a diagnostic naming the stalled operation.
/// The caller supplies Tokio, so synchronous users need no runtime dependency.
#[macro_export]
macro_rules! bounded {
    ($future:expr) => {
        $crate::bounded!(std::time::Duration::from_secs(30), $future)
    };
    ($limit:expr, $future:expr) => {
        tokio::time::timeout($limit, $future)
            .await
            .expect(concat!("test future timed out: ", stringify!($future)))
    };
}

/// Arbitrary but fixed seed bytes, chosen once and never changed: changing
/// them would silently stop reproducing previously-shrunk regressions.
const FIXED_SEED: u64 = 0x766f_7375_5f70_726f;

/// Config shared by every `prop_*` test.
///
/// `failure_persistence` deliberately uses `Direct` rather than the default
/// `SourceParallel`: `SourceParallel` locates the persistence file by
/// walking up from the compiled source path to find `lib.rs`, which is
/// fragile for property tests pulled into their parent module with
/// `include!` (net/updater) versus declared as an ordinary child module
/// (server/runtime). `Direct` always resolves the same crate-root-relative
/// file regardless of which pattern a given target uses, so `cargo test
/// --lib` reliably persists and reloads regressions.
pub fn vosu_proptest_config() -> ProptestConfig {
    let rng_seed = if std::env::var("VOSU_PROPTEST_RANDOM").as_deref() == Ok("1") {
        ProptestConfig::default().rng_seed
    } else {
        RngSeed::Fixed(FIXED_SEED)
    };
    ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "proptest-regressions/lib-prop-failures.txt",
        ))),
        rng_seed,
        ..ProptestConfig::default()
    }
}

/// JSON nested `layers` deep through serde_json's private `RawValue` marker,
/// each layer 120 arrays deep: serde_json before 1.0.157 restarted its depth
/// limit at every marker, so 40 layers overflowed a 2 MiB stack.
pub fn nested_raw_values(layers: usize) -> String {
    (0..layers).fold("1".to_owned(), |inner, _| {
        let text = format!("{}{inner}{}", "[".repeat(120), "]".repeat(120))
            .replace('\\', "\\u005c")
            .replace('"', "\\u0022");
        format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#)
    })
}
