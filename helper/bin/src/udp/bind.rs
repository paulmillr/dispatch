use super::key::Key;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
const PORTS: (u16, u16) = (60001, 60999);
/// A bound socket and a fresh key. It listens where this host's ssh connection arrived (SSH_CONNECTION's local
/// address, as mosh-server binds by default): what a NAT or port forward in front of it reaches, without opening the
/// port on every other interface; every address without one. `DISPATCH_PROTOCOL_UDP_BIND` (mosh's --bind-server)
/// overrides: `ssh` (that arrival address), `any` (every address) or one address. Nothing of this goes to the viewer:
/// it sends to the host its own ssh reached.
pub fn bind() -> std::io::Result<(UdpSocket, Key)> {
    let request=request(std::env::var_os("SSH_CONNECTION").as_deref(),std::env::var_os(crate::host::BIND).as_deref(),std::env::var_os(crate::host::PORT).as_deref())?;
    let socket=select(request,|ip,port|UdpSocket::bind((ip,port)))?;
    Ok((socket,Key::random()?))
}

pub(crate) fn request(arrival:Option<&std::ffi::OsStr>,bind:Option<&std::ffi::OsStr>,port:Option<&std::ffi::OsStr>)->io::Result<(Option<IpAddr>,std::ops::RangeInclusive<u16>)>{
    let arrival=arrival.and_then(|v|v.to_str()).and_then(|c|c.split(' ').nth(2)?.parse::<IpAddr>().ok());
    let ip=match bind.and_then(|v|v.to_str()){
        Some("any")=>None,Some("ssh")|None=>arrival,
        Some(text)=>Some(text.parse::<IpAddr>().map_err(|_|io::Error::new(io::ErrorKind::InvalidInput,"invalid UDP bind address"))?),
    };
    let default=format!("{}:{}",PORTS.0,PORTS.1);
    Ok((ip,ports(port.and_then(|v|v.to_str()).unwrap_or(&default))?))
}

pub(crate) fn select<T>((ip,ports):(Option<IpAddr>,std::ops::RangeInclusive<u16>),mut bind:impl FnMut(IpAddr,u16)->io::Result<T>)->io::Result<T>{
    match ip{Some(ip)=>range_with(ip,ports,&mut bind),None=>range_with(Ipv6Addr::UNSPECIFIED.into(),ports.clone(),&mut bind).or_else(|_|range_with(Ipv4Addr::UNSPECIFIED.into(),ports,&mut bind))}
}

/// The viewer's socket for the host at `peer`.
pub fn socket(peer: SocketAddr) -> std::io::Result<UdpSocket> {
    range(listen(peer.ip()), [0])
}

/// Bind candidates in order, stopping on errors other than a port already in use.
pub(crate) fn range(ip: IpAddr, ports: impl IntoIterator<Item = u16>) -> io::Result<UdpSocket> {
    range_with(ip,ports,&mut |ip,port|UdpSocket::bind((ip,port)))
}
fn range_with<T>(ip:IpAddr,ports:impl IntoIterator<Item=u16>,bind:&mut impl FnMut(IpAddr,u16)->io::Result<T>)->io::Result<T>{
    let mut last=io::Error::new(io::ErrorKind::InvalidInput,"empty UDP port range");
    for port in ports{match bind(ip,port){Ok(socket)=>return Ok(socket),Err(error)if error.kind()==io::ErrorKind::AddrInUse=>last=error,Err(error)=>return Err(error)}}Err(last)
}

pub(crate) fn ports(text: &str) -> io::Result<std::ops::RangeInclusive<u16>> {
    let (low, high) = text.split_once(':').unwrap_or((text, text));
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid UDP port or range");
    let (low, high) = (low.parse::<u16>().map_err(|_| invalid())?, high.parse::<u16>().map_err(|_| invalid())?);
    if low == 0 || low > high { return Err(invalid()); }
    Ok(low..=high)
}

/// Where a socket for a conversation with `ip` listens: every address of its family, so one that changes strands
/// neither side (the host's stays reachable, the viewer's is followed); loopback when `ip` is, which only this machine
/// reaches.
pub(crate) fn listen(ip: IpAddr) -> IpAddr {
    match ip {
        _ if ip.is_loopback() => ip,
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    }
}
