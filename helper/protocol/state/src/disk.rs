//! States on disk (spec "Files stream": "actual state is on disk", and a file can be any size): only versions and hash
//! trees are kept in memory, the bytes stay in files. The sending side of file contents (`Disk`: a chunk is read by
//! index when it is sent) and the receiving side's store (`Cached`: a replica writes each chunk into the file at its
//! offset). For values that fit memory, `State` and `Replica` over memory are the same state machine.

use crate::hash::{FANOUT, Hash, Node, Tree, leaf};
use crate::{Answer, CHUNK, Command, Notify, Recovery, Runs, State, StateChunk, Store, answer, announce, runs, sending};
use messages::sha256;
use std::borrow::Cow;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// The file observations a sender needs. A recorder can wrap them without copying file contents into memory.
pub trait Source: std::fmt::Debug + Send {
    fn length(&self) -> io::Result<u64>;
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize>;
}

impl Source for File {
    fn length(&self) -> io::Result<u64> { Ok(self.metadata()?.len()) }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> { FileExt::read_at(self, data, offset) }
}

impl<T: Source + ?Sized> Source for Box<T> {
    fn length(&self) -> io::Result<u64> { (**self).length() }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> { (**self).read_at(data, offset) }
}

impl<T: Source + Sync + ?Sized> Source for std::sync::Arc<T> {
    fn length(&self) -> io::Result<u64> { (**self).length() }
    fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> { (**self).read_at(data, offset) }
}

#[derive(Debug)]
pub struct Disk {
    version: u64,
    tree: Tree,
    /// The file hashed last, and its length then.
    file: Option<(Box<dyn Source>, u64, u64)>,
    /// The hashed content's full digest (`Digest`).
    digest: Digest,
}

impl Default for Disk {
    fn default() -> Self {
        Self { version: 0, tree: Tree::new(Vec::new()), file: None, digest: sha256::State::new().finish() }
    }
}

/// Reads at `at` until `buffer` is full or the file ends: the bytes read.
fn fill(file: &dyn Source, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
    let mut done = 0;
    for _ in 0..buffer.len() {
        match file.read_at(&mut buffer[done..], at + done as u64)? {
            0 => break,
            n => done += n,
        }
        if done == buffer.len() { break }
    }
    Ok(done)
}

/// Maximum file size supported by on-disk Merkle state sync (64 GiB, matching archive content limit).
pub const MAX_FILE: u64 = 64 << 30;

/// Hashes a file window in one pass, `FANOUT` chunks a read: its chunks' leaves, and the length read.
/// The SHA-256 over the full 32-byte SHA-256 of each chunk, in order: the content's 256-bit digest (`files_read_result`'s
/// `digest`), from the hashes the tree's leaves are cut from.
pub type Digest = [u8; 32];

fn leaves(file: &dyn Source, offset: u64, length: u64) -> io::Result<(Vec<Hash>, u64, Digest)> {
    // Bound the window at the current EOF. Callers that need a revision check metadata around this read.
    let length = file.length()?.saturating_sub(offset).min(length);
    if length > MAX_FILE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file exceeds maximum state size"));
    }
    let hint = (length.div_ceil(CHUNK as u64) as usize).min(1 << 18);
    let (mut leaves, mut buffer, mut size) = (Vec::with_capacity(hint), vec![0; FANOUT * CHUNK], 0);
    let mut digest = sha256::State::new();
    for _ in 0.. {
        let take = (length-size).min(buffer.len() as u64) as usize;
        let n = fill(file, offset+size, &mut buffer[..take])?;
        let chunks: Vec<&[u8]> = buffer[..n].chunks(CHUNK).collect();
        let mut hashes = vec![[0; 32]; chunks.len()];
        sha256::batch(&chunks, &mut hashes);
        hashes.iter().for_each(|hash| digest.update(hash));
        leaves.extend(hashes.iter().map(|hash| <[u8; 8]>::try_from(&hash[..8]).expect("a leaf is eight bytes")));
        size += n as u64;
        if n < take || size == length { break }
    }
    Ok((leaves, size, digest.finish()))
}

