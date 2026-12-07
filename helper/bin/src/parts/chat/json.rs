//! Bounded lines from external harness JSON streams, independent of the helper protocol.
use codegen::json::Json;

pub struct Lines {
    limit: usize,
    offset: u64,
    start: u64,
    held: Vec<u8>,
    discard: bool,
    strict: bool,
    failed: bool,
}

impl Lines {
    pub fn new(limit: usize) -> Self {
        Self { limit, offset: 0, start: 0, held: Vec::new(), discard: false, strict:false, failed:false }
    }

    pub fn strict(limit:usize)->Self {let mut lines=Self::new(limit);lines.strict=true;lines}
    pub fn check(&self)->std::io::Result<()> {if self.failed {Err(std::io::ErrorKind::InvalidData.into())}else{Ok(())}}
    pub fn finish(&self)->std::io::Result<()> {
        self.check()?;
        if self.strict&&(!self.held.is_empty()||self.discard){return Err(std::io::ErrorKind::UnexpectedEof.into())}Ok(())
    }
    /// An oversized or invalid native line is skipped; later complete lines remain readable.
    pub fn feed(&mut self, bytes: &[u8], mut emit: impl FnMut(u64, Json)) {
        if self.failed{return}
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            let ended = part.last() == Some(&b'\n');
            if !self.discard {
                if part.len() <= self.limit.saturating_sub(self.held.len()) {
                    self.held.extend_from_slice(part);
                } else {
                    self.held.clear();
                    self.discard = true;
                    if self.strict {self.failed=true;return}
                }
            }
            self.offset = self.offset.checked_add(part.len() as u64).expect("native transcript offset fits u64");
            if ended {
                let value=(!self.discard&&(!self.strict||bounded(&self.held,64))).then(||std::str::from_utf8(&self.held).ok().and_then(|text|Json::parse(text).ok())).flatten();
                if let Some(value)=value {emit(self.start,value)}else if self.strict {self.failed=true;return}
                self.start = self.offset;
                self.held.clear();
                self.discard = false;
            }
        }
    }
}

pub fn read(bytes:&[u8])->std::io::Result<Json> {read_with(bytes,64)}

pub fn read_with(bytes:&[u8],depth:usize)->std::io::Result<Json> {
    if !bounded(bytes,depth){return Err(std::io::ErrorKind::InvalidData.into())}
    Json::parse(std::str::from_utf8(bytes).map_err(|_|std::io::ErrorKind::InvalidData)?).map_err(|_|std::io::ErrorKind::InvalidData.into())
}

// Native RPC permits at most64 nested containers. Check before the recursive JSON parser, not after it.
fn bounded(bytes:&[u8],limit:usize)->bool {
    let (mut depth,mut quoted,mut escape)=(0usize,false,false);
    for byte in bytes {
        if quoted {if escape {escape=false}else if *byte==b'\\' {escape=true}else if *byte==b'"' {quoted=false}}
        else {match byte {
            b'"'=>quoted=true,b'{'|b'['=>{depth+=1;if depth>limit{return false}},
            b'}'|b']'=>{let Some(next)=depth.checked_sub(1)else{return false};depth=next},_=>{},
        }}
    }
    depth==0&&!quoted
}
