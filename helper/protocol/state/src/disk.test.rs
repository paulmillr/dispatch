use super::*;
use crate::link::{Link, Rng, spoil};
use crate::{Object, Replica, Resend, State, positions};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

#[test]
fn a_source_preserves_the_whole_file_state() {
    #[derive(Debug)]
    struct Observed(File);
    impl Source for Observed {
        fn length(&self) -> io::Result<u64> { Ok(self.0.metadata()?.len()) }
        fn read_at(&self, data: &mut [u8], offset: u64) -> io::Result<usize> { FileExt::read_at(&self.0, data, offset) }
    }
    let bytes = (0..8192).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let path = scratch("observed");
    std::fs::write(&path, &bytes).unwrap();
    let mut disk = Disk::default();
    let sent = disk.range(Observed(File::open(&path).unwrap()), 0, u64::MAX, Recovery::Ask).unwrap().unwrap();
    let actual = push(&disk, 7, &sent);
    let expected = State::default().send(7, &bytes, Recovery::Ask);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(actual, expected);
}

/// The heap this thread holds, now and at most: what a test can say about memory without timing or other tests'
/// threads in the way.
struct Counting;

thread_local! { static HEAP: Cell<(usize, usize)> = const { Cell::new((0, 0)) } }

// A global allocator is unsafe to implement, and it is the only portable
// way to measure what a call holds. It hands everything to the system allocator.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HEAP.with(|heap| { let (now, peak) = heap.get(); heap.set((now + layout.size(), peak.max(now + layout.size()))) });
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HEAP.with(|heap| { let (now, peak) = heap.get(); heap.set((now.saturating_sub(layout.size()), peak)) });
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// A file of this test's own, gone first.
fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("dispatch-protocol-state-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

/// The root, then the chunks at `runs`, each read from the file as it goes: what the part sends.
fn push(disk: &Disk, object: u32, runs: &Runs) -> Vec<Notify> {
    let chunks = positions(runs).map(|index| disk.chunk(object, index).unwrap().expect("the file holds what was hashed"));
    std::iter::once(disk.announce(object)).chain(chunks).collect()
}

/// A file bigger than a memory budget would allow held whole (sparse: zeros but for a few bytes written, across chunk
/// edges and in the short last chunk) is sent from disk holding at most a 64th of it (its hashes, never its bytes). Its
/// root is that of its chunks' hashes made from what was written; written chunks read back by index as they are.
#[test]
fn big() {
    let path = scratch("big");
    let size = (1u64 << 30) + 77;
    let written: Vec<(u64, Vec<u8>)> = [0, 1000 * CHUNK as u64 - 5, size - 40].iter().enumerate().map(|(i, &at)| (at, Rng(i as u64).bytes(20))).collect();
    let file = File::create(&path).unwrap();
    file.set_len(size).unwrap();
    written.iter().for_each(|(at, bytes)| file.write_all_at(bytes, *at).unwrap());
    let chunk = |index: u64| {
        let start = index * CHUNK as u64;
        let mut data = vec![0; (size - start).min(CHUNK as u64) as usize];
        for (at, bytes) in &written {
            for (offset, byte) in bytes.iter().enumerate() {
                if let Some(i) = (at + offset as u64).checked_sub(start).filter(|&i| i < data.len() as u64) { data[i as usize] = *byte }
            }
        }
        data
    };
    let marked: Vec<u64> = written.iter().flat_map(|(at, bytes)| [at / CHUNK as u64, (at + bytes.len() as u64 - 1) / CHUNK as u64]).collect();
    let count = size.div_ceil(CHUNK as u64);
    let zero = leaf(&[0; CHUNK]);
    let expected = Tree::new((0..count).map(|i| if marked.contains(&i) || i == count - 1 { leaf(&chunk(i)) } else { zero }).collect());
    let mut disk = Disk::default();
    let held = HEAP.with(|heap| { let (now, _) = heap.get(); heap.set((now, now)); now });
    let sent = disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap();
    let peak = HEAP.with(Cell::get).1 - held;
    let read: Vec<Vec<u8>> = marked.iter().map(|&i| match disk.chunk(5, i as usize).unwrap() {
        Some(Notify::Chunk(chunk)) if chunk.object == 5 && chunk.index == i => chunk.data,
        other => panic!("chunk {i}: {other:?}"),
    }).collect();
    std::fs::remove_file(&path).unwrap();
    assert!(peak < (size / 64) as usize, "held {peak} bytes for a {size}-byte file");
    assert_eq!((sent, disk.len() as u64, disk.root(), disk.version()), (Some(vec![(0, count)]), count, expected.root(), 1));
    assert_eq!(read, marked.iter().map(|&i| chunk(i)).collect::<Vec<_>>());
}

/// A big download (a sparse file of 64 MiB, a few bytes written) into a file holds at most a 16th of it on the heap
/// (hashes and a chunk at a time, never the file), and ends with the sender's file: the same root read back from disk.
#[test]
fn big_download() {
    let (path, received) = (scratch("big-download"), scratch("big-download-received"));
    let file = File::create(&path).unwrap();
    file.set_len(64 << 20).unwrap();
    file.write_all_at(b"written", 40 << 20).unwrap();
    let mut disk = Disk::default();
    let runs = disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap().unwrap();
    let held = HEAP.with(|heap| { let (now, _) = heap.get(); heap.set((now, now)); now });
    let mut replica = Replica::from(Cached::open(File::options().read(true).write(true).create(true).open(&received).unwrap()).unwrap());
    let mut done = replica.apply(disk.announce(0));
    for index in positions(&runs) { done = replica.apply(disk.chunk(0, index).unwrap().unwrap()) }
    let peak = HEAP.with(Cell::get).1 - held;
    drop(replica);
    let back = Cached::open(File::open(&received).unwrap()).unwrap().root();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&received).unwrap();
    assert!(peak < (64 << 20) / 16, "held {peak} bytes for a 64 MiB download");
    assert_eq!((done, back), (true, disk.root()));
}

