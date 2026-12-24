//! The envelope CLI frontend.
pub(crate) mod mosh;
use crate::io::{self, ms};
use messages::api::Call;
use std::{fs::File, io::{Read, Write}, os::fd::{AsFd, AsRawFd}, time::Instant};
pub(crate) mod journal;
mod door;
pub use door::Door;
pub(crate) use door::{Phase,Recovery,Pending,HOSTED};
#[cfg(test)]
#[path = "view.test.rs"]
mod tests;

/// A user-owned master takes precedence over automatic enhancement (upstream SSHInvocation.supports).
/// Starting a private master instead would ignore the configured shared connection's lifetime and authentication.
pub(crate) fn configured_master(configuration: &str) -> bool {
    configuration.lines().any(|line| {
        let mut fields = line.splitn(2, char::is_whitespace);
        let (Some(key), Some(value)) = (fields.next(), fields.next().map(str::trim)) else { return false };
        let allowed: &[&str] = if key.eq_ignore_ascii_case("controlmaster") { &["false", "no"] }
            else if key.eq_ignore_ascii_case("controlpath") { &["none"] }
            else if key.eq_ignore_ascii_case("controlpersist") { &["no", "0"] }
            else { return false };
        !allowed.iter().any(|allowed| value.eq_ignore_ascii_case(allowed))
    })
}

/// Interactive invocations whose terminal semantics can be preserved. The original argv is used for pass-through;
/// management, subsystem, background and explicit-master invocations stay entirely native. Read as OpenSSH reads them
/// (upstream SSHInvocation.parse): options, the destination, options again unless `--` came before the destination
/// (`ssh host -l user`), then the remote command's words.
pub(crate) fn typed(args: &[String]) -> Option<(String, Vec<String>, Option<String>)> {
    const VALUES: &str = "BbcDEeFIiJLlmopPRw";
    let (mut at, mut tty) = (0, false);
    // One round of options from `at`: what they are and whether `--` ended it; None keeps ssh unchanged.
    let mut round = |at: &mut usize| -> Option<(Vec<String>, bool)> {
        let mut kept = Vec::new();
        while let Some(arg) = args.get(*at) {
            if arg == "--" { *at += 1; return Some((kept, true)); }
            if !arg.starts_with('-') || arg == "-" { break; }
            let flags: Vec<char> = arg[1..].chars().collect();
            for (index, flag) in flags.iter().enumerate() {
                if *flag == 't' { tty = true; continue; }
                if "GNnfsVMOSQWT".contains(*flag) { return None; }
                if VALUES.contains(*flag) {
                    let value = if index + 1 < flags.len() { flags[index + 1..].iter().collect::<String>() } else {
                        *at += 1;
                        args.get(*at)?.clone()
                    };
                    if *flag == 'o' {
                        let mut fields = value.split(|c: char| c == '=' || c.is_whitespace()).filter(|s| !s.is_empty());
                        let key = fields.next().unwrap_or("").to_ascii_lowercase();
                        if ["controlmaster", "controlpath", "controlpersist", "sessiontype", "requesttty", "stdinnull", "forkafterauthentication"].contains(&key.as_str())
                            || key == "remotecommand" && !fields.collect::<Vec<_>>().join(" ").eq_ignore_ascii_case("none") { return None; }
                    }
                    kept.extend([format!("-{flag}"), value]);
                    break;
                }
                if !"46AaCKkqvXxYy".contains(*flag) { return None; }
                kept.push(format!("-{flag}"));
            }
            *at += 1;
        }
        Some((kept, false))
    };
    let (first, terminated) = round(&mut at)?;
    let host = args.get(at)?.clone();
    if host.is_empty() || host.starts_with('-') { return None; }
    at += 1;
    let mut later = Vec::new();
    if !terminated && at < args.len() {
        let (second, _) = round(&mut at)?;
        // Dispatch's commands put every option before the destination. OpenSSH keeps the first user it reads: a
        // `user@` destination's wins over a `-l` after it, which would win once moved in front.
        let mut rest = &second[..];
        while let Some(option) = rest.first() {
            let pair = option.len() == 2 && option[1..].chars().next().is_some_and(|flag| VALUES.contains(flag));
            let take = if pair { 2 } else { 1 }.min(rest.len());
            if !(option == "-l" && host.contains('@')) { later.extend(rest[..take].iter().cloned()); }
            rest = &rest[take..];
        }
    }
    let words = &args[at..];
    if !words.is_empty() && !tty { return None; }
    Some((host, first.into_iter().chain(later).collect(), (!words.is_empty()).then(|| words.join(" "))))
}


/// How a login's terminal view ended: its shell's status, or its carrier detached (the login stays, offline).
pub(crate) enum Disposition { Exited(i32), Detached }

/// Its terminal ended while its UDP route goes on: the login relays its local's envelopes until the local lets go of
/// it (`true` once it took the route over: its udp.open through the door answered), closes the route, it is told to
/// end, or nothing came of it for `ssh::QUIET`.
pub(crate) fn linger(client: &mut Client, notes: &std::os::fd::OwnedFd) -> std::io::Result<bool> {
    let until = ms(client.start) + crate::ssh::QUIET.as_millis() as u64;
    for _ in 0.. {
        if client.door.closed || ms(client.start) >= until { return Ok(false) }
        if client.door.parent.is_none() { return Ok(client.door.took == Some(true)) }
        if client.poll(&[(notes.as_raw_fd(), false)], Some(until))?.is_none() { return Ok(false) }
        if interop::sys::caught(notes).into_iter().any(|signal| signal != interop::sys::SIGHUP) { return Ok(false) }
    }
    unreachable!("a lingering login ends with its local or route")
}

/// Stock mosh's argv, before choosing either its native backend or the helper's UDP route.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Mosh {
    pub host: String,
    pub command: Vec<String>,
    pub options: std::collections::BTreeMap<String, String>,
}

