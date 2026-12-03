//! Fast hashing for bounded subscription state. The fixed-seed `FastBuildHasher`
//! is only for host-assigned IDs; the selector trie uses a per-process seed.
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::LazyLock;

const K: u64 = 0x517cc1b727220a95;

static PROCESS_SEED: LazyLock<u64> = LazyLock::new(|| {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(K);
    h.finish()
});

#[inline]
pub(super) fn process_seed() -> u64 {
    *PROCESS_SEED
}

#[inline]
pub(super) fn hash_str(seed: u64, s: &str) -> u64 {
    hash_bytes(seed, s.as_bytes())
}

#[inline]
pub(super) fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    let mut chunks = bytes.chunks_exact(8);
    for chunk in chunks.by_ref() {
        let word = u64::from_ne_bytes(chunk.try_into().expect("8-byte chunk"));
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
    }
    let rem = chunks.remainder();
    if rem.len() >= 4 {
        let word = u32::from_ne_bytes(rem[..4].try_into().expect("4-byte slice"));
        h = (h.rotate_left(5) ^ u64::from(word)).wrapping_mul(K);
        for &b in &rem[4..] {
            h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
    } else {
        for &b in rem {
            h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
    }
    h = (h.rotate_left(5) ^ (bytes.len() as u64)).wrapping_mul(K);
    h ^ (h >> 32)
}

#[derive(Clone, Copy, Default)]
pub(super) struct FastBuildHasher;

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}

pub(super) struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.0 = hash_bytes(self.0, bytes);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(K);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(K);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}
