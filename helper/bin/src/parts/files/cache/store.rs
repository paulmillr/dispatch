use super::Spec;
use filestates::state::hash::Hash;
use std::{fs::{self, File, FileTimes, OpenOptions}, io::{self, Read, Seek, SeekFrom, Write}, os::unix::fs::{MetadataExt, OpenOptionsExt}, path::{Path, PathBuf}, time::SystemTime};

const MAGIC: &[u8] = b"Dispatch cache\x03";
const DIGEST: usize = 32;
const ROOT: usize = std::mem::size_of::<Hash>();
const NUMBER: usize = std::mem::size_of::<u64>();

pub(super) fn error(kind: io::ErrorKind, message: &str) -> io::Error { io::Error::new(kind, message) }

fn stamp(file: &File, activity: SystemTime) -> io::Result<()> {
    file.set_times(FileTimes::new().set_modified(activity))
}

fn open(path: &Path, create: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => return Err(error(io::ErrorKind::InvalidInput, "cache entry is not a regular file")),
        Ok(_) => {},
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {},
        Err(e) => return Err(e),
    }
    OpenOptions::new().read(true).write(true).create(create).mode(0o600).open(path)
}

/// A file this helper holds locked; the lock goes when this does, by unlocking. Closing alone would not end it at once:
/// a process started meanwhile (git, a shell) holds a copy of every descriptor until it runs its program, and a lock
/// lives as long as any copy, so another helper, or this one, would find the entry in use, or the guard held, for that
/// moment. An unlock ends it for every copy.
#[derive(Debug)]
pub(super) struct Locked(File);

impl Drop for Locked {
    fn drop(&mut self) { let _ = self.0.unlock(); }
}

impl std::ops::Deref for Locked {
    type Target = File;
    fn deref(&self) -> &File { &self.0 }
}

impl std::ops::DerefMut for Locked {
    fn deref_mut(&mut self) -> &mut File { &mut self.0 }
}

/// An entry locked now, or WouldBlock: someone uses it.
pub(super) fn lock(path: &Path, create: bool, shared: bool) -> io::Result<Locked> {
    let file = open(path, create)?;
    if shared { file.try_lock_shared()?; } else { file.try_lock()?; }
    Ok(Locked(file))
}

/// The cache's guard: every helper on the machine shares the directory, and the guard's sections are short, so one
/// waits for another's (a signal meanwhile interrupts the wait, not the section).
pub(super) fn guard(root: &Path) -> io::Result<Locked> {
    let file = open(&root.join(".lock"), true)?;
    for _ in 0.. {
        match file.lock() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            locked => return locked.map(|()| Locked(file)),
        }
    }
    unreachable!()
}

pub(super) fn same(file: &File, path: &Path) -> io::Result<()> {
    let a = file.metadata()?;
    let b = fs::symlink_metadata(path)?;
    if !b.is_file() || (a.dev(), a.ino()) != (b.dev(), b.ino()) { return Err(error(io::ErrorKind::InvalidData, "cache entry replaced")); }
    Ok(())
}

#[derive(Debug)]
pub(super) struct Record {
    pub file: File,
    pub spec: Spec,
    pub whole: Option<Hash>,
    /// The ordinal slot is unused until publication. Older partials left it zero.
    pub prefix: u64,
}

impl Record {
    pub fn open(root: &Path, name: &str, spec: Spec, partial: bool, now: SystemTime) -> io::Result<Self> {
        let path = root.join(format!("{name}.record"));
        if !path.try_exists()? && partial {
            let pending = root.join(format!("{name}.record.new"));
            let mut file = open(&pending, true)?;
            file.set_len(0)?;
            file.write_all(MAGIC)?;
            file.write_all(&0u64.to_le_bytes())?;
            file.write_all(&[0; 1 + ROOT])?;
            file.write_all(&spec.bytes())?;
            stamp(&file, now)?;
            file.sync_all()?;
            fs::rename(pending, &path)?;
            File::open(root)?.sync_all()?;
        }
        let (file, whole, number) = Self::request(root, name, &spec, now)?;
        let prefix = if partial && whole.is_none() && number <= spec.length { number } else { 0 };
        Ok(Self { file, spec, whole, prefix })
    }

