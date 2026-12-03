//! First-party synthetic osu! v14 charts shared by calculation benchmarks and tests.
use std::fmt::Write as _;
use vosu_osu_calc::beatmap::Ruleset;

pub const OBJECTS: usize = 2048;

pub fn generate(mode: Ruleset, seed: u32) -> String {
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
