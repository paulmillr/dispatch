//! SSH integration capabilities, moved from core/helper/login.rs and the old permission reduction boundary.
//! None belongs only to the app's local helper. A remote starts with an empty set; permission.set replaces it.
use crate::{parts::Part, surface::Out};
use messages::api::{self, Call, Envelope, Outcome, PermissionGrant, commands, command, notify};
use std::{cell::RefCell, collections::{BTreeMap, BTreeSet, VecDeque}, rc::Rc};
#[cfg(feature = "local")]
use super::helper::Helper;

pub type Grants = Rc<RefCell<Option<BTreeSet<String>>>>;
pub(crate) mod ssh;

/// SSHIntegrationScope(configuration:) from Dispatch/SSH/SSHIntegrationPolicy.swift. Preserve every resolved
/// option and its order; only line endings are normalized for hashing. Presentation has a separate scope.
pub(crate) fn consent(scope: &api::SshDestination, value: &str) -> Option<api::SshDestination> {
    if !scope.executable.starts_with('/') || scope.destination.is_empty() || value.len() > 1_048_576 { return None }
    // Swift splits Characters: CRLF is one character and does not end a line at a lone LF separator.
    let lines = value.split_inclusive('\n').fold(vec![String::new()], |mut lines, piece| {
        lines.last_mut().expect("one line at least").push_str(piece);
        if !piece.ends_with("\r\n") { lines.push(String::new()); }
        lines
    });
    let users: Vec<&str> = lines.iter().map(|line| line.strip_suffix('\n').filter(|_| !line.ends_with("\r\n")).unwrap_or(line)).filter(|line| !line.is_empty()).filter_map(|line| {
        let mut fields = line.trim_start().splitn(2, char::is_whitespace);
        (fields.next()?.eq_ignore_ascii_case("user")).then(|| fields.next()).flatten()
    }).collect();
    let [account] = users[..] else { return None };
    if account.is_empty() { return None }
    // SSHInvocation.supports(configuration:): private masters and remote commands cannot be safely wrapped.
    let fields: BTreeMap<_, _> = value.lines().filter_map(|line| {
        let mut fields = line.trim_start().splitn(2, char::is_whitespace);
        Some((fields.next()?.to_ascii_lowercase(), fields.next()?.trim().to_ascii_lowercase()))
    }).collect();
    if !fields.contains_key("hostname") || [
        ("controlmaster", &["false", "no"][..]), ("controlpath", &["none"]), ("controlpersist", &["no", "0"]),
        ("remotecommand", &["none"]), ("sessiontype", &["default"]), ("stdinnull", &["no"]),
        ("forkafterauthentication", &["no"]), ("requesttty", &["auto", "yes", "force"]),
    ].into_iter().any(|(key, allowed)| fields.get(key).is_some_and(|value| !allowed.contains(&value.as_str()))) { return None }
    let fingerprint = messages::sha256::hash(value.replace("\r\n", "\n").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    Some(api::SshDestination { account: Some(account.into()), configuration_fingerprint: Some(fingerprint), options: Vec::new(), ..scope.clone() })
}

mod policy;
pub(crate) use policy::{capability, notified, permits, pipe, release, required};

/// Finder staging operations are local. SSH file.write admits only checked writes and archive publication.
pub(crate) fn local_file_operation(part: u16, id: u16) -> bool {
    part == commands::FilesWrite::PART && matches!(id, commands::FilesMkdir::ID | commands::FilesMove::ID | commands::FilesRemove::ID)
}

#[cfg(test)]
pub(crate) fn allowed(grants: &Grants, part: u16, id: u16, params: &[u8]) -> bool { permits(grants, capability(part, id, params, false)) }


struct Change { call: u64, grant: PermissionGrant, removed: Vec<String>, cancelled: bool, started: bool }

pub struct Permission {
    grants: Grants, queue: VecDeque<Change>,
    /// Maximum authorized at login or takeover. The active set may change within it.
    ceiling: Option<BTreeSet<String>>,
    #[cfg(feature = "local")]
    helper: Helper,
    #[cfg(feature = "local")]
    searched: bool,
    #[cfg(feature = "local")]
    attachments: std::path::PathBuf,
}

impl Permission {
    #[cfg(feature = "local")]
    pub fn new(helper: Helper, peer: crate::surface::Peer) -> std::io::Result<Self> {
        let grants = helper.policy();
        if peer != crate::surface::Peer::App { *grants.borrow_mut() = Some(BTreeSet::new()); }
        let searched=peer!=crate::surface::Peer::Ssh||helper.native().borrow().startup.context()?.mode.is_some();
        Ok(Self { grants, queue: VecDeque::new(), ceiling: None, attachments:super::chat::attachments::root(&helper.storage()), helper, searched })
    }
    #[cfg(not(feature = "local"))]
    pub fn new(peer: crate::surface::Peer) -> Self {
        Self { grants: Rc::new(RefCell::new((peer != crate::surface::Peer::App).then(BTreeSet::new))), queue: VecDeque::new(), ceiling: None }
    }
}

impl Part for Permission {
    /// An epoch another client's discovery authorized starts with no grant and no ceiling, until its own permission.set.
    /// One this connection's own `udp.open` was issued (`kept`: the grant in force when that call was admitted) is the
    /// same principal's: the grant and the ceiling become what both allowed, never more (that call needed udp, so a
    /// grant was set); a change still queued applies under it. No pass runs with an empty grant then, so what the
    /// connection was allowed is not withdrawn (its state, its calls in flight) only to be given back.
    fn restarted(&mut self, kept: Option<&BTreeSet<String>>) {
        let Some(kept) = kept else {
            self.ceiling = None;
            self.queue.clear();
            if let Some(grants) = self.grants.borrow_mut().as_mut() { grants.clear(); }
            return;
        };
        let mut grants = self.grants.borrow_mut();
        let Some(current) = grants.as_mut() else { return };
        current.retain(|capability| kept.contains(capability));
        self.ceiling = Some(current.clone());
        for change in &mut self.queue { change.grant.capabilities.retain(|capability| current.contains(capability)); }
    }
    #[cfg(feature = "local")]
    fn reduce(&mut self,call:u64,_removed:&[String],phase:super::Reduction,_now:u64,_out:&mut Out)->std::io::Result<bool>{
        if phase!=super::Reduction::Release{return Ok(true)}
        if self.searched{return Ok(true)}
        let relevant=|name:&str|["backend.register","tmux.pane","herdr.start","agent.submit","hooks.configure"].contains(&name);
        let Some(change)=self.queue.front().filter(|change|change.call==call)else{return Ok(true)};
        if !change.grant.capabilities.iter().any(|name|relevant(name)&&self.queue.iter().all(|pending|pending.grant.capabilities.contains(name))){return Ok(true)}
        let tape=self.helper.tape();
        // Older recordings predate this optional grant-time resource and retain their recorded program lookups.
        if tape.replaying()&&!tape.holds("permission/path"){self.searched=true;return Ok(true)}
        self.helper.native().borrow_mut().search()?;self.searched=true;Ok(true)
    }
    #[cfg(feature = "local")]
    fn attachment(&self,path:&[u8])->bool {
        std::str::from_utf8(path).is_ok_and(|path|super::chat::attachments::stored(&self.attachments,path).is_some())
    }
    fn id(&self) -> u16 { commands::PermissionSet::PART }
    fn permissions(&self) -> Option<Grants> { Some(self.grants.clone()) }
    fn call(&mut self, call: u64, id: u16, params: &[u8], _now: u64, out: &mut Out) {
        if id != commands::PermissionSet::ID { return out.result(0, call, Outcome::Unsupported) }
        let Some(grant) = PermissionGrant::decode(params) else { return out.error(0, call, "permission.set params do not read") };
        if self.grants.borrow().is_none() { return out.error(0, call, "Only an SSH grant can be set") }
        let mut requested: BTreeSet<_> = grant.capabilities.into_iter().collect();
        // The authenticated opener sets the ceiling before exposing the route.
        // A subsequent change may restore a disabled capability within that grant.
        let ceiling = self.ceiling.get_or_insert_with(|| requested.clone());
        requested.retain(|capability| ceiling.contains(capability));
        let grant = PermissionGrant { capabilities: requested.iter().cloned().collect() };
        let removed = {
            let mut current=self.grants.borrow_mut();
            let current=current.as_mut().expect("SSH grant checked above");
            let removed=current.difference(&requested).cloned().collect();
            current.retain(|capability| requested.contains(capability));
            removed
        };
        let objects = out.objects.clone(); out.envelopes.retain(|e| notified(&self.grants, &objects, e));
        self.queue.push_back(Change { call, grant, removed, cancelled:false, started:false });
    }
    fn deadline(&self, now: u64) -> Option<u64> { self.queue.front().is_some_and(|change| !change.started).then_some(now) }
    fn reduction(&mut self) -> Option<(u64, Vec<String>)> { self.queue.front_mut().map(|change| { change.started=true; (change.call,change.removed.clone()) }) }
    fn reduced(&mut self, call: u64, result:Result<(),String>, _now: u64, out: &mut Out) {
        if !self.queue.front().is_some_and(|change| change.call==call) { return }
        let change=self.queue.pop_front().expect("head checked");
        if result.is_ok() && !change.cancelled {
            let mut current: BTreeSet<_>=change.grant.capabilities.iter().cloned().collect();
            for pending in &self.queue { current.retain(|capability| pending.grant.capabilities.contains(capability)); }
            *self.grants.borrow_mut()=Some(current);
        }
        let objects = out.objects.clone(); out.envelopes.retain(|envelope| notified(&self.grants,&objects,envelope));
        let effective=PermissionGrant { capabilities:self.grants.borrow().as_ref().expect("SSH grant").iter().cloned().collect() };
        out.notify(0, &api::Notify::Permission(notify::Permission::Changed(effective.clone())));
        match result {
            Err(error)=>out.error(0,call,error),
            Ok(()) if change.cancelled=>out.error(0,call,"cancelled"),
            Ok(())=>out.result(0,call,Outcome::Ok(effective.encoded())),
        }
    }
    fn close(&mut self,_reason:super::Close,_now:u64,_out:&mut Out)->std::io::Result<bool> {
        for change in &mut self.queue { change.cancelled=true; }
        Ok(self.queue.is_empty())
    }
    fn end(&mut self, _now: u64) { self.queue.clear(); }
    fn cancel(&mut self, call: u64, _now: u64, _out: &mut Out) -> bool {
        let Some(change)=self.queue.iter_mut().find(|change| change.call==call && !change.cancelled) else { return false };
        change.cancelled=true;
        true
    }
}

#[cfg(all(test, feature = "local"))]
#[path = "permission.test.rs"]
mod tests;
#[cfg(test)]
pub(crate) mod fixture;
