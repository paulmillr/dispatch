//! UDP connections by authenticated client epoch. A server accepts a newer incarnation only after it authenticates.
use crate::udp::conn::{self, Candidate, Conn, Item, Opened};
use crate::udp::key::Key;
use crate::udp::wire;
use ssp::aes::Aes128;
use ssp::ocb::Ocb;
use ssp::transport::Role;

pub type Aead = Ocb<Aes128>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop { Conn(conn::Drop), Epoch }

pub struct Way {
    key: Key,
    role: Role,
    config: conn::Config,
    conn: Option<Conn<Aead>>,
    maximum: Option<usize>,
    /// Highest epoch authorized by local SSH discovery (None when discovery is not attached).
    authorized: Option<u64>,
}

pub struct Arrived { pub opened: Opened, pub restart: bool, pub authorized_restart: bool }

impl Way {
    /// A viewer knows its epoch; a host learns it from the first datagram that authenticates.
    pub fn udp(key: Key, role: Role, config: conn::Config, epoch: Option<u64>) -> Result<Way, ssp::aes::Unsupported> {
        let conn = epoch.map(|e| {
            let mut conn = Conn::new(key.aead(e)?, role, e, config);
            conn.padding(key.padding(e, role)?);
            Ok::<_, ssp::aes::Unsupported>(conn)
        }).transpose()?;
        Ok(Self { key, role, config, conn, maximum: None, authorized: None })
    }

    /// Record an epoch explicitly issued by SSH-authenticated local discovery (`udp.open`).
    pub fn authorize(&mut self, epoch: u64) {
        self.authorized = Some(self.authorized.map_or(epoch, |current| current.max(epoch)));
    }

    pub fn open(&mut self, now: u64, data: &[u8]) -> Result<Arrived, Drop> {
        let (epoch, rest) = wire::epoch(data).ok_or(Drop::Epoch)?;
        if let Some(c) = self.conn.as_mut().filter(|c| c.epoch() == epoch) {
            return c.open(now, rest).map(|opened| Arrived { opened, restart: false, authorized_restart: false }).map_err(Drop::Conn);
        }
        if self.role == Role::Client
            || self.conn.as_ref().is_some_and(|c| epoch < c.epoch())
            || self.authorized.is_some_and(|max| epoch > max)
        {
            return Err(Drop::Epoch);
        }
        // Reject datagrams too short to hold sequence + tag + timestamps (8 + 16 + 4 = 28 bytes) or oversized before deriving keys.
        if rest.len() < 28 || rest.len() > 65_507 { return Err(Drop::Conn(conn::Drop::Datagram(ssp::transport::Drop::Size))) }
        let mut fresh = Conn::new(self.key.aead(epoch).map_err(|_| Drop::Epoch)?, self.role, epoch, self.config);
        if let Some(maximum) = self.maximum { fresh.discover(maximum) }
        let opened = fresh.open(now, rest).map_err(Drop::Conn)?;
        fresh.padding(self.key.padding(epoch, self.role).map_err(|_| Drop::Epoch)?);
        let restart = self.conn.replace(fresh).is_some();
        let authorized_restart = restart && self.authorized.is_some();
        Ok(Arrived { opened, restart, authorized_restart })
    }

    pub fn send(&mut self, now: u64, candidates: &[Candidate]) -> Option<(Vec<u8>, usize)> { self.conn.as_mut()?.send(now, candidates) }
    pub fn copies(&mut self, now: u64) -> Vec<Vec<u8>> { self.conn.as_mut().map_or_else(Vec::new, |c| c.copies(now)) }
    pub fn expire(&mut self, now: u64) -> Vec<Item> { self.conn.as_mut().map_or_else(Vec::new, |c| c.expire(now)) }
    pub fn deadline(&self) -> Option<u64> { self.conn.as_ref()?.deadline() }
    pub fn when(&self, class: u8) -> Option<u64> { self.conn.as_ref()?.when(class) }
    pub fn conn(&self) -> Option<&Conn<Aead>> { self.conn.as_ref() }
    pub fn end(&mut self) { self.maximum = None; if let Some(conn) = &mut self.conn { conn.end() } }
    pub fn heard(&self) -> Option<u64> { self.conn.as_ref()?.heard() }
    pub fn budget(&self) -> usize { self.conn.as_ref().map_or(self.config.budget, |c| c.budget()) }

    pub fn discover(&mut self, size: usize) {
        self.maximum = Some(size);
        if let Some(conn) = &mut self.conn { conn.discover(size) }
    }
    pub fn reset(&mut self, now: u64) { if let Some(c) = &mut self.conn { c.reset(now) } }
    pub fn background(&mut self, factor: u64) { if let Some(c) = &mut self.conn { c.background(factor) } }
}
