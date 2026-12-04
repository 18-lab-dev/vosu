use std::io::{self, Read, Seek, SeekFrom};

use tokio_util::sync::CancellationToken;

use super::NetworkError;

const SCAN_CHUNK: usize = 128 * 1024;
const SCAN_PAD: usize = 64;
const MAX_EOCD_CANDIDATES: usize = 100_000;

#[repr(C, align(64))]
struct AlignedScanBuf([u8; SCAN_PAD + SCAN_CHUNK]);

/// What one end of central directory (EOCD) record says, read the way the
/// `zip` decoder reads it.
struct EndRecord {
    /// Where the record and its comment end.
    comment_end: u64,
    /// The entry count the decoder uses: the ZIP64 total when the record
    /// defers to ZIP64, otherwise the classic count for this disk.
    entries: u64,
    /// The largest of every entry count field, classic and ZIP64.
    largest: u64,
    /// A ZIP64 locator and record precede the record.
    zip64: bool,
}

fn read_slice_or_file(
    file: &mut std::fs::File,
    file_pos: &mut u64,
    buf: &[u8],
    buf_base: u64,
    offset: u64,
    dst: &mut [u8],
) -> io::Result<()> {
    let buf_end = buf_base + buf.len() as u64;
    if offset >= buf_base
        && offset
            .checked_add(dst.len() as u64)
            .is_some_and(|end| end <= buf_end)
    {
        let start = (offset - buf_base) as usize;
        dst.copy_from_slice(&buf[start..start + dst.len()]);
        return Ok(());
    }
    if *file_pos != offset {
        file.seek(SeekFrom::Start(offset))?;
    }
    file.read_exact(dst)?;
    *file_pos = offset + dst.len() as u64;
    Ok(())
}

/// Reads the EOCD record at `position`, or `None` when no record fits there.
/// A ZIP64 locator right before the record must point at a ZIP64 record that
/// ends exactly at the locator; anything else is refused, because the
/// decoder's own ZIP64 search is laxer and could find a different count.
fn read_end_record(
    file: &mut std::fs::File,
    file_pos: &mut u64,
    buf: &[u8],
    buf_base: u64,
    position: u64,
    file_length: u64,
) -> Result<Option<EndRecord>, NetworkError> {
    if position.checked_add(22).is_none_or(|end| end > file_length) {
        return Ok(None);
    }
    let mut end_record = [0u8; 22];
    read_slice_or_file(file, file_pos, buf, buf_base, position, &mut end_record)?;
    if &end_record[..4] != b"PK\x05\x06" {
        return Ok(None);
    }
    let comment_length = u16::from_le_bytes([end_record[20], end_record[21]]) as u64;
    let comment_end = position + 22 + comment_length;
    if comment_end > file_length {
        return Ok(None);
    }
    let on_disk = u16::from_le_bytes([end_record[8], end_record[9]]) as u64;
    let total = u16::from_le_bytes([end_record[10], end_record[11]]) as u64;
    let directory_size = u32::from_le_bytes(end_record[12..16].try_into().unwrap());
    let directory_offset = u32::from_le_bytes(end_record[16..20].try_into().unwrap());
    let defers_to_zip64 =
        total == u16::MAX as u64 || directory_size == u32::MAX || directory_offset == u32::MAX;
    let mut record = EndRecord {
        comment_end,
        entries: on_disk,
        largest: on_disk.max(total),
        zip64: false,
    };

    if position >= 20 {
        let locator_position = position - 20;
        let mut locator = [0u8; 20];
        read_slice_or_file(
            file,
            file_pos,
            buf,
            buf_base,
            locator_position,
            &mut locator,
        )?;
        if &locator[..4] == b"PK\x06\x07" {
            let offset = u64::from_le_bytes(locator[8..16].try_into().unwrap());
            if offset
                .checked_add(56)
                .is_none_or(|end| end > locator_position)
            {
                return Err(NetworkError::UnsafeZip("invalid ZIP64 end record".into()));
            }
            let mut zip64 = [0u8; 56];
            read_slice_or_file(file, file_pos, buf, buf_base, offset, &mut zip64)?;
            if &zip64[..4] != b"PK\x06\x06" {
                return Err(NetworkError::UnsafeZip("invalid ZIP64 end record".into()));
            }
            let record_length = u64::from_le_bytes(zip64[4..12].try_into().unwrap());
            if record_length < 44
                || offset
                    .checked_add(12)
                    .and_then(|start| start.checked_add(record_length))
                    != Some(locator_position)
            {
                return Err(NetworkError::UnsafeZip(
                    "ambiguous ZIP64 end record offset".into(),
                ));
            }
            let on_disk64 = u64::from_le_bytes(zip64[24..32].try_into().unwrap());
            let total64 = u64::from_le_bytes(zip64[32..40].try_into().unwrap());
            if defers_to_zip64 {
                record.entries = total64;
            }
            // Classic fields saturated to 0xFFFF only defer to these counts.
            let classic = [on_disk, total]
                .into_iter()
                .filter(|count| *count != u16::MAX as u64)
                .max()
                .unwrap_or(0);
            record.largest = classic.max(on_disk64).max(total64);
            record.zip64 = true;
        }
    }
    Ok(Some(record))
}

