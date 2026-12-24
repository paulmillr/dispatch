//! A link to the other side: UDP datagrams, or a byte stream (ssh's
//! channel, standard input and output, a unix socket) the way frames itself. Written without blocking: a stream keeps
//! what it could not write yet.
//!
//! The one place the helper's links meet the system, so the one place they are recorded (spec "captures": "we capture
//! raw system io, we capture raw datagrams"): on a reactor's tape (tape.rs) each read keeps what came (every datagram
//! with its source), each write what was given and what the system took of it; a replay runs the same protocol code on
//! what was kept, never touching the system, and a write that differs from the recorded one by a byte is a divergence.

use crate::io::{self,Resource,Descriptor};
use crate::tape::Tape;
use std::fs::File;
use std::io::Read;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::{AsRawFd, RawFd};

pub struct Link {
    io: Io,
    configured:bool,
    inputs:io::Inputs,
    fixture: Option<interop::resolve::Fixture>,
    /// The peer: the address authentic datagrams last came from that were new (a host learns it, a viewer knows it).
    peer: Option<SocketAddr>,
    /// A viewer's peer is the host where its ssh reached it, for good (api udp_server: "never to an address the host
    /// names"): the host holds the session's key, so the source of what it sends is its word, not the link's. Only a
    /// server follows (its viewer roams: spec "ability to change ip easily on client").
    known: bool,
    traffic: Traffic,
    /// Its tape and section, when recorded or replayed.
    tape: Option<(Tape, String)>,
}

enum Io {
    Udp(Resource<UdpSocket>),
    Stream { input: Resource<File>, output: Resource<File>, pending: Vec<u8> },

}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    pub sent: u64,
    pub sent_bytes: u64,
    pub received: u64,
    pub received_bytes: u64,
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn udp_disables_ip_fragmentation() {
    unsafe extern "C" { fn getsockopt(fd: i32, level: i32, name: i32, value: *mut i32, length: *mut u32) -> i32; }
    for (address, level, name) in [("127.0.0.1:0", 0, 10), ("[::1]:0", 41, 23)] {
        let mut link = Link::udp(UdpSocket::bind(address).unwrap(), None).unwrap();
        link.configure().unwrap();
        let Io::Udp(socket) = link.io else { unreachable!() };
        let (mut value, mut length) = (0, 4);
        // SAFETY: getsockopt writes one integer to its supplied buffer.
        let result = unsafe { getsockopt(socket.descriptor.as_ref().unwrap().host().unwrap(), level, name, &mut value, &mut length) };
        assert_eq!((result, value, length), (0, 2, 4));
    }
}

#[cfg(test)]
#[test]
fn traffic_counts_successful_sends_and_all_received_bytes() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let peer = socket.local_addr().unwrap();
    let mut receiver = Link::udp(socket, None).unwrap();
    let mut sender = Link::udp(UdpSocket::bind("127.0.0.1:0").unwrap(), Some(peer)).unwrap();
    sender.send(vec![b"abc".to_vec()]).unwrap();
    // Loopback delivers a datagram a moment after its send on Darwin, not during it as Linux does.
    let fds = receiver.descriptors().into_iter().map(|(fd, read, write)| (fd.host().unwrap(), read, write)).collect::<Vec<_>>();
    assert!(crate::io::wait_on(&fds, Some(5000))[0].0, "the datagram arrives");
    let mut bytes = [0; 16];
    receiver.receive(&mut bytes, &mut |_, _| true).unwrap();
    assert_eq!((sender.traffic(), receiver.traffic()), (Some(Traffic { sent: 1, sent_bytes: 3, ..Default::default() }), Some(Traffic { received: 1, received_bytes: 3, ..Default::default() })));
}

#[cfg(test)]
#[test]
fn a_stream_whose_peer_left_ends_as_a_closed_one() {
    // Alone in a process of its own: a child another test forks meanwhile holds `theirs` until it execs, so the drop
    // below would not be the close that ends it.
    if isolation::isolated() { return; }
    // A unix socket's peer that closed with this side's bytes unread resets it: reads fail ECONNRESET and writes EPIPE
    // instead of the end a close gives. The peer is gone either way: the stream ends, with nothing more to write.
    let got = [false, true].map(|unread| {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let output = File::from(std::os::fd::OwnedFd::from(ours.try_clone().unwrap()));
        let mut link = Link::stream(File::from(std::os::fd::OwnedFd::from(ours)), output).unwrap();
        if unread { link.send(vec![b"unread".to_vec()]).unwrap(); }
        drop(theirs);
        let mut bytes = [0; 16];
        (link.send(vec![b"more".to_vec()]).map_err(|e| e.kind()), link.receive(&mut bytes, &mut |_, _| true).map_err(|e| e.kind()))
    });
    assert_eq!(got, [(Ok(()), Ok(None)); 2]);
}