impl Disk {
    /// `file`, from its start, as the state's value: hashed in one pass, `FANOUT` chunks a read, and kept to read
    /// chunks from (its bytes never held). What to send unasked: none, nothing (Ask, nothing changed); else the root
    /// (`announce`), then the chunks at these positions, each read when it is sent (`chunk`). Ask: the chunks that
    /// changed; Replace: a new version, every chunk.
    pub fn send(&mut self, file: File, recovery: Recovery) -> io::Result<Option<Runs>> {
        self.range(file, 0, u64::MAX, recovery)
    }

    /// A window of a file as a state. Offsets past EOF and zero lengths are empty; chunk offsets stay relative to
    /// the window, so every receiver uses the same store and recovery protocol as for a whole file.
    pub fn range(&mut self, file: impl Source + 'static, offset: u64, length: u64, recovery: Recovery) -> io::Result<Option<Runs>> {
        let (leaves, size, digest) = leaves(&file, offset, length)?;
        self.digest = digest;
        let changed = runs((0..leaves.len()).filter(|&index| self.tree.node(Node { level: 0, index }) != Some(leaves[index])));
        let before = self.version;
        if !changed.is_empty() || leaves.len() != self.tree.len() || before == 0 {
            (self.tree, self.version) = (Tree::new(leaves), before + 1);
        }
        self.file = Some((Box::new(file), offset, size));
        Ok(sending(before, &mut self.version, changed, self.tree.len(), recovery))
    }

    pub fn version(&self) -> u64 { self.version }
    pub fn len(&self) -> usize { self.tree.len() }
    pub fn root(&self) -> Hash { self.tree.root() }
    /// The content hashed last: its full 256-bit digest (`Digest`).
    pub fn digest(&self) -> Digest { self.digest }
    pub fn announce(&self, object: u32) -> Notify { announce(self.version, &self.tree, object) }

    /// As `State::answer`: a reply, or the positions to send after the root (each read with `chunk`).
    pub fn answer(&self, command: &Command) -> Answer { answer(self.version, &self.tree, command) }

    /// The chunk at `index`, read from the file now. None: none there, or the file no longer holds what was hashed (it
    /// changed since: `send` it again).
    pub fn chunk(&self, object: u32, index: usize) -> io::Result<Option<Notify>> {
        let (Some((file, offset, size)), Some(hash)) = (&self.file, self.tree.node(Node { level: 0, index })) else { return Ok(None) };
        let at = (index * CHUNK) as u64;
        let mut data = vec![0; (size - at).min(CHUNK as u64) as usize];
        let read = fill(&**file, offset + at, &mut data)?;
        data.truncate(read);
        Ok((leaf(&data) == hash).then(|| Notify::Chunk(StateChunk { object, index: index as u64, data })))
    }
}

/// Bound sparse growth while allowing recovery across a long burst of out-of-order data.
pub const PARK_BYTES: u64 = 8 << 20;
const RESERVE: u64 = 64 << 20;

/// Check the volume at admission and at least once per MiB written. Near the reserve
/// only grant the bytes still available. Charge overwrites too, including writes into holes.
#[derive(Debug, Default)]
pub struct WriteBudget(u64);

/// fstatfs(2) declared here, as the helper declares every system call it makes (no `libc` crate: the helper has no
/// package from a registry). The layouts are the systems' own `struct statfs`, the same as the ones the files part
/// (helper/files-native space.rs) and the statistics (helper/bin stats ffi.rs) read by path.
#[allow(unsafe_code)]
mod space {
    use std::{fs::File, io, mem::MaybeUninit, os::fd::AsRawFd};

    // glibc's __fsword_t is signed, musl's unsigned; both a machine word on the 64-bit systems the helper is built for.
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    type Word = u64;
    #[cfg(all(target_os = "linux", not(target_env = "musl")))]
    type Word = i64;

    #[cfg(target_os = "linux")]
    #[repr(C)]
    struct Statfs {
        kind: Word,
        block: Word,
        blocks: u64,
        free: u64,
        available: u64,
        files: u64,
        unused: u64,
        identity: [i32; 2],
        name: Word,
        fragment: Word,
        flags: Word,
        reserved: [Word; 4],
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[repr(C)]
    struct Statfs {
        block: u32,
        iosize: i32,
        blocks: u64,
        free: u64,
        available: u64,
        files: u64,
        unused: u64,
        identity: [i32; 2],
        owner: u32,
        kind: u32,
        flags: u32,
        subtype: u32,
        name: [std::ffi::c_char; 16],
        mount: [std::ffi::c_char; 1024],
        device: [std::ffi::c_char; 1024],
        extended: u32,
        reserved: [u32; 7],
    }

