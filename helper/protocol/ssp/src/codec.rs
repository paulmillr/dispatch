//! Compression as a mode chooses it. The transport never compresses: a mode compresses each message (or not) before
//! handing it down and decompresses what comes up, within a limit. Mosh mode uses zlib (`zlib::Zlib`); another mode
//! can bring zstd (with dictionaries for small messages) or none.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not valid compressed data.
    Invalid,
    /// The output would exceed the limit.
    Limit,
}

pub trait Codec {
    /// Appends `data`, compressed.
    fn compress(&self, data: &[u8], out: &mut Vec<u8>);
    /// Appends `data`, decompressed; fails with `Limit` rather than let `out` grow by more than `limit` bytes.
    fn decompress(&self, data: &[u8], limit: usize, out: &mut Vec<u8>) -> Result<(), Error>;
}