pub(crate) fn mosh(args: &[String]) -> Option<Mosh> {
    let (mut at, mut options) = (0, std::collections::BTreeMap::new());
    for _ in 0..args.len() {
        let arg = args.get(at)?;
        if arg == "--" { at += 1; break; }
        if !arg.starts_with('-') || arg == "-" { break; }
        let (name, value) = match arg.as_str() {
            "-n" => ("predict", "never".to_string()),
            "-4" => ("family", "inet".to_string()), "-6" => ("family", "inet6".to_string()),
            _ => {
                let text = if arg == "-p" { "port" } else { arg.strip_prefix("--")? };
                let (name, value) = text.split_once('=').map_or((text, None), |(k,v)| (k, Some(v)));
                match name {
                    "predict" | "family" | "port" | "bind-server" | "ssh" => {
                        let value = match value { Some(v) => v.to_string(), None => { at += 1; args.get(at)?.clone() } };
                        (name, value)
                    }
                    "no-ssh-pty" if value.is_none() => (name, String::new()),
                    _ => return None,
                }
            }
        };
        options.insert(name.to_string(), value);
        at += 1;
    }
    let host = args.get(at)?.clone();
    if host.is_empty() { return None; }
    if let Some(port) = options.get("port") {
        crate::udp::bind::ports(port).ok()?;
    }
    if options.get("family").is_some_and(|v| !["inet", "inet6"].contains(&v.as_str()))
        || options.get("predict").is_some_and(|v| v != "never")
        || options.get("bind-server").is_some_and(|v| v != "ssh" && v != "any" && v.parse::<std::net::IpAddr>().is_err()) { return None; }
    Some(Mosh { host, command: args[at+1..].to_vec(), options })
}

/// The viewer's own numbers on its host's route, which an attached viewer shares with the app (its parent local's): its
/// calls count up from `CALLS` (the app's count up from 1, the parent's own from relay::RESERVED), and its two objects
/// of each part it opens are the top of the object space (the app counts its own up from 1).
pub const CALLS: u64 = crate::relay::RESERVED >> 1;
pub(crate) const FIRST: u32 = u32::MAX;
const SECOND: u32 = FIRST - 1;
const _: () = assert!(SECOND == crate::relay::VIEWER, "a viewer's own objects are the ones the relay leaves it");

/// The CLI's generated-command client. The same ordered envelopes run over SSH and UDP.
pub struct Client {
    pub remote: crate::relay::Remote,
    pub start: Instant,
    pub serial: u64,
    /// The viewer's own pty values (its objects').
    pub pty: Option<crate::parts::pty::Receiver>,
    pub(crate) mux: Option<crate::parts::MuxReceiver>,
    pub(crate) journal: journal::Journal,
    pub door: Door,
    /// The closes this viewer owes the host: an object it opened, by its open's call, until it closes it or the open is refused.
    pub(crate) owed: std::collections::BTreeMap<u64, messages::api::Command>,
}

impl Client {
    /// Whether what came from the host is this viewer's: all of it with no local connected; else its own calls' results
    /// and what is about its own objects (`FIRST`, `SECOND`), the rest being the app's.
    fn mine(&self, envelope: &messages::api::Envelope) -> bool {
        use messages::api::{Envelope, Notify, notify::{Mux, Pty}};
        if self.door.parent.is_none() { return true; }
        let object = match envelope {
            Envelope::Result(r) => return (CALLS..crate::relay::RESERVED).contains(&r.call),
            Envelope::Notify(n) => match Notify::read(n.part, n.notify, &n.data) {
                Some(Notify::Pty(Pty::State(v))) => Some(v.object),
                Some(Notify::Pty(Pty::Event(v))) => v.object,
                Some(Notify::Pty(Pty::History(v))) => Some(v.object),
                Some(Notify::Mux(Mux::Backends(v))) => Some(v.object),
                Some(Notify::Mux(Mux::Tree(v))) => Some(v.object),
                Some(Notify::Pty(Pty::Root(v)) | Notify::Mux(Mux::Root(v))) => Some(v.object),
                Some(Notify::Pty(Pty::Chunk(v)) | Notify::Mux(Mux::Chunk(v))) => Some(v.object),
                Some(Notify::Pty(Pty::Hashes(v)) | Notify::Mux(Mux::Hashes(v))) => Some(v.object),
                Some(Notify::Pty(Pty::Gone(v)) | Notify::Mux(Mux::Gone(v))) => Some(v.object),
                _ => None,
            },
            _ => None,
        };
        object.is_some_and(|object| object >= SECOND)
    }

