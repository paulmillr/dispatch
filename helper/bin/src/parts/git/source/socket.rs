//! Explicit fixture observations over the current generated request/reply protocol. Each connection's frames are
//! recorded on the helper's link capture (`fixture/<n>`, named by the fixture's root), in one order with the link's: the
//! app's replay asks its fixture the same, where the helper did (replay peer.rs).
use super::*;
use messages::api::{self, Call, Envelope, EnvelopeCall, Outcome, commands};
use std::{io::Read, os::{fd::AsRawFd, unix::{ffi::OsStrExt, fs::{FileTypeExt, MetadataExt}, net::UnixStream}}, path::PathBuf};

pub struct Socket { socket: PathBuf, root: PathBuf, capture: crate::surface::Recording, connections: std::sync::atomic::AtomicU64 }
impl Socket {
    pub fn new(socket: PathBuf, root: PathBuf, capture: crate::surface::Recording) -> io::Result<Self> {
        if !socket.is_absolute() || !root.is_absolute() || root.components().any(|p| matches!(p, std::path::Component::ParentDir)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let metadata = std::fs::symlink_metadata(&socket)?;
        unsafe extern "C" { fn getuid() -> u32; }
        // SAFETY: getuid has no arguments or ownership transfer.
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { getuid() } || metadata.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self { socket, root, capture, connections: Default::default() })
    }
}
fn frame(call: u64, kind: &str, value: api::SystemValue) -> Vec<u8> {
    let params = api::SystemCallParams { kind: kind.into(), value: Some(value), ..Default::default() };
    let message = Envelope::Call(EnvelopeCall { route: 0, call, part: commands::SystemCall::PART,
        command: commands::SystemCall::ID, params: params.encoded() });
    let mut envelope = Vec::new();
    message.write(&mut envelope);
    let mut bytes = Vec::new();
    messages::wire::varint(&mut bytes, envelope.len() as u64);
    bytes.extend(envelope);
    bytes
}
fn result(outcome: Outcome) -> io::Result<Vec<u8>> {
    let Outcome::Ok(bytes) = outcome else { return Err(io::Error::other("fixture observation was not answered")) };
    let answer = commands::SystemCall::read_result(&bytes).ok_or(io::ErrorKind::InvalidData)?;
    if let Some(error) = answer.error { return Err(crate::value::failure(&error.encoded())?) }
    answer.result.map(|value| value.encoded()).ok_or_else(|| io::ErrorKind::InvalidData.into())
}
impl Io for Socket {
    fn namespaces(&self) -> Option<&Path> { Some(&self.root) }
    fn call(&self, root: &Path, operation: &str, args: &[u8], cancel: RawFd, live: Box<dyn FnOnce() -> io::Result<Vec<u8>> + '_>) -> io::Result<Vec<u8>> {
        if !root.starts_with(&self.root) { return live() }
        if crate::io::wait(&[(cancel, false)], Some(0))[0].0 { return Err(io::ErrorKind::Interrupted.into()) }
        let args = if args.is_empty() { crate::value::null() } else { crate::value::read(args)? };
        let deadline = if operation == "collect" {
            Some(crate::value::view(&args).array().and_then(|mut fields| fields.nth(3)).and_then(crate::value::View::unsigned).ok_or(io::ErrorKind::InvalidData)?)
        } else { None };
        let started = std::time::Instant::now();
        let value = crate::value::map(vec![("root", crate::value::bytes(root.as_os_str().as_bytes())), ("args", args)]);
        let mut socket = UnixStream::connect(&self.socket)?;
        socket.set_nonblocking(true)?;
        let stream = format!("fixture/{}", self.connections.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        self.capture.begin(&stream, captures::Kind::FRAMES, self.root.as_os_str().as_bytes());
        struct Ended<'a>(&'a crate::surface::Recording, &'a str);
        impl Drop for Ended<'_> { fn drop(&mut self) { self.0.end(self.1) } }
        let _ended = Ended(&self.capture, &stream);
        let mut pending = frame(1, operation, value);
        self.capture.frames(&stream, false, &pending);
        let mut buffer = Vec::new();
        let (mut cancelled, mut timed_out, mut acknowledged, mut answer) = (false, false, false, None);
        loop {
            crate::io::flush(&mut socket, &mut pending)?;
            let mut bytes = [0; 65536];
            loop {
                match socket.read(&mut bytes) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(count) => buffer.extend_from_slice(&bytes[..count]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
                // A Git observation contains at most 8 MiB stdout plus 64 KiB stderr and generated tree metadata.
                if buffer.len() > 16 << 20 { return Err(io::ErrorKind::InvalidData.into()) }
                let envelopes = crate::surface::envelopes(&mut buffer)?;
                for envelope in &envelopes {
                    let mut bytes = Vec::new();
                    messages::wire::sized(&mut bytes, |out| envelope.write(out));
                    self.capture.frames(&stream, true, &bytes);
                }
                for envelope in envelopes {
                    match envelope {
                        Envelope::Result(value) if value.route == 0 && value.call == 1 && answer.is_none() => answer = Some(result(value.outcome)),
                        Envelope::Result(value) if value.route == 0 && value.call == 2 && cancelled && !acknowledged => { result(value.outcome)?; acknowledged = true; },
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                }
                if answer.is_some() && (!cancelled || acknowledged) { break }
            }
            if answer.is_some() && (!cancelled || acknowledged) {
                return if cancelled { Err(if timed_out { io::ErrorKind::TimedOut } else { io::ErrorKind::Interrupted }.into()) } else { answer.unwrap() };
            }
            let left = if cancelled { None } else { deadline.map(|limit| limit.saturating_sub(started.elapsed().as_millis().min(u64::MAX as u128) as u64)) };
            let ready = crate::io::wait(&[(socket.as_raw_fd(), !pending.is_empty()), (if cancelled { -1 } else { cancel }, false)], left);
            if !cancelled && (ready[1].0 || deadline.is_some_and(|limit| started.elapsed().as_millis() >= u128::from(limit))) {
                timed_out = !ready[1].0;
                cancelled = true;
                let cancel = frame(2, "cancel", crate::value::unsigned(1));
                self.capture.frames(&stream, false, &cancel);
                pending.extend(cancel);
            }
        }
    }
}
