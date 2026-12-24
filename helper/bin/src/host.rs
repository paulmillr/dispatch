//! Starting a detached UDP helper and its local paths.
/// udp.open's server's key travels in its environment (never to the programs it runs).
#[cfg(feature = "local")]
pub const SERVE: &str = "DISPATCH_PROTOCOL_SERVER";
#[cfg(feature = "local")]
pub const DISCOVERY: &str = "DISPATCH_PROTOCOL_DISCOVERY";

#[cfg(feature = "local")]
use std::{fs::{self, File}, io::{self, Read, Write}, os::{fd::{AsRawFd, OwnedFd}, unix::{fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt}, net::{UnixListener, UnixStream}}}};
#[cfg(feature = "local")]
use crate::surface::{self, Link};
#[cfg(feature = "local")]
use messages::api::{self, Call, Envelope, EnvelopeCall, EnvelopeResult, Outcome, commands};

/// The CLI's server-side UDP configuration; unconfigured links retain the driver's port and bind defaults.
pub(crate) const PORT: &str = "DISPATCH_PROTOCOL_UDP_PORT";
pub(crate) const BIND: &str = "DISPATCH_PROTOCOL_UDP_BIND";
pub(crate) const PREDICT: &str = "MOSH_PREDICTION_DISPLAY";

/// udp.open's server (spec "helper interfaces"): a socket bound where this host's ssh arrived (udp/bind.rs), and this
/// executable started again as `udp`, detached, the socket its standard input and the key in its environment, so it
/// outlives the link and the ssh that asked. Its process (ended when no viewer came: the call cancelled), its port
/// and key.
#[cfg(feature = "local")]
pub(crate) fn udp(params: api::UdpOpenParams,tape:crate::tape::Tape,section:String,inputs:Inputs) -> io::Result<api::UdpServer> {
    let outcome = exchange(params.client.as_deref(), EnvelopeCall { route:0,call:1,part:commands::UdpOpen::PART,command:commands::UdpOpen::ID,params:params.encoded() },tape,section,inputs)?;
    match outcome {
        Outcome::Ok(bytes) => commands::UdpOpen::read_result(&bytes).ok_or_else(|| io::Error::other("invalid UDP discovery response")),
        Outcome::Error(why) => Err(io::Error::other(why)),
        _ => Err(io::Error::other("UDP discovery refused")),
    }
}

