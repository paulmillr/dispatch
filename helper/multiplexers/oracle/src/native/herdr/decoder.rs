//! Independent native reference retained from Git 57d58c2a84e110f29a6104001beec10cd0365614, `helper/multiplexers/herdr/src/native.rs`.
//! Original source SHA256 066a8b3c12ad69be37afebc182aa6eb882dc7bd49f6e04e70e6ef68f14b73be5.
use super::*;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoder {
    pub sequence: Option<u64>,
    pub grid: Option<Grid>,
    pub full: bool,
    pub resize: bool,
    pub reset: bool,
}
impl Default for Decoder {
    fn default() -> Self {
        Self {
            sequence: None,
            grid: None,
            full: true,
            resize: false,
            reset: false,
        }
    }
}
impl Decoder {
    pub fn frame(&mut self, v: &Json) -> Result<Option<Vec<u8>>, Error> {
        let kind = text(v, "type")?;
        if kind == "terminal.reset" && self.reset {
            self.sequence = None;
            self.full = true;
            self.resize = true;
            return Ok(None);
        }
        if kind == "terminal.closed" {
            let reason = optional(v, "reason")?.unwrap_or_else(|| "Herdr terminal closed.".into());
            return Err(error(reason));
        }
        let seq = unsigned(field(v,"seq")?)
            .ok_or_else(|| error("Invalid herdr terminal frame."))?;
        let width = unsigned(field(v,"width")?)
            .ok_or_else(|| error("Invalid herdr terminal frame."))?;
        let height = unsigned(field(v,"height")?)
            .ok_or_else(|| error("Invalid herdr terminal frame."))?;
        let full = v.get("full").and_then(|v| boolean(v)) == Some(true);
        let encoded = text(v, "bytes")?;
        if kind != "terminal.frame" || text(v, "encoding")? != "ansi" || width == 0 || height == 0 {
            return Err(error("Invalid herdr terminal frame."));
        }
        if self.sequence.is_some_and(|last| seq <= last) {
            return Ok(None);
        }
        if self
            .grid
            .is_some_and(|g| width != u64::from(g.0) || height != u64::from(g.1))
        {
            return Ok(None);
        }
        if self.sequence.is_none() && !full {
            return Err(error("Herdr did not send an initial full frame."));
        }
        if self.full && !full {
            return Ok(None);
        }
        let output = decode(&encoded)?;
        self.sequence = Some(seq);
        self.full = false;
        Ok(Some(output))
    }
}
