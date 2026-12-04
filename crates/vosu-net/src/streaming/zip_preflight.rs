use std::io::{self, Read, Seek, SeekFrom};

use tokio_util::sync::CancellationToken;

use super::NetworkError;

#[cfg(target_os = "linux")]
const SCAN_CHUNK: usize = 256 * 1024;
#[cfg(not(target_os = "linux"))]
const SCAN_CHUNK: usize = 128 * 1024;
const SCAN_PAD: usize = 64;
const MAX_EOCD_CANDIDATES: usize = 100_000;

type EocdScanner = fn(&[u8]) -> Option<usize>;

#[cfg(target_os = "linux")]
#[repr(C, align(64))]
struct AlignedUninitScanBuf([std::mem::MaybeUninit<u8>; SCAN_PAD + SCAN_CHUNK]);

#[cfg(not(target_os = "linux"))]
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
fn find_eocd_avx512bw_wrapper(haystack: &[u8]) -> Option<usize> {
    // SAFETY: `select_eocd_scanner` only returns this wrapper when both
    // `avx512f` and `avx512bw` are detected on the current CPU.
    unsafe { find_eocd_avx512bw(haystack) }
}

/// # Safety
/// The current CPU must support the `avx512f` and `avx512bw` target features.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx512f,avx512bw")]
unsafe fn find_eocd_avx512bw(haystack: &[u8]) -> Option<usize> {
    use std::arch::x86_64::{_mm512_cmpeq_epi8_mask, _mm512_loadu_si512, _mm512_set1_epi8};

    let len = haystack.len();
    if len < 4 {
        return None;
    }
    let ptr = haystack.as_ptr();
    let s05 = _mm512_set1_epi8(0x05);
    let s06 = _mm512_set1_epi8(0x06);
    let mut i = 3usize;
    let mut prev_05 = u64::from(haystack[2] == 0x05);

    while i + 128 <= len {
        // SAFETY: `i + 128 <= len`, so both 64-byte unaligned loads at
        // `ptr.add(i)` and `ptr.add(i + 64)` stay within `haystack`.
        let (v0, v1) = unsafe {
            (
                _mm512_loadu_si512(ptr.add(i).cast()),
                _mm512_loadu_si512(ptr.add(i + 64).cast()),
            )
        };
        let m05_0 = _mm512_cmpeq_epi8_mask(v0, s05);
        let m06_0 = _mm512_cmpeq_epi8_mask(v0, s06);
        let m05_1 = _mm512_cmpeq_epi8_mask(v1, s05);
        let m06_1 = _mm512_cmpeq_epi8_mask(v1, s06);

        let h0 = ((m05_0 << 1) | prev_05) & m06_0;
        let h1 = ((m05_1 << 1) | (m05_0 >> 63)) & m06_1;
        prev_05 = m05_1 >> 63;

        if (h0 | h1) != 0 {
            let mut mask = h0;
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                let pos = i + bit - 3;
                if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                    return Some(pos);
                }
                mask &= mask - 1;
            }
            let mut mask = h1;
            while mask != 0 {
                let bit = mask.trailing_zeros() as usize;
                let pos = i + 64 + bit - 3;
                if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                    return Some(pos);
                }
                mask &= mask - 1;
            }
        }
        i += 128;
    }

    while i + 64 <= len {
        // SAFETY: `i + 64 <= len`, so the 64-byte unaligned load at `ptr.add(i)`
        // stays within `haystack`.
        let v = unsafe { _mm512_loadu_si512(ptr.add(i).cast()) };
        let m05 = _mm512_cmpeq_epi8_mask(v, s05);
        let m06 = _mm512_cmpeq_epi8_mask(v, s06);
        let mut mask = ((m05 << 1) | prev_05) & m06;
        prev_05 = m05 >> 63;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit - 3;
            if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 64;
    }

    find_eocd_tail(haystack, i - 3)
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
        __m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi8,
    };

    let len = haystack.len();
    if len < 4 {
        return None;
    }
    let ptr = haystack.as_ptr();
    let s05 = _mm256_set1_epi8(0x05);
    let s06 = _mm256_set1_epi8(0x06);
    let mut i = 3usize;
    let mut prev_05 = u32::from(haystack[2] == 0x05);

    while i + 128 <= len {
        // SAFETY: `i + 128 <= len`, so all four 32-byte unaligned loads up to
        // `ptr.add(i + 96)` (`i + 96 + 32 == i + 128`) stay within `haystack`.
        let (v0, v1, v2, v3) = unsafe {
            (
                _mm256_loadu_si256(ptr.add(i).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 32).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 64).cast::<__m256i>()),
                _mm256_loadu_si256(ptr.add(i + 96).cast::<__m256i>()),
            )
        };
        let m05_0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v0, s05)) as u32;
        let m06_0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v0, s06)) as u32;
        let m05_1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v1, s05)) as u32;
        let m06_1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v1, s06)) as u32;
        let m05_2 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v2, s05)) as u32;
        let m06_2 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v2, s06)) as u32;
        let m05_3 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v3, s05)) as u32;
        let m06_3 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v3, s06)) as u32;

        let h0 = ((m05_0 << 1) | prev_05) & m06_0;
        let h1 = ((m05_1 << 1) | (m05_0 >> 31)) & m06_1;
        let h2 = ((m05_2 << 1) | (m05_1 >> 31)) & m06_2;
        let h3 = ((m05_3 << 1) | (m05_2 >> 31)) & m06_3;
        prev_05 = m05_3 >> 31;

        if (h0 | h1 | h2 | h3) != 0 {
            for (lane, mut mask) in [h0, h1, h2, h3].into_iter().enumerate() {
                while mask != 0 {
                    let bit = mask.trailing_zeros() as usize;
                    let pos = i + lane * 32 + bit - 3;
                    if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                        return Some(pos);
                    }
                    mask &= mask - 1;
                }
            }
        }
        i += 128;
    }

    while i + 32 <= len {
        // SAFETY: `i + 32 <= len`, so the 32-byte unaligned load at `ptr.add(i)`
        // stays within `haystack`.
        let v = unsafe { _mm256_loadu_si256(ptr.add(i).cast::<__m256i>()) };
        let m05 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, s05)) as u32;
        let m06 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, s06)) as u32;
        let mut mask = ((m05 << 1) | prev_05) & m06;
        prev_05 = m05 >> 31;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit - 3;
            if haystack[pos] == b'P' && haystack[pos + 1] == b'K' {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 32;
    }

    find_eocd_tail(haystack, i - 3)
}

