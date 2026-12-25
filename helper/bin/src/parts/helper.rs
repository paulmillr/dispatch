//! The local parts share native process ownership and one permission policy, using only the current protocol.
use std::{cell::RefCell, collections::BTreeSet, io, rc::Rc};

#[derive(Clone)]
pub struct Helper {
    native: Rc<RefCell<crate::native::Native>>,
    chat: Rc<RefCell<crate::parts::chat::Backend>>,
    grants: crate::parts::permission::Grants,
    pub(crate) programs: crate::assemble::Programs,
    timing: crate::timing::Timing,
    remote: bool,
    tape: crate::tape::Tape,
    io: std::sync::Arc<dyn super::files::source::Io>,
    home: std::path::PathBuf,
    storage: std::path::PathBuf,
    access: std::sync::Arc<std::sync::RwLock<()>>,
    packs: super::files::packs::Shared,
}

impl Helper {
    pub fn start(remote: bool, tape: crate::tape::Tape, io: std::sync::Arc<dyn super::files::source::Io>) -> io::Result<Self> {
        Self::on(remote,tape.clone(),io,crate::native::startup::Startup::new(tape))
    }
    pub fn on(remote:bool,tape:crate::tape::Tape,io:std::sync::Arc<dyn super::files::source::Io>,startup:std::rc::Rc<crate::native::startup::Startup>)->io::Result<Self>{
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let paths=tape.call("native/account", "paths", crate::value::null().encoded(), || {
            Ok(crate::value::map(vec![
                ("home",crate::value::bytes(crate::process::home()?.as_os_str().as_bytes())),
                ("programs",crate::value::list(crate::assemble::TYPED.iter().map(|(_,key)|crate::value::text(key)).collect())),
                ("storage",crate::value::bytes(storage()?.as_os_str().as_bytes())),
            ]).encoded())
        })?;
        let paths=crate::value::read(&paths)?;
        let path=|name| -> io::Result<std::path::PathBuf> {
            let bytes=crate::value::view(&paths).get(name).and_then(crate::value::View::bytes).ok_or(io::ErrorKind::InvalidData)?;
            Ok(std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
        };
        // The helper's registered programs determine both the shell startup
        // scripts and chat.launches. Older accounts recorded the original set.
        let programs=crate::assemble::programs(crate::value::view(&paths))?;
        let (home,storage)=(path("home")?,path("storage")?);
        io.private(&crate::parts::chat::attachments::root(&storage))?;
        let grants: crate::parts::permission::Grants = Rc::new(RefCell::new(remote.then(BTreeSet::new)));
        let mut native = crate::native::Native::on(remote, &tape,startup)?;
        native.grants = grants.clone();
        native.programs = programs.clone();
        native.hooks.taped(tape.clone());
        native.initialize(tape.clone(),home.clone(),storage.clone());
        Ok(Self {
            native: Rc::new(RefCell::new(native)),
            chat: Rc::new(RefCell::new(crate::parts::chat::Backend::new())),
            grants, programs,
            timing: Default::default(),
            remote,
            tape,
            io,
            home, storage, access:Default::default(), packs:Default::default(),
        })
    }

    /// The account the app sees: passwd home, plus the login environment's when different (0.1.9 hello).
    pub(crate) fn host_facts(&self)->io::Result<messages::api::SshHost> {
        let mut host=crate::process::host()?;
        if let Some(account)=&mut host.account {
            account.login_home=crate::process::login_home(&account.home,self.native.borrow().startup.login_home()?);
        }
        Ok(host)
    }

    pub fn home(&self) -> std::path::PathBuf { self.home.clone() }
    /// Whether input for Codex is always typed into its terminal, never sent over its App Server
    /// (`DISPATCH_CODEX_INPUT=terminal`; a replay has no environment of its own).
    pub fn codex_terminal(&self) -> bool {
        !self.tape.replaying() && std::env::var_os("DISPATCH_CODEX_INPUT").is_some_and(|value| value == "terminal")
    }
    pub fn storage(&self) -> std::path::PathBuf { self.storage.clone() }
    pub fn access(&self) -> std::sync::Arc<std::sync::RwLock<()>> { self.access.clone() }
    pub(crate) fn packs(&self) -> super::files::packs::Shared { self.packs.clone() }
    pub fn tape(&self) -> crate::tape::Tape { self.tape.clone() }
    pub fn io(&self) -> std::sync::Arc<dyn super::files::source::Io> { self.io.clone() }
    pub fn chat(&self) -> Rc<RefCell<crate::parts::chat::Backend>> { self.chat.clone() }
    pub fn native(&self) -> Rc<RefCell<crate::native::Native>> { self.native.clone() }
    pub fn policy(&self) -> crate::parts::permission::Grants { self.grants.clone() }
    pub fn timing(&self) -> crate::timing::Timing { self.timing.clone() }
    pub fn integration(&self)->crate::startup::Integration { integration(&self.grants,self.remote,&self.programs) }
    pub fn remote(&self) -> bool { self.remote }
    /// The parts' tests' helper: this account's, untaped, on the native filesystem.
    #[cfg(test)]
    pub fn fixture(remote: bool) -> Self {
        // A namespace has its own /tmp: the caller's configured socket root is not there yet.
        if let Some(root) = std::env::var_os("DISPATCH_TEST_ROOT") {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root).unwrap();
        }
        Self::start(remote, Default::default(), std::sync::Arc::new(super::files::source::Native::default())).unwrap()
    }
}

/// The shell integration of a helper with these grants: its typed wrappers (the agents,
/// with hooks.configure), as every shell it starts gets them (Native::prepare).
pub(crate) fn integration(grants:&crate::parts::permission::Grants,remote:bool,registered:&crate::assemble::Programs)->crate::startup::Integration {
    use messages::api::permission_capability_names as cap;
    let programs=crate::assemble::typed(remote).filter(|(_,key)|registered.contains(*key)).filter(|(_,key)|crate::parts::permission::permits(grants,if *key=="herdr"{cap::HERDR_START}else{cap::HOOKS_CONFIGURE})).map(|(p,k)|(p.to_string(),k.to_string())).collect::<Vec<_>>();
    crate::startup::Integration::typed(&programs).native()
}

/// Persistent state has the same fixture override as hook publications and native attachments.
pub fn storage() -> io::Result<std::path::PathBuf> {
    let home=std::env::var_os("DISPATCH_TEST_ROOT").or_else(||std::env::var_os("HOME")).ok_or(io::ErrorKind::NotFound)?;
    Ok(std::path::PathBuf::from(home).join(".dispatch/state"))
}
