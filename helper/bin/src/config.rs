//! Hook configuration roots from explicit native environment captures. No filesystem or ambient environment reads.
use std::{collections::BTreeMap, os::unix::ffi::OsStrExt, path::{Path, PathBuf}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness { Claude, Codex, Pi, Nanocodex }

pub type Environment = BTreeMap<String, PathBuf>;

/// `agent`, when present, has been captured and checked against the bound process generation by the native owner.
/// `directory` is the helper's filesystem working directory; `home` is the account fallback, not an ambient lookup.
pub struct Context<'a> {
    pub own: &'a Environment,
    pub agent: Option<&'a Environment>,
    pub home: Option<&'a Path>,
    pub directory: &'a Path,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Missing, Relative, Encoding, Invalid }

/// The path used by the existing installer, retaining native bytes and filesystem traversal semantics. Only the
/// known no-hook-root installer returns `None`; failed resolution is always an error. Do not use display text as a key.
pub fn resolve(harness: Harness, context: Context<'_>) -> Result<Option<PathBuf>, Error> {
    let selected = context.agent.unwrap_or(context.own);
    let root = match harness {
        Harness::Nanocodex => return Ok(None),
        Harness::Claude => selected.get("CLAUDE_CONFIG_DIR").cloned().or_else(|| {
            selected.get("HOME").map(PathBuf::as_path).or(context.home).map(|home| home.join(".claude"))
        }).ok_or(Error::Missing)?,
        Harness::Codex => {
            let root = selected.get("CODEX_HOME").filter(|path| !path.as_os_str().is_empty()).cloned().or_else(|| {
                context.own.get("HOME").filter(|path| !path.as_os_str().is_empty()).map(|home| home.join(".codex"))
            }).ok_or(Error::Missing)?;
            if root.is_absolute() { root } else {
                if !context.directory.is_absolute() { return Err(Error::Relative); }
                context.directory.join(root)
            }
        }
        Harness::Pi => {
            let home = selected.get("HOME").map(PathBuf::as_path).or(context.home).ok_or(Error::Missing)?;
            let home = home.to_str().ok_or(Error::Encoding)?;
            let configured = selected.get("PI_CODING_AGENT_DIR")
                .map(|path| path.to_str().ok_or(Error::Encoding)).transpose()?.unwrap_or("");
            let directory = if configured.is_empty() { format!("{home}/.pi/agent") }
                else if configured == "~" { home.to_owned() }
                else if let Some(rest) = configured.strip_prefix("~/") { format!("{home}/{rest}") }
                else { configured.to_owned() };
            if directory.len() >= 4096 { return Err(Error::Invalid); }
            PathBuf::from(directory)
        }
    };
    if !root.is_absolute() { return Err(Error::Relative); }
    if root.as_os_str().as_bytes().contains(&0) { return Err(Error::Invalid); }
    Ok(Some(root))
}