/// A recorded stream (ssh's channel, a launcher's socket) replays from its tape alone: it reads what the recording
/// read, its end where it ended, its writes taken as the recording's were, and a write that is not the recorded one is
/// a divergence naming the record.
#[cfg(all(test, feature = "capture"))]
#[test]
fn a_replayed_stream_reads_what_its_recording_read() {
    let tape = Tape::record();
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let output = File::from(std::os::fd::OwnedFd::from(ours.try_clone().unwrap()));
    let mut link = Link::stream(File::from(std::os::fd::OwnedFd::from(ours)), output).unwrap();
    link.taped(&tape,"channel",&io::Inputs::new(tape.clone())).unwrap();
    let mut theirs = Some(theirs);
    std::io::Write::write_all(theirs.as_mut().unwrap(), b"hello").unwrap();
    // It says something, reads what came, the other end leaves, it reads its end.
    let session = |link: &mut Link, said: &[u8], leave: &mut dyn FnMut()| -> std::io::Result<Vec<Option<Vec<u8>>>> {
        let mut buf = [0; 64];
        let mut read = |link: &mut Link| -> std::io::Result<Option<Vec<u8>>> {
            let mut got = Vec::new();
            Ok(link.receive(&mut buf, &mut |bytes, _| { got.extend_from_slice(bytes); true })?.map(|_| got))
        };
        link.send(vec![said.to_vec()])?;
        let first = read(link)?;
        leave();
        Ok(vec![first, read(link)?])
    };
    let recorded = session(&mut link, b"asked", &mut || drop(theirs.take())).unwrap();
    link.close().unwrap();
    let rows: Vec<_> = tape.take().into_iter().map(|row| (0, row)).collect();
    let replayed = |said: &[u8]| {
        let tape = Tape::replay(rows.clone());
        let mut link=Link::replayed(&tape,"channel",false,None,&io::Inputs::new(tape.clone())).unwrap();
        session(&mut link,said,&mut||()).and_then(|got|{link.close()?;tape.finish().map(|()|got)}).map_err(|e| e.to_string())
    };
    assert_eq!(recorded, vec![Some(b"hello".to_vec()), None]);
    // The divergence names the recorded send (after the link's resources' rows).
    let first = rows.iter().position(|(_, row)| row.section == "channel" && row.op == "send").unwrap();
    assert_eq!((replayed(b"asked"), replayed(b"other")), (Ok(recorded), Err(format!("invalid file capture: record {first} on channel: expected send, got send; arguments match: false"))));
}

impl Link {
    pub fn udp(socket:UdpSocket,peer:Option<SocketAddr>)->std::io::Result<Link>{
        Self::udp_on(Tape::default(),String::new(),Vec::new(),peer,||Ok(socket))
    }
    pub(crate) fn udp_on(tape:Tape,section:String,args:Vec<u8>,peer:Option<SocketAddr>,create:impl FnOnce()->std::io::Result<UdpSocket>)->std::io::Result<Link>{
        Ok(Link{io:Io::Udp(Resource::create(tape.clone(),format!("{section}/socket"),args,create)?),fixture:None,configured:false,inputs:io::Inputs::new(Tape::default()),peer,known:peer.is_some(),traffic:Traffic::default(),tape:None})
    }

