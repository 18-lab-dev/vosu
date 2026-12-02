//! A shared-memory region accessed only through 8-byte atomics.
//!
//! The peer process can write any byte of the region at any time. This
//! process therefore never forms a non-atomic reference into it: every load
//! and store, including the bulk byte copies, goes through one same-sized
//! `AtomicU64` access per 8-byte word. No access ever partially overlaps
//! another of a different size, so two concurrent accesses inside this
//! process are both atomic, and a hostile peer can change only the values
//! this process reads, never make an access undefined. Callers validate
//! every value they load before using it as a length or an index.

use std::io;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

const WORD: usize = size_of::<u64>();

/// An access outside the region's trusted, locally recorded length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("shared-region access at {offset} of {len} bytes is outside the {region_len}-byte region")]
pub struct OutOfBounds {
    pub offset: usize,
    pub len: usize,
    pub region_len: usize,
}

/// What keeps a region's memory alive and releases it on drop.
pub(super) enum Backing {
    /// In-process memory: tests and same-process peers. Never shared with
    /// another process. Only owns the allocation `base` points into.
    Heap { _words: Box<[AtomicU64]> },
    /// A `memfd` mapping; it also owns the descriptor spawn code inherits.
    #[cfg(target_os = "linux")]
    Memfd(super::linux::Mapping),
    /// A section view; it also owns the handle spawn code inherits.
    #[cfg(windows)]
    Section(super::windows::Mapping),
}

/// A fixed-length shared byte region whose length is recorded locally when
/// it is mapped. Nothing the peer writes can change that length.
pub struct SharedRegion {
    base: NonNull<AtomicU64>,
    len: usize,
    backing: Backing,
}

// SAFETY: `base` points into memory owned by `backing` for as long as this
// value lives. That memory is touched only through `AtomicU64` operations,
// which are safe to perform from any thread.
unsafe impl Send for SharedRegion {}
// SAFETY: see `Send`; every method takes `&self` and accesses the memory
// atomically.
unsafe impl Sync for SharedRegion {}

impl std::fmt::Debug for SharedRegion {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let backing = match self.backing {
            Backing::Heap { .. } => "heap",
            #[cfg(target_os = "linux")]
            Backing::Memfd(_) => "memfd",
            #[cfg(windows)]
            Backing::Section(_) => "section",
        };
        formatter
            .debug_struct("SharedRegion")
            .field("len", &self.len)
            .field("backing", &backing)
            .finish()
    }
}

impl SharedRegion {
    /// A zeroed in-process region of `len` bytes (a nonzero multiple of 8).
    /// Never shared with another process; for tests and in-process peers.
    pub fn heap(len: usize) -> io::Result<Self> {
        check_len(len)?;
        let words: Box<[AtomicU64]> = (0..len / WORD).map(|_| AtomicU64::new(0)).collect();
        let base = NonNull::from(&words[0]);
        Ok(Self {
            base,
            len,
            backing: Backing::Heap { _words: words },
        })
    }