    pub(crate) fn observed(&mut self)->journal::Observed<'_,crate::relay::Remote> {
        journal::Observed {link:&mut self.remote,journal:&mut self.journal}
    }

    /// UDP coming up over this client's channel (relay.rs `Trying`) to the host its ssh reached (`peer`); or why not.
    pub(crate) fn trying(&mut self,took:u64,pipe:Option<bool>,peer:Result<std::net::IpAddr,String>)->std::io::Result<Result<crate::relay::Trying,Option<String>>> {
        let now=ms(self.start);
        if self.journal.client.is_none() {
            // This is a separate random public nonce, never the transport's encryption key.
            self.journal.client = Some(crate::udp::key::Key::random()?.to_string());
        }
        let client = self.journal.client.clone();
        crate::relay::Trying::new(&mut self.observed(),now,took,pipe,peer,client)
    }

    pub fn send<C: messages::api::Call>(&mut self, params: C::Params) -> std::io::Result<u64> { self.call(C::command(params)) }

    /// An open whose object this viewer holds until `close` (the open's call) or `release`, unless the host refuses it.
    pub(crate) fn open(&mut self, open: messages::api::Command, close: messages::api::Command) -> std::io::Result<u64> {
        let call = self.call(open)?;
        self.owed.insert(call, close);
        Ok(call)
    }

    /// Close what an open (its call) made, if this viewer still holds it and its door is open.
    pub(crate) fn close(&mut self, call: u64) -> std::io::Result<()> {
        match self.owed.remove(&call) { Some(command) if !self.door.closed => self.call(command).map(drop), _ => Ok(()) }
    }

    /// Close every object this viewer still holds.
    pub(crate) fn release(&mut self) -> std::io::Result<()> {
        for call in self.owed.keys().copied().collect::<Vec<_>>() { self.close(call)?; }
        Ok(())
    }

    fn call(&mut self, command: messages::api::Command) -> std::io::Result<u64> {
        use crate::surface::Link as _;
        let (part, id) = command.id();
        let call = self.serial;
        self.serial = call.checked_add(1).expect("CLI call numbers exhausted");
        let envelope = messages::api::Envelope::Call(messages::api::EnvelopeCall {
            route: 0, call, part, command: id, params: command.encoded(),
        });
        let envelope = match &mut self.pty { Some(pty) => pty.relay(envelope, ms(self.start)), None => Some(envelope) };
        let envelope = envelope.and_then(|e| match &mut self.mux { Some(mux) => mux.relay(e), None => Some(e) });
        if let Some(envelope) = envelope {
            let now=ms(self.start);
            self.observed().send(now, vec![envelope])?;
        }
        Ok(call)
    }

    /// The login says its state to its local (`Door`).
    fn say(&mut self, notice: &messages::api::Notify) -> std::io::Result<()> {
        self.door.say(&mut self.journal, ms(self.start), notice)
    }

    /// One pass, waiting on the host, the door and the caller's descriptors: this viewer's own envelopes (the app's
    /// relayed both ways); None when the host ends.
    pub fn poll(&mut self, extra: &[(std::os::fd::RawFd, bool)], deadline: Option<u64>) -> std::io::Result<Option<(Vec<messages::api::Envelope>, Vec<(bool, bool)>)>> {
        use crate::surface::Link as _;
        let now = ms(self.start);
        if let Some(pty) = &mut self.pty {
            let mut calls = Vec::new();
            pty.recover(now, |route, command, params| {
                let call = self.serial;
                self.serial = call.checked_add(1).expect("CLI call numbers exhausted");
                calls.push(messages::api::Envelope::Call(messages::api::EnvelopeCall {
                    route, call, part: messages::api::commands::PtyOpen::PART, command, params,
                }));
                call
            });
            let calls = calls.into_iter().filter_map(|e| pty.relay(e, now)).collect::<Vec<_>>();
            if !calls.is_empty() {
                self.observed().send(now, calls)?;
            }
        }
        let mut fds=self.remote.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
        let count = fds.len();
        let door=self.door.descriptors().into_iter().map(|(fd,r,w)|Ok((fd.host()?,r,w))).collect::<std::io::Result<Vec<_>>>()?;
        let shared = count + door.len();
        fds.extend(door);
        fds.extend(extra.iter().map(|&(fd,w)|(fd,true,w)));
        let mut drawing = self.pty.as_mut().map_or_else(Vec::new, |p| p.draw(now));
        let wait = self.remote.deadline(now).into_iter().chain(self.door.parent.as_ref().and_then(|p| p.deadline(now)))
            .chain(self.pty.as_ref().and_then(|p| p.deadline())).chain(deadline)
            .chain((!drawing.is_empty()).then_some(now)).min().map(|d| d.saturating_sub(now));
        let ready = io::wait_on(&fds, wait);
        let now = ms(self.start);
        let asked = self.door.step(now, &ready[count..shared]);
        let mut direct = Vec::new();
        for envelope in asked {
            match &envelope {
                messages::api::Envelope::Call(c) if (CALLS..crate::relay::RESERVED).contains(&c.call)
                    || self.door.recovery.is_some() && (c.part,c.command)==(messages::api::commands::SshHost::PART,messages::api::commands::SshHost::ID) => direct.push(envelope),
                _ => match &mut self.door.held { Some(held) => held.push(envelope), None => direct.push(envelope) },
            }
        }
        // Its local's own udp.open and udp.close (relay.rs OWN: taking the route over) name this login's discovery
        // namespace, the same server, unless the local names the route's own (a Reconnect's route this login took over
        // is on the Reconnect's server: its objects are there). The app's own (its calls) keep theirs: what it opens it
        // closes as it opened it.
        for envelope in &mut direct {
            use messages::api::{Call as _, commands::{UdpClose, UdpOpen}, UdpCloseParams, UdpOpenParams};
            let messages::api::Envelope::Call(c) = envelope else { continue };
            let client = self.journal.client.clone();
            let params = match (c.route, c.call, c.part, c.command) {
                (0, crate::relay::OWN, UdpOpen::PART, UdpOpen::ID) => UdpOpenParams::decode(&c.params).map(|p| UdpOpenParams { client: p.client.or(client), ..p }.encoded()),
                (0, crate::relay::OWN, UdpClose::PART, UdpClose::ID) => UdpCloseParams::decode(&c.params).map(|p| UdpCloseParams { client: p.client.or(client), ..p }.encoded()),
                _ => None,
            };
            if let Some(params) = params { c.params = params; self.door.took = (c.part == UdpOpen::PART && c.command == UdpOpen::ID).then_some(false); }
        }
        if !direct.is_empty() { self.observed().send(now,direct)?; }
        self.door.timed(&mut self.journal, now, self.remote.report().and_then(|r| r.rtt))?;
        let got = match self.observed().receive(now, &ready[..count])? {
            Some(got) => {
                let (mine, theirs): (Vec<_>, Vec<_>) = got.into_iter().partition(|e| self.mine(e));
                for e in &theirs {
                    if let messages::api::Envelope::Result(r) = e && (r.route, r.call) == (0, crate::relay::OWN) && self.door.took == Some(false) {
                        self.door.took = matches!(r.outcome, messages::api::Outcome::Ok(_)).then_some(true);
                    }
                }
                if !theirs.is_empty() && let Some(parent) = &mut self.door.parent && parent.send(now, theirs.into_iter().map(door::hosted).collect()).is_err() { self.door.parent = None; }
                Some(mine)
            }
            None => None,
        };
        let mut calls = Vec::new();
        let result = got.map(|got| {
            for e in &got {
                if let messages::api::Envelope::Result(r) = e && !matches!(r.outcome, messages::api::Outcome::Ok(_)) { self.owed.remove(&r.call); }
            }
            let got: Vec<_> = if let Some(mux) = &mut self.mux {
                got.into_iter().flat_map(|e| mux.heard(crate::surface::route(&e).unwrap_or(0), e, |route, command, params| {
                    let call = self.serial;
                    self.serial = call.checked_add(1).expect("CLI call numbers exhausted");
                    calls.push(messages::api::Envelope::Call(messages::api::EnvelopeCall { route, call, part: messages::api::commands::MuxOpen::PART, command, params }));
                    call
                })).collect()
            } else { got };
            let got = if let Some(pty) = &mut self.pty {
                got.into_iter().flat_map(|e| pty.heard(crate::surface::route(&e).unwrap_or(0), e, now)).collect()
            } else { got };
            drawing.extend(got);
            if let Some(pty) = &mut self.pty { drawing.extend(pty.draw(now)); }
            (drawing, ready[shared..].to_vec())
        });
        if !calls.is_empty() {
            self.observed().send(now, calls)?;
        }
        Ok(result)
    }
}