/// A file's versions on disk (bytes overwritten, the tail cut, bytes appended) sent from disk in both modes: each send
/// is what `State` sends for the same bytes. Over clean and lossy links (loss, doubles, holding back, reordering,
/// flipped bits) a replica writing into a file does exactly what one in memory does, and its file holds only the
/// sender's contents at the versions sent, in growing versions, ending at the newest. A chunk the file no longer holds
/// as hashed reads as none.
#[test]
fn syncs() {
    let (path, received) = (scratch("syncs"), scratch("syncs-received"));
    for seed in 0..18 {
        let recovery = [Recovery::Ask, Recovery::Replace][seed as usize % 2];
        let link = [Link { loss: 0, double: 0, delay: 0, spoil: 0 }, Link { loss: 20, double: 10, delay: 10, spoil: 5 }, Link { loss: 40, double: 20, delay: 20, spoil: 10 }][seed as usize / 2 % 3];
        let mut rng = Rng(seed);
        let len = rng.below(100 * CHUNK);
        let mut bytes = rng.bytes(len);
        let (mut disk, mut state, mut replica) = (Disk::default(), State::default(), Replica::default());
        let mut cached = Replica::from(Cached::open(File::options().read(true).write(true).create(true).truncate(true).open(&received).unwrap()).unwrap());
        let (mut sent, mut got) = (Vec::new(), Vec::new());
        let (mut up, mut late_up, mut late_down): (Vec<Command>, _, _) = (Vec::new(), Vec::new(), Vec::new());
        for round in 0..120 {
            let mut down = Vec::new();
            if round < 6 {
                let at = rng.below(bytes.len() + 1);
                match round % 3 {
                    0 => { let end = (at + rng.below(3 * CHUNK)).min(bytes.len()); let fresh = rng.bytes(end - at); bytes[at..end].copy_from_slice(&fresh) }
                    1 => bytes.truncate(at),
                    _ => { let n = rng.below(3 * CHUNK); bytes.extend(rng.bytes(n)) }
                }
                std::fs::write(&path, &bytes).unwrap();
            }
            if round < 6 || recovery == Recovery::Replace {
                let pushed = disk.send(File::open(&path).unwrap(), recovery).unwrap().map_or(Vec::new(), |runs| push(&disk, 0, &runs));
                assert_eq!(pushed, state.send(0, &bytes, recovery), "seed {seed}: as State sends the same bytes");
                sent.push((disk.version(), bytes.clone()));
                down.extend(pushed);
            }
            for command in link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {}) {
                match disk.answer(&command) {
                    Answer::Reply(notify) => down.push(notify),
                    Answer::Stream(runs) => down.extend(push(&disk, command.object(), &runs)),
                }
            }
            for notify in link.carry(&mut rng, down, &mut late_down, spoil) {
                assert_eq!(cached.apply(notify.clone()), replica.apply(notify), "seed {seed}: as in memory");
                if let Some(state) = cached.state().filter(|state| got.last().is_none_or(|(version, _)| *version != state.version())) {
                    let value = (state.version(), std::fs::read(&received).unwrap());
                    assert_eq!(replica.state().map(|state| (state.version(), state.bytes())).as_ref(), Some(&value), "seed {seed}");
                    got.push(value);
                }
            }
            if recovery == Recovery::Ask {
                let asked = [cached.ask(0), Some(cached.have(0))];
                assert_eq!(asked, [replica.ask(0), Some(replica.have(0))], "seed {seed}: as in memory");
                up.extend(asked.into_iter().flatten());
            }
        }
        let versions: Vec<u64> = got.iter().map(|(version, _)| *version).collect();
        assert!(versions.windows(2).all(|pair| pair[0] < pair[1]), "seed {seed}: went back: {versions:?}");
        assert!(got.iter().all(|value| sent.contains(value)), "seed {seed}: a value never sent");
        assert_eq!(got.last().map(|(_, bytes)| bytes), Some(&bytes), "seed {seed}");
    }
    // Changed under the sender: the chunk that changed reads as none, the others as hashed; none past the end.
    let mut bytes = Rng(99).bytes(3 * CHUNK + 5);
    std::fs::write(&path, &bytes).unwrap();
    let mut disk = Disk::default();
    disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap();
    bytes[CHUNK] ^= 1;
    std::fs::write(&path, &bytes).unwrap();
    let read: Vec<bool> = (0..5).map(|index| disk.chunk(0, index).unwrap().is_some()).collect();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&received).unwrap();
    assert_eq!(read, [true, false, true, true, false]);
}

