//! A fixed file model exists only when every recorded metadata/overlapping read agrees. Sparse images retain only
//! observed bytes on disk; an unobserved range is an error, never guessed zero-filled data.
use super::{Metadata, Request, tape::{Row, Stored}};
use std::{collections::VecDeque, fs::File, io, os::unix::fs::{FileExt, OpenOptionsExt}, path::Path};

pub struct Model { pub path: Vec<u8>, pub record: u64, pub metadata: Metadata, file: File, spans: Vec<(u64,u64)> }
impl Model {
    pub fn new(rows: &VecDeque<Row>, spool: &File, path: &Path) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::Unsupported, "recorded source is not a stable file model");
        let Some(Row { request: Request::Open(name), record, .. }) = rows.front() else { return Err(invalid()) };
        let metadata = rows.iter().find_map(|r| match &r.output { Stored::Metadata(m) => Some(m.clone()), _ => None }).ok_or_else(invalid)?;
        let file = File::options().read(true).write(true).create_new(true).mode(0o600).open(path)?;
        let mut model = Self { path: name.clone(), record: *record, metadata, file, spans: Vec::new() };
        for row in rows {
            match &row.output {
                Stored::Error(_) => return Err(invalid()),
                Stored::Metadata(m) if m != &model.metadata => return Err(invalid()),
                Stored::Bytes(at, count) => {
                    let Request::Read(offset,_) = row.request else { return Err(invalid()) };
                    let end = offset.checked_add(*count as u64).ok_or_else(invalid)?;
                    if end > model.metadata.size { return Err(invalid()) }
                    let mut bytes = vec![0; *count]; spool.read_exact_at(&mut bytes, *at)?;
                    for &(start,stop) in &model.spans {
                        let (start,stop) = (start.max(offset),stop.min(end));
                        if start >= stop { continue }
                        let mut previous = vec![0; (stop-start) as usize]; model.file.read_exact_at(&mut previous,start)?;
                        if previous != bytes[(start-offset) as usize..(stop-offset) as usize] { return Err(invalid()) }
                    }
                    if *count > 0 {
                        model.file.write_all_at(&bytes, offset)?;
                        model.spans.push((offset,end)); model.spans.sort_unstable();
                        let mut spans: Vec<(u64,u64)> = Vec::new();
                        for (start,stop) in std::mem::take(&mut model.spans) {
                            if let Some(last) = spans.last_mut().filter(|last| last.1 >= start) { last.1 = last.1.max(stop); }
                            else { spans.push((start,stop)); }
                        }
                        model.spans = spans;
                    }
                }
                _ => {}
            }
        }
        Ok(model)
    }
    pub fn read(&self, offset: u64, count: usize) -> io::Result<Vec<u8>> {
        let count = self.metadata.size.saturating_sub(offset).min(count as u64);
        if count > 0 && !self.spans.iter().any(|&(start,stop)| start <= offset && stop.saturating_sub(offset) >= count) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("file I/O record {}: replay requested unobserved file bytes",self.record)))
        }
        let mut bytes = vec![0; count as usize]; self.file.read_exact_at(&mut bytes, offset)?; Ok(bytes)
    }
}