    unsafe extern "C" {
        // Intel Macs: the 64-bit-inode struct statfs above is fstatfs$INODE64's (the bare name is the legacy layout).
        #[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), link_name = "fstatfs$INODE64")]
        fn fstatfs(fd: i32, value: *mut Statfs) -> i32;
    }

    /// Bytes this account may still write on the file system holding `file`: its available blocks, in the unit the
    /// system counts them in (fstatvfs's `f_bavail` × `f_frsize`: Linux's fragment size, its block size where a file
    /// system reports no fragment size; the block size on Apple's systems, whose `f_iosize` is the transfer size).
    pub(super) fn available(file: &File) -> io::Result<u64> {
        let mut value = MaybeUninit::<Statfs>::zeroed();
        // SAFETY: the file stays open through the call, which fills exactly the system's struct on success.
        if unsafe { fstatfs(file.as_raw_fd(), value.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: filled by the call above (and zeroed before it).
        let value = unsafe { value.assume_init() };
        #[cfg(target_os = "linux")]
        let unit = u64::try_from(if value.fragment != 0 { value.fragment } else { value.block }).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let unit = u64::from(value.block);
        Ok(value.available.saturating_mul(unit))
    }
}

impl WriteBudget {
    pub fn charge(&mut self, file: &File, bytes: u64) -> io::Result<()> {
        self.charge_with(bytes, || space::available(file))
    }

    fn charge_with(&mut self, bytes: u64, available: impl FnOnce() -> io::Result<u64>) -> io::Result<()> {
        if self.0 < bytes {
            let room = available()?.saturating_sub(RESERVE);
            if bytes > room {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "download would consume the free space reserve"));
            }
            // Near the reserve, recheck every write as other downloads may also be using the volume.
            self.0 = if room < RESERVE { bytes } else { bytes.max(1 << 20) };
        }
        self.0 -= bytes;
        Ok(())
    }
}

impl crate::Replica<Cached> {
    /// Only the sequentially written part is eligible for reuse on restart.
    pub fn prefix(&self) -> u64 {
        self.state.chunks.size
    }
}

/// A state's chunks in a file, chunk i at offset i × CHUNK (the file a download fills in the cache, never held in
/// memory): a replica's store for file contents. Once the replica is complete, the file holds exactly the state's bytes.
#[derive(Debug)]
pub struct Cached {
    file: File,
    budget: WriteBudget,
    /// Chunks held.
    count: usize,
    /// The file's length: the last chunk ends it.
    size: u64,
    /// The announced count. Until a root arrives, short chunks stay in bounded memory.
    target: Option<usize>,
    parked: crate::Parked,
    parked_tail: Option<(usize, usize)>,
    /// How far the file goes: past `end` only after what was written there went (it is cut back to `end` then).
    length: u64,
}

impl Cached {
    /// The state `file` holds (an empty one for a new download; after a restart, the partial file): its chunks, hashed
    /// in one pass, are a replica's candidates (`Replica::from`); a walk finds the wrong ones.
    pub fn open(file: File) -> io::Result<State<Cached>> {
        Ok(Self::open_with_digest(file)?.0)
    }

    /// As `open`, with what the file holds's full digest (`Digest`): a finished copy is checked against the one its
    /// source said.
    pub fn open_with_digest(file: File) -> io::Result<(State<Cached>, Digest)> {
        let (leaves, size, digest) = leaves(&file, 0, u64::MAX)?;
        Ok((State { version: 0, chunks: Cached { file, budget: WriteBudget::default(), count: leaves.len(), size, target: None, parked: crate::Parked::default(), parked_tail: None, length: size }, tree: Tree::new(leaves) }, digest))
    }

    pub fn file(&self) -> &File { &self.file }

    /// Where the file ends: its last chunk held, or a parked one past it.
    fn end(&self) -> u64 {
        self.parked.last().map_or(self.size, |index| {
            let len = self.parked_tail.filter(|t| t.0 == index).map_or(CHUNK, |t| t.1);
            self.size.max((index * CHUNK + len) as u64)
        })
    }

