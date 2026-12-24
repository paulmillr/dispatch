use super::*;
/// Maximum directory nesting depth allowed inside an unpacked archive.
const MAX_DEPTH: usize = 256;

fn components(name: &[u8]) -> io::Result<Vec<&[u8]>> {
    if name.first() == Some(&b'/') {
        return Err(refused("an absolute name"));
    }
    if name.contains(&0) {
        return Err(refused("a NUL in a name"));
    }
    let mut parts = Vec::new();
    for part in name.split(|&b| b == b'/') {
        match part {
            b"." => {}
            b"" => return Err(refused("an empty name or component")),
            b".." => return Err(refused("a name leaving its folder")),
            part => {
                if parts.len() >= MAX_DEPTH {
                    return Err(refused("a path nested too deeply"));
                }
                parts.push(part);
            }
        }
    }
    match parts.first() {
        None => Err(refused("an empty name")),
        Some(top) if top.starts_with(STAGING.as_bytes()) => Err(refused("a staging folder's name")),
        Some(_) => Ok(parts),
    }
}

/// Maximum trailing zero padding allowed after a tar archive's two EOF blocks (64 KiB).
const TRAILING_ZERO_LIMIT: usize = 64 * 1024;

/// One extraction into `<staging>/tree/` through pinned directory descriptors.
struct Tree<'a> {
    root_dir: File,
    /// Most recently opened parent directory beneath `root_dir`, avoiding repeated O(depth) `openat` walks.
    last_dir: Option<(Vec<u8>, File)>,
    /// Every folder in the tree, named or implied by a deeper entry: its mode and, when named, its mtime.
    directories: BTreeMap<Vec<u8>, (u32, Option<(i64, u32)>)>,
    /// Symbolic links (name, target), made once everything else is.
    links: BTreeMap<Vec<u8>, Vec<u8>>,
    tops: BTreeSet<Vec<u8>>,
    /// The top-level names the client packed: any other top is refused, so an archive cannot add or swap in an
    /// entry (a `.zprofile` beside the folder being copied) the user never chose.
    job: &'a UnpackJob,
    counts: Unpacked,
    buffer: Vec<u8>,
    /// Bytes of names in `directories` and `links` (NAMES_HELD).
    held: u64,
    /// Content bytes the target's file system can take, less RESERVE, when extraction began.
    room: u64,
    stop: Stop,
}

