//! The shared helper's in-process SSH client: the app's engine (Mobile/Transport's Swift SSHEngine) behind a C ABI,
//! and key inspection.

mod engine;
mod error;
mod keys;
mod mldsa;

pub use engine::{AuthOutcome, BoxFuture, ConnectOptions, Engine, ExecEvents, Exit, HostKey, Key, Login, Prompt, Resizer, Session,
    SessionEvents, Shell, SignCallback, Site, Table, exec, terminal};
pub use engine::{dispatch_helper_ssh_engine, dispatch_ssh_auth_done, dispatch_ssh_connected, dispatch_ssh_disconnected, dispatch_ssh_exited,
    dispatch_ssh_host_key, dispatch_ssh_key_parsed, dispatch_ssh_opened, dispatch_ssh_prompt, dispatch_ssh_sign, dispatch_ssh_stderr};
pub use error::{Code, Failure};
pub use keys::inspect;
pub(crate) use keys::{Cache, signer_blob};
pub(crate) use engine::{Slot, block_on};

#[cfg(target_os = "ios")]
#[path = "../platform.rs"]
pub(crate) mod platform;