#[inline]
fn find_eocd_tail(haystack: &[u8], mut i: usize) -> Option<usize> {
    let limit = haystack.len().saturating_sub(3);
    while i < limit {
        if &haystack[i..i + 4] == b"PK\x05\x06" {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_eocd_fallback(haystack: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    while i + 67 <= haystack.len() {
        let c2: &[u8; 64] = haystack[i + 2..i + 66].try_into().unwrap();
        let c3: &[u8; 64] = haystack[i + 3..i + 67].try_into().unwrap();
        let mut any = false;
        for (&b2, &b3) in c2.iter().zip(c3.iter()) {
            any |= (b2 == 0x05) & (b3 == 0x06);
        }
        if any {
            for (j, (&b2, &b3)) in c2.iter().zip(c3.iter()).enumerate() {
                if b2 == 0x05
                    && b3 == 0x06
                    && haystack[i + j] == b'P'
                    && haystack[i + j + 1] == b'K'
                {
                    return Some(i + j);
                }
            }
        }
        i += 64;
    }
    find_eocd_tail(haystack, i)
}

#[cfg(target_arch = "x86_64")]
fn find_eocd_avx2_wrapper(haystack: &[u8]) -> Option<usize> {
    // SAFETY: `select_eocd_scanner` only returns this wrapper when `is_x86_feature_detected!("avx2")` is true.
    unsafe { find_eocd_avx2(haystack) }
}

/// # Safety
/// The current CPU must support the `avx2` target feature.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_eocd_avx2(haystack: &[u8]) -> Option<usize> {
    use std::arch::x86_64::{
        __m256i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8,
        _mm256_or_si256, _mm256_set1_epi8,
    };

    let len = haystack.len();
    let ptr = haystack.as_ptr();
    let s05 = _mm256_set1_epi8(0x05);
    let s06 = _mm256_set1_epi8(0x06);
    let mut i = 0usize;

    while i + 131 <= len {
        // SAFETY: `i + 131 <= len`, so every 32-byte unaligned load up to
        // `ptr.add(i + 99)` (`i + 99 + 32 == i + 131`) stays within `haystack`.
        let (v2_0, v3_0, v2_1, v3_1, v2_2, v3_2, v2_3, v3_3) = unsafe {
            (
                _mm256_loadu_si256(ptr.add(i + 2).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 3).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 34).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 35).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 66).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 67).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 98).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 99).cast::<__m256i>()),
            )
        };
        let eq0 = _mm256_and_si256(_mm256_cmpeq_epi8(v2_0, s05), _mm256_cmpeq_epi8(v3_0, s06));
        let eq1 = _mm256_and_si256(_mm256_cmpeq_epi8(v2_1, s05), _mm256_cmpeq_epi8(v3_1, s06));
        let eq2 = _mm256_and_si256(_mm256_cmpeq_epi8(v2_2, s05), _mm256_cmpeq_epi8(v3_2, s06));
        let eq3 = _mm256_and_si256(_mm256_cmpeq_epi8(v2_3, s05), _mm256_cmpeq_epi8(v3_3, s06));
        let any = _mm256_or_si256(_mm256_or_si256(eq0, eq1), _mm256_or_si256(eq2, eq3));
        if _mm256_movemask_epi8(any) != 0 {
            for (lane, eq) in [eq0, eq1, eq2, eq3].into_iter().enumerate() {
                let mut mask = _mm256_movemask_epi8(eq) as u32;
                while mask != 0 {
                    let bit = mask.trailing_zeros() as usize;
                    let pos = i + lane * 32 + bit;
                    if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                        return Some(pos);
                    }
                    mask &= mask - 1;
                }
            }
        }
        i += 128;
    }

    while i + 35 <= len {
        // SAFETY: `i + 35 <= len`, so both 32-byte unaligned loads up to
        // `ptr.add(i + 3)` (`i + 3 + 32 == i + 35`) stay within `haystack`.
        let (v2, v3) = unsafe {
            (
                _mm256_loadu_si256(ptr.add(i + 2).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 3).cast::<__m256i>()),
            )
        };
        let eq = _mm256_and_si256(_mm256_cmpeq_epi8(v2, s05), _mm256_cmpeq_epi8(v3, s06));
        let mut mask = _mm256_movemask_epi8(eq) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit;
            if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 32;
    }

    find_eocd_tail(haystack, i)
}

fn select_eocd_scanner() -> fn(&[u8]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        return find_eocd_avx2_wrapper;
    }
    find_eocd_fallback
}

