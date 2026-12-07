//! Bounded native transcript lines. Parsing and page selection belong to the harness.
use crate::parts::files::source::{File,Metadata};
use std::{io,sync::atomic::{AtomicBool,Ordering}};

/// LF is retained on complete lines; an oversized line retains its span only.
#[derive(Clone)]
pub(super) struct Line {
    pub start:u64,
    pub end:u64,
    pub bytes:Vec<u8>,
    pub complete:bool,
}

pub(super) struct Reverse {
    file:Box<dyn File>,
    metadata:Metadata,
    lower:u64,
    position:u64,
    end:u64,
    limit:usize,
    part:Vec<u8>,
    dropped:bool,
    complete:Option<bool>,
    anchor:Option<(u64,Vec<u8>)>,
}

/// The same file, not shorter. At the same size its content is unchanged too: only an attribute change (chmod: the
/// change time alone) leaves it the file already read (upstream 7a1394fe).
pub(super) fn follows(old:&Metadata,new:&Metadata)->bool {
    old.regular&&new.regular&&old.device==new.device&&old.inode==new.inode
        &&new.size>=old.size&&(new.size!=old.size||new.modified==old.modified)
}

pub(super) fn read(file:&dyn File,offset:u64,length:usize,stop:&AtomicBool)->io::Result<Vec<u8>> {
    let mut bytes=vec![0;length];
    let mut at=0;
    loop {
        if at==length {break}
        if stop.load(Ordering::Acquire) {return Err(io::ErrorKind::Interrupted.into())}
        match file.read_at(&mut bytes[at..],offset+at as u64) {
            Ok(0)=>return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count)=>at+=count,
            Err(error) if error.kind()==io::ErrorKind::Interrupted=>continue,
            Err(error)=>return Err(error),
        }
    }
    Ok(bytes)
}

impl Reverse {
    pub fn new(file:Box<dyn File>,lower:u64,end:Option<u64>,limit:usize)->io::Result<Self> {
        let metadata=file.metadata()?;
        let end=end.unwrap_or(metadata.size);
        if !metadata.regular||lower>end||end>metadata.size {
            return Err(io::ErrorKind::InvalidInput.into())
        }
        Ok(Self{file,metadata,lower,position:end,end,limit,part:Vec::new(),dropped:false,
            complete:None,anchor:None})
    }

    /// The fixed snapshot's first bytes (Pi's first prompt), independent of the selected page.
    pub fn prefix(&self,length:usize,stop:&AtomicBool)->io::Result<Vec<u8>> {
        read(self.file.as_ref(),0,self.metadata.size.min(length as u64) as usize,stop)
    }
    pub fn position(&self)->u64 {self.position}
    pub fn head(&self,stop:&AtomicBool)->io::Result<Line> {
        let mut bytes=Vec::new();
        let end=self.metadata.size.min(self.limit as u64);
        for offset in (0..end).step_by(65_536) {
            let chunk=read(self.file.as_ref(),offset,(end-offset).min(65_536) as usize,stop)?;
            if let Some(at)=chunk.iter().position(|byte|*byte==b'\n') {
                bytes.extend_from_slice(&chunk[..=at]);
                return Ok(Line{start:0,end:bytes.len() as u64,bytes,complete:true})
            }
            bytes.extend(chunk);
        }
        let complete=self.metadata.size==end;
        if !complete {bytes.clear();}
        Ok(Line{start:0,end,bytes,complete:false})
    }
    pub fn restart(&mut self,end:u64)->io::Result<()> {
        if end>self.metadata.size{return Err(io::ErrorKind::InvalidInput.into())}
        self.position=end;self.end=end;self.part.clear();self.dropped=false;
        self.complete=None;self.anchor=None;Ok(())
    }

    /// Newest first. A caller can stop at any returned line's start and resume there.
    pub fn next(&mut self,stop:&AtomicBool)->io::Result<Vec<Line>> {
        if self.position==self.lower {return Ok(Vec::new())}
        let before=self.file.metadata()?;
        if !follows(&self.metadata,&before) {
            return Err(io::Error::other("Transcript changed during read"))
        }
        // Native append is allowed, but its old bounded tail must still be identical.
        if before!=self.metadata&&let Some((offset,bytes))=&self.anchor
            &&read(self.file.as_ref(),*offset,bytes.len(),stop)?!=*bytes {
                return Err(io::Error::other("Transcript content changed during read"))
            }
        let offset=self.position.saturating_sub(65_536).max(self.lower);
        let bytes=read(self.file.as_ref(),offset,(self.position-offset) as usize,stop)?;
        let after=self.file.metadata()?;
        if !follows(&before,&after) {
            return Err(io::Error::other("Transcript changed during read"))
        }
        if before!=after&&read(self.file.as_ref(),offset,bytes.len(),stop)?!=bytes {
            return Err(io::Error::other("Transcript content changed during read"))
        }
        self.metadata=after;
        self.anchor=Some((offset,bytes.clone()));
        let mut end=bytes.len();
        if self.complete.is_none() {
            let complete=bytes.last()==Some(&b'\n');
            self.complete=Some(complete);
            end-=usize::from(complete);
        }
        let mut lines=Vec::new();
        let mut remaining=&bytes[..end];
        for start in std::iter::from_fn(|| {
            let at=remaining.iter().rposition(|byte|*byte==b'\n')?;
            remaining=&remaining[..at];Some(at+1)
        }).chain(std::iter::once(0)) {
            let piece=&bytes[start..end];
            if !self.dropped {
                if piece.len()<=self.limit.saturating_sub(self.part.len()) {
                    self.part.extend(piece.iter().rev());
                }else{self.part.clear();self.dropped=true;}
            }
            self.position=offset+start as u64;
            if start>0||offset==self.lower {
                let mut body=std::mem::take(&mut self.part);
                body.reverse();
                let complete=self.complete.unwrap();
                if complete {body.push(b'\n');}
                lines.push(Line{start:self.position,end:self.end,bytes:body,complete});
                self.end=self.position;self.complete=Some(true);self.dropped=false;
            }
            end=start.saturating_sub(1);
        }
        Ok(lines)
    }
}
