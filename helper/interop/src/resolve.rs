//! One blocking operation on a background thread, with a pollable wake-up. Requests and results carry the caller's
//! generation id; a canceled lookup can finish without blocking a terminal's event loop or its shutdown.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::os::{fd::{AsRawFd, RawFd}, unix::net::UnixStream};
use std::sync::mpsc::{self, Receiver, Sender};

/// Preserve a bootstrap name when a wrapper passes a numeric initial address. Literals need no later lookup.
pub fn name(host: &str, original: Option<&str>) -> Option<String> {
    let host = original.unwrap_or(host);
    let literal = host.parse::<IpAddr>().is_ok()
        || host.rsplit_once('%').is_some_and(|(ip, _)| ip.parse::<Ipv6Addr>().is_ok());
    (!literal).then(|| host.to_string())
}

/// A private, explicitly configured test endpoint namespace. Logical addresses are what the API and tapes use;
/// only actual socket I/O sees physical addresses. Unconfigured addresses retain their real identity.
#[derive(Clone, Debug)]
pub struct Fixture(Vec<(IpAddr,IpAddr)>);

impl Fixture {
    pub fn read() -> io::Result<Option<Self>> {
        use std::{fs,io::Read,os::unix::fs::MetadataExt,path::PathBuf};
        if std::env::var_os("DISPATCH_TESTING").as_deref()!=Some(std::ffi::OsStr::new("1")) { return Ok(None) }
        let Some(root)=std::env::var_os("DISPATCH_TEST_ROOT").map(PathBuf::from) else {return Ok(None)};
        let path=root.join("network");
        let before=match fs::symlink_metadata(&path) {
            Err(error) if error.kind()==io::ErrorKind::NotFound=>return Ok(None),value=>value?,
        };
        let invalid=||io::Error::new(io::ErrorKind::PermissionDenied,"invalid private fixture network configuration");
        unsafe extern "C" {fn geteuid()->u32;}
        // SAFETY: geteuid takes no pointers and has no side effects.
        let uid=unsafe{geteuid()};
        let directory=fs::symlink_metadata(&root)?;
        if !root.is_absolute()||fs::canonicalize(&root)?!=root||!directory.is_dir()||directory.uid()!=uid||directory.mode()&0o022!=0
            ||!before.is_file()||before.uid()!=uid||before.mode()&0o077!=0 {return Err(invalid())}
        let input=fs::File::open(&path)?;
        let opened=input.metadata()?;
        if (opened.dev(),opened.ino())!=(before.dev(),before.ino()) {return Err(invalid())}
        let mut text=String::new();input.take(before.len()).read_to_string(&mut text)?;
        let after=fs::symlink_metadata(&path)?;
        if (after.dev(),after.ino(),after.len(),after.mtime(),after.mtime_nsec())
            !=(before.dev(),before.ino(),before.len(),before.mtime(),before.mtime_nsec()) {return Err(invalid())}
        let mut rows=Vec::new();
        for line in text.lines() {
            let fields=line.split_ascii_whitespace().collect::<Vec<_>>();
            let [public,private]=fields.as_slice() else {return Err(invalid())};
            let public=public.parse::<IpAddr>().map_err(|_|invalid())?;
            let private=private.parse::<IpAddr>().map_err(|_|invalid())?;
            // RFC 5737's documentation namespace, deliberately distinct from any real fixture network.
            if !matches!(public,IpAddr::V4(ip) if ip.octets()[..3]==[192,0,2])||!private.is_ipv4()
                ||rows.iter().any(|&(p,q)|p==public||q==private) {return Err(invalid())}
            rows.push((public,private));
        }
        if rows.is_empty(){return Err(invalid())}
        Ok(Some(Self(rows)))
    }

    pub fn physical(&self,mut address:std::net::SocketAddr)->std::net::SocketAddr {
        if let Some((_,ip))=self.0.iter().find(|(ip,_)|*ip==address.ip()){address.set_ip(*ip)}
        address
    }
    pub fn public(&self,mut address:std::net::SocketAddr)->std::net::SocketAddr {
        if let Some((ip,_))=self.0.iter().find(|(_,ip)|*ip==address.ip()){address.set_ip(*ip)}
        address
    }
}

pub struct Worker<T> {
    requests: Sender<u64>,
    answers: Receiver<(u64, T)>,
    wake: UnixStream,
    pending: bool,
}

impl<T: Send + 'static> Worker<T> {
    pub fn new(mut lookup: impl FnMut() -> T + Send + 'static) -> io::Result<Self> {
        let (wake, mut notify) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let (requests, receive) = mpsc::channel();
        let (send, answers) = mpsc::channel();
        std::thread::Builder::new().name("resolver".into()).spawn(move || {
            for id in receive {
                let result = lookup();
                if send.send((id, result)).is_err() || notify.write_all(&[1]).is_err() { break; }
            }
        })?;
        Ok(Self { requests, answers, wake, pending: false })
    }

    pub fn pending(&self) -> bool { self.pending }

    pub fn request(&mut self, id: u64) -> io::Result<()> {
        assert!(!self.pending, "resolver already has an operation pending");
        self.requests.send(id).map_err(io::Error::other)?;
        self.pending = true;
        Ok(())
    }

    /// Consume one wake byte and the corresponding whole result, or None when no operation has completed.
    pub fn take(&mut self) -> io::Result<Option<(u64, T)>> {
        match self.wake.read(&mut [0]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
            Ok(0) => Err(io::Error::other("resolver worker ended")),
            Ok(_) => {
                let result = self.answers.recv().map_err(io::Error::other)?;
                self.pending = false;
                Ok(Some(result))
            }
        }
    }
}

impl<T> AsRawFd for Worker<T> {
    fn as_raw_fd(&self) -> RawFd { self.wake.as_raw_fd() }
}

#[cfg(test)]
#[path = "resolve.test.rs"]
mod tests;
