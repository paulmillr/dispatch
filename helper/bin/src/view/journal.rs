//! The frontend's I/O streams on one capture clock: the host's envelopes, the terminal's bytes, and what a local hears
//! on the link (view.rs `Door`: connecting, its consent question, then which carrier and why, or why it ended). No
//! timing is inferred from remote process clocks.
use std::{fs::File, io};
#[cfg(feature = "capture")]
use std::io::Write;

#[cfg(feature = "capture")]
const STREAMS: [(&str, captures::Kind); 3] = [("host", captures::Kind::FRAMES), ("terminal", captures::Kind::BYTES), ("link", captures::Kind::FRAMES)];

#[derive(Default)]
pub(crate) struct Journal {
    /// A fresh public viewer identity, reused by its reconnects and captured in udp.open's outbound envelope.
    pub(super) client: Option<String>,
    #[cfg(feature = "capture")]
    writer: Option<(captures::Writer<File>, std::time::Instant)>,
}

impl Journal {
    pub fn open() -> io::Result<Self> {
        #[allow(unused_mut)]
        let mut journal = Self::default();
        #[cfg(feature = "capture")]
        if let Some(pattern) = crate::surface::pattern() {
            journal.writer = captures::record(|| {
                let path = std::path::Path::new(&pattern).with_file_name(format!("frontend-{}.rpl.zst", std::process::id()));
                let start = std::time::Instant::now();
                let mut writer = captures::Writer::new(captures::fresh(&path)?)?;
                for (stream, kind) in STREAMS {
                    writer.push(&captures::Entry { stream: stream.into(), clock: 0, error: None,
                        event: captures::Event::Open(captures::Open { kind, name: stream.as_bytes().to_vec(), pid: Some(std::process::id()) }) })?;
                }
                Ok((writer, start))
            });
        }
        Ok(journal)
    }

    pub fn frames(&mut self, stream: &str, read: bool, envelopes: &[messages::api::Envelope]) -> io::Result<()> {
        #[cfg(feature = "capture")]
        if let Some((mut writer, start)) = self.writer.take() {
            self.writer = captures::record(|| {
                let clock = start.elapsed().as_nanos().try_into().expect("capture clock fits u64");
                for e in envelopes {
                    let mut bytes = Vec::new();
                    messages::wire::sized(&mut bytes, |out| e.write(out));
                    writer.frames(stream, clock, read, &bytes)?;
                }
                Ok((writer, start))
            });
        }
        let _ = (stream, read, envelopes);
        Ok(())
    }

    pub fn bytes(&mut self, read: bool, bytes: &[u8]) -> io::Result<()> {
        #[cfg(feature = "capture")]
        if let Some((mut writer, start)) = self.writer.take() {
            self.writer = captures::record(|| {
                writer.push(&captures::Entry { stream: "terminal".into(),
                    clock: start.elapsed().as_nanos().try_into().expect("capture clock fits u64"), error: None,
                    event: if read { captures::Event::Read(bytes.to_vec(), None) } else { captures::Event::Write(bytes.to_vec(), None) } })?;
                Ok((writer, start))
            });
        }
        let _ = (read, bytes);
        Ok(())
    }

    /// A render queued in memory is not drawn. Keep only the prefix that stdout actually accepted, including short writes.
    pub fn flush(&mut self, output: &mut File, pending: &mut Vec<u8>) -> io::Result<()> {
        #[cfg(feature = "capture")]
        let before = self.writer.as_ref().map(|_| pending.clone());
        let result = crate::io::flush(output, pending);
        #[cfg(feature = "capture")]
        if let Some(before) = before {
            let written = before.len() - pending.len();
            if written != 0 { self.bytes(false, &before[..written])?; }
        }
        result
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        #[cfg(feature = "capture")]
        if let Some((mut writer, start)) = self.writer.take() {
            let _ = captures::record(|| -> io::Result<()> {
                for (stream, _) in STREAMS {
                    writer.push(&captures::Entry { stream: stream.into(), clock: start.elapsed().as_nanos().try_into().expect("capture clock fits u64"), event: captures::Event::Close, error: None })?;
                }
                writer.finish()?.flush()
            });
        }
    }
}

#[cfg(test)]
#[path="journal.test.rs"]
mod tests;

/// The frontend's host boundary, including the relay's own calls, forwarding and recovery. Borrowed so terminal
/// observations share the same journal; switching the remote from SSH to UDP keeps this boundary unchanged.
pub(crate) struct Observed<'a, L> { pub link: &'a mut L, pub journal: &'a mut Journal }
impl<L: crate::surface::Link> crate::surface::Link for Observed<'_, L> {
    fn report(&self)->Option<messages::api::LocalLink> {self.link.report()}
    fn rto(&self)->Option<u64> {self.link.rto()}
    fn timing(&mut self,timing:&crate::timing::Timing) {self.link.timing(timing)}
    fn budget(&self,now:u64,class:crate::surface::Class)->usize {self.link.budget(now,class)}
    fn busy(&self)->std::collections::BTreeSet<crate::surface::Stream> {self.link.busy()}
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{self.link.descriptors()}
    fn deadline(&self,now:u64)->Option<u64> {self.link.deadline(now)}
    fn receive(&mut self,now:u64,ready:&[(bool,bool)])->io::Result<Option<Vec<messages::api::Envelope>>> {
        let got=self.link.receive(now,ready)?;
        if let Some(got)=&got {self.journal.frames("host",true,got)?;}
        Ok(got)
    }
    fn send(&mut self,now:u64,envelopes:Vec<messages::api::Envelope>)->io::Result<()> {
        self.journal.frames("host",false,&envelopes)?;
        self.link.send(now,envelopes)
    }
    fn end(&mut self,now:u64) {self.link.end(now)}
}