fn select_eocd_scanner() -> EocdScanner {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx512f")
            && std::arch::is_x86_feature_detected!("avx512bw")
        {
            return find_eocd_avx512bw_wrapper;
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            return find_eocd_avx2_wrapper;
        }
    }
    find_eocd_fallback
}

#[cfg(target_os = "linux")]
fn pread_into_uninit(
    file: &std::fs::File,
    offset: u64,
    dst: &mut [std::mem::MaybeUninit<u8>],
) -> io::Result<usize> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    let off = libc::off_t::try_from(offset)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ZIP offset overflow"))?;
    loop {
        // SAFETY: `fd` is a valid open descriptor borrowed from `file`, and
        // `dst.as_mut_ptr()` points to `dst.len()` writable bytes.
        let n = unsafe { libc::pread(fd, dst.as_mut_ptr().cast(), dst.len(), off) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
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
    #[cfg(target_os = "linux")]
    let mut file_pos = u64::MAX;
    #[cfg(not(target_os = "linux"))]
    let mut file_pos = {
        file.seek(SeekFrom::Start(0))?;
        0u64
    };
    #[cfg(target_os = "linux")]
    let mut buf =
        AlignedUninitScanBuf([const { std::mem::MaybeUninit::uninit() }; SCAN_PAD + SCAN_CHUNK]);
    #[cfg(not(target_os = "linux"))]
    let mut buf = AlignedScanBuf([0u8; SCAN_PAD + SCAN_CHUNK]);
    let mut overlap = 0usize;
    let mut last_candidate = None;
    let mut candidate_count = 0usize;
    let mut archive_end = None;
    while offset < length {
        if cancel.is_cancelled() {
            return Err(NetworkError::Cancelled);
        }
        #[cfg(target_os = "linux")]
        let (read, scan) = {
            let read =
                pread_into_uninit(file, offset, &mut buf.0[SCAN_PAD..SCAN_PAD + SCAN_CHUNK])?;
            if read == 0 {
                break;
            }
            let start = SCAN_PAD - overlap;
            let end = SCAN_PAD + read;
            // SAFETY: `buf.0[start..SCAN_PAD]` was initialized by `copy_within`
            // from the previous chunk's initialized bytes (empty when `overlap == 0`),
            // and `buf.0[SCAN_PAD..end]` was just initialized by `pread_into_uninit`.
            let scan = unsafe {
                std::slice::from_raw_parts(buf.0[start..end].as_ptr().cast::<u8>(), end - start)
            };
            (read, scan)
        };
        #[cfg(not(target_os = "linux"))]
        let (read, scan) = {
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
            (read, &buf.0[start..end])
        };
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
        let total = scan.len();
        let next_overlap = total.min(3);
        let end = SCAN_PAD + read;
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
    fn zip64_and_eocd_scanners_agree_across_offsets_and_decoys() {
        let mut scanners: Vec<(&str, EocdScanner)> = vec![
            ("fallback", find_eocd_fallback),
            ("selected", select_eocd_scanner()),
        ];
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                scanners.push(("avx2", find_eocd_avx2_wrapper));
            }
            if std::arch::is_x86_feature_detected!("avx512f")
                && std::arch::is_x86_feature_detected!("avx512bw")
            {
                scanners.push(("avx512bw", find_eocd_avx512bw_wrapper));
            }
        }
        for short_len in 0..4 {
            let short = vec![b'P'; short_len];
            for &(name, scanner) in &scanners {
                assert_eq!(scanner(&short), None, "{name} short len {short_len}");
            }
        }
        let mut buf = vec![0xaa; 300];
        for &(name, scanner) in &scanners {
            assert_eq!(scanner(&buf), None, "{name} empty");
        }

        // Place false-positive (0x05, 0x06) pairs across 32/64/128-byte boundaries
        // and verify every real offset from 0..=296 is located identically.
        for decoy in [0, 30, 31, 62, 63, 126, 127, 159, 255] {
            buf[decoy + 2] = 0x05;
            buf[decoy + 3] = 0x06;
        }
        for pos in 0..=buf.len() - 4 {
            let mut copy = buf.clone();
            copy[pos..pos + 4].copy_from_slice(b"PK\x05\x06");
            for &(name, scanner) in &scanners {
                assert_eq!(scanner(&copy), Some(pos), "{name} at {pos}");
            }
        }
        // Multiple real signatures inside the same 128-byte block must report the earliest.
        let mut multi = buf.clone();
        multi[17..21].copy_from_slice(b"PK\x05\x06");
        multi[80..84].copy_from_slice(b"PK\x05\x06");
        for &(name, scanner) in &scanners {
            assert_eq!(scanner(&multi), Some(17), "{name} multi");
        }
    }

    #[test]
    fn zip64_preflight_handles_chunk_boundaries_and_nonzero_cursor() {
        let mut payload = vec![0xaa; SCAN_CHUNK - 2];
        let eocd_pos = payload.len();
        let mut eocd = [0u8; 22];
        eocd[..4].copy_from_slice(b"PK\x05\x06");
        eocd[8..10].copy_from_slice(&7u16.to_le_bytes());
        eocd[10..12].copy_from_slice(&7u16.to_le_bytes());
        payload.extend_from_slice(&eocd);
        // Place a decoy (0x05, 0x06) right before the boundary.
        payload[eocd_pos - 16] = 0x05;
        payload[eocd_pos - 15] = 0x06;
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), &payload).unwrap();
        let mut handle = file.reopen().unwrap();
        handle.seek(SeekFrom::Start(123)).unwrap();
        assert_eq!(
            preflight_zip_entries(&mut handle, 10, &CancellationToken::new()).unwrap(),
            7
        );
        assert_eq!(handle.stream_position().unwrap(), 0);
    }
}