    fn configure(&mut self)->std::io::Result<()>{
        if self.configured{return Ok(())}
        use crate::value;
        let address=self.datagrams().then(||self.address()).transpose()?;
        match &mut self.io{
            Io::Stream{output,..}=>output.effect("nonblocking",value::boolean(true),|output|{io::nonblocking(output.as_raw_fd())?;Ok(Vec::new())},io::unit)?,
            Io::Udp(socket)=>{
                let address=address.expect("a UDP resource has its observed address");
                let platform=self.inputs.input("platform",||Ok(Some(std::env::consts::OS.into())))?.ok_or(std::io::ErrorKind::InvalidData)?;
                let(level,name,number)=match(platform.to_str(),address.is_ipv6()){
                    (Some("linux"),true)=>(41,23,2),(Some("linux"),false)=>(0,10,2),
                    (Some(p),true) if io::darwin(p)=>(41,62,1),(Some(p),false) if io::darwin(p)=>(0,28,1),
                    _=>return Err(std::io::ErrorKind::Unsupported.into())
                };
                socket.effect("option",value::list(vec![value::signed(level),value::signed(name),value::signed(number)]),|socket|{
                    unsafe extern "C"{fn setsockopt(fd:i32,level:i32,name:i32,value:*const std::ffi::c_void,length:u32)->i32;}
                    let number=number as i32;
                    // SAFETY: the platform option consumes the integer passed by reference.
                    if unsafe{setsockopt(socket.as_raw_fd(),level as i32,name as i32,(&number as *const i32).cast(),4)}!=0{return Err(std::io::Error::last_os_error())}Ok(Vec::new())
                },io::unit)?;
                let fixture=&mut self.fixture;
                socket.effect("nonblocking",value::boolean(true),|socket|{socket.set_nonblocking(true)?;*fixture=interop::resolve::Fixture::read()?;Ok(Vec::new())},io::unit)?;
                self.peer=self.peer.map(|peer|self.fixture.as_ref().map_or(peer,|f|f.public(peer)));
            }
        }
        self.configured=true;Ok(())
    }

    pub(crate) fn address(&mut self)->std::io::Result<SocketAddr>{
        let Io::Udp(socket)=&mut self.io else{return Err(std::io::ErrorKind::InvalidInput.into())};
        socket.effect("address",crate::value::null(),|socket|Ok(crate::value::text(&socket.local_addr()?.to_string()).encoded()),|bytes|{
            let owned=crate::value::read(bytes)?;crate::value::view(&owned).string().ok_or(std::io::ErrorKind::InvalidData)?.parse::<SocketAddr>().map_err(|_|std::io::ErrorKind::InvalidData.into())
        })
    }

    pub fn peer(&self) -> Option<SocketAddr> { self.peer }
    pub fn traffic(&self) -> Option<Traffic> { self.datagrams().then_some(self.traffic) }
    fn datagrams(&self) -> bool { matches!(self.io, Io::Udp(_)) }

    /// Bytes waiting to be written, as a slow stream leaves them (tests).
    #[cfg(test)]
    pub(crate) fn hold(&mut self, bytes: &[u8]) { if let Io::Stream { pending, .. } = &mut self.io { pending.extend_from_slice(bytes) } }

    pub fn stream(input: File, output: File) -> std::io::Result<Link> {
        Ok(Link { fixture:None,configured:false,inputs:io::Inputs::new(Tape::default()), io: Io::Stream { input: Resource::open(Tape::default(),String::new(),Some(input))?, output:Resource::open(Tape::default(),String::new(),Some(output))?, pending: Vec::new() }, peer: None, known: false, traffic: Traffic::default(), tape: None })
    }