/// A generated pty value as the renderer's native snapshot. Rows use term's existing row codec, wholly in Rust;
/// nothing from the old frame surface is sent on the link.
pub fn snapshot(state: &messages::api::PtyState) -> std::io::Result<term::Snapshot> {
    let broken = || std::io::Error::new(std::io::ErrorKind::InvalidData, "the pty's drawing state does not read");
    // A host's state builds a terminal of its size here: past any a helper makes (65535 a side is gigabytes).
    if crate::parts::pty::grid(state.cols, state.rows) != (state.cols, state.rows) { return Err(broken()) }
    if state.lines.len() > usize::from(state.rows) { return Err(broken()) }
    if let Some(p) = &state.prediction && !crate::parts::pty::valid_prediction(state, p) { return Err(broken()) }
    if let Some(c) = &state.cursor && (c.x >= state.cols || c.y >= state.rows) { return Err(broken()) }
    let mut result = crate::parts::pty::snapshot_frame(state);
    result.frame.version = 1;
    let d = &mut result.frame.display;
    let flags = &state.flags;
    d.blink = state.cursor.as_ref().is_some_and(|c| c.blink);
    if let Some(c) = &state.cursor {
        (d.x, d.y) = (c.x, c.y);
        d.shape = *[term::Shape::Block, term::Shape::Underline, term::Shape::Bar].get(c.shape.0 as usize).ok_or_else(broken)?;
    }
    d.modes = term::Modes {
        cursor_keys: state.cursor_keys, keypad: state.keypad, backarrow: state.backarrow,
        bracketed_paste: state.bracketed_paste, focus: state.focus, kitty: state.kitty,
        modify_other_keys: state.modify_other_keys, reverse: flags.reverse, alternate_scroll: flags.alternate_scroll,
        alt_esc: state.alt_esc, paste_events: state.paste_events, numlock: state.numlock,
        shift: flags.shift, mouse: *[term::MouseEvents::None, term::MouseEvents::X10, term::MouseEvents::Normal, term::MouseEvents::Button, term::MouseEvents::Any].get(state.mouse.0 as usize).ok_or_else(broken)?,
        mouse_format: *[term::MouseFormat::X10, term::MouseFormat::Utf8, term::MouseFormat::Sgr, term::MouseFormat::Urxvt, term::MouseFormat::SgrPixels].get(state.mouse_format.0 as usize).ok_or_else(broken)?,
        ..term::Modes::default()
    };
    let rgb = |c: &messages::api::PtyRgb| (c.red, c.green, c.blue);
    result.meta.foreground = state.foreground.as_ref().map(rgb);
    result.meta.background = state.background.as_ref().map(rgb);
    result.meta.cursor = state.cursor_color.as_ref().map(rgb);
    result.meta.palette = state.palette.iter().map(|c| (c.index, (c.red, c.green, c.blue))).collect();
    for (buffer, rows) in result.buffers.iter_mut().enumerate() {
        for y in 0..usize::from(state.rows) {
            let line = match state.lines.get(y).filter(|_| buffer == usize::from(flags.alt)) {
                Some(encoded) => line(encoded)?,
                None => term::Line::new(usize::from(state.cols), term::Color::Default),
            };
            if line.cells.len() != usize::from(state.cols) { return Err(broken()) }
            let id = (buffer * usize::from(state.rows) + y + 1) as u64;
            rows.push(term::Row { id, version: 1, line });
        }
    }
    Ok(result)
}

/// Both live rows and sealed history use the same generated row and Term codec.
pub(crate) fn line(line: &messages::api::PtyLine) -> std::io::Result<term::Line> {
    use messages::api::PtyColor;
    let broken = || std::io::Error::new(std::io::ErrorKind::InvalidData, "the pty's row does not read");
    if line.cols > crate::parts::pty::GRID { return Err(broken()); }
    let written = line.runs.iter().try_fold(0u16, |acc, r| acc.checked_add(r.length)).ok_or_else(broken)?;
    let color = |c: &PtyColor| match c {
        PtyColor::Default => Some(messages::Color::Default),
        PtyColor::Index(i) => Some(messages::Color::Index(*i)),
        PtyColor::Rgb(c) => Some(messages::Color::Rgb(messages::Rgb { red: c.red, green: c.green, blue: c.blue })),
        _ => None,
    };
    let attrs = line.attrs.iter().map(|a| {
        let on = [a.style.bold, a.style.faint, a.style.italic, a.style.blink, a.style.inverse, a.style.invisible, a.style.strike, a.style.overline];
        let flags = on.into_iter().enumerate().fold(0, |flags, (bit, on)| flags | u16::from(on) << bit) | a.underline.0 << 8 | a.semantic.0 << 12;
        Some(messages::Attr { flags, fg: color(&a.fg)?, bg: color(&a.bg)?, underline: color(&a.underline_color)?,
            link: a.link.as_ref().map(|l| messages::Hyperlink { id: l.id.clone(), uri: l.uri.clone() }) })
    }).collect::<Option<Vec<_>>>().ok_or_else(broken)?;
    let line = messages::Line { columns: line.cols, written, wrapped: line.wrapped,
        text: line.text.clone(), attrs, runs: line.runs.iter().map(|r| messages::Run { length: r.length, attr: r.attr }).collect(), prompt: messages::PromptMark(line.prompt.0) };
    let mut decoded = term::frames::read([messages::Frame::Row(Default::default(), line)]).ok_or_else(broken)?;
    let (_, term::Unit::Row(decoded)) = decoded.pop().ok_or_else(broken)? else { unreachable!("a row decodes as a row") };
    Ok(decoded.line)
}

/// One range in flight and at most one decoded page waiting for the terminal. A growing tail is read only from
/// the last received position; closing each sealed object also withdraws its retry state on the server.
#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct History {
    next: Option<u64>,
    start: u64,
    end: u64,
    ranges: Vec<messages::api::PtyHistoryRange>,
    reflow: Vec<messages::api::PtyHistoryRange>,
    holds: bool,
    runs: u64,
    waiting: Option<(u64, messages::api::PtyHistoryRange, u64)>,
    failed: Option<u64>,
    lines: std::collections::VecDeque<term::Line>,
}

impl History {
    fn view(&mut self, state: &messages::api::PtyState) {
        self.next.get_or_insert(state.history_start);
        self.start = state.history_start;
        self.end = state.history_end;
        self.ranges.clone_from(&state.history_blocks);
        // Existing sync log policy: only a new run seen after receiving history copies what this viewer holds.
        // The first run remains owed in full, even when another catalog arrives after its first page.
        let seen = self.runs;
        const REFLOW_LIMIT: usize = 1 << 16;
        for range in state.history_reflow.iter().filter(|range| range.start >= seen) {
            self.runs = self.runs.max(range.start.saturating_add(1));
            if self.holds && self.reflow.len() < REFLOW_LIMIT { self.reflow.push(range.clone()); }
        }
        self.reflow.retain(|range| range.end > self.start);
    }