/// Rounds over a clean link until the replica is complete: it asks, the sender answers. The chunk positions sent,
/// sorted.
fn sync(disk: &Disk, replica: &mut Replica<Cached>) -> Vec<usize> {
    let mut sent = Vec::new();
    for _ in 0..20 {
        if replica.complete() { break }
        for command in replica.ask(0).into_iter().chain([replica.have(0)]) {
            match disk.answer(&command) {
                Answer::Reply(notify) => {
                    replica.apply(notify);
                }
                Answer::Stream(runs) => {
                    sent.extend(positions(&runs));
                    for notify in push(disk, 0, &runs) { replica.apply(notify); }
                }
            }
        }
    }
    sent.sort_unstable();
    sent
}

/// A download into a file keeps every chunk that came, on disk at its offset until the ones before it are in: a push of
/// 300 chunks with its root last holds all 300 and fetches nothing. Restarted from its partial file (128 chunks, one
/// spoiled on disk) for a newer state (cut mid-chunk to 100 chunks, one changed), it fetches exactly the chunks that
/// differ: the spoiled one, the changed one and the new short last; then its file is exactly the sender's.
#[test]
fn restarts() {
    let (path, received) = (scratch("restarts"), scratch("restarts-received"));
    let open = || File::options().read(true).write(true).create(true).open(&received).unwrap();
    let mut first = Rng(5).bytes(300 * CHUNK);
    std::fs::write(&path, &first).unwrap();
    let mut disk = Disk::default();
    let runs = disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap().unwrap();
    let mut replica = Replica::from(Cached::open(open()).unwrap());
    let mut pushed = push(&disk, 0, &runs);
    pushed.rotate_left(1);
    for notify in pushed { replica.apply(notify); }
    let held = replica.progress();
    let fetched = sync(&disk, &mut replica);
    let whole = std::fs::read(&received).unwrap() == first;
    drop(replica);
    let file = open();
    file.set_len(128 * CHUNK as u64).unwrap();
    file.write_all_at(&[!first[5 * CHUNK]], 5 * CHUNK as u64).unwrap();
    first.truncate(99 * CHUNK + 17);
    first[50 * CHUNK] ^= 1;
    std::fs::write(&path, &first).unwrap();
    disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap();
    let mut replica = Replica::from(Cached::open(file).unwrap());
    let again = sync(&disk, &mut replica);
    let after = std::fs::read(&received).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&received).unwrap();
    assert_eq!((held, fetched, whole), ((300, 300), Vec::new(), true));
    assert_eq!((again, after == first, replica.failed()), (vec![5, 50, 99], true, None));
}