impl Tree<'_> {
    /// Walk `parts` beneath the pinned `root_dir` via `openat(O_DIRECTORY | O_NOFOLLOW)`, caching the last opened folder.
    fn dir(&mut self, parts: &[&[u8]]) -> io::Result<File> {
        if parts.is_empty() {
            return self.root_dir.try_clone();
        }
        let key = parts.join(&b'/');
        if let Some((cached, file)) = &self.last_dir && cached == &key {
            return file.try_clone();
        }
        let mut current = self.root_dir.try_clone()?;
        for part in parts {
            current = native::folder(&current, OsStr::from_bytes(part))?;
        }
        self.last_dir = Some((key, current.try_clone()?));
        Ok(current)
    }

    /// `bytes` more of names kept until the end.
    fn hold(&mut self, bytes: usize) -> io::Result<()> {
        self.held = self.held.saturating_add(bytes as u64);
        if self.held > NAMES_HELD {
            return Err(limited("more than 64 MiB of names"));
        }
        Ok(())
    }

    /// A folder `name` exists (made 0700 when new through its pinned parent; its own mode comes last).
    fn folder(&mut self, name: &[u8], mode: u32, modified: Option<(i64, u32)>) -> io::Result<()> {
        if self.links.contains_key(name) {
            return Err(refused("an entry inside or over a symbolic link"));
        }
        if !self.directories.contains_key(name) {
            self.hold(name.len())?;
            let parts: Vec<&[u8]> = name.split(|&b| b == b'/').collect();
            let Some((&last, above)) = parts.split_last() else {
                return Err(refused("an empty name"));
            };
            let parent = self.dir(above)?;
            match native::mkdir(&parent, OsStr::from_bytes(last), 0o700) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(refused("a folder and a file of the same name"));
                }
                Err(e) => return Err(e),
            }
        }
        let entry = self.directories.entry(name.to_vec()).or_insert((mode, modified));
        if modified.is_some() {
            *entry = (mode, modified);
        }
        Ok(())
    }

    fn entry<R: Read>(&mut self, header: &tar::Header, content: &mut R) -> io::Result<()> {
        if self.stop.is_set() {
            return Err(stopped());
        }
        self.counts.entries += 1;
        if self.counts.entries > self.job.entries {
            return Err(refused("more entries than packed"));
        }
        let parts = components(&header.name)?;
        let Some(&top) = parts.first() else {
            return Err(refused("an empty name"));
        };
        let Some(expected) = self.job.names.get(top) else {
            let top = String::from_utf8_lossy(top);
            return Err(refused(&format!("a top-level entry that was not sent: {top:?}")));
        };
        let kind = match header.kind {
            _ if parts.len() > 1 => FilesKind::DIRECTORY,
            tar::Kind::Directory => FilesKind::DIRECTORY,
            tar::Kind::File => FilesKind::FILE,
            tar::Kind::Symlink => FilesKind::SYMLINK,
        };
        if *expected != kind {
            return Err(refused("top-level entry kind differs from the packed selection"));
        }
        let Some((last, above)) = parts.split_last() else {
            return Err(refused("an empty name"));
        };
        // Each folder above the entry, its name grown by one component at a time; skip if parent is already created.
        let mut name = Vec::with_capacity(header.name.len());
        if !above.is_empty() {
            let parent_name = above.join(&b'/');
            if self.directories.contains_key(&parent_name) {
                name.extend_from_slice(&parent_name);
            } else {
                for part in above {
                    if !name.is_empty() {
                        name.push(b'/');
                    }
                    name.extend_from_slice(part);
                    self.folder(&name, 0o777, None)?;
                }
            }
        }
        if !name.is_empty() {
            name.push(b'/');
        }
        name.extend_from_slice(last);
        self.tops.insert(top.to_vec());
        match header.kind {
            tar::Kind::Directory => {
                let modified = Some(header.modified);
                self.folder(&name, header.mode & 0o777, modified)
            }
            tar::Kind::Symlink => {
                // Refuse parent components even after a normal component, which may itself name a link.
                if header.link.is_empty() || header.link.starts_with(b"/") || header.link.split(|&b| b == b'/').any(|p| p == b"..") {
                    return Err(refused("unsafe symbolic link target"));
                }
                if self.directories.contains_key(&name) || self.links.contains_key(&name) {
                    return Err(refused("a symbolic link over another entry"));
                }
                self.hold(name.len() + header.link.len())?;
                self.links.insert(name, header.link.clone());
                Ok(())
            }
            tar::Kind::File => {
                if self.directories.contains_key(&name) || self.links.contains_key(&name) {
                    return Err(refused("a file over another entry"));
                }
                // Before the file exists: a size bomb (sparse or cut) fails here instead of filling the disk.
                let total = self.counts.bytes.checked_add(header.size).filter(|&total| total <= self.job.bytes);
                let total = total.ok_or_else(|| refused("more content than packed"))?;
                if total > self.room {
                    return Err(limited("not enough free space in the target folder"));
                }
                // The kernel applies the umask to the mode; set-id bits are never restored, execute bits only when wanted.
                let mode = header.mode & if self.job.strip_executable { 0o666 } else { 0o777 };
                let parent = self.dir(above)?;
                let mut file = native::open(&parent, OsStr::from_bytes(last), Some(mode))
                    .map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { refused("a duplicate file") } else { e })?;
                let mut left = header.size;
                while left > 0 {
                    if self.stop.is_set() {
                        return Err(stopped());
                    }
                    let length = self.buffer.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                    let n = content.read(&mut self.buffer[..length])?;
                    if n == 0 {
                        return Err(refused("cut inside a file's content"));
                    }
                    file.write_all(&self.buffer[..n])?;
                    left -= n as u64;
                }
                let at = time(header.modified.0, header.modified.1).ok_or_else(|| refused("an mtime out of range"))?;
                file.set_times(fs::FileTimes::new().set_modified(at))?;
                self.counts.bytes += header.size;
                Ok(())
            }
        }
    }
}

/// "name 2": before a file's extension (not a leading dot's), after a folder's whole name.
fn numbered(name: &[u8], number: u32, folder: bool) -> Vec<u8> {
    let at = name.iter().rposition(|&b| b == b'.').filter(|&at| !folder && at > 0 && at + 1 < name.len());
    let (stem, extension) = name.split_at(at.unwrap_or(name.len()));
    [stem, format!(" {number}").as_bytes(), extension].concat()
}