    /// Its reads and writes kept on `tape` as `section` (a recording reactor's link).
    pub fn taped(&mut self, tape: &Tape, section: &str,inputs:&io::Inputs) -> std::io::Result<()> {
        if self.configured&&self.tape.is_none()&&tape.recording(){return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,"a link recording must begin before its first effect"))}
        self.inputs=inputs.clone();
        match &mut self.io{
            Io::Udp(socket)=>socket.taped(tape,format!("{section}/socket"))?,
            Io::Stream{input,output,..}=>{input.taped(tape,format!("{section}/input"))?;output.taped(tape,format!("{section}/output"))?;}
        }
        if tape.recording() || tape.replaying() { self.tape=Some((tape.clone(),section.into())); }
        self.configure()
    }

    #[cfg(feature="capture")]
    pub fn replayed(tape:&Tape,section:&str,udp:bool,peer:Option<SocketAddr>,inputs:&io::Inputs)->std::io::Result<Link>{
        let io=if udp{Io::Udp(Resource::open(tape.clone(),format!("{section}/socket"),None)?)}else{
            Io::Stream{input:Resource::open(tape.clone(),format!("{section}/input"),None)?,output:Resource::open(tape.clone(),format!("{section}/output"),None)?,pending:Vec::new()}
        };
        let mut link=Link{fixture:None,configured:false,inputs:inputs.clone(),io,peer,known:peer.is_some(),traffic:Traffic::default(),tape:Some((tape.clone(),section.into()))};link.configure()?;Ok(link)
    }

    /// Ownership is transferred intact; recorded streams carry the same logical resources.
    pub(crate) fn into_stream(self)->Option<(Resource<File>,Resource<File>,Vec<u8>)>{
        match self.io{Io::Stream{input,output,pending}=>Some((input,output,pending)),_=>None}
    }

    pub fn descriptors(&self)->Vec<(Descriptor,bool,bool)>{
        match &self.io{
            Io::Udp(socket)=>socket.descriptor.iter().cloned().map(|fd|(fd,true,false)).collect(),
            Io::Stream{input,output,pending}=>input.descriptor.iter().cloned().map(|fd|(fd,true,false))
                .chain(output.descriptor.iter().cloned().map(|fd|(fd,false,!pending.is_empty()))).collect(),
        }
    }

    pub fn close(&mut self)->std::io::Result<()>{
        match &mut self.io{
            Io::Udp(socket)=>socket.close(||{}),
            Io::Stream{input,output,..}=>{let first=output.close(||{});let last=input.close(||{});first.and(last)}
        }
    }

    /// Something waits to be written (a stream that is slow: newer states should replace what would go next).
    pub fn busy(&self) -> bool {
        matches!(self.io, Io::Stream { ref pending, .. } if !pending.is_empty())
    }

    /// Ready descriptors (as `fds` lists them) within `timeout` ms: the system's, or a replay's recorded answer.
    pub fn wait(&mut self, timeout: Option<u64>) -> std::io::Result<Vec<(bool, bool)>> {
        self.configure()?;
        let descriptors=self.descriptors();
        let live=||{
            let fds=descriptors.iter().map(|(fd,read,write)|Ok((fd.host()?,*read,*write))).collect::<std::io::Result<Vec<_>>>()?;
            Ok(crate::io::wait_on(&fds,timeout))
        };
        #[cfg(feature="capture")]
        if let Some((tape,section))=&self.tape{
            use crate::value;
            return tape.fact(section,"wait",timeout.map_or_else(value::null,value::unsigned).encoded(),
                ||taped::value(&value::list(live()?.into_iter().map(|(r,w)|value::list(vec![value::boolean(r),value::boolean(w)])).collect())),|bytes|{let ready=taped::ready(bytes)?;if ready.len()!=descriptors.len(){return Err(taped::invalid())}Ok(ready)});
        }
        live()
    }

    /// Milliseconds since `start` on this link's clock: the system's, or a replay's recorded one.
    pub fn elapsed(&mut self, start: std::time::Instant) -> std::io::Result<u64> {
        #[cfg(feature = "capture")]
        if let Some((tape, section)) = &self.tape {
            use crate::value;
            return tape.fact(section, "clock", taped::value(&value::null())?, || taped::value(&value::unsigned(crate::io::ms(start))),|bytes|{let recorded=taped::read(bytes)?;value::view(&recorded).unsigned().ok_or_else(taped::invalid)});
        }
        Ok(crate::io::ms(start))
    }

    /// What came, each piece to `take` with where it came from (a datagram's source; none on a stream). True from
    /// `take`: it was authentic and new, so that source becomes the peer (the other side roamed), a server's only
    /// (`known`). None once a stream ended.
    pub fn receive(&mut self, buf: &mut [u8], take: &mut dyn FnMut(&[u8], Option<SocketAddr>) -> bool) -> std::io::Result<Option<usize>> {
        self.configure()?;
        let pieces = self.read(buf)?;
        let Some(pieces) = pieces else { return Ok(None) };
        let mut taken = 0;
        for (bytes, from) in pieces {
            if self.datagrams() {
                self.traffic.received += 1;
                self.traffic.received_bytes += bytes.len() as u64;
            }
            if take(&bytes, from) {
                taken += 1;
                if from.is_some() && !self.known { self.peer = from; }
            }
        }
        Ok(Some(taken))
    }

    /// What the system had: every datagram waiting, with its source; or a stream's next bytes (None: it ended).
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<Option<Vec<(Vec<u8>, Option<SocketAddr>)>>> {
        #[cfg(feature = "capture")]
        if let Some((tape, section)) = &self.tape {
            let live = &mut self.io;
            return tape.fact(section, "receive", taped::value(&crate::value::null())?, || taped::pieces(&live_read(live, self.fixture.as_ref(), buf)?),taped::read_pieces);
        }
        live_read(&mut self.io, self.fixture.as_ref(), buf)
    }

    /// Sends what the protocol made (a datagram each, or bytes of the stream). Errors on UDP pass: a network that is
    /// changing (roaming) refuses sends for a moment.
    pub fn send(&mut self, packets: Vec<Vec<u8>>) -> std::io::Result<()> {
        self.configure()?;
        let packets = if self.datagrams() { if self.peer.is_some() { packets } else { Vec::new() } } else { vec![packets.concat()] };
        if packets.is_empty() { return Ok(()) }
        let sent = self.write("send", &packets)?;
        if self.datagrams() {
            for (packet, _) in packets.iter().zip(sent).filter(|(_, sent)| *sent) {
                self.traffic.sent += 1;
                self.traffic.sent_bytes += packet.len() as u64;
            }
        }
        Ok(())
    }

    /// Writes what waits (a stream's).
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.configure()?;
        if self.datagrams() { return Ok(()) }
        self.write("flush", &[]).map(drop)
    }

    /// `packets` to the system (`op`: send, or a flush of what waits): which datagrams it took, or (a stream) none,
    /// what it did not take waiting for the next.
    #[cfg_attr(not(feature = "capture"), allow(unused_variables))]
    fn write(&mut self, op: &str, packets: &[Vec<u8>]) -> std::io::Result<Vec<bool>> {
        let peer = self.peer;
        #[cfg(feature = "capture")]
        if let Some((tape, section)) = &self.tape {
            if let Io::Stream{pending,..}=&mut self.io{packets.iter().for_each(|packet|pending.extend(packet));}
            let count=if self.datagrams(){packets.len()}else{0};
            let size=pending(&self.io);
            let live = &mut self.io;
            let args = taped::packets(peer, packets)?;
            let (sent,left)=tape.fact(section,op,args,||taped::written(&live_write(live,self.fixture.as_ref(),peer,packets)?,pending(live)),|bytes|{let (sent,left)=taped::read_written(bytes)?;if sent.len()!=count||left>size{return Err(taped::invalid())}Ok((sent,left))})?;
            if tape.replaying()&&let Io::Stream{pending,..}=&mut self.io{pending.drain(..pending.len()-left);}
            return Ok(sent);
        }
        if let Io::Stream{pending,..}=&mut self.io{packets.iter().for_each(|packet|pending.extend(packet));}
        live_write(&mut self.io, self.fixture.as_ref(), peer, packets)
    }
}

