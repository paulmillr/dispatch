//! Harness-only carriage: recorded envelopes cross real framing/crypto before the taped reactor sees them.
//! The recording still supplies reactor clocks and budgets. This proves Link carriage, not SSH login,
//! mosh PTY operation, network impairment or a changed reactor peer.
use helper::{surface::{Class, Link, Pipe}, udp::{Lanes, key::Key, conn, way::Way}};
use messages::api::Envelope;
use std::{fs::File, io, os::{fd::OwnedFd, unix::net::UnixStream}};
use ssp::transport::Role;

#[derive(Clone, Copy, Debug)]
pub enum Carrier { Ssh, Udp, Mosh }
impl Carrier {
    pub fn parse(value: &str) -> io::Result<Self> {
        match value { "ssh" => Ok(Self::Ssh), "udp" => Ok(Self::Udp), "mosh" => Ok(Self::Mosh),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput,"carrier must be ssh, udp or mosh")) }
    }
    pub fn name(self) -> &'static str { match self { Self::Ssh => "ssh", Self::Udp => "udp", Self::Mosh => "mosh" } }
}

struct Datagram { lanes: Lanes, arrived: Vec<Envelope> }
impl Link for Datagram {
    fn rto(&self) -> Option<u64> { self.lanes.rto() }
    fn budget(&self, now: u64, class: Class) -> usize { self.lanes.budget(now,class) }
    fn descriptors(&self) -> Vec<(helper::io::Descriptor,bool,bool)> { Vec::new() }
    fn deadline(&self, now: u64) -> Option<u64> { self.lanes.deadline(now) }
    fn receive(&mut self, _: u64, _: &[(bool,bool)]) -> io::Result<Option<Vec<Envelope>>> { Ok(Some(std::mem::take(&mut self.arrived))) }
    fn send(&mut self, _: u64, items: Vec<Envelope>) -> io::Result<()> { for item in items { self.lanes.push(item) } Ok(()) }
}

enum Pair { Pipe([Pipe;2]), Udp([Datagram;2]) }
pub struct Harness { pair: Pair, now: u64 }
impl Harness {
    pub fn new(carrier: Carrier) -> io::Result<Self> {
        let pair = match carrier {
            Carrier::Ssh | Carrier::Mosh => {
                // The same Pipe used on SSH stdio; an isolated nonblocking stream, no SSH/network bootstrap.
                let (a,b)=UnixStream::pair()?;
                let pipe=|stream:UnixStream| -> io::Result<Pipe> {
                    stream.set_nonblocking(true)?;
                    Pipe::new(File::from(OwnedFd::from(stream.try_clone()?)),File::from(OwnedFd::from(stream)),None,true)
                };
                Pair::Pipe([pipe(a)?,pipe(b)?])
            }
            Carrier::Udp => {
                let key=Key([0x51;16]);
                let client=Way::udp(key,Role::Client,conn::VIEWER,Some(1)).map_err(|_|io::Error::other("UDP replay crypto unavailable"))?;
                let server=Way::udp(key,Role::Server,conn::CONFIG,None).map_err(|_|io::Error::other("UDP replay crypto unavailable"))?;
                Pair::Udp([Datagram{lanes:Lanes::new(client,true),arrived:Vec::new()},Datagram{lanes:Lanes::new(server,false),arrived:Vec::new()}])
            }
        };
        Ok(Self{pair,now:0})
    }
    /// Carry one envelope at a time: no cross-stream order is invented, and no next recorded pass is admitted.
    /// Transport's drain clock is separate from the unchanged recorded reactor clock.
    pub fn carry(&mut self, from: usize, items: Vec<Envelope>) -> io::Result<Vec<Envelope>> {
        if from == 1 && matches!(self.pair, Pair::Udp(_)) { return Ok(items) }
        let mut all=Vec::with_capacity(items.len());
        for item in items {
            // One millisecond of carriage per envelope; never changes the recorded reactor clock.
            self.now += 1;
            match &mut self.pair { Pair::Pipe(p)=>p[from].send(self.now,vec![item.clone()])?, Pair::Udp(p)=>p[from].send(self.now,vec![item.clone()])? }
            let mut delivered=None;
            for _ in 0..60_000 {
                let mut got=[Vec::new(),Vec::new()];
                match &mut self.pair {
                    Pair::Pipe(p) => for side in 0..2 {
                        let fds=p[side].descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<io::Result<Vec<_>>>()?;
                        got[side]=p[side].receive(self.now,&helper::io::wait_on(&fds,Some(0)))?.ok_or_else(||io::Error::other("harness stdio ended before the recorded envelope"))?;
                    },
                    Pair::Udp(p) => {
                        for side in 0..2 { for packet in p[side].lanes.datagrams(self.now)? {
                            let (items,_)=p[1-side].lanes.open(self.now,&packet)?;
                            p[1-side].arrived.extend(items);
                        }}
                        for side in 0..2 { got[side]=p[side].receive(self.now,&[])?.unwrap(); }
                    }
                }
                if !got[from].is_empty() { return Err(io::Error::other("carrier produced unsolicited reverse envelopes")) }
                if !got[1-from].is_empty() { delivered=Some(std::mem::take(&mut got[1-from])); break }
                self.now+=1;
            }
            let got=delivered.ok_or_else(||io::Error::new(io::ErrorKind::TimedOut,"carrier failed to deliver a recorded envelope in 60000 harness ticks"))?;
            if got != [item] { return Err(io::Error::other("carrier altered a recorded envelope")) }
            all.extend(got);
        }
        Ok(all)
    }
}