/// Job::Unpack; see the module comment. The staging directory is removed whatever happens.
pub(in super::super) fn unpack(job: &UnpackJob, access: &std::sync::RwLock<()>) -> io::Result<Unpacked> {
    let (archive, staging, policy) = (job.archive.as_path(), job.staging.path.as_path(), job.policy);
    if !archive.starts_with(staging) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Nothing is touched, not even removed, unless the target and its staging folder are still the ones opened.
    let (target_dir, staging_dir, _) = pinned(&job.staging)?;
    let staging_dir = staging_dir.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the staging folder is gone"))?;
    let (mut stranded, mut kept) = (false, false);
    let result = (|| {
        let archive_name = archive.strip_prefix(staging).ok()
            .and_then(|rel| (rel.components().count() == 1).then(|| rel.as_os_str()))
            .ok_or(io::ErrorKind::InvalidInput)?;
        native::mkdir(&staging_dir, OsStr::new("tree"), 0o777)?;
        let tree_dir = directory(&staging_dir, OsStr::new("tree"))?;
        // The account's umask, as the kernel applied it to the folder just made: folder modes are set after
        // their content, so they cannot come from mkdir.
        let umask = !tree_dir.metadata()?.mode() & 0o777;
        tree_dir.set_permissions(fs::Permissions::from_mode(0o700))?;
        let mut tree = Tree {
            root_dir: tree_dir.try_clone()?,
            last_dir: None,
            directories: BTreeMap::new(),
            links: BTreeMap::new(),
            tops: BTreeSet::new(),
            job,
            counts: Unpacked::default(),
            buffer: vec![0; 1 << 17],
            held: 0,
            room: stats::available(staging)?.saturating_sub(RESERVE),
            stop: job.stop.clone(),
        };
        let input = native::open(&staging_dir, archive_name, None)?;
        if !input.metadata()?.is_file() {
            return Err(refused("the staged archive is not a regular file"));
        }
        // Per entry allow the two headers, content padding and one block of common pax fields.
        // Longer names and link targets share an additional allowance across the entire archive.
        let extra = (job.entries * (tar::PAX_LIMIT - 512)).min(NAMES_HELD);
        let expanded = job.bytes + job.entries * 2048 + extra + 1024 + TRAILING_ZERO_LIMIT as u64;
        let expanded = usize::try_from(expanded).unwrap_or(usize::MAX);
        let mut reader = tar::Reader::new(zstd::Decoder::archive(io::BufReader::new(input), expanded)?);
        while let Some(header) = reader.next()? {
            tree.entry(&header, &mut reader)?;
        }
        if tree.counts.entries != job.entries || tree.counts.bytes != job.bytes ||
            job.names.iter().any(|(name, kind)| *kind != FilesKind::OTHER && !tree.tops.contains(name)) {
            return Err(refused("archive does not match the packed selection"));
        }
        // The rest of the stream: zstd checks its content checksum at its end, so a damaged archive fails here,
        // still before anything moved. Only bounded zero padding may follow the end blocks.
        let mut decoder = reader.into_inner();
        let mut rest = [0u8; 8192];
        let mut trailing = 0usize;
        loop {
            if tree.stop.is_set() {
                return Err(stopped());
            }
            let n = decoder.read(&mut rest)?;
            if n == 0 {
                break;
            }
            if rest[..n].iter().any(|&b| b != 0) {
                return Err(refused("data after the end of the archive"));
            }
            trailing = trailing.saturating_add(n);
            if trailing > TRAILING_ZERO_LIMIT {
                return Err(refused("excessive trailing padding after the end of the archive"));
            }
        }
        if tree.stop.is_set() {
            return Err(stopped());
        }
        for (name, link) in std::mem::take(&mut tree.links) {
            if tree.stop.is_set() { return Err(stopped()); }
            let parts: Vec<&[u8]> = name.split(|&b| b == b'/').collect();
            let Some((&last, above)) = parts.split_last() else {
                return Err(refused("an empty name"));
            };
            let parent = tree.dir(above)?;
            native::symlink(&parent, &link, OsStr::from_bytes(last))
                .map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { refused("a symbolic link over another entry") } else { e })?;
        }
        let (mut moved, mut settled) = (BTreeMap::new(), Unpacked::default());
        // Staging, validation and cleanup run outside the global publication lock.
        let guard = access.try_write().map_err(|e| match e {
            std::sync::TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            std::sync::TryLockError::Poisoned(_) => io::Error::other("publication lock poisoned"),
        })?;
        if pinned(&job.staging)?.1.is_none() { return Err(io::ErrorKind::NotFound.into()); }
        let outcome = place(
            &tree,
            &tree_dir,
            &staging_dir,
            &target_dir,
            policy,
            &job.replacements,
            &mut moved,
            &mut settled,
            &mut stranded,
            &mut kept,
            staging,
        );
        drop(guard);
        // Folder modes and times last, deepest first: a read-only folder could not have been filled or moved.
        let mut folders: Vec<_> = tree.directories.iter().collect();
        folders.sort_by_key(|(name, _)| std::cmp::Reverse(name.iter().filter(|&&b| b == b'/').count()));
        for (name, &(mode, modified)) in folders {
            let mut parts = name.split(|&b| b == b'/');
            let Some(top) = parts.next() else { continue };
            let Some(placed) = moved.get(top) else { continue };
            // Best effort: a folder left 0700 or with a new mtime is safe, and its content is in place.
            let _ = (|| {
                let mut folder = directory(&target_dir, OsStr::from_bytes(placed))?;
                for part in parts {
                    folder = directory(&folder, OsStr::from_bytes(part))?;
                }
                if let Some(at) = modified.and_then(|(seconds, nanos)| time(seconds, nanos)) {
                    folder.set_times(fs::FileTimes::new().set_modified(at))?;
                }
                folder.set_permissions(fs::Permissions::from_mode(mode & 0o777 & !umask))
            })();
        }
        outcome.map(|()| Unpacked {
            replaced: settled.replaced,
            kept: settled.kept,
            skipped: settled.skipped,
            ..tree.counts
        })
    })();
    // Whatever was skipped, set aside by a replace, or left by a failure goes with the staging directory, unless
    // it holds an original a failed replace could not put back, or what a rollback could not undo.
    if stranded || kept {
        return result;
    }
    drop(staging_dir);
    let _ = discard(&job.staging);
    result
}