    /// Writes `data` at chunk `index`'s offset.
    fn write(&mut self, index: usize, data: &[u8]) -> io::Result<()> {
        if data.is_empty() || data.len() > CHUNK || (data.len() < CHUNK && self.target != index.checked_add(1)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid cached chunk length"));
        }
        let offset = u64::try_from(index).ok().and_then(|i| i.checked_mul(CHUNK as u64))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cached chunk offset overflow"))?;
        let end = offset.checked_add(data.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cached chunk end overflow"))?;
        if end > MAX_FILE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "cached file exceeds maximum size"));
        }
        self.budget.charge(&self.file, data.len() as u64)?;
        self.file.write_all_at(data, offset)?;
        self.length = self.length.max(end);
        Ok(())
    }

    /// Cuts what the file holds past `end` (a longer last chunk replaced, parked chunks past a count that shrank).
    fn cut(&mut self) -> io::Result<()> {
        if self.length > self.end() { self.file.set_len(self.end())?; self.length = self.end(); }
        Ok(())
    }

    /// The length of the chunk at `index`, below the count.
    fn span(&self, index: usize) -> usize {
        if index + 1 == self.count { (self.size - (index * CHUNK) as u64) as usize } else { CHUNK }
    }
}

impl Store for Cached {
    /// One tree group of chunks: what a walk keeps waiting, in memory (the ones past the end are parked on disk).
    const SPARES: usize = FANOUT;
    const MAX_CHUNKS: usize = MAX_FILE.div_ceil(CHUNK as u64) as usize;

    fn park(&mut self, index: usize, data: &[u8]) -> io::Result<bool> {
        assert!(index >= self.count, "a parked chunk is past the ones held");
        // The replica retains only a bounded set of spares in memory beyond this window.
        if index - self.count > PARK_BYTES as usize / CHUNK || self.target.is_some_and(|count| index >= count)
            || (data.len() < CHUNK && self.target.is_none()) { return Ok(false) }
        self.write(index, data)?;
        self.parked.insert(index);
        if data.len() != CHUNK { self.parked_tail = Some((index, data.len())); }
        else if self.parked_tail.is_some_and(|t| t.0 == index) { self.parked_tail = None; }
        Ok(true)
    }

    fn unpark(&mut self, index: usize) -> io::Result<Option<Vec<u8>>> {
        if !self.parked.remove(index) { return Ok(None) }
        let len = self.parked_tail.take_if(|t| t.0 == index).map_or(CHUNK, |t| t.1);
        let mut data = vec![0; len];
        self.file.read_exact_at(&mut data, (index * CHUNK) as u64)?;
        Ok(Some(data))
    }

    fn discard_parked(&mut self, from: usize) -> io::Result<()> {
        self.parked.split_off(from);
        self.parked_tail.take_if(|t| t.0 >= from);
        Ok(())
    }

    fn chunk(&self, index: usize) -> io::Result<Option<Cow<'_, [u8]>>> {
        if index >= self.count { return Ok(None) }
        let mut data = vec![0; self.span(index)];
        self.file.read_exact_at(&mut data, (index * CHUNK) as u64)?;
        Ok(Some(Cow::Owned(data)))
    }

    fn put(&mut self, index: usize, data: Vec<u8>) -> io::Result<()> {
        assert!(index <= self.count, "a store grows one chunk at a time");
        if self.target.is_some_and(|count| index >= count) || (index == self.count && !self.size.is_multiple_of(CHUNK as u64)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "cached chunk would extend past the tail"));
        }
        self.write(index, &data)?;
        self.count = self.count.max(index + 1);
        let end = (index * CHUNK + data.len()) as u64;
        if index + 1 == self.count {
            self.size = end;
            self.cut()?;
        }
        Ok(())
    }

    /// Also cuts what parked chunks that went (past a count that shrank) left past the end.
    fn truncate(&mut self, count: usize) -> io::Result<()> {
        if count < self.count {
            let size = match count.checked_sub(1) { Some(last) => (last * CHUNK + self.span(last)) as u64, None => 0 };
            (self.size, self.count) = (size, count);
        }
        self.target = Some(count);
        self.cut()
    }
}

#[cfg(test)]
#[path = "disk.test.rs"]
mod tests;