    /// Called under directory ownership, including requests whose data writer is already busy.
    pub fn request(root: &Path, name: &str, spec: &Spec, now: SystemTime) -> io::Result<(File, Option<Hash>, u64)> {
        let mut file = open(&root.join(format!("{name}.record")), false)?;
        let mut magic = vec![0; MAGIC.len()];
        file.read_exact(&mut magic)?;
        if magic != MAGIC { return Err(error(io::ErrorKind::InvalidData, "cache record version differs")); }
        let mut number = [0; NUMBER];
        file.read_exact(&mut number)?;
        let mut whole = [0; 1 + ROOT];
        file.read_exact(&mut whole)?;
        let whole = match whole[0] { 0 => None, 1 => Some(whole[1..].try_into().expect("root size")), _ => return Err(error(io::ErrorKind::InvalidData, "cache record hash flag differs")) };
        let identity = spec.bytes();
        let mut actual = vec![0; identity.len()];
        file.read_exact(&mut actual)?;
        if actual != identity { return Err(error(io::ErrorKind::InvalidData, "cache source identity differs")); }
        if file.stream_position()? != file.metadata()?.len() { return Err(error(io::ErrorKind::InvalidData, "cache record length differs")); }
        stamp(&file, file.metadata()?.modified()?.max(now))?;
        Ok((file, whole, u64::from_le_bytes(number)))
    }

    pub fn checkpoint(&self) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        if self.whole.is_none() {
            self.file.write_all_at(&self.prefix.to_le_bytes(), MAGIC.len() as u64)?;
        }
        Ok(())
    }

    pub fn complete(&mut self, hash: Hash) -> io::Result<()> {
        let activity = self.file.metadata()?.modified()?;
        self.file.seek(SeekFrom::Start((MAGIC.len() + NUMBER) as u64))?;
        self.file.write_all(&[1])?;
        self.file.write_all(&hash)?;
        stamp(&self.file, activity)?;
        self.whole = Some(hash);
        Ok(())
    }

    pub fn touch(&mut self, root: &Path) -> io::Result<()> {
        let activity = self.file.metadata()?.modified()?;
        let mut counter = open(&root.join(".clock"), true)?;
        let value = if counter.metadata()?.len() == 0 {
            // A missing/purged counter must not make newer entries older than retained ones.
            entries(root)?.iter().map(|e| e.used).max().unwrap_or(0)
        } else {
            let mut bytes = [0; NUMBER];
            counter.read_exact(&mut bytes)?;
            u64::from_le_bytes(bytes)
        }.checked_add(1).ok_or_else(|| error(io::ErrorKind::InvalidData, "cache access ordinal exhausted"))?;
        counter.rewind()?;
        counter.write_all(&value.to_le_bytes())?;
        counter.sync_all()?;
        self.file.seek(SeekFrom::Start(MAGIC.len() as u64))?;
        self.file.write_all(&value.to_le_bytes())?;
        stamp(&self.file, activity)?;
        self.file.sync_all()
    }
}

pub(super) struct Entry { pub name: String, pub path: PathBuf, pub partial: bool, pub length: u64, pub used: u64 }

pub(super) fn entries(root: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() { continue; }
        let text = entry.file_name();
        let Some(text) = text.to_str() else { continue };
        let partial = text.ends_with(".download");
        let name = text.strip_suffix(".download").unwrap_or(text);
        if name.len() != DIGEST * 2 || !name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) { continue; }
        let mut used = [0; NUMBER];
        if !partial {
            let mut file = open(&root.join(format!("{name}.record")), false)?;
            file.seek(SeekFrom::Start(MAGIC.len() as u64))?;
            file.read_exact(&mut used)?;
        }
        entries.push(Entry { name: name.into(), path: entry.path(), partial, length: entry.metadata()?.len(), used: u64::from_le_bytes(used) });
    }
    Ok(entries)
}