fn folder_of(tree: &Tree, top: &[u8]) -> bool {
    tree.directories.contains_key(top)
}

/// Where an original set aside in `old` went when it was moved back: its own name (None), "name 2", "name 3"… beside
/// it when that was taken meanwhile (Some), or nowhere (Err: it is still in `old`).
fn back(old: &File, target: &File, top: &[u8], folder: bool) -> Result<Option<Vec<u8>>, ()> {
    let name = OsStr::from_bytes(top);
    if native::rename(old, name, target, name).is_ok() {
        return Ok(None);
    }
    for number in 2..=NUMBERS {
        let candidate = numbered(top, number, folder);
        match native::rename(old, name, target, OsStr::from_bytes(&candidate)) {
            Ok(()) => return Ok(Some(candidate)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => break,
        }
    }
    Err(())
}

/// A replace whose new entry could not take `top`'s name: the original, set aside in `old` (inside the staging folder
/// `hidden`), goes back (`back`). Some(error) says where it is when not back; None when it is back. Left in `old`
/// (`stranded`), the staging folder must stay.
fn restore(old: &File, target: &File, top: &[u8], folder: bool, stranded: &mut bool, hidden: &Path) -> Option<io::Error> {
    let shown = String::from_utf8_lossy(top);
    match back(old, target, top, folder) {
        Ok(None) => None,
        Ok(Some(placed)) => {
            let placed = String::from_utf8_lossy(&placed);
            Some(io::Error::other(format!(
                "the copy could not take the place of {shown:?}, whose name was taken meanwhile; the original is now {placed:?}"
            )))
        }
        Err(()) => {
            *stranded = true;
            Some(io::Error::other(format!(
                "the copy could not take the place of {shown:?}, and the original could not go back; it stays in {}",
                hidden.join("old").display()
            )))
        }
    }
}

/// One entry the move phase put in the target, kept to take it back: its name in the tree (and the archive) and in
/// the target, the incoming entry's identity, and the name of the original it replaced, which waits in `old` under
/// that name (its spelling on disk, which a case-insensitive file system may have matched to `top`).
struct Placed {
    top: Vec<u8>,
    placed: Vec<u8>,
    incoming: FileIdentity,
    original: Option<Vec<u8>>,
}

/// The name the entry at `top` has in `target` on disk: `top` when the folder holds that very name, else the entry
/// with the identity `top` finds, which a case-insensitive or normalizing file system matched under another spelling
/// (`README.md` for an incoming `readme.md`); `top` when none is. `names` is the folder's listing, read once per
/// commit and only when a replaced name is not in it as sent.
fn spelled(target: &File, top: &[u8], names: &mut Option<Vec<std::ffi::OsString>>) -> Vec<u8> {
    let names = names.get_or_insert_with(|| {
        native::entries(target).map(|entries| entries.into_iter().map(|(name, _)| name).collect()).unwrap_or_default()
    });
    if names.iter().any(|name| name.as_bytes() == top) {
        return top.to_vec();
    }
    let Ok(current) = native::identity(target, OsStr::from_bytes(top)) else { return top.to_vec() };
    let found = names.iter().find(|name| native::identity(target, name).is_ok_and(|identity| identity == current));
    found.map_or_else(|| top.to_vec(), |name| name.as_bytes().to_vec())
}

/// The move phase: each top-level entry into `target`, conflicts settled by `policy` and counted in `counts`.
/// `moved` maps each original name to its name in target. All or nothing: when an entry fails, every entry moved
/// before it is taken back and every original it replaced restored (`rollback`), then the failure is returned. What
/// could not be undone (a target changed meanwhile) is named in the error, and `kept` keeps the staging folder.
#[allow(clippy::too_many_arguments)]
fn place(
    tree: &Tree,
    from: &File,
    staging: &File,
    target: &File,
    policy: Policy,
    replacements: &BTreeMap<Vec<u8>, FileIdentity>,
    moved: &mut BTreeMap<Vec<u8>, Vec<u8>>,
    counts: &mut Unpacked,
    stranded: &mut bool,
    kept: &mut bool,
    folder: &Path,
) -> io::Result<()> {
    let (mut aside, mut names): (Option<File>, _) = (None, None);
    let mut journal = Vec::new();
    for top in &tree.tops {
        let step = settle(tree, from, staging, target, policy, replacements, counts, stranded, (&mut aside, &mut names), top, folder);
        match step {
            Ok(Some(placed)) => journal.push(placed),
            Ok(None) => {}
            Err(error) => {
                let left = rollback(tree, from, target, aside.as_ref(), &journal, kept);
                for placed in left.settled.iter().map(|&index| &journal[index]) {
                    moved.insert(placed.top.clone(), placed.placed.clone());
                }
                if left.notes.is_empty() {
                    return Err(error);
                }
                let shown = String::from_utf8_lossy(top);
                return Err(io::Error::other(format!(
                    "{error}; the copy stopped at {shown:?} and could not be undone in full: {}; the hidden folder {} stays",
                    left.notes.join("; "),
                    folder.display()
                )));
            }
        }
    }
    for placed in journal {
        moved.insert(placed.top, placed.placed);
    }
    Ok(())
}

/// One top-level entry into `target`: Some with what moved, None when it was skipped.
#[allow(clippy::too_many_arguments)]
fn settle(
    tree: &Tree,
    from: &File,
    staging: &File,
    target: &File,
    policy: Policy,
    replacements: &BTreeMap<Vec<u8>, FileIdentity>,
    counts: &mut Unpacked,
    stranded: &mut bool,
    (aside, names): (&mut Option<File>, &mut Option<Vec<std::ffi::OsString>>),
    top: &[u8],
    hidden: &Path,
) -> io::Result<Option<Placed>> {
    let name = OsStr::from_bytes(top);
    let incoming = native::identity(from, name)?;
    let placed = |placed: Vec<u8>, original| Some(Placed { top: top.to_vec(), placed, incoming, original });
    #[cfg(test)]
    MOVE.with_borrow_mut(|hook| hook.as_mut().map(|hook| hook(name))).transpose()?;
    match native::rename(from, name, target, name) {
        Ok(()) => return Ok(placed(top.to_vec(), None)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    match policy {
        Policy::SKIP => {
            counts.skipped += 1;
            Ok(None)
        }
        Policy::KEEP => {
            let folder = tree.directories.contains_key(top);
            for number in 2..=NUMBERS {
                let candidate = numbered(top, number, folder);
                match native::rename(from, name, target, OsStr::from_bytes(&candidate)) {
                    Ok(()) => {
                        counts.kept += 1;
                        return Ok(placed(candidate, None));
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
            }
            Err(limited(&format!("no free name for {:?} up to number {NUMBERS}", String::from_utf8_lossy(top))))
        }
        Policy::REPLACE => {
            // A conflict may have existed when the client listed the directory or appeared later. Only the
            // former carries consent to replace, bound to that exact directory entry. Moving it aside before
            // checking closes the check/rename race; a mismatch is restored without exposing the incoming item.
            let expected = replacements
                .get(top)
                .cloned()
                .ok_or_else(|| io::Error::from_raw_os_error(native::ESTALE))?;
            if aside.is_none() {
                native::mkdir(staging, OsStr::new("old"), 0o700)?;
                *aside = Some(directory(staging, OsStr::new("old"))?);
            }
            let Some(old) = aside.as_ref() else { return Ok(None) };
            // The existing entry steps aside first, under its own spelling, and comes back if the new one cannot
            // take its name, so a failure never loses both; once replaced it is removed with the staging directory.
            let original = spelled(target, top, names);
            let spelling = OsStr::from_bytes(&original);
            native::rename(target, spelling, old, spelling)?;
            let mismatch = match native::identity(old, spelling) {
                Ok(current) if current == expected => None,
                Ok(_) => Some(io::Error::from_raw_os_error(native::ESTALE)),
                Err(error) => Some(error),
            };
            if let Some(error) = mismatch {
                return Err(restore(old, target, &original, folder_of(tree, top), stranded, hidden).unwrap_or(error));
            }
            if let Err(e) = native::rename(from, name, target, name) {
                return Err(restore(old, target, &original, folder_of(tree, top), stranded, hidden).unwrap_or(e));
            }
            counts.replaced += 1;
            Ok(placed(top.to_vec(), Some(original)))
        }
        _ => unreachable!("unpack policy was checked before staging"),
    }
}

/// What a rollback could not undo: the journal's entries left in the target, and a message for each thing not where
/// it was before the copy.
#[derive(Default)]
struct Left {
    settled: Vec<usize>,
    notes: Vec<String>,
}

/// The entries `journal` put in `target`, taken back in reverse: each incoming entry back into the tree, only when
/// the name holds the entry the commit moved in (one the user moved away or put there meanwhile is never touched),
/// and each original it replaced back from `old` under its own name (`back`). What cannot be undone sets `kept`: the
/// staging folder, which may hold an original, stays. `settled` lists only copies still in the target.
fn rollback(tree: &Tree, from: &File, target: &File, old: Option<&File>, journal: &[Placed], kept: &mut bool) -> Left {
    let mut left = Left::default();
    for (index, step) in journal.iter().enumerate().rev() {
        let (name, placed) = (OsStr::from_bytes(&step.top), OsStr::from_bytes(&step.placed));
        let (top, shown) = (String::from_utf8_lossy(&step.top), String::from_utf8_lossy(&step.placed));
        match native::identity(target, placed) {
            Ok(current) if current == step.incoming => match native::rename(target, placed, from, name) {
                Ok(()) if native::identity(from, name).is_ok_and(|current| current == step.incoming) => {}
                // Swapped between the check and the move: it goes back where it was.
                Ok(()) => {
                    if native::rename(from, name, target, placed).is_err() {
                        left.notes.push(format!("{shown:?}, put in the folder after the copy moved in, is in the hidden folder's tree"));
                    } else {
                        left.notes.push(format!("{shown:?} was replaced after the copy moved in and is left as it is"));
                    }
                }
                Err(_) => {
                    left.settled.push(index);
                    left.notes.push(format!("the copy of {top:?} stays in the folder as {shown:?}"));
                }
            },
            Ok(_) => left.notes.push(format!("{shown:?} was replaced after the copy moved in and is left as it is")),
            Err(_) => left.notes.push(format!("the copy of {top:?} was moved away from {shown:?} and is left where it is")),
        }
        let (Some(old), Some(original)) = (old, step.original.as_deref()) else { continue };
        let original_shown = String::from_utf8_lossy(original);
        match back(old, target, original, folder_of(tree, &step.top)) {
            Ok(None) => {}
            Ok(Some(numbered)) => {
                let numbered = String::from_utf8_lossy(&numbered);
                left.notes.push(format!("the original {original_shown:?} is now {numbered:?}"));
            }
            Err(()) => left.notes.push(format!("the original {original_shown:?} is in old/ inside the hidden folder")),
        }
    }
    if !left.notes.is_empty() {
        *kept = true;
    }
    left
}

#[cfg(test)]
thread_local! {
    /// Runs before each top-level entry moves into the target, in the job's thread: a test fails an entry with it.
    pub(super) static MOVE: std::cell::RefCell<Option<Box<dyn FnMut(&OsStr) -> io::Result<()>>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[path = "archive.test.rs"]
mod tests;
