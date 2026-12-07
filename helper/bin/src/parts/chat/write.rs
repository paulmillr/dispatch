//! Checked settings publication, moved from core's system.rs and api/plugin.rs.
use messages::api::{FilesKind as FileKind, FilesRevision as Metadata};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIdentity { pub device: u64, pub inode: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expected { Any, Absent, Same(Guard) }
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
#[path = "write_native.rs"]
pub(crate) mod native;
#[cfg(test)]
#[path = "write_race.test.rs"]
mod races;
#[cfg(test)]
#[path = "write.test.rs"]
mod tests;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Guard {
    pub kind: Option<FileKind>,
    pub size: Option<u64>,
    pub device: Option<u64>,
    pub inode: Option<u64>,
    pub modified_ns: Option<i64>,
    pub changed_ns: Option<i64>,
}

impl Guard {
    pub fn matches(&self, m: &Metadata) -> bool {
        self.kind.is_none_or(|v| v == m.kind)
            && self.size.is_none_or(|v| v == m.size)
            && self.device.is_none_or(|v| v == m.device)
            && self.inode.is_none_or(|v| v == m.inode)
            && self.modified_ns.is_none_or(|v| v == m.modified_ns)
            && self.changed_ns.is_none_or(|v| v == m.changed_ns)
    }
}

impl From<Metadata> for Guard {
    fn from(m: Metadata) -> Self {
        Guard {
            kind: Some(m.kind),
            size: Some(m.size),
            device: Some(m.device),
            inode: Some(m.inode),
            modified_ns: Some(m.modified_ns),
            changed_ns: Some(m.changed_ns),
        }
    }
}

fn random(bytes: &mut [u8]) -> io::Result<()> {
    File::open("/dev/urandom")?.read_exact(bytes)
}

pub(crate) fn write(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    expected: Expected,
    expected_parent: Option<FileIdentity>,
    authorized: Option<&[u8]>,
) -> io::Result<()> {
    replace(
        path,
        bytes,
        mode,
        expected,
        expected_parent,
        authorized,
        native::exchange,
    )
}

fn replace(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    expected: Expected,
    expected_parent: Option<FileIdentity>,
    authorized: Option<&[u8]>,
    exchange: impl FnOnce(&File, &std::ffi::OsStr, &std::ffi::OsStr) -> io::Result<()>,
) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let parent = native::directory(parent, expected)?;
    if expected_parent.is_some_and(|identity| {
        let current = parent.metadata().ok();
        current.is_none_or(|value| value.dev() != identity.device || value.ino() != identity.inode)
    }) {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let original = checked(&parent, name, expected)?;
    let before = original
        .as_ref()
        .map(|original| contents(&parent, name, original, false))
        .transpose()?;
    if matches!(expected, Expected::Same(_)) && before.as_deref() != authorized {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    // This name is visible in the destination directory for the duration of the write. It must not be
    // predictable: in a shared writable directory another account could otherwise pre-create it, make
    // the write fail, and become the object an unconditional error cleanup removes. O_EXCL in
    // native::open still handles an accidental collision; replay never executes the recorded job.
    let mut nonce = [0u8; 16];
    random(&mut nonce)?;
    let temporary = std::ffi::OsString::from(format!(
        ".dispatch-{}.tmp",
        nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ));
    let mut created = false;
    let mut stranded = false;
    let result = (|| {
        let mut file = native::open(&parent, &temporary, Some(mode))?;
        created = true;
        // Internal checked writes preserve the managed file's mode and group. A files.write request
        // supplies a parent identity and its explicit/default mode is the copy's mode.
        if let Some(original) = &original
            && expected_parent.is_none()
        {
            file.set_permissions(std::fs::Permissions::from_mode(original.mode() & 0o7777))?;
            std::os::unix::fs::fchown(&file, None, Some(original.gid()))?;
        }
        file.write_all(&bytes)?;
        file.sync_all()?;
        match expected {
            Expected::Same(_) => {
                // The swap is the check-and-publish transaction: `temporary` now names the exact object
                // displaced from the target. If it is not the authorized one, put both names back.
                exchange(&parent, &temporary, name)?;
                // The exchange itself changes ctime. Check the exact displaced inode and bytes instead;
                // ctime is still required by the pre-publication guard and must stay stable during either read.
                let displaced = contents(
                    &parent,
                    &temporary,
                    original.as_ref().expect("Same has an original"),
                    true,
                )
                .and_then(|bytes| {
                    if Some(&bytes) == before.as_ref() {
                        Ok(())
                    } else {
                        Err(io::Error::from_raw_os_error(native::ESTALE))
                    }
                });
                if let Err(error) = displaced {
                    if let Err(restore) = native::exchange(&parent, &temporary, name) {
                        stranded = true;
                        return Err(io::Error::other(format!(
                            "checked write found a changed target and could not restore it: {restore}; original remains at {}",
                            temporary.to_string_lossy()
                        )));
                    }
                    return Err(error);
                }
                native::remove(&parent, &temporary)?;
            }
            Expected::Absent => native::publish(&parent, &temporary, name, false)?,
            Expected::Any => native::publish(&parent, &temporary, name, true)?,
        }
        Ok(())
    })();
    // Never unlink a collision that native::open did not create. This is also why `created` is set
    // immediately after the exclusive open, before any later operation can fail.
    if result.is_err() && created && !stranded {
        let _ = native::remove(&parent, &temporary);
    }
    result
}

fn contents(
    parent: &File,
    name: &std::ffi::OsStr,
    original: &std::fs::Metadata,
    exchanged: bool,
) -> io::Result<Vec<u8>> {
    let mut guard = Guard::from(metadata(original.clone())?);
    if exchanged {
        guard.changed_ns = None;
    }
    let mut file = native::open(parent, name, None)?;
    let current = file.metadata()?;
    let before = metadata(current.clone())?;
    if !current.is_file()
        || !guard.matches(&before)
        || (current.mode(), current.uid(), current.gid())
            != (original.mode(), original.uid(), original.gid())
    {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(before.size.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let after = file.metadata()?;
    if bytes.len() as u64 != before.size
        || metadata(after.clone())? != before
        || (after.mode(), after.uid(), after.gid())
            != (current.mode(), current.uid(), current.gid())
    {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    Ok(bytes)
}

/// The metadata now at `path` if it meets `expected` (Any: unchecked, None); see Expected.
fn checked(
    parent: &File,
    name: &std::ffi::OsStr,
    expected: Expected,
) -> io::Result<Option<std::fs::Metadata>> {
    if expected == Expected::Any {
        return Ok(None);
    }
    // Anything there, whatever it is, is not absent: opening it would fail on a symlink or socket instead.
    if expected == Expected::Absent {
        return match native::exists(parent, name)? {
            true => Err(io::Error::from_raw_os_error(native::EEXIST)),
            false => Ok(None),
        };
    }
    let current = match native::open(parent, name, None).and_then(|file| file.metadata()) {
        Ok(m) => Some(m),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    match (expected, current) {
        (Expected::Absent, None) => Ok(None),
        (Expected::Absent, Some(_)) => Err(io::Error::from_raw_os_error(native::EEXIST)),
        (Expected::Same(guard), Some(m))
            if m.is_file()
                && Guard {
                    kind: guard.kind,
                    size: guard.size,
                    device: guard.device,
                    inode: guard.inode,
                    modified_ns: guard.modified_ns,
                    changed_ns: guard.changed_ns,
                }
                .matches(&metadata(m.clone())?) =>
        {
            Ok(Some(m))
        }
        _ => Err(io::Error::from_raw_os_error(native::ESTALE)),
    }
}

fn metadata(value: std::fs::Metadata) -> io::Result<Metadata> {
    let kind = if value.is_file() {
        FileKind::FILE
    } else if value.is_dir() {
        FileKind::DIRECTORY
    } else if value.file_type().is_symlink() {
        FileKind::SYMLINK
    } else {
        FileKind::OTHER
    };
    Ok(Metadata {
        kind,
        size: value.len(),
        device: value.dev(),
        inode: value.ino(),
        modified_ns: (i128::from(value.mtime()) * 1_000_000_000 + i128::from(value.mtime_nsec())).try_into().map_err(|_| io::ErrorKind::InvalidData)?,
        changed_ns: (i128::from(value.ctime()) * 1_000_000_000 + i128::from(value.ctime_nsec())).try_into().map_err(|_| io::ErrorKind::InvalidData)?,
    })
}

/// Move the authorized object aside atomically before inspecting or removing it.
/// A concurrent replacement at the public name is never unlinked or overwritten.
pub(crate) fn remove(path: &Path, expected: Expected, authorized: Option<&[u8]>) -> io::Result<()> {
    if !matches!(expected, Expected::Same(_)) { return Err(io::ErrorKind::InvalidInput.into()); }
    let parent = native::directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?, expected)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let original = checked(&parent, name, expected)?.ok_or(io::ErrorKind::NotFound)?;
    if contents(&parent, name, &original, false)?.as_slice() != authorized.ok_or(io::ErrorKind::InvalidInput)? {
        return Err(io::Error::from_raw_os_error(native::ESTALE));
    }
    let mut nonce = [0; 16]; random(&mut nonce)?;
    let temporary = std::ffi::OsString::from(format!(".dispatch-{}.tmp", nonce.iter().map(|b|format!("{b:02x}")).collect::<String>()));
    native::publish(&parent, name, &temporary, false)?;
    let valid = contents(&parent, &temporary, &original, true).and_then(|bytes| {
        if Some(bytes.as_slice()) == authorized { Ok(()) } else { Err(io::Error::from_raw_os_error(native::ESTALE)) }
    });
    if let Err(error) = valid {
        if let Err(restore) = native::publish(&parent, &temporary, name, false) {
            return Err(io::Error::other(format!("checked removal found a changed target and could not restore it: {restore}; displaced object remains at {}", temporary.to_string_lossy())));
        }
        return Err(error);
    }
    native::remove(&parent, &temporary)
}
