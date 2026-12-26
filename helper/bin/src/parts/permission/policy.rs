//! The upstream authorization table, keyed by current typed commands.
use messages::api::{self, commands, command, Call, Envelope};
use messages::api::permission_capability_names as cap;
use std::{cell::RefCell, collections::{BTreeMap, BTreeSet}, rc::Rc};

/// An explicit carrier or UDP feature opt-out keeps every other approved feature on SSH.
pub(crate) fn pipe(grants: &[String], requested: Option<bool>) -> Option<bool> {
    if !grants.iter().any(|name| name == cap::UDP) { Some(true) } else { requested }
}

pub(crate) fn permits(grants: &Rc<RefCell<Option<BTreeSet<String>>>>, capability: &str) -> bool {
    capability.is_empty()
        || grants
            .borrow()
            .as_ref()
            .is_none_or(|grants| grants.contains(capability))
}

/// The upstream plugin table: file readers/writers and Git are explicit; other plugin methods sample statistics.
pub(crate) fn plugin_required(method: &str) -> &'static str {
    match method {
        "text" | "read" | "list" | "summary" | "pack" | "pack_drop" => cap::FILE_TEXT,
        "write" | "unpack_open" | "unpack_write" | "unpack_close" => cap::FILE_WRITE,
        "branch" | "git" => cap::GIT_READ,
        _ => cap::STATS_SAMPLE,
    }
}

pub(crate) fn required(method: &str) -> &'static str {
    let capability = match method {
        "hello" | "echo" | "permissions.reduce" | "permission.set" => "",
        "plugins.reset" => cap::STATS_SAMPLE,
        "files.text" => plugin_required("text"),
        "files.read" => plugin_required("read"),
        "files.branch" => plugin_required("branch"),
        "files.list" => plugin_required("list"),
        "files.summary" => plugin_required("summary"),
        "files.write" => plugin_required("write"),
        "files.pack" => plugin_required("pack"),
        "files.pack.drop" => plugin_required("pack_drop"),
        "files.unpack.open" => plugin_required("unpack_open"),
        "files.unpack.write" => plugin_required("unpack_write"),
        "files.unpack.close" => plugin_required("unpack_close"),
        "files.git" => plugin_required("git"),
        "installation.install" | "installation.audit" => cap::HOOKS_CONFIGURE,
        // Public agent keys need submission authority; internal process-checked keys also
        // carry an admitted multiplexer controller's protocol, independently of Chat.
        "terminals.keys" => cap::AGENT_SUBMIT,
        "chat.open" | "chat.state" | "chat.page" | "chat.models" | "chat.settings"
        | "chat.tools" | "queue.list" | "launches.list" | "chat.list" | "projects.recent"
        | "attachments.read" | "chat.limits" | "chat.limits.rows" => cap::AGENT_INSPECT,
        "attachments.put" => cap::AGENT_SUBMIT,
        method if method.starts_with("stats.") => cap::STATS_SAMPLE,
        method
            if method.starts_with("chat.")
                || method.starts_with("queue.")
                || method.starts_with("interactions.") =>
        {
            cap::AGENT_SUBMIT
        }
        _ => cap::BACKEND_REGISTER,
    };
    capability
}