    fn open(&mut self, client: &mut Client, pane: u16, version: u64, cols: u16) -> std::io::Result<()> {
        use messages::api::{commands, PtyHistoryParams, PtyHistoryRange};
        if self.waiting.is_some() || self.failed == Some(version) || self.lines.len() > 1 { return Ok(()); }
        let Some(mut next) = self.next else { return Ok(()) };
        if next < self.start {
            let mut marker = term::Term::new(term::Config { cols, rows: 1, scrollback: 0, ..Default::default() });
            marker.feed(format!("\x1b[2m[{} lines of history not received]\x1b[0m", self.start - next).as_bytes());
            self.lines.push_back(marker.snapshot().buffers[0][0].line.clone());
            next = self.start;
        }
        for range in &self.reflow {
            if range.start <= next && next < range.end { next = range.end; }
        }
        self.next = Some(next);
        let Some(range) = self.ranges.iter().find(|range| range.end > next) else { return Ok(()) };
        let start = next.max(range.start);
        let end = self.reflow.iter().filter(|range| range.start > next).fold(range.end, |end, range| end.min(range.start)).min(start.saturating_add(4096));
        let range = PtyHistoryRange { start, end };
        let call = client.open(commands::PtyHistory::command(PtyHistoryParams { object: SECOND, pane, range: range.clone() }), commands::PtyClose::command(messages::api::PtyCloseParams { object: SECOND }))?;
        self.waiting = Some((call, range, version));
        Ok(())
    }

    fn reject(&mut self, call: u64) -> bool {
        if self.waiting.as_ref().is_none_or(|(id, _, _)| *id != call) { return false; }
        self.failed = self.waiting.take().map(|(_, _, version)| version);
        true
    }

    fn heard(&mut self, history: &messages::api::PtyHistoryUpdate, client: &mut Client) -> std::io::Result<()> {
        if history.object != SECOND || self.waiting.as_ref().is_none_or(|(_, range, _)| *range != history.history.range) { return Ok(()); }
        // A sealed history range holds every row within the page bound; a host's that does not is no answer.
        if let Err(why) = crate::parts::pty::hosted_history(&history.history) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why));
        }
        if history.history.lines.len() > 4096 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "the host's history page exceeds the page limit"));
        }
        self.lines.extend(history.history.lines.iter().map(line).collect::<std::io::Result<Vec<_>>>()?);
        self.holds |= !history.history.lines.is_empty();
        self.next = Some(history.history.range.end);
        let (call, ..) = self.waiting.take().expect("checked above");
        client.close(call)
    }

    fn draw(&mut self, shown: &term::Snapshot, target: &term::Target, finished: bool) -> Vec<u8> {
        let (cols, rows) = (shown.frame.display.cols, shown.frame.display.rows);
        let mut count = self.lines.len().min(usize::from(rows.saturating_sub(1).max(1)));
        // The renderer sets a wrap by writing into the following row. Keep that lookahead even across pages.
        if !finished && count == self.lines.len() && self.next.is_some_and(|next| next < self.end) && self.lines.back().is_some_and(|line| line.wrapped) { count = count.saturating_sub(1); }
        if count == 0 { return Vec::new(); }
        let lookahead = self.lines[count - 1].wrapped.then(|| self.lines.get(count).cloned().unwrap_or_else(|| shown.buffers[0][0].line.clone()));
        let lines = self.lines.drain(..count).chain(lookahead.clone()).collect::<Vec<_>>();
        let mut screen = term::Term::new(term::Config { cols, rows: lines.len() as u16, scrollback: 0, ..Default::default() }).snapshot();
        screen.frame.display.modes = shown.frame.display.modes.clone();
        screen.meta = shown.meta.clone();
        for (row, mut line) in screen.buffers[0].iter_mut().zip(lines) {
            let cols = usize::from(cols);
            if line.cells.len() > cols && line.cells[cols].wide == term::Wide::Tail { line.cells[cols - 1] = term::Cell::default(); }
            line.cells.resize(cols, term::Cell::default());
            row.line = line;
        }
        // Moved from the existing driver's Drawing: paint the top rows, scroll them into the terminal's history,
        // then restore the live screen. On a one-row terminal the lookahead itself performs that scroll.
        let mut out = b"\x1b[?2026h".to_vec();
        blank(&mut out, rows.min(screen.frame.display.rows));
        out.extend(term::render(None, &screen, target, &term::Config::default()));
        out.extend(format!("\x1b[{rows};1H").as_bytes());
        let scrolled = usize::from(rows == 1 && lookahead.is_some());
        out.extend(std::iter::repeat_n(b'\n', count - scrolled));
        blank(&mut out, rows);
        out.extend(term::render(None, shown, target, &term::Config::default()));
        out.extend(b"\x1b[?2026l");
        out
    }
}

/// Per-row erasure avoids putting the old screen into the receiving terminal's history (as ED can do).
fn blank(out: &mut Vec<u8>, rows: u16) { blank_from(out, 0, rows) }

/// Erases rows `kept + 1` to `rows` in place (1-based), leaving the first `kept`.
fn blank_from(out: &mut Vec<u8>, kept: u16, rows: u16) {
    for y in kept.saturating_add(1)..=rows { out.extend(format!("\x1b[{y};1H\x1b[2K").as_bytes()); }
    out.extend(b"\x1b[H");
}

/// The rows at the top of `screen` a launching terminal keeps on handback: erased (as a host pane's first rows are when
/// the app gave it its local rows as blanks, pty.open's above, R7) and above the cursor, on the primary screen. The
/// launching terminal still shows its own rows there, which the host never had (docs/security.md): they are left, not
/// erased, and `render(None)` writes nothing on an erased row.
fn kept(screen: &term::Snapshot) -> u16 {
    if screen.frame.display.alt { return 0 }
    let rows = screen.buffers[0].iter().take(usize::from(screen.frame.display.y))
        .take_while(|row| row.line.attrs.is_empty() && row.line.cells.iter().all(|cell| cell.text == 0)).count();
    u16::try_from(rows).unwrap_or(0)
}

/// The first frame takes over a terminal that may still show the launching shell.
fn terminal_takeover(rows: u16, shared: bool, kept: u16) -> Vec<u8> {
    let mut out = Vec::new();
    if !shared {
        out.push(b'\r');
        out.extend(std::iter::repeat_n(b'\n', usize::from(rows)));
    }
    // render(None) models a blank receiver. Even when the app already kept these
    // rows in the remote pane, the launching terminal still holds its old local cells.
    // Erase those in place, without scrolling another copy into its history; a shared
    // handback leaves the `kept` rows the host holds only as blanks (`kept`).
    blank_from(&mut out, if shared { kept.min(rows) } else { 0 }, rows);
    out
}