    /// Wraps a platform mapping.
    ///
    /// # Safety
    ///
    /// `base` must be 8-byte aligned and valid for reads and writes of
    /// `len` bytes for as long as `backing` lives, and this process must
    /// access that memory only through the returned region.
    pub(super) unsafe fn from_mapping(
        base: NonNull<u8>,
        len: usize,
        backing: Backing,
    ) -> io::Result<Self> {
        check_len(len)?;
        if !(base.as_ptr() as usize).is_multiple_of(WORD) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shared mapping is not 8-byte aligned",
            ));
        }
        Ok(Self {
            base: base.cast(),
            len,
            backing,
        })
    }

    pub(super) fn backing(&self) -> &Backing {
        &self.backing
    }

    /// The trusted length recorded when the region was mapped.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Always false: a region is at least one word long.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The atomic 8-byte word at byte `offset`, which must be 8-aligned and
    /// inside the region.
    pub fn word(&self, offset: usize) -> Result<&AtomicU64, OutOfBounds> {
        let out_of_bounds = OutOfBounds {
            offset,
            len: WORD,
            region_len: self.len,
        };
        if !offset.is_multiple_of(WORD) || offset >= self.len {
            return Err(out_of_bounds);
        }
        Ok(self.word_at(offset / WORD))
    }

    /// Copies `dst.len()` bytes starting at byte `offset` out of the region.
    pub fn read(&self, offset: usize, dst: &mut [u8]) -> Result<(), OutOfBounds> {
        self.check_range(offset, dst.len())?;
        if dst.is_empty() {
            return Ok(());
        }
        let mut word_idx = offset / WORD;
        let within = offset % WORD;
        let mut rest = dst;
        if within != 0 {
            let take = (WORD - within).min(rest.len());
            let bytes = self.word_at(word_idx).load(Ordering::Relaxed).to_ne_bytes();
            rest[..take].copy_from_slice(&bytes[within..within + take]);
            rest = &mut rest[take..];
            word_idx += 1;
        }
        let mut chunks = rest.chunks_exact_mut(WORD);
        for chunk in &mut chunks {
            let bytes = self.word_at(word_idx).load(Ordering::Relaxed).to_ne_bytes();
            chunk.copy_from_slice(&bytes);
            word_idx += 1;
        }
        let tail = chunks.into_remainder();
        if !tail.is_empty() {
            let bytes = self.word_at(word_idx).load(Ordering::Relaxed).to_ne_bytes();
            tail.copy_from_slice(&bytes[..tail.len()]);
        }
        Ok(())
    }

    /// Copies `src` into the region starting at byte `offset`. Bytes of a
    /// partially covered word outside `src`'s range are preserved
    /// atomically, so a concurrent reader of those bytes is unaffected.
    pub fn write(&self, offset: usize, src: &[u8]) -> Result<(), OutOfBounds> {
        self.check_range(offset, src.len())?;
        self.write_checked(offset, src);
        Ok(())
    }

    /// Copies `first` followed immediately by `second` starting at byte
    /// `offset`, stitching the word at their boundary so only the outer edges
    /// need atomic read-modify-write when unaligned.
    pub fn write_two(&self, offset: usize, first: &[u8], second: &[u8]) -> Result<(), OutOfBounds> {
        let total = first.len().checked_add(second.len()).ok_or(OutOfBounds {
            offset,
            len: usize::MAX,
            region_len: self.len,
        })?;
        self.check_range(offset, total)?;
        if first.is_empty() {
            self.write_checked(offset, second);
            return Ok(());
        }
        if second.is_empty() {
            self.write_checked(offset, first);
            return Ok(());
        }
        let mut word_idx = offset / WORD;
        let within = offset % WORD;
        let mut a = first;
        let mut b = second;

        if within != 0 {
            let mut buf = [0_u8; WORD];
            let cap = WORD - within;
            let from_a = cap.min(a.len());
            buf[..from_a].copy_from_slice(&a[..from_a]);
            a = &a[from_a..];
            let mut written = from_a;
            if written < cap {
                let from_b = (cap - written).min(b.len());
                buf[written..written + from_b].copy_from_slice(&b[..from_b]);
                b = &b[from_b..];
                written += from_b;
            }
            write_partial(self.word_at(word_idx), within, &buf[..written]);
            word_idx += 1;
        }

        let mut a_chunks = a.chunks_exact(WORD);
        for chunk in &mut a_chunks {
            let value = u64::from_ne_bytes(chunk.try_into().expect("8-byte chunk"));
            self.word_at(word_idx).store(value, Ordering::Relaxed);
            word_idx += 1;
        }
        let a_rem = a_chunks.remainder();

        if !a_rem.is_empty() {
            let mut buf = [0_u8; WORD];
            buf[..a_rem.len()].copy_from_slice(a_rem);
            let need = WORD - a_rem.len();
            let from_b = need.min(b.len());
            buf[a_rem.len()..a_rem.len() + from_b].copy_from_slice(&b[..from_b]);
            b = &b[from_b..];
            let total_seam = a_rem.len() + from_b;
            if total_seam == WORD {
                self.word_at(word_idx)
                    .store(u64::from_ne_bytes(buf), Ordering::Relaxed);
                word_idx += 1;
            } else {
                write_partial(self.word_at(word_idx), 0, &buf[..total_seam]);
                return Ok(());
            }
        }

        let mut b_chunks = b.chunks_exact(WORD);
        for chunk in &mut b_chunks {
            let value = u64::from_ne_bytes(chunk.try_into().expect("8-byte chunk"));
            self.word_at(word_idx).store(value, Ordering::Relaxed);
            word_idx += 1;
        }
        let b_rem = b_chunks.remainder();
        if !b_rem.is_empty() {
            write_partial(self.word_at(word_idx), 0, b_rem);
        }
        Ok(())
    }

    fn write_checked(&self, offset: usize, src: &[u8]) {
        if src.is_empty() {
            return;
        }
        let mut word_idx = offset / WORD;
        let within = offset % WORD;
        let mut rest = src;
        if within != 0 {
            let take = (WORD - within).min(rest.len());
            write_partial(self.word_at(word_idx), within, &rest[..take]);
            rest = &rest[take..];
            word_idx += 1;
        }
        let mut chunks = rest.chunks_exact(WORD);
        for chunk in &mut chunks {
            let value = u64::from_ne_bytes(chunk.try_into().expect("8-byte chunk"));
            self.word_at(word_idx).store(value, Ordering::Relaxed);
            word_idx += 1;
        }
        let tail = chunks.remainder();
        if !tail.is_empty() {
            write_partial(self.word_at(word_idx), 0, tail);
        }
    }

    fn check_range(&self, offset: usize, len: usize) -> Result<(), OutOfBounds> {
        match offset.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(OutOfBounds {
                offset,
                len,
                region_len: self.len,
            }),
        }
    }

    fn word_at(&self, index: usize) -> &AtomicU64 {
        debug_assert!(index < self.len / WORD);
        // SAFETY: every caller derives `index` from a byte range already
        // checked against `len`, so `index < len / 8`; `base` is 8-aligned
        // and valid for `len` bytes while `backing` (owned by `self`) lives,
        // and `AtomicU64` has the size and alignment of `u64`.
        unsafe { &*self.base.as_ptr().add(index) }
    }
}

fn write_partial(word: &AtomicU64, within: usize, src: &[u8]) {
    let mut mask_bytes = [0_u8; WORD];
    let mut value_bytes = [0_u8; WORD];
    mask_bytes[within..within + src.len()].fill(0xff);
    value_bytes[within..within + src.len()].copy_from_slice(src);
    let keep = !u64::from_ne_bytes(mask_bytes);
    let value = u64::from_ne_bytes(value_bytes);
    let _ = word.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        Some((old & keep) | value)
    });
}

fn check_len(len: usize) -> io::Result<()> {
    if len == 0 || !len.is_multiple_of(WORD) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shared region length must be a nonzero multiple of 8 bytes",
        ));
    }
    Ok(())
}
