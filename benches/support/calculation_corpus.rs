//! First-party synthetic osu! v14 charts. No vendored map content.
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use vosu_osu_calc::beatmap::Ruleset;

pub const OBJECTS: usize = 2048;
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
                let content = generate(mode, corpus.seed);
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

fn generate(mode: Ruleset, seed: u32) -> String {
    let mut map = String::with_capacity(80 * 1024);
    let mode_id = mode.id();
    let keys_or_cs = if mode == Ruleset::Mania { 4 } else { 5 };
    write!(map, "osu file format v14\n\n[General]\nAudioFilename: synthetic.ogg\nMode: {mode_id}\n\n[Metadata]\nTitle: Benchmark {mode_id}\nArtist: Synthetic\nCreator: vosu\nVersion: Seed {seed:08x}\n\n[Difficulty]\nHPDrainRate:6\nCircleSize:{keys_or_cs}\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,420,4,2,0,80,1,0\n220000,380,4,2,0,80,1,0\n\n[HitObjects]\n").unwrap();
    let mut random = seed ^ (0x9e37_79b9_u32.wrapping_mul(u32::from(mode_id) + 1));
    let mut t = 700;
    for i in 0..OBJECTS {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        let x = 48 + random % 416;
        let y = 48 + (random >> 9) % 288;
        let lane = 64 + ((random >> 11) % 4) * 128;
        let sound = [0, 0, 2, 8][(random >> 19) as usize % 4];
        let kind = if i % 16 == 0 { 5 } else { 1 };
        if mode == Ruleset::Mania {
            if i % 8 == 0 {
                writeln!(map, "{lane},192,{t},128,0,{}:0:0:0:0:", t + 160).unwrap();
            } else {
                writeln!(map, "{lane},192,{t},{kind},0,0:0:0:0:").unwrap();
            }
        } else if i % 9 == 4 && mode != Ruleset::Taiko {
            let end_x = if x < 256 { x + 60 } else { x - 60 };
            writeln!(map, "{x},{y},{t},2,{sound},L|{end_x}:{y},1,60").unwrap();
        } else if i % 81 == 80 && mode == Ruleset::Osu {
            writeln!(map, "256,192,{t},8,0,{},0:0:0:0:", t + 600).unwrap();
            t += 600;
        } else {
            writeln!(map, "{x},{y},{t},{kind},{sound},0:0:0:0:").unwrap();
        }
        t += [118, 145, 175, 215, 260, 320, 360, 410][(random >> 24) as usize % 8];
    }
    map
}