/// Captures in the CLI integration tests are parsed by the same terminal library as a real receiving terminal.
#[allow(non_upper_case_globals)]
pub const __TESTS: fn(&[u8]) -> (term::Snapshot, Vec<term::Line>) = |bytes| {
    let mut terminal = term::Term::new(term::Config::default());
    terminal.feed(bytes);
    let history = terminal.scrollback(0).map(|unit| match unit {
        term::Unit::Scrollback { line, .. } => line,
        _ => unreachable!("scrollback returns rows"),
    }).collect();
    (terminal.snapshot(), history)
};

/// Create a native pane through the same commands as an attached parent, with an optional shell command.
pub(crate) fn create(client: &mut Client, command: Option<String>, environment: Option<Vec<String>>, notes: &std::os::fd::OwnedFd) -> std::io::Result<(u16, u64)> {
    use messages::api::{self as a, Call, Envelope, Outcome, commands as c};
    client.mux = Some(crate::parts::MuxReceiver::default());
    let call=client.send::<c::MuxCreate>(a::MuxCreateParams { parent:0,axis:None,directory:None,wait:command.is_some(),command,login:Some(true),detached:false,environment })?;
    for _ in 0.. {
        let Some((got,_))=client.poll(&[(notes.as_raw_fd(),false)],None)? else{return Err(std::io::ErrorKind::UnexpectedEof.into())};
        if interop::sys::caught(notes).into_iter().any(|signal|signal!=interop::sys::SIGWINCH){return Err(std::io::ErrorKind::Interrupted.into())}
        for envelope in got {
            if let Envelope::Result(result)=envelope && result.call==call {
                let Outcome::Ok(bytes)=result.outcome else{return Err(std::io::Error::other(format!("helper login failed: {:?}",result.outcome)))};
                let pane=c::MuxCreate::read_result(&bytes).ok_or_else(||std::io::Error::other("mux.create result does not read"))?.pane;
                client.open(c::MuxOpen::command(a::MuxOpenParams{ features: None,object:SECOND,key:a::MuxKey::Pane(a::MuxKeyPane{id:pane})}),c::MuxClose::command(a::MuxCloseParams{object:SECOND}))?;
                return Ok((pane,0));
            }
        }
    }
    unreachable!("the login wait ends with its result or connection")
}

