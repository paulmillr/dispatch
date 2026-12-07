//! Raw store I/O only. Transactions apply the pure store on BOTH live and replay paths.
use super::super::write::{self, Expected, Guard};
use super::{
    Error, storage,
    store::{self, Answer, Op, Owner, Record},
};
use crate::{tape::Tape, value};
use std::{
    fs,
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
pub(super) fn random(tape: &Tape, section: &str) -> io::Result<u64> {
    tape.fact(
        section,
        "random",
        Vec::new(),
        || {
            let mut bytes = [0; 8];
            fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
            Ok(bytes.to_vec())
        },
        |bytes| {
            Ok(u64::from_le_bytes(
                bytes.try_into().map_err(|_| io::ErrorKind::InvalidData)?,
            ))
        },
    )
}
pub(super) fn prepare(tape: &Tape, section: &str, directory: &Path) -> io::Result<Owner> {
    tape.call(
        section,
        "directory",
        value::bytes(directory.as_os_str().as_bytes()).encoded(),
        || {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
            Ok(Vec::new())
        },
    )?;
    let pid = tape.fact(
        section,
        "pid",
        Vec::new(),
        || Ok(value::unsigned(std::process::id().into()).encoded()),
        |bytes| {
            value::view(&value::read(bytes)?)
                .unsigned()
                .and_then(|v| v.try_into().ok())
                .ok_or_else(|| io::ErrorKind::InvalidData.into())
        },
    )?;
    let observed =
        crate::process::observed::Observed::new(tape.clone(), format!("{section}/owner"));
    let process = observed.identity(pid)?;
    Ok(Owner {
        pid,
        start: [process.seconds, process.microseconds],
        token: random(tape, section)?,
    })
}
fn guard(m: &fs::Metadata) -> io::Result<Guard> {
    let ns = |s: i64, n: i64| {
        s.checked_mul(1_000_000_000)
            .and_then(|s| s.checked_add(n))
            .ok_or(io::ErrorKind::InvalidData)
    };
    Ok(Guard {
        kind: Some(if m.is_file() {
            messages::api::FilesKind::FILE
        } else if m.is_dir() {
            messages::api::FilesKind::DIRECTORY
        } else {
            messages::api::FilesKind::OTHER
        }),
        size: Some(m.size()),
        device: Some(m.dev()),
        inode: Some(m.ino()),
        modified_ns: Some(ns(m.mtime(), m.mtime_nsec())?),
        changed_ns: Some(ns(m.ctime(), m.ctime_nsec())?),
    })
}
struct Private {
    bytes: Vec<u8>,
    before: Meta,
    after: Meta,
}
struct Meta {
    revision: messages::api::FilesRevision,
    uid: u32,
    mode: u32,
    links: u64,
}
impl Meta {
    fn of(m: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            revision: revision(guard(m)?),
            uid: m.uid(),
            mode: m.mode(),
            links: m.nlink(),
        })
    }
    fn encoded(&self) -> messages::api::SystemValue {
        value::map(vec![
            ("revision", value::bytes(&self.revision.encoded())),
            ("uid", value::unsigned(self.uid.into())),
            ("mode", value::unsigned(self.mode.into())),
            ("links", value::unsigned(self.links)),
        ])
    }
    fn decode(v: value::View<'_>) -> io::Result<Self> {
        Ok(Self {
            revision: messages::api::FilesRevision::decode(
                v.get("revision")
                    .and_then(value::View::bytes)
                    .ok_or(io::ErrorKind::InvalidData)?,
            )
            .ok_or(io::ErrorKind::InvalidData)?,
            uid: v
                .get("uid")
                .and_then(value::View::unsigned)
                .and_then(|v| v.try_into().ok())
                .ok_or(io::ErrorKind::InvalidData)?,
            mode: v
                .get("mode")
                .and_then(value::View::unsigned)
                .and_then(|v| v.try_into().ok())
                .ok_or(io::ErrorKind::InvalidData)?,
            links: v
                .get("links")
                .and_then(value::View::unsigned)
                .ok_or(io::ErrorKind::InvalidData)?,
        })
    }
}
fn private(path: &Path) -> io::Result<Option<Private>> {
    let flags = if cfg!(target_vendor = "apple") {
        0x100 | 4
    } else if cfg!(target_arch = "aarch64") {
        0x8000 | 0x800
    } else {
        0x20000 | 0x800
    };
    let mut file = match fs::File::options()
        .read(true)
        .custom_flags(flags)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = file.metadata()?;
    let mut bytes = Vec::new();
    // Bound the physical read; all metadata decisions are repeated by read() on replay.
    if before.is_file() && before.size() <= store::LIMIT {
        Read::by_ref(&mut file)
            .take(store::LIMIT + 1)
            .read_to_end(&mut bytes)?;
    }
    let after = file.metadata()?;
    Ok(Some(Private {
        bytes,
        before: Meta::of(&before)?,
        after: Meta::of(&after)?,
    }))
}
fn revision(g: Guard) -> messages::api::FilesRevision {
    messages::api::FilesRevision {
        kind: g.kind.unwrap(),
        size: g.size.unwrap(),
        device: g.device.unwrap(),
        inode: g.inode.unwrap(),
        modified_ns: g.modified_ns.unwrap(),
        changed_ns: g.changed_ns.unwrap(),
    }
}
fn read(tape: &Tape, section: &str, path: &Path) -> io::Result<Option<(Vec<u8>, Guard)>> {
    let file = tape.fact(
        section,
        "read",
        value::bytes(path.as_os_str().as_bytes()).encoded(),
        || {
            Ok(match private(path)? {
                None => value::null(),
                Some(file) => value::map(vec![
                    ("bytes", value::bytes(&file.bytes)),
                    ("before", file.before.encoded()),
                    ("after", file.after.encoded()),
                ]),
            }
            .encoded())
        },
        |bytes| {
            let v = value::read(bytes)?;
            let v = value::view(&v);
            if v.is_null() {
                return Ok(None);
            }
            Ok(Some(Private {
                bytes: v
                    .get("bytes")
                    .and_then(value::View::bytes)
                    .ok_or(io::ErrorKind::InvalidData)?
                    .to_vec(),
                before: Meta::decode(v.get("before").ok_or(io::ErrorKind::InvalidData)?)?,
                after: Meta::decode(v.get("after").ok_or(io::ErrorKind::InvalidData)?)?,
            }))
        },
    )?;
    let Some(file) = file else { return Ok(None) };
    let uid = crate::process::observed::Observed::new(tape.clone(), format!("{section}/account"))
        .uid()?;
    let (before, after) = (&file.before, &file.after);
    if before.revision != after.revision
        || (before.uid, before.mode, before.links) != (after.uid, after.mode, after.links)
        || before.uid != uid
        || before.mode & 0o077 != 0
        || before.links != 1
        || before.revision.kind != messages::api::FilesKind::FILE
        || before.revision.size != file.bytes.len() as u64
        || before.revision.size > store::LIMIT
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The stored queue is not private or changed during reading",
        ));
    }
    Ok(Some((file.bytes, Guard::from(file.before.revision))))
}
pub(super) type Result = (std::result::Result<Answer, Error>, Option<Option<Record>>);
pub(super) fn change(tape: &Tape, section: &str, path: PathBuf, empty: Record, op: Op) -> Result {
    for _ in 0..8 {
        let opened = match read(tape, section, &path) {
            Ok(v) => v,
            Err(e) => return (Err(storage(e)), None),
        };
        let current = match &opened {
            Some((bytes, _)) => match Record::decode(bytes) {
                Ok(record)
                    if record.harness == empty.harness && record.session == empty.session =>
                {
                    Some(record)
                }
                Ok(_) => {
                    return (
                        Err(storage("the stored queue belongs to another conversation")),
                        None,
                    );
                }
                Err(e) => return (Err(e), None),
            },
            None => None,
        };
        let mut next = current.clone().unwrap_or_else(|| empty.clone());
        let answer = match next.apply(&op) {
            Ok(v) => v,
            Err(e) => return (Err(e), Some(current)),
        };
        if current.as_ref() == Some(&next) || current.is_none() && next.empty() {
            return (Ok(answer), Some(current));
        }
        let bytes = match next.encode() {
            Ok(bytes) => bytes,
            Err(e) => return (Err(e), None),
        };
        let expected = opened
            .as_ref()
            .map_or(Expected::Absent, |(_, g)| Expected::Same(*g));
        let args = value::map(vec![
            ("path", value::bytes(path.as_os_str().as_bytes())),
            ("remove", value::boolean(next.empty())),
            ("bytes", value::bytes(&bytes)),
            ("mode", value::unsigned(0o600)),
            (
                "expected",
                opened.as_ref().map_or_else(value::null, |(_, guard)| {
                    value::bytes(&revision(*guard).encoded())
                }),
            ),
            (
                "before",
                opened
                    .as_ref()
                    .map_or_else(value::null, |(b, _)| value::bytes(b)),
            ),
        ])
        .encoded();
        let result = tape.call(section, "write", args, || {
            let old = opened.as_ref().map(|(b, _)| b.as_slice());
            if next.empty() {
                write::remove(&path, expected, old)?;
            } else {
                write::write(&path, &bytes, 0o600, expected, None, old)?;
            }
            Ok(Vec::new())
        });
        match result {
            Ok(_) => return (Ok(answer), Some((!next.empty()).then_some(next))),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::StaleNetworkFileHandle
                        | io::ErrorKind::AlreadyExists
                        | io::ErrorKind::NotFound
                ) =>
            {
                continue;
            }
            Err(e) => return (Err(storage(e)), None),
        }
    }
    (Err(storage("other helpers kept changing it")), None)
}
