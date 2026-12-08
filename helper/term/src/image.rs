//! What a terminal reads of an image (nothing more: whether to show it or drop it is the viewer's, and what is not read
//! costs neither time nor memory): a PNG's size from its header, and the first bytes of zlib data (RFC 1950, 1951)
//! for a compressed PNG's header. The bytes are kept as they were sent.

/// A PNG's width and height as its IHDR gives them, at their fixed place (bytes 16 to 24, after the signature, IHDR's
/// length and name); nothing else is read. None when there are fewer bytes.
pub fn png(data: &[u8]) -> Option<(u32, u32)> {
    let number = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().unwrap()));
    Some((number(16)?, number(20)?))
}

/// Reads bits least significant first (RFC 1951 3.1.1).
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u64,
    count: u32,
}

impl Bits<'_> {
    /// At least `n` bits buffered (fewer only at the end: zeros past it).
    #[inline]
    fn fill(&mut self, n: u32) {
        while self.count < n && self.count <= 56 {
            let byte = self.data.get(self.at).copied().unwrap_or(0);
            self.buffer |= u64::from(byte) << self.count;
            (self.at, self.count) = (self.at + 1, self.count + 8);
        }
    }

    /// `n` bits, or None past the end of the data.
    #[inline]
    fn take(&mut self, n: u32) -> Option<u32> {
        self.fill(n);
        let value = (self.buffer & ((1u64 << n) - 1)) as u32;
        (self.buffer, self.count) = (self.buffer >> n, self.count - n);
        (self.at * 8 - self.count as usize <= self.data.len() * 8).then_some(value)
    }

    /// To the next byte.
    fn align(&mut self) {
        let drop = self.count % 8;
        (self.buffer, self.count) = (self.buffer >> drop, self.count - drop);
    }
}

/// A canonical Huffman code (RFC 1951 3.2.2) as a table by the next 15 bits (reversed): symbol | length << 9; 0 where no
/// code is. None for lengths that are not a code (over-subscribed); an incomplete code is taken (as zlib takes one).
fn table(lengths: &[u8]) -> Option<Vec<u16>> {
    let mut counts = [0u16; 16];
    for length in lengths {
        counts[usize::from(*length)] += 1;
    }
    counts[0] = 0;
    let (mut code, mut next) = (0u32, [0u32; 16]);
    for bits in 1..16 {
        code = (code + u32::from(counts[bits - 1])) << 1;
        next[bits] = code;
        if code + u32::from(counts[bits]) > 1 << bits {
            return None;
        }
    }
    let mut out = vec![0u16; 1 << 15];
    for (symbol, length) in lengths.iter().enumerate().filter(|(_, length)| **length > 0) {
        let length = u32::from(*length);
        let code = next[length as usize];
        next[length as usize] += 1;
        let reversed = code.reverse_bits() >> (32 - length);
        let entry = symbol as u16 | (length as u16) << 9;
        for fill in (reversed..1 << 15).step_by(1 << length) {
            out[fill as usize] = entry;
        }
    }
    Some(out)
}

fn symbol(bits: &mut Bits, table: &[u16]) -> Option<u16> {
    bits.fill(15);
    let entry = table[(bits.buffer & 0x7FFF) as usize];
    let length = u32::from(entry >> 9);
    if length == 0 {
        return None;
    }
    bits.take(length)?;
    Some(entry & 0x1FF)
}

/// Deflate blocks `inflate` reads at most.
const BLOCKS: usize = 64;

/// The first `limit` bytes zlib data (RFC 1950: a deflate stream without a preset dictionary) inflates to (all of them
/// when it holds fewer), read no further than that and through at most `BLOCKS` blocks: None when the data ends, or is
/// not deflate, before them.

pub fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let (method, flags) = (*data.first()?, *data.get(1)?);
    if method & 0x0F != 8 || method >> 4 > 7 || (u16::from(method) << 8 | u16::from(flags)) % 31 != 0 || flags & 0x20 != 0 {
        return None;
    }
    let mut bits = Bits { data: &data[2..], at: 0, buffer: 0, count: 0 };
    let mut out = Vec::new();
    // What reaching `limit` may take: a header's bytes come in the first blocks, so a stream of empty ones (each a table
    // to build) ends the read rather than holding the terminal for each of up to a megabyte of them.
    let mut blocks = 0;
    const BASES: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const DISTANCES: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    loop {
        if out.len() >= limit {
            out.truncate(limit);
            return Some(out);
        }
        blocks += 1;
        if blocks > BLOCKS {
            return None;
        }
        let last = bits.take(1)?;
        match bits.take(2)? {
            0 => {
                bits.align();
                let (length, check) = (bits.take(16)?, bits.take(16)?);
                if length != !check & 0xFFFF {
                    return None;
                }
                for _ in 0..length.min((limit - out.len()) as u32) {
                    out.push(bits.take(8)? as u8);
                }
            }
            kind @ (1 | 2) => {
                let (literals, distances) = if kind == 1 {
                    let lengths: Vec<u8> = (0..288).map(|symbol| match symbol { 0..144 => 8, 144..256 => 9, 256..280 => 7, _ => 8 }).collect();
                    (table(&lengths)?, table(&[5; 30])?)
                } else {
                    let (count, distance, codes) = (bits.take(5)? as usize + 257, bits.take(5)? as usize + 1, bits.take(4)? as usize + 4);
                    let mut lengths = [0u8; 19];
                    for order in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].iter().take(codes) {
                        lengths[*order] = bits.take(3)? as u8;
                    }
                    let lengths_table = table(&lengths)?;
                    let mut all = Vec::with_capacity(count + distance);
                    while all.len() < count + distance {
                        let (value, repeat) = match symbol(&mut bits, &lengths_table)? {
                            length @ 0..16 => (length as u8, 1),
                            16 => (*all.last()?, 3 + bits.take(2)?),
                            17 => (0, 3 + bits.take(3)?),
                            _ => (0, 11 + bits.take(7)?),
                        };
                        all.extend(std::iter::repeat_n(value, repeat as usize));
                    }
                    if all.len() > count + distance || all[256] == 0 {
                        return None;
                    }
                    (table(&all[..count])?, table(&all[count..])?)
                };
                while out.len() < limit {
                    let value = symbol(&mut bits, &literals)?;
                    match value {
                        0..256 => out.push(value as u8),
                        256 => break,
                        257..286 => {
                            let index = usize::from(value - 257);
                            let length = usize::from(BASES[index]) + bits.take(match index { 0..8 | 28 => 0, _ => (index as u32 - 4) / 4 })? as usize;
                            let code = usize::from(symbol(&mut bits, &distances)?);
                            let distance = usize::from(*DISTANCES.get(code)?) + bits.take(match code { 0..4 => 0, _ => (code as u32 - 2) / 2 })? as usize;
                            if distance > out.len() {
                                return None;
                            }
                            let from = out.len() - distance;
                            for at in 0..length {
                                out.push(out[from + at]);
                            }
                        }
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
        if last == 1 {
            out.truncate(limit);
            return Some(out);
        }
    }
}

#[cfg(test)]
#[path = "image.test.rs"]
mod tests;