/// A host pane's event as a terminal tells it on (term's `Event::render`): a notification (OSC 777), a clipboard written
/// (OSC 52 with its text; none: cleared); nothing for the rest (a paste asked for, a prompt's steps, a size are this
/// viewer's own).
fn told(what: &messages::api::PtyHappened) -> Vec<u8> {
    use messages::api::PtyHappened as H;
    match what {
        // The host's text never carries a control into this terminal (term's osc_text), nor its selection anything but one.
        H::Notify(n) => format!("\x1b]777;notify;{};{}\x1b\\", term::osc_text(&n.title), term::osc_text(&n.body)).into_bytes(),
        H::Copy(c) if c.contents.is_empty() => format!("\x1b]52;{};\x1b\\", term::selection(c.location)).into_bytes(),
        H::Copy(c) => c.contents.iter().find(|d| d.mime == "text/plain")
            .map(|d| format!("\x1b]52;{};{}\x1b\\", term::selection(c.location), term::base64::encode(&d.data)).into_bytes()).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// One ordinary terminal as a viewer of the remote helper: draw generated pty state and send raw input. In a pane of a
/// local the same (the pane is the host's shell, as ssh run in it was), the app sharing the host's route (`Door`).
pub(crate) fn terminal(client: &mut Client, command: Option<String>, environment: Option<Vec<String>>, opened: messages::api::SshOpened) -> std::io::Result<Disposition> {
    terminal_at(client, command, environment, opened, None)
}

pub(crate) fn terminal_at(client: &mut Client, command: Option<String>, environment: Option<Vec<String>>, opened: messages::api::SshOpened, pane:Option<u16>) -> std::io::Result<Disposition> {
    use messages::api::{self as a, Envelope, Outcome, commands as c, notify};
    client.pty = Some(crate::parts::pty::Receiver::default());
    let notes = interop::sys::catch(&[interop::sys::SIGWINCH, interop::sys::SIGHUP, interop::sys::SIGTERM, interop::sys::SIGCONT])?;
    let (pane, mut tree) = if let Some(pane)=pane {
        client.mux=Some(crate::parts::MuxReceiver::default());
        client.open(c::MuxOpen::command(a::MuxOpenParams{features:None,object:SECOND,key:a::MuxKey::Pane(a::MuxKeyPane{id:pane})}),c::MuxClose::command(a::MuxCloseParams{object:SECOND}))?;
        (pane,0)
    }else{create(client, command, environment, &notes)?};
    if let Some(held) = client.door.held.take() && !held.is_empty() {
        use crate::surface::Link as _;
        let now = ms(client.start);
        client.observed().send(now, held)?;
    }
    let resize = |client: &mut Client| -> std::io::Result<()> {
        let (cols, rows) = interop::sys::size(0).unwrap_or((80, 24));
        client.send::<c::MuxResize>(a::MuxResizeParams { node: pane, cols, rows })?;
        Ok(())
    };
    resize(client)?;
    client.send::<c::MuxFocus>(a::MuxFocusParams { pane: Some(pane) })?;
    client.send::<c::MuxShow>(a::MuxShowParams { pane, shown: true, at: ms(client.start) })?;
    let view = client.open(c::PtyOpen::command(a::PtyOpenParams { object: FIRST, pane, grid: None, above: None }), c::PtyClose::command(a::PtyCloseParams { object: FIRST }))?;
    let mut raw = interop::sys::Raw::enter(0)?;
    // Its local hears the host pane it shows (its login terminal; clients started in it open in the pane's place) once
    // what is typed in it goes there as typed: raw, the pane open (as the old helper said its login shell had started,
    // no sooner). Said before, typing could reach this terminal still cooked (a line, its Return made a newline).
    let query = client.send::<c::MuxProcess>(a::MuxProcessParams { pane })?;
    let mut opened = a::SshOpened { terminal: Some(pane), ..opened };
    let mut said = Some(a::Notify::Ssh(notify::Ssh::Opened(opened.clone())));
    let (mut identity, mut attached) = (false, false);
    let mut input = File::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let mut output = File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    io::nonblocking(output.as_raw_fd())?;
    // The viewer takes its terminal over: what it showed (where ssh was typed) scrolls into its history, as it stayed
    // above ssh run there, and its rows are erased (render's first frame draws on a blank screen). With its first
    // frame, not before: while its local's view shows the login's pane (`Door::views`: the app draws it in the tab
    // itself, on from the rows its local pane shows, pty.open's above) it draws nothing, and those rows stay. A local
    // that shares the host's route can open that view once it heard of the pane (ssh.opened): the first frame waits
    // `HOLD` for it, no longer (a tab that stays on this pane shows the host's shell here, as before).
    const HOLD: u64 = 250;
    let mut heard: Option<u64> = None;
    let rows = interop::sys::size(0).unwrap_or((80, 24)).1;
    let takeover = terminal_takeover(rows, false, 0);
    let mut sharing = false;
    let (mut shown, mut newest, mut pending, mut title, mut version) = (None, None, Vec::new(), String::new(), 0);
    let (mut history, mut ended, mut changed, mut handed, mut status) = (History::default(), false, 0, false, None);
    let mut alive = true;
    let mut detached = false;
    let target = term::Target { clusters: false, wcwidth: true, spacer: false, scroll: false, graphics: false, pointer: false, ..term::Target::FULL };
    let signals = |client: &mut Client, alive: &mut bool| -> std::io::Result<Option<i32>> {
        for signal in interop::sys::caught(&notes) {
            if signal == interop::sys::SIGWINCH { resize(client)?; }
            else if signal != interop::sys::SIGCONT {
                if signal == interop::sys::SIGHUP { *alive = false; }
                return Ok(Some(128 + signal));
            }
        }
        Ok(None)
    };
    let flush = |client: &mut Client, output: &mut File, pending: &mut Vec<u8>, alive: &mut bool| -> std::io::Result<Option<i32>> {
        if !interop::sys::Foreground::owns(output.as_raw_fd()) { return Ok(None); }
        match client.journal.flush(output, pending) {
            Ok(()) => Ok(None),
            Err(error) => match signals(client, alive)? {
                Some(status) => Ok(Some(status)),
                None => Err(error),
            },
        }
    };
    // `takeover` None: a shared handback's, which leaves the rows the host holds only as blanks (`kept`).
    let draw = |mut next: term::Snapshot, shown: &mut Option<term::Snapshot>, pending: &mut Vec<u8>, title: &str, takeover: Option<&[u8]>| {
        if shown.is_none() {
            match takeover { Some(takeover) => pending.extend(takeover), None => pending.extend(terminal_takeover(rows, true, kept(&next))) }
        }
        if next.frame.display.alt && let Some(previous) = shown.as_ref().filter(|p| (p.frame.display.cols, p.frame.display.rows) == (next.frame.display.cols, next.frame.display.rows)) {
            next.buffers[0] = previous.buffers[0].clone();
        }
        next.meta.title = title.to_owned();
        let bytes = term::render(shown.as_ref(), &next, &target, &term::Config::default());
        if !bytes.is_empty() { pending.extend(b"\x1b[?2026h"); pending.extend(bytes); pending.extend(b"\x1b[?2026l"); }
        *shown = Some(next);
    };
    let result = (|| -> std::io::Result<i32> { for _ in 0.. {
        if let Some(status) = signals(client, &mut alive)? { return Ok(status); }
        raw.update()?;
        let foreground=interop::sys::Foreground::owns(input.as_raw_fd());
        if foreground&&let Some(status) = flush(client, &mut output, &mut pending, &mut alive)? { return Ok(status); }
        let relayed = client.door.relays && client.door.parent.is_some();
        let waiting = relayed && shown.is_none() && heard.is_none_or(|at| ms(client.start) < at + HOLD);
        let shared = relayed && client.door.views.values().any(|shown| *shown == pane);
        // The app continued its local rows in this pane (pty.open's above, as blank rows). On handback this final
        // screen replaces the launching terminal's rows below those still blank here (`kept`); scrolling them first
        // would duplicate them.
        if shared { sharing = true; }
        let quiet = waiting || shared;
        if foreground&&!quiet&&pending.is_empty() && let Some(next) = newest.take() {
            draw(next, &mut shown, &mut pending, &title, (!sharing).then_some(&takeover[..]));
            if let Some(status) = flush(client, &mut output, &mut pending, &mut alive)? { return Ok(status); }
        }
        let now = ms(client.start);
        if foreground&&let Some(screen) = &shown {
            history.open(client, pane, version, screen.frame.display.cols)?;
            // The existing driver's policy: history follows a settled display frame (60 Hz), or a four-screen
            // backlog. Drain the terminal's own output queue too, so live output never waits behind a history flood.
            let due = now >= changed + 16 || history.lines.len() > 4 * usize::from(screen.frame.display.rows);
            if !screen.frame.display.alt && pending.is_empty() && due && io::queued(output.as_raw_fd()) == 0 {
                pending.extend(history.draw(screen, &target, false));
                if let Some(status) = flush(client, &mut output, &mut pending, &mut alive)? { return Ok(status); }
            }
        }
        // Its pane's program's exit status is this terminal's, as ssh exits with its remote shell's.
        if ended && (!foreground||(history.next.is_none_or(|next| next >= history.end) && history.waiting.is_none() && history.lines.is_empty() && pending.is_empty())) { return Ok(status.unwrap_or(0)); }
        let deadline = (foreground&&shown.as_ref().is_some_and(|s| !s.frame.display.alt && !history.lines.is_empty())).then_some(now + 16);
        let deadline = [deadline, heard.filter(|_| waiting).map(|at| at + HOLD)].into_iter().flatten().min();
        let extra = [(if ended||!foreground { -1 } else { input.as_raw_fd() }, false), (if pending.is_empty()||!foreground { -1 } else { output.as_raw_fd() }, true), (notes.as_raw_fd(), false)];
        let Some((got, ready)) = client.poll(&extra, deadline)? else { return Err(std::io::ErrorKind::UnexpectedEof.into()) };
        // Cancellation cannot replace a program exit already received on this view.
        let canceled = |e: &Envelope| matches!(e,Envelope::Notify(n)if n.route==0&&matches!(a::Notify::read(n.part,n.notify,&n.data),Some(a::Notify::Ssh(notify::Ssh::Ended(s)))if s.route==0));
        if client.door.closed || got.iter().any(canceled) {
            let closed = client.door.closed;
            client.door.closed = true;
            if !closed {
                for envelope in got.iter().take_while(|e| !canceled(e)) {
                    if let Envelope::Notify(n) = envelope
                        && let Some(a::Notify::Pty(notify::Pty::State(s))) = a::Notify::read(n.part,n.notify,&n.data)
                        && n.route == 0 && s.object == FIRST && s.version > version {
                        (version, ended, status) = (s.version, s.state.is_none(), s.status);
                        if let Some(state) = s.state.or(s.final_state) { history.view(&state); newest = Some(snapshot(&state)?); }
                    } else if let Envelope::Notify(n) = envelope
                        && n.route == 0 && let Some(a::Notify::Pty(notify::Pty::History(block))) = a::Notify::read(n.part,n.notify,&n.data) {
                        history.heard(&block, client)?;
                    }
                }
            }
            return Ok(status.filter(|_| ended).unwrap_or(130));
        }
        // Final close wins over a detach in the same pass. Neither reads keys or sends housekeeping after it.
        if client.door.recovery.as_ref().is_some_and(|state|state.phase==Phase::Detaching) {
            detached=true;
            return Ok(0);
        }
        if let Some(status) = signals(client, &mut alive)? { return Ok(status); }
        if ready[0].0&&interop::sys::Foreground::owns(input.as_raw_fd()) {
            let mut bytes = vec![0; 65536];
            let count = input.read(&mut bytes)?;
            if count == 0 { alive = false; client.journal.bytes(true, &[])?; return Ok(0); }
            bytes.truncate(count);
            client.journal.bytes(true, &bytes)?;
            client.send::<c::PtySend>(a::PtySendParams { object: FIRST, bytes })?;
        }
        for envelope in got {
            if let Envelope::Result(r) = &envelope {
                if r.call == query {
                    identity = true;
                    opened.shell = match &r.outcome { Outcome::Ok(bytes) => c::MuxProcess::read_result(bytes).and_then(|p| p.process), _ => None };
                    said = Some(a::Notify::Ssh(notify::Ssh::Opened(opened.clone())));
                }
                if r.call == view && matches!(r.outcome, Outcome::Ok(_)) { attached = true; }
                if identity && attached && let Some(notice) = said.take() {
                    client.say(&notice)?;
                    heard.get_or_insert(ms(client.start));
                }
            }
            match envelope {
                // A prune can race a range open: nothing opened (nothing to close); wait for a newer view/catalog.
                Envelope::Result(r) if !matches!(r.outcome, Outcome::Ok(_)) && history.reject(r.call) => {}
                // Only its own view failing ends it: a refused housekeeping call (a feature the app withdrew) leaves the shell.
                Envelope::Result(r) if !matches!(r.outcome, Outcome::Ok(_)) && r.call == view => return Err(std::io::Error::other(format!("helper command failed: {:?}", r.outcome))),
                Envelope::Notify(n) => match a::Notify::read(n.part, n.notify, &n.data) {
                    Some(a::Notify::Pty(notify::Pty::State(s))) if s.object == FIRST && s.version > version => {
                        (version, ended, status) = (s.version, s.state.is_none(), s.status);
                        let Some(state) = s.state.or(s.final_state) else { continue; };
                        history.view(&state);
                        changed = ms(client.start);
                        newest = Some(snapshot(&state)?);
                    }
                    Some(a::Notify::Pty(notify::Pty::History(block))) => history.heard(&block, client)?,
                    // A host program's notification or clipboard write, told to this terminal as a terminal tells it
                    // (term's Event::render): the pane it shows hears it as from a program of its own.
                    Some(a::Notify::Pty(notify::Pty::Event(e))) if e.object == Some(FIRST) => pending.extend(told(&e.what)),
                    Some(a::Notify::Mux(notify::Mux::Tree(s))) if s.object == SECOND && s.version > tree => {
                        tree = s.version;
                        let Some(p) = s.tree.sessions.iter().flat_map(|s| &s.windows).flat_map(|w| &w.panes).find(|p| p.id == pane) else { continue; };
                        // A verified backend client is a physical handoff, independently
                        // of whether this viewer chose to hide its launching pane.
                        // Its local hides the pane it shows as the host hides this one (ssh_opened.hidden), both ways.
                        if p.hidden != handed {
                            handed = p.hidden;
                            opened.hidden = Some(handed);
                            let notice = a::Notify::Ssh(notify::Ssh::Opened(a::SshOpened { hidden: Some(handed), ..opened.clone() }));
                            if said.is_some() { said = Some(notice); } else { client.say(&notice)?; }
                        }
                        if p.title != title { title = p.title.clone(); if newest.is_none() { newest = shown.clone(); } }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    } unreachable!("terminal viewer loop ended") })();
    // Raw owns saved modes, not the descriptor. A lost terminal ends that mode
    // ownership too: Darwin rejects F_SETFL on its revoked slave with ENOTTY.
    if alive { drop(raw); } else { std::mem::forget(raw); }
    let drawn = (|| -> std::io::Result<()> {
    if !alive { return Ok(()); }
    io::blocking(output.as_raw_fd())?;
    if !interop::sys::Foreground::owns(output.as_raw_fd()) { return Ok(()); }
    let drained = (|| -> std::io::Result<()> {
        let written = output.write_all(&pending);
        pending.clear();
        written?;
        if let Some(screen) = &shown {
            for _ in 0.. {
                if !interop::sys::Foreground::owns(output.as_raw_fd()) { return Ok(()); }
                let bytes = history.draw(screen, &target, true);
                if bytes.is_empty() { break; }
                output.write_all(&bytes)?;
            }
        }
        Ok(())
    })();
    if !interop::sys::Foreground::owns(output.as_raw_fd()) { return drained; }
    if let Some(next) = newest.take() { draw(next, &mut shown, &mut pending, &title, (!sharing).then_some(&takeover[..])); }
    // The renderer restores the same complete mode set it mirrors; a kitty push here would retain remote flags.
    if let Some(mut reset) = shown.clone() {
        let defaults = term::Term::new(term::Config::default()).snapshot().frame.display;
        reset.frame.display.modes = defaults.modes;
        reset.frame.display.alt = false;
        reset.frame.display.visible = true;
        reset.frame.display.blink = defaults.blink;
        reset.frame.display.shape = defaults.shape;
        pending.extend(term::render(shown.as_ref(), &reset, &target, &term::Config::default()));
    }
    let reset = output.write_all(&pending).and_then(|()| output.write_all(b"\x1b[0m"));
    drained.and(reset)
    })();
    drop((input, output));
    // A detached carrier ends with what it held; otherwise the view closes what it opened.
    if !detached { client.release()?; }
    result.and_then(|code| drawn.map(|()| if detached { Disposition::Detached } else { Disposition::Exited(code) }))

}
