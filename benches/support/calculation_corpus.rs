//! Reproducible benchmark corpus and golden digests for the synthetic charts.
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use vosu_osu_calc::beatmap::Ruleset;

#[path = "calculation_chart.rs"]
mod chart;
pub use chart::OBJECTS;
use chart::generate;
const MANIFEST: &str = include_str!("../fixtures/calculation/MANIFEST.json");
const SUMS: &str = include_str!("../fixtures/calculation/SHA256SUMS");
const MODES: [Ruleset; 4] = [Ruleset::Osu, Ruleset::Taiko, Ruleset::Catch, Ruleset::Mania];
const NAMES: [&str; 4] = ["osu", "taiko", "catch", "mania"];

#[derive(serde::Deserialize)]
struct Manifest {
    generator: String,
    object_count: usize,
    inputs: [Input; 2],
}

#[derive(serde::Deserialize)]
struct Input {
    name: String,
    seed: u32,
    sizes: [usize; 4],
    output_sha256: [String; 4],
    prefixes_sha256: [String; 2],
    rewind_sha256: String,
    switch_sha256: String,
}

pub struct Map {
    pub mode: Ruleset,
    pub name: &'static str,
    pub content: String,
    pub sha256: String,
    pub full_sha256: String,
}

pub struct Corpus {
    pub maps: [Map; 4],
    pub prefix_sha256: [String; 2],
    pub rewind_sha256: String,
    pub switch_sha256: String,
}

impl Corpus {
    pub fn load() -> Self {
        let which = std::env::var("VOSU_BENCH_CORPUS").unwrap_or_else(|_| "primary".into());
        let manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(manifest.generator, "osu-v14-xorshift32-v1");
        assert_eq!(manifest.object_count, OBJECTS);
        assert_eq!(manifest.inputs[0].name, "primary");
        assert_eq!(manifest.inputs[1].name, "secondary");
        assert_ne!(manifest.inputs[0].seed, manifest.inputs[1].seed);
        let mut total = 0;
        let mut selected = None;
        let mut sums = SUMS.lines();
        for corpus in manifest.inputs {
            let maps = std::array::from_fn(|index| {
                let mode = MODES[index];
                let name = NAMES[index];
                let content = generate(mode.id(), corpus.seed);
                assert_eq!(content.len(), corpus.sizes[index], "{name}");
                total += content.len();
                let sha256 = sha(content.as_bytes());
                assert_eq!(
                    sums.next().unwrap(),
                    format!("{sha256}  {}/{name}.osu", corpus.name)
                );
                Map {
                    mode,
                    name,
                    content,
                    sha256,
                    full_sha256: corpus.output_sha256[index].clone(),
                }
            });
            if corpus.name == which {
                selected = Some(Self {
                    maps,
                    prefix_sha256: corpus.prefixes_sha256,
                    rewind_sha256: corpus.rewind_sha256,
                    switch_sha256: corpus.switch_sha256,
                });
            }
        }
        assert!(total <= 1024 * 1024);
        assert!(sums.next().is_none());
        let mut digest = Sha256::new();
        digest.update(MANIFEST);
        digest.update(SUMS);
        eprintln!("calculation corpus {which}: {}", hex(&digest.finalize()));
        selected.expect("VOSU_BENCH_CORPUS must be primary or secondary")
    }
}

pub fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}
