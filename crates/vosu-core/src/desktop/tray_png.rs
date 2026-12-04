//! Minimal pure-Rust 8-bit RGBA PNG + RFC 1950/1951 (zlib/DEFLATE) decoder
//! for the embedded Linux StatusNotifierItem tray icons.

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
const MAX_HUFFMAN_BITS: usize = 15;

const CODE_LEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

pub(super) struct DecodedRgba {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
}

#[cold]
#[inline(never)]
pub(super) fn decode_rgba_png(png: &[u8]) -> Result<DecodedRgba, &'static str> {
    if png.len() < PNG_SIGNATURE.len() || png[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature");
    }

    let mut pos = 8;
    let mut dimensions: Option<(u32, u32)> = None;
    let mut idat = Vec::new();
    let mut saw_iend = false;

    while pos + 12 <= png.len() {
        let length =
            u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
        let chunk_type = &png[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(length).ok_or("PNG chunk overflow")?;
        let crc_end = data_end.checked_add(4).ok_or("PNG chunk overflow")?;
        if crc_end > png.len() {
            return Err("truncated PNG chunk");
        }
        let stored_crc = u32::from_be_bytes([
            png[data_end],
            png[data_end + 1],
            png[data_end + 2],
            png[data_end + 3],
        ]);
        if crc32(&png[pos + 4..data_end]) != stored_crc {
            return Err("corrupt PNG chunk CRC");
        }
        let data = &png[data_start..data_end];
        match chunk_type {
            b"IHDR" => {
                if dimensions.is_some() || data.len() != 13 {
                    return Err("invalid IHDR chunk");
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                let color_type = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if width == 0 || height == 0 {
                    return Err("empty PNG dimensions");
                }
                if bit_depth != 8 || color_type != 6 {
                    return Err("Expected RGBA branding icon");
                }
                if compression != 0 || filter != 0 || interlace != 0 {
                    return Err("unsupported PNG encoding");
                }
                dimensions = Some((width, height));
            }
            b"IDAT" => {
                if dimensions.is_none() {
                    return Err("IDAT before IHDR");
                }
                idat.extend_from_slice(data);
            }
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        pos = crc_end;
    }

    if !saw_iend {
        return Err("missing IEND chunk");
    }
    let (width, height) = dimensions.ok_or("missing IHDR chunk")?;
    let row_bytes = (width as usize).checked_mul(4).ok_or("PNG too large")?;
    let pixel_bytes = row_bytes
        .checked_mul(height as usize)
        .ok_or("PNG too large")?;
    let expected_raw = row_bytes
        .checked_add(1)
        .and_then(|stride| stride.checked_mul(height as usize))
        .ok_or("PNG too large")?;
    if pixel_bytes > MAX_DECODED_BYTES {
        return Err("PNG too large");
    }

    let raw = inflate_zlib(&idat, expected_raw)?;
    if raw.len() != expected_raw {
        return Err("unexpected PNG scanline byte count");
    }

    let rgba = unfilter_rgba(&raw, width as usize, height as usize)?;
    Ok(DecodedRgba {
        width,
        height,
        rgba,
    })
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    let mut s1 = 1_u32;
    let mut s2 = 0_u32;
    for chunk in bytes.chunks(5552) {
        for &byte in chunk {
            s1 += u32::from(byte);
            s2 += s1;
        }
        s1 %= 65521;
        s2 %= 65521;
    }
    (s2 << 16) | s1
}

fn inflate_zlib(data: &[u8], max_out: usize) -> Result<Vec<u8>, &'static str> {
    if data.len() < 6 {
        return Err("truncated zlib stream");
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 {
        return Err("unsupported zlib compression");
    }
    if ((u16::from(cmf) << 8) | u16::from(flg)) % 31 != 0 {
        return Err("invalid zlib header check");
    }
    if (flg & 0x20) != 0 {
        return Err("unsupported zlib preset dictionary");
    }

    let out = inflate_deflate(&data[2..data.len() - 4], max_out)?;
    let expected = u32::from_be_bytes([
        data[data.len() - 4],
        data[data.len() - 3],
        data[data.len() - 2],
        data[data.len() - 1],
    ]);
    if adler32(&out) != expected {
        return Err("corrupt zlib checksum");
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_len: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit_buf: 0,
            bit_len: 0,
        }
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, &'static str> {
        if count == 0 {
            return Ok(0);
        }
        while self.bit_len < count {
            let byte = *self.data.get(self.pos).ok_or("truncated deflate stream")?;
            self.pos += 1;
            self.bit_buf |= u32::from(byte) << self.bit_len;
            self.bit_len += 8;
        }
        let value = self.bit_buf & ((1_u32 << count) - 1);
        self.bit_buf >>= count;
        self.bit_len -= count;
        Ok(value)
    }

    fn align_byte(&mut self) {
        let unused_bytes = usize::from(self.bit_len / 8);
        self.pos -= unused_bytes;
        self.bit_buf = 0;
        self.bit_len = 0;
    }

    fn read_aligned_slice(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or("truncated deflate stream")?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or("truncated deflate stream")?;
        self.pos = end;
        Ok(slice)
    }
}

struct HuffmanTable {
    count: [u16; MAX_HUFFMAN_BITS + 1],
    symbols: Vec<u16>,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, &'static str> {
        let mut count = [0_u16; MAX_HUFFMAN_BITS + 1];
        let mut total = 0_usize;
        for &len in lengths {
            let len = usize::from(len);
            if len > MAX_HUFFMAN_BITS {
                return Err("Huffman code length too large");
            }
            if len != 0 {
                count[len] += 1;
                total += 1;
            }
        }
        let mut left = 1_i32;
        for &n in &count[1..] {
            left = (left << 1) - i32::from(n);
            if left < 0 {
                return Err("oversubscribed Huffman table");
            }
        }
        let mut offsets = [0_usize; MAX_HUFFMAN_BITS + 1];
        let mut running = 0_usize;
        for bits in 1..=MAX_HUFFMAN_BITS {
            offsets[bits] = running;
            running += usize::from(count[bits]);
        }
        let mut symbols = vec![0_u16; total];
        for (sym, &len) in lengths.iter().enumerate() {
            let len = usize::from(len);
            if len != 0 {
                symbols[offsets[len]] = sym as u16;
                offsets[len] += 1;
            }
        }
        Ok(Self { count, symbols })
    }

    fn decode(&self, bits: &mut BitReader<'_>) -> Result<u16, &'static str> {
        let mut code = 0_i32;
        let mut first = 0_i32;
        let mut index = 0_usize;
        for &n in &self.count[1..] {
            code |= bits.read_bits(1)? as i32;
            let count = i32::from(n);
            if code - count < first {
                return self
                    .symbols
                    .get(index + (code - first) as usize)
                    .copied()
                    .ok_or("invalid Huffman symbol");
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code")
    }
}

fn inflate_deflate(data: &[u8], max_out: usize) -> Result<Vec<u8>, &'static str> {
    let mut bits = BitReader::new(data);
    let mut out = Vec::with_capacity(max_out);

    loop {
        let bfinal = bits.read_bits(1)?;
        let btype = bits.read_bits(2)?;
        match btype {
            0 => {
                bits.align_byte();
                let hdr = bits.read_aligned_slice(4)?;
                let len = u16::from_le_bytes([hdr[0], hdr[1]]);
                let nlen = u16::from_le_bytes([hdr[2], hdr[3]]);
                if len != !nlen {
                    return Err("corrupt stored deflate block");
                }
                let len = usize::from(len);
                if out.len().saturating_add(len) > max_out {
                    return Err("deflate output exceeds expected size");
                }
                out.extend_from_slice(bits.read_aligned_slice(len)?);
            }
            1 => {
                let mut lit_lens = [0_u8; 288];
                lit_lens[..144].fill(8);
                lit_lens[144..256].fill(9);
                lit_lens[256..280].fill(7);
                lit_lens[280..288].fill(8);
                let dist_lens = [5_u8; 32];
                let lit_table = HuffmanTable::from_lengths(&lit_lens)?;
                let dist_table = HuffmanTable::from_lengths(&dist_lens)?;
                decode_huffman_block(&mut bits, &lit_table, &dist_table, &mut out, max_out)?;
            }
            2 => {
                let hlit = bits.read_bits(5)? as usize + 257;
                let hdist = bits.read_bits(5)? as usize + 1;
                let hclen = bits.read_bits(4)? as usize + 4;
                if hlit > 286 || hdist > 30 {
                    return Err("invalid dynamic Huffman header");
                }
                let mut code_lens = [0_u8; 19];
                for &slot in &CODE_LEN_ORDER[..hclen] {
                    code_lens[slot] = bits.read_bits(3)? as u8;
                }
                let cl_table = HuffmanTable::from_lengths(&code_lens)?;
                let mut lengths = Vec::with_capacity(hlit + hdist);
                while lengths.len() < hlit + hdist {
                    let sym = cl_table.decode(&mut bits)?;
                    match sym {
                        0..=15 => lengths.push(sym as u8),
                        16 => {
                            let prev = *lengths.last().ok_or("repeat with no previous length")?;
                            let repeat = bits.read_bits(2)? as usize + 3;
                            if lengths.len() + repeat > hlit + hdist {
                                return Err("Huffman length repeat overflow");
                            }
                            lengths.resize(lengths.len() + repeat, prev);
                        }
                        17 => {
                            let repeat = bits.read_bits(3)? as usize + 3;
                            if lengths.len() + repeat > hlit + hdist {
                                return Err("Huffman zero repeat overflow");
                            }
                            lengths.resize(lengths.len() + repeat, 0);
                        }
                        18 => {
                            let repeat = bits.read_bits(7)? as usize + 11;
                            if lengths.len() + repeat > hlit + hdist {
                                return Err("Huffman long zero repeat overflow");
                            }
                            lengths.resize(lengths.len() + repeat, 0);
                        }
                        _ => return Err("invalid code-length symbol"),
                    }
                }
                let lit_table = HuffmanTable::from_lengths(&lengths[..hlit])?;
                let dist_table = HuffmanTable::from_lengths(&lengths[hlit..])?;
                decode_huffman_block(&mut bits, &lit_table, &dist_table, &mut out, max_out)?;
            }
            _ => return Err("invalid deflate block type"),
        }
        if bfinal == 1 {
            break;
        }
    }

    Ok(out)
}

fn decode_huffman_block(
    bits: &mut BitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), &'static str> {
    loop {
        let sym = lit_table.decode(bits)?;
        match sym {
            0..=255 => {
                if out.len() >= max_out {
                    return Err("deflate output exceeds expected size");
                }
                out.push(sym as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let len_idx = usize::from(sym - 257);
                let length =
                    usize::from(LEN_BASE[len_idx]) + bits.read_bits(LEN_EXTRA[len_idx])? as usize;
                let dist_sym = usize::from(dist_table.decode(bits)?);
                if dist_sym >= DIST_BASE.len() {
                    return Err("invalid deflate distance symbol");
                }
                let distance = usize::from(DIST_BASE[dist_sym])
                    + bits.read_bits(DIST_EXTRA[dist_sym])? as usize;
                if distance == 0 || distance > out.len() {
                    return Err("invalid deflate back-reference");
                }
                if out.len().saturating_add(length) > max_out {
                    return Err("deflate output exceeds expected size");
                }
                for _ in 0..length {
                    let byte = out[out.len() - distance];
                    out.push(byte);
                }
            }
            _ => return Err("invalid deflate literal/length symbol"),
        }
    }
}

fn unfilter_rgba(raw: &[u8], width: usize, height: usize) -> Result<Vec<u8>, &'static str> {
    const BPP: usize = 4;
    let row_bytes = width * BPP;
    let stride = row_bytes + 1;
    let mut out = vec![0_u8; row_bytes * height];

    for y in 0..height {
        let src_start = y * stride;
        let filter = raw[src_start];
        let src = &raw[src_start + 1..src_start + stride];
        let dst_start = y * row_bytes;

        for x in 0..row_bytes {
            let left = if x >= BPP {
                out[dst_start + x - BPP]
            } else {
                0
            };
            let up = if y > 0 {
                out[dst_start - row_bytes + x]
            } else {
                0
            };
            let up_left = if y > 0 && x >= BPP {
                out[dst_start - row_bytes + x - BPP]
            } else {
                0
            };
            let predictor = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) >> 1) as u8,
                4 => paeth(left, up, up_left),
                _ => return Err("invalid PNG scanline filter"),
            };
            out[dst_start + x] = src[x].wrapping_add(predictor);
        }
    }

    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}
