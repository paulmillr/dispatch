//! Private runner/worker control. Payloads retain the surface's generated framing.
use messages::{api::Envelope, wire};
use std::io::{self, Read, Write};

pub struct Message {
    pub time: u64,
    pub stop: bool,
    pub room: [usize; 5],
    pub rto: Option<u64>,
    pub low: bool,
    pub items: Vec<Envelope>,
}

impl Message {
    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut header = [0; 62];
        input.read_exact(&mut header)?;
        let time = u64::from_le_bytes(header[..8].try_into().unwrap());
        let stop = match header[8] { 0 => false, 1 => true, _ => return Err(io::Error::other("invalid worker stop flag")) };
        let room = std::array::from_fn(|i| u64::from_le_bytes(header[9 + i * 8..17 + i * 8].try_into().unwrap()).try_into().expect("worker and runner share an address width"));
        let size = u32::from_le_bytes(header[49..53].try_into().unwrap()) as usize;
        let rto = u64::from_le_bytes(header[53..61].try_into().unwrap());
        let rto = (rto != u64::MAX).then_some(rto);
        let low = match header[61] { 0 => false, 1 => true, _ => return Err(io::Error::other("invalid worker period flag")) };
        if size > captures::LIMIT { return Err(io::Error::other("worker payload exceeds capture bound")) }
        let mut bytes = vec![0; size];
        input.read_exact(&mut bytes)?;
        // A case's recorded input (case.rs: its peer's limit), bounded by the capture's here.
        let items = helper::surface::bounded(&mut bytes, captures::LIMIT as u64)?;
        if !bytes.is_empty() { return Err(io::Error::other("partial worker envelope")) }
        Ok(Self { time, stop, room, rto, low, items })
    }

    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let mut bytes = Vec::new();
        for item in &self.items { wire::sized(&mut bytes, |out| item.write(out)); }
        let size = u32::try_from(bytes.len()).map_err(|_| io::Error::other("worker payload overflow"))?;
        output.write_all(&self.time.to_le_bytes())?;
        output.write_all(&[self.stop.into()])?;
        for room in self.room { output.write_all(&(room as u64).to_le_bytes())?; }
        output.write_all(&size.to_le_bytes())?;
        output.write_all(&self.rto.unwrap_or(u64::MAX).to_le_bytes())?;
        output.write_all(&[self.low.into()])?;
        output.write_all(&bytes)?;
        output.flush()
    }
}