/// What a stream has not written yet (a replay's as recorded).
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
fn pending(io: &Io) -> usize {
    match io { Io::Stream { pending, .. } => pending.len(), Io::Udp(_) => 0 }
}

fn live_read(io: &mut Io, fixture: Option<&interop::resolve::Fixture>, buf: &mut [u8]) -> std::io::Result<Option<Vec<(Vec<u8>, Option<SocketAddr>)>>> {
    match io {
        Io::Udp(socket) => {
            let mut pieces = Vec::new();
            for _ in 0..1024 {
                let Ok((n, from)) = socket.physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.recv_from(buf) else { break };
                pieces.push((buf[..n].to_vec(), Some(fixture.map_or(from,|f|f.public(from)))));
            }
            Ok(Some(pieces))
        }
        Io::Stream { input, .. } => {
            // A peer that left (a socket's, with this side's bytes unread, resets) ends it as a close does.
            let n = match input.physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?.read(buf) { Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => 0, n => n? };
            Ok((n > 0).then(|| vec![(buf[..n].to_vec(), None)]))
        }
    }
}

/// UDP sends whole datagrams to the peer (a failed one passes: a network that is changing refuses sends for a moment);
/// a stream takes what it can of one buffer.
fn live_write(io: &mut Io, fixture: Option<&interop::resolve::Fixture>, peer: Option<SocketAddr>, packets: &[Vec<u8>]) -> std::io::Result<Vec<bool>> {
    match io {
        Io::Udp(socket) => {let socket=socket.physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?;Ok(packets.iter().map(|packet| socket.send_to(packet, {let peer=peer.expect("UDP sends to a known peer");fixture.map_or(peer,|f|f.physical(peer))})
            .inspect(|&n| assert_eq!(n, packet.len(), "UDP sends a whole datagram")).is_ok()).collect())},
        Io::Stream { output, pending, .. } => {
            written(io::flush(output.physical.as_mut().ok_or(std::io::ErrorKind::NotConnected)?, pending), pending).map(|()| Vec::new())
        }
    }
}