/// A download into a file keeps every chunk that came (spec "Mosh": "if we receive part further away from our last, we
/// still add it to list, then we can ask server to retransmit missing parts"): after a lost one the rest of the stream
/// waits on disk at its offsets and only the lost chunk goes again; over a link that loses and reorders, each chunk goes
/// about once per loss, never once per tree group of the file (an 8 MiB remote read sent its chunks 29 times each).
/// A chunk parked past a count that shrank goes with it: the file ends exactly the sender's.
#[test]
fn a_download_keeps_every_chunk_that_came() {
    let (path, received) = (scratch("keeps"), scratch("keeps-received"));
    let open = || Cached::open(File::options().read(true).write(true).create(true).truncate(true).open(&received).unwrap()).unwrap();
    let chunks = |notifies: &[Notify]| notifies.iter().filter(|n| matches!(n, Notify::Chunk(_))).count();
    let bytes = Rng(7).bytes(1200 * CHUNK - 99);
    std::fs::write(&path, &bytes).unwrap();
    let mut disk = Disk::default();
    let runs = disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap().unwrap();
    // One early chunk lost, the rest in order: the lost one goes again, alone.
    let mut replica = Replica::from(open());
    let pushed = push(&disk, 0, &runs);
    let first = chunks(&pushed);
    for notify in pushed.into_iter().filter(|n| !matches!(n, Notify::Chunk(StateChunk { index: 1, .. }))) { replica.apply(notify); }
    let again = sync(&disk, &mut replica);
    assert_eq!((first, again, std::fs::read(&received).unwrap() == bytes), (1200, vec![1], true));
    // Lossy and reordering, with the sender's resend rule: about one send per chunk and loss.
    for seed in 0..4 {
        let mut rng = Rng(seed);
        let link = Link { loss: 10, double: 0, delay: 10, spoil: 0 };
        let mut replica = Replica::from(open());
        let (mut up, mut down, mut late_up, mut late_down) = (Vec::new(), push(&disk, 0, &runs), Vec::new(), Vec::new());
        let (mut resend, mut now, mut sent) = (Resend::default(), 0, 0);
        for _ in 0..200 {
            sent += chunks(&down);
            for piece in &down { resend.sent(piece, now); }
            for piece in link.carry(&mut rng, std::mem::take(&mut down), &mut late_down, |_, _| {}) { replica.apply(piece); }
            up.extend(replica.reply(0));
            now = resend.deadline().unwrap_or(now).max(now + 1_000);
            for command in link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {}) {
                if !resend.heard(&command, now) { continue }
                match disk.answer(&command) {
                    Answer::Reply(piece) => down.push(piece),
                    Answer::Stream(runs) => down.extend(push(&disk, 0, &runs)),
                }
            }
            if resend.poll(now) { down.push(disk.announce(0)); }
            if replica.complete() && resend.deadline().is_none() && down.is_empty() { break }
        }
        assert_eq!(std::fs::read(&received).unwrap() == bytes && replica.complete(), true, "seed {seed}");
        assert!(sent <= 1200 * 3 / 2, "seed {seed}: {sent} chunks sent for 1200");
    }
    // Parked past a count that shrank: dropped, the file exactly the newer state's.
    let mut replica = Replica::from(open());
    for notify in push(&disk, 0, &runs).into_iter().skip(2) { replica.apply(notify); }
    let short = bytes[..300 * CHUNK + 5].to_vec();
    std::fs::write(&path, &short).unwrap();
    disk.send(File::open(&path).unwrap(), Recovery::Ask).unwrap();
    replica.apply(disk.announce(0));
    sync(&disk, &mut replica);
    let after = std::fs::read(&received).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&received).unwrap();
    assert_eq!((after == short, replica.complete()), (true, true));
}

