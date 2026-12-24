//! Cuts a byte stream into lines (without `\n`); a partial line waits for the next chunk.
use crate::{Error, simd};

#[derive(Clone, Debug)]
pub struct Lines {
    partial: Vec<u8>,
    /// The partial line went over the limit: it is dropped when it ends.
    over: bool,
    limit: usize,
}

impl Lines {
    /// `limit`: the longest line accepted, in bytes.
    pub fn new(limit: usize) -> Self {
        Self {
            partial: Vec::new(),
            over: false,
            limit,
        }
    }
    /// Transfer an unfinished tail when its physical stream is replaced or released.
    pub fn take(&mut self)->Vec<u8>{self.over=false;std::mem::take(&mut self.partial)}
    /// Every line completed by `data`, in order. A line longer than the limit is dropped whole and reported as
    /// `Err(Malformed)` in its place.
    pub fn feed(&mut self, data: &[u8], mut line: impl FnMut(Result<&[u8], Error>)) {
        let mut at = 0;
        for _ in 0..=data.len() {
            let Some(end) = simd::find(&data[at..], b'\n', b'\n') else {
                break;
            };
            let piece = &data[at..at + end];
            if self.over || self.partial.len() + piece.len() > self.limit {
                line(Err(Error::Malformed));
            } else if self.partial.is_empty() {
                line(Ok(piece));
            } else {
                self.partial.extend_from_slice(piece);
                line(Ok(&self.partial));
            }
            self.partial.clear();
            self.over = false;
            at += end + 1;
        }
        let rest = &data[at..];
        self.over |= self.partial.len() + rest.len() > self.limit;
        if self.over {
            self.partial.clear();
        } else {
            self.partial.extend_from_slice(rest);
        }
    }
}

#[cfg(test)]
#[path = "lines.test.rs"]
mod tests;