/// A link's rows in the generated SystemValue layout: a read's pieces (each its bytes and datagram source),
/// a write's packets (with their peer), and what the system took.
#[cfg(feature = "capture")]
mod taped {
    use crate::value::{self, View};
    use messages::api::SystemValue;
    use std::{io, net::SocketAddr};
    pub fn invalid() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "a link record does not read") }
    pub fn value(data: &SystemValue) -> io::Result<Vec<u8>> { Ok(data.encoded()) }
    pub fn read(bytes: &[u8]) -> io::Result<SystemValue> { value::read(bytes).map_err(|_| invalid()) }
    fn address(text: Option<&str>) -> io::Result<Option<SocketAddr>> { text.map(|t| t.parse().map_err(|_| invalid())).transpose() }
    pub fn pieces(pieces: &Option<Vec<(Vec<u8>, Option<SocketAddr>)>>) -> io::Result<Vec<u8>> {
        value(&pieces.as_ref().map_or_else(value::null, |pieces| value::list(pieces.iter().map(|(bytes, from)|
            value::list(vec![value::bytes(bytes), from.map_or_else(value::null, |from| value::text(&from.to_string()))])).collect())))
    }
    pub fn read_pieces(bytes: &[u8]) -> io::Result<Option<Vec<(Vec<u8>, Option<SocketAddr>)>>> {
        let owned = read(bytes)?;
        let value = value::view(&owned);
        if value.is_null() { return Ok(None) }
        value.array().ok_or_else(invalid)?.map(|piece| {
            let mut piece = piece.array().ok_or_else(invalid)?;
            let bytes = piece.next().and_then(View::bytes).ok_or_else(invalid)?.to_vec();
            Ok((bytes, address(piece.next().and_then(View::string))?))
        }).collect::<io::Result<_>>().map(Some)
    }
    pub fn packets(peer: Option<SocketAddr>, packets: &[Vec<u8>]) -> io::Result<Vec<u8>> {
        value(&value::list(vec![peer.map_or_else(value::null, |peer| value::text(&peer.to_string())), value::list(packets.iter().map(|p| value::bytes(p)).collect())]))
    }
    pub fn written(sent: &[bool], pending: usize) -> io::Result<Vec<u8>> {
        value(&value::list(vec![value::list(sent.iter().map(|&s| value::boolean(s)).collect()), value::unsigned(pending as u64)]))
    }
    pub fn read_written(bytes: &[u8]) -> io::Result<(Vec<bool>, usize)> {
        let owned = read(bytes)?;
        let value = value::view(&owned);
        let mut fields = value.array().ok_or_else(invalid)?;
        let sent = fields.next().and_then(View::array).ok_or_else(invalid)?.map(|s| s.boolean().ok_or_else(invalid)).collect::<io::Result<_>>()?;
        let pending = fields.next().and_then(View::unsigned).and_then(|p| usize::try_from(p).ok()).ok_or_else(invalid)?;
        Ok((sent, pending))
    }
    pub fn ready(bytes: &[u8]) -> io::Result<Vec<(bool, bool)>> {
        let owned = read(bytes)?;
        value::view(&owned).array().ok_or_else(invalid)?.map(|pair| {
            let mut pair = pair.array().ok_or_else(invalid)?;
            Ok((pair.next().and_then(View::boolean).ok_or_else(invalid)?, pair.next().and_then(View::boolean).ok_or_else(invalid)?))
        }).collect()
    }
}

/// A stream whose peer left (EPIPE; a socket's that left this side's bytes unread, ECONNRESET) takes nothing more: what
/// waits goes nowhere, and the stream's end comes as its input's (`receive`).
fn written(result: std::io::Result<()>, pending: &mut Vec<u8>) -> std::io::Result<()> {
    match result {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset) => Ok(pending.clear()),
        other => other,
    }
}