/// A window is the same state as its bytes in memory, including unaligned starts, truncated tails and empty windows.
#[test]
fn windows() {
    let path = scratch("windows");
    let bytes = include_bytes!("../Cargo.toml").repeat(100);
    std::fs::write(&path,&bytes).unwrap();
    for (offset,length) in [(0,u64::MAX),(7,1001),(bytes.len() as u64-7,100),(bytes.len() as u64+1,10),(0,0)] {
        let mut disk = Disk::default();
        let runs = disk.range(File::open(&path).unwrap(),offset,length,Recovery::Ask).unwrap().unwrap();
        let start = offset.min(bytes.len() as u64) as usize;
        let end = offset.saturating_add(length).min(bytes.len() as u64) as usize;
        let state = State::new(1,&bytes[start..end]);
        assert_eq!(push(&disk,3,&runs),state.push(3,&vec![(0,state.len() as u64)]));
    }
    std::fs::remove_file(path).unwrap();
}

/// The full digest is the SHA-256 over each chunk's full SHA-256, in order: the same where a file is served (`Disk`)
/// and where its copy is checked (`Cached::open_with_digest`), and another for other bytes of the same size.
#[test]
fn the_full_digest_is_over_the_chunks_full_hashes() {
    let directory = std::env::temp_dir().join(format!("dispatch-state-digest-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("file");
    let bytes: Vec<u8> = (0..(CHUNK * 3 + 17)).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let mut disk = Disk::default();
    disk.range(std::fs::File::open(&path).unwrap(), 0, bytes.len() as u64, Recovery::Ask).unwrap();
    let mut expected = messages::sha256::State::new();
    for chunk in bytes.chunks(CHUNK) { expected.update(&messages::sha256::hash(chunk)); }
    let expected = expected.finish();
    assert_eq!(disk.digest(), expected);
    assert_eq!(Cached::open_with_digest(std::fs::File::open(&path).unwrap()).unwrap().1, expected);
    let mut other = bytes.clone();
    other[CHUNK * 2] ^= 1;
    std::fs::write(&path, &other).unwrap();
    assert_ne!(Cached::open_with_digest(std::fs::File::open(&path).unwrap()).unwrap().1, expected);
    assert_eq!(Disk::default().digest(), messages::sha256::State::new().finish(), "nothing hashed: the empty digest");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn distant_chunks_never_extend_a_partial_file() {
    let path = scratch("park-window");
    let file = File::options().create_new(true).read(true).write(true).open(&path).unwrap();
    let mut cached = Cached::open(file).unwrap().chunks;
    let last = (MAX_FILE / CHUNK as u64 - 1) as usize;
    assert!(!cached.park(last, &[1; CHUNK]).unwrap());
    assert_eq!(cached.file.metadata().unwrap().len(), 0);
    let far = PARK_BYTES as usize / CHUNK + 1;
    assert!(!cached.park(far, &[1; CHUNK]).unwrap());
    cached.put(0, vec![2; CHUNK]).unwrap();
    assert!(cached.park(far, &[1; CHUNK]).unwrap());
    assert_eq!(cached.size, CHUNK as u64);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn the_download_reserve_is_checked_again_during_a_transfer() {
    let mut budget = WriteBudget::default();
    budget.charge_with(1 << 20, || Ok(RESERVE * 3)).unwrap();
    budget.charge_with(10, || Ok(RESERVE + 15)).unwrap();
    let error = budget.charge_with(6, || Ok(RESERVE + 5)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
}

#[test]
fn only_the_announced_tail_may_be_short() {
    let path = scratch("tail");
    let file = File::options().create_new(true).read(true).write(true).open(&path).unwrap();
    let mut cached = Cached::open(file).unwrap().chunks;
    assert!(!cached.park(1, &[1]).unwrap());
    cached.truncate(3).unwrap();
    assert!(cached.park(1, &[1]).is_err());
    assert!(cached.put(0, vec![1]).is_err());
    assert_eq!(cached.file.metadata().unwrap().len(), 0);
    assert!(cached.park(2, &[2]).unwrap());
    for i in 0..2 { cached.put(i, vec![1; CHUNK]).unwrap(); }
    let tail = cached.unpark(2).unwrap().unwrap();
    cached.put(2, tail).unwrap();
    assert_eq!(cached.size, (2 * CHUNK + 1) as u64);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn the_64_gib_root_accepts_the_partial_last_chunk_without_allocating_the_file() {
    let path = scratch("maximum");
    let file = File::options().create_new(true).read(true).write(true).open(&path).unwrap();
    let mut replica = Replica::from(Cached::open(file).unwrap());
    let bytes = 64u64 << 30;
    let count = bytes.div_ceil(CHUNK as u64);
    let root = |version, count| Notify::Root(crate::StateRoot { object: 1, version, count, root: vec![1; 8] });
    replica.apply(root(1, count));
    let tail = vec![1; (bytes % CHUNK as u64) as usize];
    replica.apply(Notify::Chunk(StateChunk { object: 1, index: count - 1, data: tail }));
    assert_eq!(replica.failed(), None);
    assert_eq!(replica.progress(), (1, count as usize));
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    replica.apply(root(2, count + 1));
    assert!(replica.failed().is_some());
    std::fs::remove_file(path).unwrap();
}

/// The free space a download's budget reads is the figure `df` gives for the same folder: a `struct statfs` read with
/// another layout (Linux's glibc and musl word, Intel Macs' legacy symbol) puts other fields where the block size
/// and the available count are.
#[test]
fn the_budgets_free_space_is_the_one_df_reports() {
    let path = scratch("space");
    let file = File::options().create_new(true).read(true).write(true).open(&path).unwrap();
    let before = space::available(&file).unwrap();
    let output = std::process::Command::new("/bin/df").arg("-k").arg(&path).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let fields = text.lines().nth(1).unwrap().split_whitespace().collect::<Vec<_>>();
    let df = fields[3].parse::<u64>().unwrap() * 1024;
    let after = space::available(&file).unwrap();
    // Other writers move it between the reads: within 1 GiB of df's figure, whose units are kibibytes.
    let (low, high) = (before.min(after), before.max(after));
    assert!(df + (1 << 30) >= low && high + (1 << 30) >= df, "fstatfs {before}..{after} bytes, df {df}");
    assert!(low > 0, "a folder a test can write in has room");
    std::fs::remove_file(path).unwrap();
}