#[cfg(feature = "local")]
pub(crate) fn close(params: api::UdpCloseParams,tape:crate::tape::Tape,section:String,inputs:Inputs) -> io::Result<()> {
    match exchange(params.client.as_deref(), EnvelopeCall { route:0,call:1,part:commands::UdpClose::PART,command:commands::UdpClose::ID,params:params.encoded() },tape,section,inputs) {
        Ok(Outcome::Ok(_)) => Ok(()),
        Err(error) if matches!(error.kind(),io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => Ok(()),
        Err(error) => Err(error),
        _ => Err(io::Error::other("UDP discovery refused close")),
    }
}

// Raw context is helper-scoped. Branch-specific inputs are acquired only when policy asks for them.
#[cfg(feature="local")]
#[derive(Clone)]
pub(crate) struct Inputs {
    pub home:Option<std::path::PathBuf>,pub cwd:std::path::PathBuf,pub image:std::path::PathBuf,
    pub raw:crate::native::startup::Inputs,
    pub path:Option<std::ffi::OsString>,
}
#[cfg(feature="local")]
impl Inputs{
    pub fn new(startup:&crate::native::startup::Startup)->io::Result<Self>{let context=startup.context()?;Ok(Self{home:context.home.clone(),cwd:context.cwd.clone(),image:context.image.clone(),raw:startup.inputs(),path:startup.search_path().map(std::ffi::OsStr::to_owned)})}
}

// The exchange policy consumes raw inputs and owns each effect until release or server handoff.
#[cfg(feature="local")]
fn exchange(client:Option<&str>,call:EnvelopeCall,tape:crate::tape::Tape,section:String,inputs:Inputs)->io::Result<Outcome>{
    use crate::{io::{Resource,Open,Filesystem},value};
    use std::{os::unix::ffi::{OsStrExt,OsStringExt},path::PathBuf};
    let unit=crate::io::unit;
    let fs=Filesystem{tape:tape.clone(),section:format!("{section}/fs")};
    let folder=inputs.home.as_ref().ok_or_else(||io::Error::other("no home for UDP discovery"))?.join(".dispatch");
    fs.mkdir(&folder,0o700,true)?;
    let metadata=fs.metadata(&folder)?;
    if !metadata.directory||metadata.mode&0o022!=0{return Err(io::Error::other("UDP discovery directory is not private"))}
    let lock_path=folder.join("udp.lock");
    let mut lock=Open{path:&lock_path,read:true,write:true,append:false,create:true,exclusive:false,mode:0o600}.open(tape.clone(),format!("{section}/lock"))?;
    lock.effect("lock",value::null(),|file|{file.lock()?;Ok(Vec::new())},unit)?;
    // The outer result is held while all owned resources are explicitly released, including failure paths.
    let(mut owner,mut socket,mut child,mut pid)=(None::<PathBuf>,None::<PathBuf>,None::<Resource<std::process::Child>>,None::<u64>);
    let mut resources=0u64;
    let mut directory=|path:&std::path::Path|->io::Result<(Resource<File>,PathBuf)>{
        resources+=1;
        let opened=Open{path:path.parent().ok_or_else(||io::Error::other("socket has no directory"))?,read:true,write:false,append:false,create:false,exclusive:false,mode:0}.open(tape.clone(),format!("{section}/directory/{resources}"))?;
        let platform=inputs.raw.input("platform",||Ok(Some(std::env::consts::OS.into())))?.ok_or(io::ErrorKind::InvalidData)?.into_string().map_err(|_|io::ErrorKind::InvalidData)?;
        let address=if platform=="linux"{PathBuf::from(format!("/proc/self/fd/{}",opened.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?.id())).join(path.file_name().expect("socket name"))}else{path.to_path_buf()};
        // Same std::os::unix::net::SocketAddr pathname policy, using the originating raw platform.
        // No recorded policy verdict: the byte checks run again before creating an owner or socket.
        let limit=match platform.as_str(){"linux"=>108,p if crate::io::darwin(p)=>104,_=>return Err(io::ErrorKind::Unsupported.into())};
        if address.as_os_str().as_bytes().contains(&0){return Err(io::Error::new(io::ErrorKind::InvalidInput,"paths must not contain interior null bytes"))}
        if address.as_os_str().as_bytes().len()>=limit{return Err(io::Error::new(io::ErrorKind::InvalidInput,"path must be shorter than SUN_LEN"))}
        Ok((opened,address))
    };
    let result=(||{
        let name=if let Some(client)=client{
            let mut used=std::collections::BTreeSet::new();let mut found=None;
            let mut entries=Resource::own(tape.clone(),format!("{section}/entries"),value::bytes(folder.as_os_str().as_bytes()).encoded(),||fs::read_dir(&folder))?;
            for _ in 0..{
                let mut entry=None;
                let name=entries.effect("next",value::null(),|entries|{entry=entries.next().transpose()?;Ok(entry.as_ref().map_or_else(value::null,|e|value::bytes(e.file_name().as_bytes())).encoded())},|bytes|{let owned=value::read(bytes)?;let v=value::view(&owned);if v.is_null(){Ok(None)}else{Ok(Some(std::ffi::OsString::from_vec(v.bytes().ok_or(io::ErrorKind::InvalidData)?.to_vec())))}})?;
                let Some(name)=name else{break};
                let Some(index)=name.to_str().and_then(|s|s.strip_prefix('u')).and_then(|s|s.strip_suffix(".owner")).and_then(|s|s.parse::<u64>().ok())else{continue};
                let regular=entries.effect("type",value::bytes(name.as_bytes()),|_|Ok(value::boolean(entry.as_ref().ok_or(io::ErrorKind::NotConnected)?.file_type()?.is_file()).encoded()),|bytes|{let owned=value::read(bytes)?;value::view(&owned).boolean().ok_or_else(||io::ErrorKind::InvalidData.into())})?;
                if !regular{return Err(io::Error::other("UDP discovery owner is not a regular file"))}
                used.insert(index);
                if fs.read(&folder.join(&name))?==client.as_bytes(){if found.replace(index).is_some(){return Err(io::Error::other("UDP discovery identity has multiple owners"))}}
            }
            entries.close(||{})?;
            let index=match found{Some(index)=>index,None=>{
                if call.command!=commands::UdpOpen::ID{return Err(io::Error::new(io::ErrorKind::NotFound,"UDP discovery client has no server"))}
                let index=(0..=u64::MAX).find(|i|!used.contains(i)).ok_or_else(||io::Error::other("UDP discovery identities exhausted"))?;
                let name=format!("u{index}");let(mut parent,_)=directory(&folder.join(&name))?;parent.close(||{})?;
                let path=folder.join(format!("{name}.owner"));
                let mut file=Open{path:&path,read:false,write:true,append:false,create:false,exclusive:true,mode:0o600}.open(tape.clone(),format!("{section}/owner"))?;
                owner=Some(path);file.write_all(client.as_bytes())?;file.close(||{})?;index
            }};format!("u{index}")
        }else{"udp.sock".into()};
        let path=folder.join(&name);let(mut parent,address)=directory(&path)?;
        let connect=|section|Resource::create(tape.clone(),section,value::bytes(address.as_os_str().as_bytes()).encoded(),||UnixStream::connect(&address));
        let mut request=Vec::new();messages::wire::sized(&mut request,|out|Envelope::Call(call.clone()).write(out));
        let ask=|socket:&mut Resource<UnixStream>,bytes:&mut Vec<u8>|->io::Result<()> {
            let duration=value::list(vec![value::unsigned(crate::ssh::QUIET.as_secs()),value::unsigned(crate::ssh::QUIET.subsec_nanos().into())]);
            socket.effect("read-timeout",duration.clone(),|stream|{stream.set_read_timeout(Some(crate::ssh::QUIET))?;Ok(Vec::new())},unit)?;
            socket.effect("write-timeout",duration,|stream|{stream.set_write_timeout(Some(crate::ssh::QUIET))?;Ok(Vec::new())},unit)?;
            socket.write_all(&request)?;
            socket.read_to_end(bytes)?;
            Ok(())
        };
        let opening=call.command==commands::UdpOpen::ID;
        let absent=|error:&io::Error|matches!(error.kind(),io::ErrorKind::NotFound|io::ErrorKind::ConnectionRefused);
        let no_answer=||io::Error::other("UDP server ended before discovery replied");
        let mut bytes=Vec::new();
        let (connection,answered)=match connect(format!("{section}/connection")){
            Ok(mut connection)=>match ask(&mut connection,&mut bytes){
                Ok(()) if !opening||!bytes.is_empty()=>(Ok(connection),true),
                result=>{
                    let error=match result{
                        Ok(())=>no_answer(),
                        Err(error) if opening&&bytes.is_empty()&&matches!(error.kind(),io::ErrorKind::ConnectionReset|io::ErrorKind::BrokenPipe)=>error,
                        Err(error)=>return Err(error),
                    };
                    // Expiry can drop discovery clients after connect. While the publication lock is still held,
                    // replace only a listener that has gone away: never resend to a live endpoint or reuse the old offer.
                    let retirement=format!("{section}/retirement");
                    // Older recordings of an unanswered open have no retirement probe.
                    if tape.replaying()&&!tape.holds(&retirement){return Err(error)}
                    connection.close(||{})?;
                    let probe=connect(retirement);
                    if !matches!(&probe,Err(error) if absent(error)){return Err(error)}
                    (probe,false)
                }
            },
            error=>(error,false),
        };
        let mut connection=match connection{Ok(connection)=>connection,Err(error)if opening&&absent(&error)=>{
            if let Ok(metadata)=fs.metadata(&path){if !metadata.socket{return Err(io::Error::other("UDP discovery path is not a socket"))}fs.remove(&path)?;}
            let mut listener=Resource::create(tape.clone(),format!("{section}/listener"),value::bytes(address.as_os_str().as_bytes()).encoded(),||UnixListener::bind(&address))?;
            socket=Some(path.clone());fs.permissions(&path,0o600)?;
            let arrival=inputs.raw.input("SSH_CONNECTION",||Ok(std::env::var_os("SSH_CONNECTION")))?;
            let bind=inputs.raw.input(BIND,||Ok(std::env::var_os(BIND)))?;
            let port=inputs.raw.input(PORT,||Ok(std::env::var_os(PORT)))?;
            let request=crate::udp::bind::request(arrival.as_deref(),bind.as_deref(),port.as_deref())?;
            let mut attempt=0u64;
            let mut udp=crate::udp::bind::select(request,|ip,port|{attempt+=1;Resource::create(tape.clone(),format!("{section}/udp/{attempt}"),value::text(&std::net::SocketAddr::new(ip,port).to_string()).encoded(),||std::net::UdpSocket::bind((ip,port)))})?;
            let key=tape.fact(&section,"random",value::unsigned(16).encoded(),||Ok(value::bytes(&crate::udp::key::Key::random()?.0).encoded()),|bytes|{let owned=value::read(bytes)?;Ok(crate::udp::key::Key(value::view(&owned).bytes().ok_or(io::ErrorKind::InvalidData)?.try_into().map_err(|_|io::ErrorKind::InvalidData)?))})?;
            let port=udp.effect("address",value::null(),|socket|Ok(value::text(&socket.local_addr()?.to_string()).encoded()),|bytes|{let owned=value::read(bytes)?;value::view(&owned).string().ok_or_else(||io::ErrorKind::InvalidData.into()).and_then(|s|s.parse::<std::net::SocketAddr>().map_err(|_|io::ErrorKind::InvalidData.into()))})?.port();
            let capture=inputs.raw.input("capture-pattern",||Ok(crate::surface::pattern()))?;
            let mut log=match capture.as_ref(){Some(pattern)=>{let path=std::path::Path::new(pattern).with_file_name(format!("udp-{port}.log"));Open{path:&path,read:false,write:false,append:true,create:true,exclusive:false,mode:0o600}.open(tape.clone(),format!("{section}/log")).ok()},None=>None};
            if log.is_none(){log=Some(Open{path:std::path::Path::new("/dev/null"),read:false,write:true,append:false,create:false,exclusive:false,mode:0}.open(tape.clone(),format!("{section}/null"))?)}
            let mut log=log.ok_or(io::ErrorKind::NotConnected)?;
            let argv=inputs.raw.input("argv0",||Ok(std::env::args_os().next()))?;
            let program=argv.as_ref().map_or_else(||inputs.image.clone(),PathBuf::from);
            let namespace=if client.is_some(){name.as_str()}else{"1"};
            let secrets=crate::io::Secrets::default();let secret=secrets.token(&key.0);
            let mut command=std::process::Command::new(&program);
            command.arg("udp").env(SERVE,key.to_string()).env(DISCOVERY,namespace);
            if let Some(path)=&inputs.path{command.env("PATH",path);}
            let environment=command.get_envs().map(|(name,actual)|{
                let actual=match actual{None=>value::null(),Some(actual)=>{
                    if name==std::ffi::OsStr::new(SERVE){
                        if actual!=std::ffi::OsStr::new(&key.to_string()){return Err(io::ErrorKind::InvalidData.into())}
                        value::map(vec![("lease",value::bytes(&secret))])
                    }else{value::bytes(actual.as_bytes())}
                }};
                Ok(value::map(vec![("key",value::bytes(name.as_bytes())),("value",actual)]))
            }).collect::<io::Result<Vec<_>>>()?;
            let args=value::map(vec![("program",value::bytes(command.get_program().as_bytes())),("argv",value::list(command.get_args().map(|arg|value::bytes(arg.as_bytes())).collect())),("environment",value::list(environment)),("inherit",value::boolean(true)),("cwd",value::bytes(command.get_current_dir().unwrap_or(&inputs.cwd).as_os_str().as_bytes())),("stdio",value::list([udp.descriptor.as_ref(),listener.descriptor.as_ref(),log.descriptor.as_ref()].into_iter().map(|d|d.map_or_else(value::null,|d|value::signed(d.id().into()))).collect())),("session",value::text("detached"))]).encoded();
            child=Some(Resource::own(tape.clone(),format!("{section}/child"),args,||{
                command.stdin(OwnedFd::from(udp.physical.as_ref().ok_or(io::ErrorKind::NotConnected)?.try_clone()?))
                    .stdout(OwnedFd::from(listener.physical.as_ref().ok_or(io::ErrorKind::NotConnected)?.try_clone()?))
                    .stderr(log.physical.as_ref().ok_or(io::ErrorKind::NotConnected)?.try_clone()?);
                interop::sys::detached(&mut command).spawn()
            })?);
            drop(command);
            let child=child.as_mut().ok_or(io::ErrorKind::NotConnected)?;
            pid=Some(child.effect("identity",value::null(),|child|Ok(value::unsigned(child.id().into()).encoded()),|bytes|{let owned=value::read(bytes)?;value::view(&owned).unsigned().filter(|pid|u32::try_from(*pid).is_ok()).ok_or_else(||io::ErrorKind::InvalidData.into())})?);
            udp.close(||{})?;listener.close(||{})?;log.close(||{})?;connect(format!("{section}/connection"))?
        },Err(error)=>return Err(error)};
        if !answered{ask(&mut connection,&mut bytes)?;}
        connection.close(||{})?;parent.close(||{})?;
        match surface::envelopes(&mut bytes)?.pop(){Some(Envelope::Result(result))=>{owner=None;socket=None;
            if let Some(child)=&mut child{
                // Its exit is waited for on a thread; one the system refuses fails this opening, never the helper (the
                // server, whose answer the app then never gets, ends with no viewer).
                tape.fact(&section,"handoff",value::unsigned(pid.ok_or(io::ErrorKind::NotConnected)?).encoded(),||{let mut physical=child.physical.take().ok_or(io::ErrorKind::NotConnected)?;std::thread::Builder::new().name("udp-server-exit".into()).spawn(move||{let _=physical.wait();})?;Ok(Vec::new())},unit)?;
                child.close(||{})?;
            }
            Ok(result.outcome)
        },_=>Err(no_answer())}
    })();
    if let Some(mut child)=child{if result.is_err(){let _=child.effect("kill",pid.map_or_else(value::null,value::unsigned),|child|{child.kill()?;Ok(Vec::new())},unit);let _=child.effect("wait",pid.map_or_else(value::null,value::unsigned),|child|Ok(crate::native::resource::Status::encode(child.wait()?)),crate::native::resource::Status::decode);}let _=child.close(||{});}
    if let Some(path)=socket{let _=fs.remove(&path);}if let Some(path)=owner{let _=fs.remove(&path);}lock.close(||{})?;result
}

/// A discovery client (its socket: none in a replay, whose reads and writes are the tape's), as `link.discovery/N`.
#[cfg(feature = "local")]
struct Client {
    socket: crate::io::Resource<UnixStream>, bytes: Vec<u8>, reply: Option<Vec<u8>>,
    /// Under pressure: last traffic, and when this unfinished frame or reply began, in reactor milliseconds.
    timed: Option<(u64, u64)>,
    /// This frame's bytes read so far (its length prefix included); the announced length of a large frame admitted
    /// while it arrives (`DiscoveryLimits::input`); whether it was refused, read and dropped (only its prefix kept).
    received: u64, reserved: u64, refused: bool,
}

/// Upstream helper/core/src/helper/limits.rs at the surviving multi-client owner. `input`: announced bytes of
/// frames larger than `small` still arriving, all clients together; past it a large frame is still admitted within its
/// client's fair share (`input` divided among the clients holding one, itself included), else it is read, dropped and
/// answered busy. Under pressure (more than half of `connections`, or more than half of `input` announced) unsettled
/// clients are timed (`idle`, and their frame's length at `rate` bytes a second).
#[cfg(feature = "local")]
struct DiscoveryLimits { connections: usize, idle: u64, rate: u64, input: u64, small: u64 }
#[cfg(feature = "local")]
impl Default for DiscoveryLimits {
    fn default() -> Self { Self { connections: 64, idle: 60_000, rate: 16 << 10, input: 64 << 20, small: 64 << 10 } }
}
#[cfg(feature = "local")]
impl DiscoveryLimits {
    /// A frame of `len` bytes beginning while `holders` other clients' large frames announce `others`: within the
    /// budget, or within this client's fair share of it.
    fn admits(&self, len: u64, others: u64, holders: usize) -> bool {
        len <= self.small || others.saturating_add(len) <= self.input || len <= self.input / (holders as u64 + 1)
    }
}
/// A refused frame's length and whole size, prefix included.
#[cfg(feature = "local")]
fn frame(bytes: &[u8]) -> Option<(u64, u64)> {
    let mut cursor = messages::wire::Cursor::new(bytes);
    let len = cursor.varint()?;
    Some((len, len + (bytes.len() - cursor.left()) as u64))
}
/// What a refused frame keeps: enough of its start for the envelope's tag, route and call (five varints).
#[cfg(feature = "local")]
const PREFIX: usize = 64;
/// The busy answer to a refused call, from its kept prefix: outer length, tag (a call), body length, route, call.
#[cfg(feature = "local")]
fn refused(prefix: &[u8]) -> io::Result<Vec<u8>> {
    let parse = || {
        let mut cursor = messages::wire::Cursor::new(prefix);
        cursor.varint()?;
        if cursor.varint()? != 0 { return None }
        cursor.varint()?;
        Some((cursor.varint()?, cursor.varint()?))
    };
    let (route, call) = parse().ok_or(io::ErrorKind::InvalidData)?;
    let mut bytes = Vec::new();
    let why = "busy: the helper is receiving too many large requests at once; this one did not run".to_owned();
    messages::wire::sized(&mut bytes, |out| Envelope::Result(EnvelopeResult { route, call, outcome: Outcome::Error(why) }).write(out));
    Ok(bytes)
}
#[cfg(feature = "local")]
impl Client {
    /// Bytes read for this client: kept whole, or (refused) only the prefix; a large frame's admission is decided once
    /// its length has arrived.
    fn feed(&mut self, bytes: &[u8], limits: &DiscoveryLimits, others: u64, holders: usize) -> io::Result<()> {
        self.received += bytes.len() as u64;
        if self.refused { self.bytes.extend_from_slice(&bytes[..bytes.len().min(PREFIX.saturating_sub(self.bytes.len()))]); }
        else { self.bytes.extend_from_slice(bytes); }
        if let Some((len, _)) = frame(&self.bytes) {
            if len > surface::LIMIT { return Err(io::ErrorKind::InvalidData.into()) }
            if self.reserved == 0 && !self.refused && len > limits.small {
                if limits.admits(len, others, holders) { self.reserved = len; } else { self.refused = true; self.bytes.truncate(PREFIX); }
            }
        }
        Ok(())
    }
    fn traffic(&mut self, now: u64) { if let Some((stamp,_)) = &mut self.timed { *stamp = now; } }
    fn deadline(&self, limits: &DiscoveryLimits) -> Option<u64> {
        let (stamp, began) = self.timed?;
        let size = if self.reply.is_some() { surface::LIMIT } else {
            messages::wire::Cursor::new(&self.bytes).varint().unwrap_or(0).min(surface::LIMIT)
        };
        let allowance = limits.idle.saturating_add(size.saturating_mul(1000) / limits.rate.max(1));
        Some(stamp.saturating_add(limits.idle).min(began.saturating_add(allowance)))
    }
}

/// The discovery listener (none in a replay).
#[cfg(feature = "local")]
struct Listening(crate::io::Resource<UnixListener>);

/// Discovery is driven by the same reactor as UDP, after surface::serve has constructed every part. Its sockets' reads,
/// writes and accepts are kept on the reactor's tape when it records (tape.rs), with its port and key (`link.server`), so a
/// replay rebuilds it (`replayed`) and runs the same discovery and UDP on what was kept.
#[cfg(feature = "local")]
pub struct Server {
    limits: DiscoveryLimits,
    link: crate::udp::Stream,
    listener: Option<Listening>,
    clients: Vec<Client>,
    accepted: usize,
    offered: api::UdpServer,
    stopping: bool,
    configured:bool,
    keyed:bool,
    tape: crate::tape::Tape,
    client: Option<Vec<u8>>,
    /// Live-only discovery ownership: path, owner row and original socket inode.
    discovery: Option<(std::path::PathBuf, std::path::PathBuf, u64)>,
}

#[cfg(feature = "local")]
impl Server {
    pub fn new(link:crate::udp::Stream,listener:Option<UnixListener>,port:u16,key:crate::udp::key::Key,discovery:Option<String>)->io::Result<Self>{
        let tape=crate::tape::Tape::default();let inputs=crate::io::Inputs::new(tape.clone());
        Self::on(link,listener.map(|socket|crate::io::Resource::open(tape.clone(),"link.discovery/listener".into(),Some(socket))).transpose()?,port,key,discovery,tape,&inputs)
    }

    pub(crate) fn on(mut link:crate::udp::Stream,listener:Option<crate::io::Resource<UnixListener>>,port:u16,key:crate::udp::key::Key,discovery:Option<String>,tape:crate::tape::Tape,inputs:&crate::io::Inputs)->io::Result<Self>{
        if listener.is_some() { link.authorize(0); }
        let filesystem=crate::io::Filesystem{tape:tape.clone(),section:"link.server/fs".into()};
        let (discovery,client)=match discovery.filter(|name|name!="1"){
            Some(name)if listener.is_some()=>{
                if name.strip_prefix('u').and_then(|n|n.parse::<u64>().ok()).is_none(){return Err(io::Error::other("invalid UDP discovery owner"))}
                let folder=inputs.input("HOME",||Ok(crate::home_variable()))?.map(std::path::PathBuf::from).ok_or_else(||io::Error::other("no home for UDP discovery"))?.join(".dispatch");
                let path=folder.join(&name);let owner=folder.join(format!("{name}.owner"));
                (Some((path.clone(),owner.clone(),filesystem.metadata(&path)?.inode)),Some(filesystem.read(&owner)?))
            }
            _=>(None,None),
        };
        Ok(Self{limits:DiscoveryLimits::default(),link,listener:listener.map(Listening),clients:Vec::new(),accepted:0,offered:api::UdpServer{port,key:key.0.to_vec(),epoch:Some(0)},stopping:false,configured:false,keyed:false,tape,client,discovery})
    }

    fn configure(&mut self)->io::Result<()>{
        if self.configured{return Ok(())}
        if let Some(listener)=&mut self.listener{listener.0.effect("nonblocking",crate::value::boolean(true),|socket|{socket.set_nonblocking(true)?;Ok(Vec::new())},crate::io::unit)?;}
        self.configured=true;Ok(())
    }

    fn prune(&mut self){
        let Some((path,owner,inode))=self.discovery.take()else{return};
        let filesystem=crate::io::Filesystem{tape:self.tape.clone(),section:"link.server/fs".into()};
        let cleanup=(||->io::Result<()>{
            let lock_path=path.parent().expect("discovery folder").join("udp.lock");
            let mut lock=crate::io::Open{path:&lock_path,read:true,write:true,append:false,create:true,exclusive:false,mode:0o600}.open(self.tape.clone(),"link.server/lock".into())?;
            let result=(||->io::Result<()>{
                lock.effect("lock",crate::value::null(),|file|{file.lock()?;Ok(Vec::new())},crate::io::unit)?;
                if filesystem.metadata(&path)?.inode==inode&&Some(filesystem.read(&owner)?.as_slice())==self.client.as_deref(){filesystem.remove(&path)?;filesystem.remove(&owner)?;}
                Ok(())
            })();
            let closed=lock.close(||{});result.and(closed)
        })();
        let _=cleanup;
    }

}

#[cfg(feature = "local")]
impl Drop for Server { fn drop(&mut self) { self.prune(); } }

#[cfg(feature = "local")]
impl Link for Server {
    fn taped(&mut self,tape:&crate::tape::Tape,inputs:&crate::io::Inputs)->io::Result<()>{
        self.link.taped(tape,inputs)?;
        if let Some(listener)=&mut self.listener{
            listener.0.taped(tape,"link.discovery/listener".into())?;
        }
        self.configure()?;
        self.tape = tape.clone();
        // Its port and key (the user allows test captures to hold it: a replay decrypts what the server read).
        #[cfg(feature = "capture")]
        if !self.keyed && (tape.recording()||tape.replaying()) {
            use crate::value;
            let mut fields = vec![("port", value::unsigned(self.offered.port.into())), ("key", value::bytes(&self.offered.key)), ("discovery", value::boolean(self.listener.is_some()))];
            if let Some(client) = &self.client { fields.push(("client",value::bytes(client))); }
            let key = value::map(fields);
            tape.fact("link.server","key",value::null().encoded(),||Ok(key.encoded()),|bytes|if bytes==key.encoded(){Ok(())}else{Err(io::ErrorKind::InvalidData.into())})?;
            self.keyed=true;
        }
        Ok(())
    }
    fn report(&self) -> Option<api::LocalLink> { self.link.report() }
    fn rto(&self) -> Option<u64> { self.link.rto() }
    fn timing(&mut self,timing: &crate::timing::Timing) { self.link.timing(timing) }
    fn restarted(&mut self) -> bool { self.link.restarted() }
    fn authorized_restart(&mut self) -> bool { self.link.authorized_restart() }
    fn epoch(&self) -> Option<(u16, u64)> { Some((self.offered.port, self.link.epoch()?)) }
    fn budget(&self,now: u64,class: surface::Class) -> usize { self.link.budget(now,class) }
    fn busy(&self) -> std::collections::BTreeSet<surface::Stream> { self.link.busy() }
    fn deadline(&self,now: u64) -> Option<u64> { self.link.deadline(now).into_iter().chain(self.clients.iter().filter_map(|client|client.deadline(&self.limits))).min() }
    fn descriptors(&self)->Vec<(crate::io::Descriptor,bool,bool)>{
        self.link.descriptors().into_iter().chain(self.listener.iter().flat_map(|listener|listener.0.descriptor.iter().cloned().map(|fd|(fd,self.clients.len()<=self.limits.connections,false))))
            .chain(self.clients.iter().flat_map(|client|client.socket.descriptor.iter().cloned().map(|fd|(fd,true,client.reply.is_some())))).collect()
    }
    fn receive(&mut self,now: u64,ready: &[(bool,bool)]) -> io::Result<Option<Vec<Envelope>>> {
        self.configure()?;
        let mine = self.link.descriptors().len();
        let Some(envelopes) = self.link.receive(now,&ready[..mine])? else {
            self.listener.take();
            self.clients.clear();
            return Ok(None);
        };
        let offset = mine + usize::from(self.listener.is_some());
        // All clients' reservations, kept current as each client's changes.
        let mut reserved = self.clients.iter().map(|client| client.reserved).sum::<u64>();
        let mut holders = self.clients.iter().filter(|client| client.reserved != 0).count();
        for (index,mut client) in std::mem::take(&mut self.clients).into_iter().enumerate() {
            let held = client.reserved;
            (reserved, holders) = (reserved - held, holders - usize::from(held != 0));
            if client.deadline(&self.limits).is_some_and(|due| now >= due) { continue; }
            let keep = (|| -> io::Result<bool> {
                if client.reply.is_none() && ready.get(offset+index).is_some_and(|r|r.0) {
                    match read(&mut client.socket)? {
                        Some(bytes) if bytes.is_empty() => return Ok(false),
                        Some(bytes) => { client.feed(&bytes, &self.limits, reserved, holders)?; client.traffic(now); }
                        None => {},
                    }
                    if client.refused {
                        if frame(&client.bytes).is_some_and(|(_, whole)| client.received >= whole) {
                            client.reply = Some(refused(&client.bytes)?);
                            (client.received, client.refused) = (0, false);
                            client.bytes.clear();
                            if let Some((_,began)) = &mut client.timed { *began = now; }
                        }
                    } else if let Some(Envelope::Call(call)) = surface::envelopes(&mut client.bytes)?.pop() {
                        (client.received, client.reserved) = (0, 0);
                        let outcome = match (call.part,call.command) {
                            (commands::UdpOpen::PART,commands::UdpOpen::ID) => {
                                self.link.network_timeout(api::UdpOpenParams::decode(&call.params).and_then(|params|params.network_timeout));
                                let epoch = self.offered.epoch.unwrap_or(0).checked_add(1).expect("UDP epochs exhausted");
                                self.offered.epoch = Some(epoch);
                                self.link.authorize(epoch);
                                let mut bytes = Vec::new();
                                commands::UdpOpen::write_result(&self.offered,&mut bytes);
                                Outcome::Ok(bytes)
                            }
                            (commands::UdpClose::PART,commands::UdpClose::ID) => {
                                match api::UdpCloseParams::decode(&call.params) {
                                    Some(params) => {
                                        let owned = params.client.as_ref().map(|client|client.as_bytes()) == self.client.as_deref()
                                            && params.port == self.offered.port && params.epoch == self.offered.epoch
                                            && params.key.as_ref().map_or(params.client.is_none(), |key| key == &self.offered.key);
                                        if owned && self.link.heard().is_none() {
                                            self.stopping = true;
                                            self.listener.take();
                                        }
                                        if !owned && (params.client.is_some() || self.client.is_some()) { Outcome::Error("UDP discovery offer is stale".into()) }
                                        else { Outcome::Ok(Vec::new()) }
                                    }
                                    None => Outcome::Error("udp.close params do not read".into()),
                                }
                            }
                            _ => Outcome::Unsupported,
                        };
                        let mut bytes = Vec::new();
                        messages::wire::sized(&mut bytes,|out|Envelope::Result(EnvelopeResult { route:call.route,call:call.call,outcome }).write(out));
                        client.reply = Some(bytes);
                        if let Some((_,began)) = &mut client.timed { *began = now; }
                    }
                }
                if let Some(reply) = &mut client.reply {
                    let before = reply.len();
                    crate::io::flush(&mut client.socket,reply)?;
                    let keep = !reply.is_empty();
                    if reply.len() < before { client.traffic(now); }
                    return Ok(keep);
                }
                Ok(true)
            })();
            if keep.unwrap_or(false) { (reserved, holders) = (reserved + client.reserved, holders + usize::from(client.reserved != 0)); self.clients.push(client); }
        }
        if self.clients.len()<=self.limits.connections && let Some(listener)=&mut self.listener&&ready.get(mine).is_some_and(|r|r.0){
            for _ in 0..{
                let section=format!("link.discovery/{}",self.accepted);
                let accepted=crate::io::Resource::create(self.tape.clone(),section.clone(),crate::value::signed(listener.0.descriptor.as_ref().ok_or(io::ErrorKind::NotConnected)?.id().into()).encoded(),||{
                    listener.0.physical.as_mut().ok_or(io::ErrorKind::NotConnected)?.accept().map(|(socket,_)|socket)
                });
                let mut socket=match accepted{
                    Ok(socket)=>socket,
                    Err(error)if error.kind()==io::ErrorKind::WouldBlock=>break,
                    Err(error)if error.kind()==io::ErrorKind::Interrupted=>continue,
                    Err(error)=>return Err(error),
                };
                self.accepted+=1;
                socket.effect("nonblocking",crate::value::boolean(true),|socket|{socket.set_nonblocking(true)?;Ok(Vec::new())},crate::io::unit)?;
                let full = self.clients.len() >= self.limits.connections;
                let reply = full.then(|| {
                    let mut bytes = Vec::new();
                    let why = format!("busy: the helper already serves {} discovery connections; try again once one closes", self.limits.connections);
                    messages::wire::sized(&mut bytes,|out|Envelope::Result(EnvelopeResult { route:0,call:0,outcome:Outcome::Error(why) }).write(out));
                    bytes
                });
                self.clients.push(Client{socket,bytes:Vec::new(),reply,timed:None,received:0,reserved:0,refused:false});
                // At most one short refusal waits for its write; never collect a queue of overflow clients.
                if full { break; }
            }
        }
        let pressure = self.clients.len() > self.limits.connections / 2
            || self.clients.iter().map(|client| client.reserved).sum::<u64>() > self.limits.input / 2;
        for client in &mut self.clients {
            if pressure { client.timed.get_or_insert((now,now)); }
            else { client.timed = None; }
        }
        if self.stopping && self.clients.is_empty() { Ok(None) } else { Ok(Some(envelopes)) }
    }
    fn send(&mut self,now: u64,envelopes: Vec<Envelope>) -> io::Result<()> { self.link.send(now,envelopes) }
    fn end(&mut self,now: u64) { self.listener.take(); self.clients.clear(); self.link.end(now); self.prune(); }
}

/// Raw socket bytes retain accepted lengths, WouldBlock and EOF; discovery policy is shared.
#[cfg(feature="local")]
fn read(socket:&mut crate::io::Resource<UnixStream>)->io::Result<Option<Vec<u8>>>{
    let mut bytes=[0;1024];
    match socket.read(&mut bytes){
        Ok(n)=>Ok(Some(bytes[..n].to_vec())),
        Err(error)if matches!(error.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>Ok(None),
        Err(error)=>Err(error),
    }
}

/// The run directory of this process: its helper's socket lives there (0700).
pub fn run() -> std::path::PathBuf {
    directory(std::process::id())
}

/// A helper's run directory. Recorded child effects use their recorded identity; actual sockets use this process.
pub fn directory(pid: u32) -> std::path::PathBuf {
    let home = crate::home_variable().map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
    directory_at(&home,pid)
}

/// The same run-directory policy from an explicit raw home value.
pub fn directory_at(home:&std::path::Path,pid:u32)->std::path::PathBuf {
    home.join(".dispatch/run").join(pid.to_string())
}

/// Whether the helper that made run directory `directory` still runs: it holds the flock on its `lock` there for its
/// whole life (core hooks.rs); a crashed one's folder stays until another helper collects it.
pub fn live(directory: &std::path::Path) -> bool {
    use std::os::fd::AsRawFd;
    unsafe extern "C" { fn flock(fd: i32, operation: i32) -> i32; }
    // SAFETY: an open descriptor; LOCK_EX | LOCK_NB, released when the file closes.
    std::fs::File::open(directory.join("lock")).is_ok_and(|file| unsafe { flock(file.as_raw_fd(), 2 | 4) } != 0)
}

/// The shell the helper's terminals start: the account's (`SHELL`), else /bin/sh.
#[cfg(feature = "local")]
pub fn shell() -> std::path::PathBuf {
    std::env::var_os("SHELL").map_or_else(|| std::path::PathBuf::from("/bin/sh"), std::path::PathBuf::from)
}

#[cfg(all(test,feature="local"))]
#[path="host.test.rs"]
mod tests;