/// The new typed methods name the same old capabilities. Native panes are the SSH shell, now owned by local;
/// tmux still checks its own grant in the engine's registered multiplexer.
pub(crate) fn capability(part: u16, id: u16, params: &[u8], attachment: bool) -> &'static str {
    use api::Command::*;
    match api::Command::read(part, id, params) {
        Some(Permission(_)) | Some(Local(_)) | Some(Ssh(command::Ssh::Host(_))) => "",
        // The app's own journal rows: what it did itself, not what a grant gives it.
        Some(System(_)) => "",
        // A release needs no grant, so cleanup survives revocation; it is admitted only for an object the client owns.
        _ if release(part, id, params) => "",
        Some(Stats(_)) => required(cap::STATS_SAMPLE),
        Some(Files(c)) => match c {
            command::Files::Write(_) | command::Files::Save(_) | command::Files::UnpackOpen(_) | command::Files::UnpackWrite(_) | command::Files::UnpackClose(_)
            | command::Files::Mkdir(_) | command::Files::Move(_) | command::Files::Remove(_) => required("files.write"),
            #[cfg(feature = "local")]
            command::Files::Read(_) if attachment => required("attachments.read"),
            _ => required("files.read"),
        },
        Some(Git(_)) => required("files.git"),
        Some(Chat(c)) => match c {
            // Each changes only when this connection's own notifications are sent (upstream notify.pace: no grant).
            command::Chat::Pace(_) | command::Chat::Background(_) => "",
            command::Chat::Setup(_) => required("installation.install"),
            command::Chat::AttachmentPut(_) => required("attachments.put"),
            command::Chat::Side(_) => cap::AGENT_SIDE,
            command::Chat::QueueAdd(_) | command::Chat::QueueEdit(_) | command::Chat::QueueOrder(_)
                | command::Chat::QueueSend(_) | command::Chat::QueueHold(_) | command::Chat::QueueEditing(_)
                | command::Chat::QueueResume(_) => cap::AGENT_QUEUE,
            command::Chat::Open(_) | command::Chat::Launches(_) | command::Chat::Projects(_) | command::Chat::Have(_) | command::Chat::GetHashes(_) | command::Chat::Cancel(_)
                | command::Chat::Get(_) | command::Chat::Limits(_) | command::Chat::LimitsRows(_) => required("chat.open"),
            _ => required("chat.send"),
        },
        // Only the part's connection-owned viewer terminal bypasses shell feature grants at admission.
        Some(Udp(command::Udp::Open(_))) => cap::UDP,
        Some(Udp(command::Udp::Close(_))) => "",
        Some(Mosh(_)) | Some(Pty(_)) | Some(Mux(_)) | Some(Ssh(_)) => cap::SHELL_LIFECYCLE,
        // Malformed or unknown commands retain the part's usual malformed/unsupported result.
        _ => "",
    }
}

/// The one close rule (surface `take`): a release of an object this client owns (`Part::owns_release`) needs no
/// grant; one of an object it does not own is refused. Each part keeps its own object/route map; relays translate
/// object ids per incoming link.
pub(crate) fn release(part: u16, id: u16, params: &[u8]) -> bool {
    use api::Command::*;
    matches!(api::Command::read(part, id, params), Some(Mux(command::Mux::Close(_)) | Chat(command::Chat::Close(_)) | Ssh(command::Ssh::Close(_)) | Pty(command::Pty::Close(_))))
}

/// Whether the client may hear `envelope`: its part's capability, or for an object opened under another one (`objects`:
/// an attachment's read, admitted by attachments.read) that one, as its opening call was.
pub(crate) fn notified(grants: &Rc<RefCell<Option<BTreeSet<String>>>>, objects: &BTreeMap<(u16, u32), &'static str>, envelope: &Envelope) -> bool {
    let Envelope::Notify(n) = envelope else { return true };
    let mut capability = match n.part {
        p if p == commands::StatsGet::PART => cap::STATS_SAMPLE,
        p if p == commands::FilesRead::PART => cap::FILE_TEXT,
        p if p == commands::GitOpen::PART => cap::GIT_READ,
        p if p == commands::ChatOpen::PART => cap::AGENT_INSPECT,
        p if p == commands::MuxOpen::PART => cap::SHELL_LIFECYCLE,
        p if p == commands::SshOpen::PART => cap::SHELL_LIFECYCLE,
        _ => "",
    };
    if !objects.is_empty() { api::Notify::objects(n.part, n.notify, &n.data, &mut |object| if let Some(own) = objects.get(&(n.part, object)) { capability = own }); }
    if n.route != 0 { permits(grants, cap::SHELL_LIFECYCLE) } else { permits(grants, capability) }
}