/// Finds the archive's EOCD record and checks its entry count against
/// `maximum` before any decoder sees the file. Returns the number of entries
/// the `zip` decoder will read from that record; callers compare it with
/// the opened archive so a decoder that settled on another record is refused.
///
/// The archive's record is the one whose comment ends exactly at the end of
/// the file, as in the ZIP specification's search. `PK\x05\x06` bytes that
/// happen to occur inside compressed entry data are not records, so their
/// counts no longer decide anything; the decoder only falls back to such a
/// signature when it rejects the real record, and the count comparison then
/// refuses the archive. Those fallbacks stay bounded: a classic record holds
/// at most 65,535 entries, and a signature that defers to ZIP64 behind a
/// locator is checked against `maximum` like the real record, because a
/// ZIP64 count is what could make the decoder reserve without bound.
///
/// Refused: data after the archive (no record ends at the end of the file),
/// and any other signature after the archive's record. A second record inside
/// the archive comment is ambiguous even when it also ends at the end of the
/// file and agrees on the count: the specification's backward search and the
/// `zip` decoder take the later record, other readers the earlier one, so the
/// two could list different directories. Real archives never do this.
pub fn preflight_zip_entries(
    file: &mut std::fs::File,
    maximum: usize,
    cancel: &CancellationToken,
) -> Result<u64, NetworkError> {
    let length = file.metadata()?.len();
    if length < 22 {
        return Err(NetworkError::NotZip);
    }

    let find_eocd = select_eocd_scanner();
    let mut offset = 0u64;
    let mut file_pos = 0u64;
    file.seek(SeekFrom::Start(0))?;
    let mut buf = AlignedScanBuf([0u8; SCAN_PAD + SCAN_CHUNK]);
    let mut overlap = 0usize;
    let mut last_candidate = None;
    let mut candidate_count = 0usize;
    let mut archive_end = None;
    while offset < length {
        if cancel.is_cancelled() {
            return Err(NetworkError::Cancelled);
        }
        if file_pos != offset {
            file.seek(SeekFrom::Start(offset))?;
            file_pos = offset;
        }
        let read = file.read(&mut buf.0[SCAN_PAD..SCAN_PAD + SCAN_CHUNK])?;
        if read == 0 {
            break;
        }
        file_pos += read as u64;
        let start = SCAN_PAD - overlap;
        let end = SCAN_PAD + read;
        let scan = &buf.0[start..end];
        let base = offset.saturating_sub(overlap as u64);
        let mut cursor = 0usize;
        while let Some(rel) = find_eocd(&scan[cursor..]) {
            let index = cursor + rel;
            cursor = index + 4;
            if cancel.is_cancelled() {
                return Err(NetworkError::Cancelled);
            }
            let position = base + index as u64;
            if last_candidate == Some(position) {
                continue;
            }
            last_candidate = Some(position);
            candidate_count += 1;
            if candidate_count > MAX_EOCD_CANDIDATES {
                return Err(NetworkError::UnsafeZip("too many ZIP end records".into()));
            }
            let Some(record) = read_end_record(file, &mut file_pos, scan, base, position, length)?
            else {
                continue;
            };
            if record.comment_end == length {
                archive_end.get_or_insert((position, record));
            } else if record.zip64 && record.largest > maximum as u64 {
                return Err(NetworkError::UnsafeZip("entry limit exceeded".into()));
            }
        }
        let total = end - start;
        let next_overlap = total.min(3);
        buf.0
            .copy_within(end - next_overlap..end, SCAN_PAD - next_overlap);
        overlap = next_overlap;
        offset += read as u64;
    }
    let Some(last_candidate) = last_candidate else {
        return Err(NetworkError::NotZip);
    };
    let Some((position, record)) = archive_end else {
        return Err(NetworkError::UnsafeZip(
            "no ZIP end record at the end of the file".into(),
        ));
    };
    if last_candidate != position {
        return Err(NetworkError::UnsafeZip(
            "ZIP comment contains another end record".into(),
        ));
    }
    if record.largest > maximum as u64 {
        return Err(NetworkError::UnsafeZip("entry limit exceeded".into()));
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(record.entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eocd_scanners_agree_across_offsets_and_decoys() {
        let selected = select_eocd_scanner();
        let mut buf = vec![0xaa; 300];
        assert_eq!(find_eocd_fallback(&buf), None);
        assert_eq!(selected(&buf), None);

        // Place false-positive (0x05, 0x06) pairs throughout and verify every
        // real offset from 0..=296 is located identically by fallback and SIMD.
        for decoy in [0, 31, 63, 127, 159, 255] {
            buf[decoy + 2] = 0x05;
            buf[decoy + 3] = 0x06;
        }
        for pos in 0..=buf.len() - 4 {
            let mut copy = buf.clone();
            copy[pos..pos + 4].copy_from_slice(b"PK\x05\x06");
            assert_eq!(find_eocd_fallback(&copy), Some(pos), "fallback at {pos}");
            assert_eq!(selected(&copy), Some(pos), "selected at {pos}");
        }
    }
}
