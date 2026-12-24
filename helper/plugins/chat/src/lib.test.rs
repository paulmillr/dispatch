use crate::*;
use messages::api::{ChatKey, command};
use state::link::{Link, Rng, spoil};
use state::{Change, Command, Notify, Object, Resend, Table, positions};

/// A recorded chat: its items and value after each step.
type Steps = Vec<(Vec<Item>, ChatValue)>;

/// Histories built from typed records: growing output, edited open records and sealed history blocks.
fn chats() -> Vec<Steps> {
    (0..3).map(|seed| {
        let mut steps = Vec::new();
        let mut frozen = Vec::new();
        for i in 0..40 {
            let mut item = Item { record: ChatRecord { id: format!("record-{seed}-{i}"), text: "history ".repeat(160), ..Default::default() }, output: "output ".repeat(100 + i), ..Default::default() };
            let mut items = frozen.clone(); items.push(item.clone());
            steps.push((items, ChatValue::default()));
            item.record.text.push_str(" completed");
            item.output.push_str(" done");
            frozen.push(item);
            steps.push((frozen.clone(), ChatValue::default()));
        }
        steps
    }).collect()
}

/// Per step, how many leading items never change again: the frozen history a bridge knowing the future would have.
fn frozen(steps: &Steps) -> Vec<usize> {
    let mut limit = usize::MAX;
    let mut out: Vec<usize> = (0..steps.len()).rev().map(|s| {
        if let Some((next, _)) = steps.get(s + 1) { limit = limit.min(steps[s].0.iter().zip(next).take_while(|(a, b)| a == b).count()) }
        limit.min(steps[s].0.len())
    }).collect();
    out.reverse();
    out
}

/// The sender fed a chat step by step.
struct Feed<'a> { steps: &'a Steps, frozen: Vec<usize>, at: usize, chat: Chat }

impl<'a> Feed<'a> {
    fn new(steps: &'a Steps) -> Self { Feed { steps, frozen: frozen(steps), at: 0, chat: Chat::default() } }

    /// The next step's change, if any is left.
    fn next(&mut self) -> Option<Vec<(Child, Runs)>> {
        let (items, value) = self.steps.get(self.at)?;
        let done = if self.at == 0 { 0 } else { self.frozen[self.at - 1] };
        let changed = self.chat.set(&items[done..self.frozen[self.at]], &items[self.frozen[self.at]..], value);
        self.at += 1;
        Some(changed)
    }
}

/// The chat the tests open (the host's id for it).
const CHAT: u32 = 7;

/// The app's side of the connection: its table (the chat's listing opens its blocks and open records), with the outputs
/// and diffs the chat it holds names opened apart (all of them here, each wanted at the root its record names).
struct App(Table<Child>);

impl Default for App {
    fn default() -> Self { Self(Table::new(children)) }
}

impl App {
    /// The outputs and diffs the chat it holds names (its subagents' records' too), with their roots.
    fn named(&self) -> Option<Vec<(Child, ChatFile)>> {
        fn files(r: &ChatRecord, out: &mut Vec<(Child, ChatFile)>) {
            out.extend(r.output.clone().map(|file| (Child::Output(r.id.clone()), file)));
            out.extend(r.documents.iter().enumerate().filter_map(|(i, d)| Some((Child::Diff(r.id.clone(), i), d.diff.clone()?))));
            for child in r.tool.iter().flat_map(|t| &t.children) { files(child, out) }
        }
        let (records, _) = read(|child| self.0.state(child))?;
        let mut out = Vec::new();
        for r in &records { files(r, &mut out) }
        Some(out)
    }

    /// What it shows: the chat with its outputs and diffs, once each is held with the root its record names.
    fn read(&self) -> Option<(Vec<Item>, ChatValue)> {
        let (records, value) = read(|child| self.0.state(child))?;
        let text = |child: Child, file: Option<ChatFile>| -> Option<String> {
            let Some(file) = file else { return Some(String::new()) };
            let bytes = self.0.state(&child).filter(|s| s.root()[..] == file.root[..])?.bytes();
            assert_eq!(bytes.len() as u64, file.length, "{child:?}: the length its record names");
            Some(String::from_utf8(bytes).unwrap())
        };
        fn item(mut record: ChatRecord, text: &dyn Fn(Child, Option<ChatFile>) -> Option<String>) -> Option<Item> {
            let output = text(Child::Output(record.id.clone()), record.output.take())?;
            let diffs = record.documents.iter_mut().enumerate().map(|(i, d)| text(Child::Diff(record.id.clone(), i), d.diff.take())).collect::<Option<_>>()?;
            let children = record.tool.as_mut().map(|t| std::mem::take(&mut t.children)).unwrap_or_default();
            let children = children.into_iter().map(|c| item(c, text)).collect::<Option<Vec<_>>>()?;
            if let Some(tool) = record.tool.as_mut() { tool.children = children.iter().map(|c| c.record.clone()).collect() }
            Some(Item { record, output, diffs, children })
        }
        Some((records.into_iter().map(|r| item(r, &text)).collect::<Option<_>>()?, value))
    }

    /// Opens each output and diff the chat it holds names, at the root it names, and closes those no longer named;
    /// then the table's replies to what arrived.
    fn reply(&mut self) -> (Vec<Change<Child>>, Vec<Command>) {
        let mut changes = Vec::new();
        if let Some(named) = self.named() {
            let parts: Vec<Child> = self.0.iter().map(|(_, child, _)| child.clone()).filter(|child| matches!(child, Child::Output(..) | Child::Diff(..))).collect();
            for child in parts.iter().filter(|child| !named.iter().any(|(name, _)| name == *child)) { changes.extend(self.0.close(child)) }
            for (child, file) in named { changes.extend(self.0.open(child, State::default(), file.root.try_into().ok())) }
        }
        (changes, self.0.reply())
    }
}

/// The app's chat.open and chat.close calls as the sender takes them, each in order: the children open, by id.
fn calls(objects: &mut BTreeMap<u32, Child>, changes: Vec<Change<Child>>) {
    for change in changes {
        match command(CHAT, change) {
            command::Chat::Open(open) => drop(objects.insert(open.object, match open.key {
                ChatKey::Chat(k) if k.chat == CHAT => Child::Top,
                ChatKey::Open(k) if k.chat == CHAT => Child::Open,
                ChatKey::Block(k) if k.chat == CHAT => Child::Block(k.index as usize),
                ChatKey::Output(k) if k.chat == CHAT => Child::Output(k.record),
                ChatKey::Diff(k) if k.chat == CHAT => Child::Diff(k.record, k.document as usize),
                other => panic!("a key of chat {CHAT}: {other:?}"),
            })),
            command::Chat::Close(close) => drop(objects.remove(&close.object)),
            other => panic!("the table sends only opens and closes: {other:?}"),
        }
    }
}

/// The sender's round: its answers to what arrived (nothing for an id closed since), then for each state open its
/// queued chunks after its root, or its root alone on opening, change or a resend deadline.
fn serve(chat: &Chat, announce: &BTreeSet<Child>, commands: Vec<Command>, queue: &mut BTreeMap<Child, BTreeSet<usize>>, objects: &BTreeMap<u32, Child>, resends: &mut BTreeMap<u32, Resend>, now: u64) -> Vec<Notify> {
    let mut out = Vec::new();
    for command in commands {
        let object = command.object();
        let Some(child) = objects.get(&object) else { continue };
        let Some(state) = chat.state(child) else { continue };
        let resend = resends.entry(object).or_default();
        if !resend.heard(&command, now) { continue }
        match state.answer(&command) {
            state::Answer::Reply(notify) => { resend.sent(&notify, now); out.push(notify) }
            state::Answer::Stream(runs) => drop(queue.insert(child.clone(), positions(&runs).collect())),
        }
    }
    let queue = std::mem::take(queue);
    for (&id, child) in objects {
        let Some(state) = chat.state(child) else { continue };
        let resend = resends.entry(id).or_default();
        let sent = match queue.get(child) {
            Some(queued) if !queued.is_empty() => state.push(id, &state::runs(queued.iter().copied())),
            _ if announce.contains(child) || resend.poll(now) => vec![state.announce(id)],
            _ => continue,
        };
        for notify in &sent { resend.sent(notify, now) }
        out.extend(sent);
    }
    out
}

/// Every recorded chat, its steps taken a few at a time, over clean and lossy links (loss, doubles, delays, flipped
/// bits), each changed or opened state's root announced until acknowledged. Half the seeds push chunks too; half only
/// answer requests. Every chat the app shows (outputs and diffs included) is one the sender had, never older than the
/// one before, and it ends at the sender's last with every sent state acknowledged.
#[test]
fn converges() {
    for (n, steps) in chats().iter().enumerate() {
        for seed in 0..12u64 {
            let mut rng = Rng(seed << 8 | n as u64);
            let (odds, quiet) = ([0, 20, 40][seed as usize % 3], seed % 2 == 1);
            let (mut feed, mut app, mut shown, mut objects) = (Feed::new(steps), App::default(), None, BTreeMap::new());
            let mut changes = app.0.open(Child::Top, State::default(), None);
            let (mut queue, mut resends, mut up, mut down, mut late_up, mut late_down) = (BTreeMap::new(), BTreeMap::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for round in 0..steps.len() + 3000 {
                let mut announce = BTreeSet::new();
                for _ in 0..rng.below(4) {
                    let Some(changed) = feed.next() else { break };
                    announce.extend(changed.iter().map(|(child, _)| child.clone()));
                    if !quiet && rng.chance(50) {
                        for (child, runs) in changed { queue.entry(child).or_insert_with(BTreeSet::new).extend(positions(&runs)) }
                    }
                }
                announce.extend(changes.iter().filter_map(|change| if let Change::Open(_, child) = change { Some(child.clone()) } else { None }));
                calls(&mut objects, std::mem::take(&mut changes));
                resends.retain(|object, _| objects.contains_key(object));
                let link = Link { loss: odds, double: odds, delay: odds, spoil: odds };
                let commands = link.carry(&mut rng, std::mem::take(&mut up), &mut late_up, |_, _| {});
                down.extend(serve(&feed.chat, &announce, commands, &mut queue, &objects, &mut resends, round as u64 * 1000));
                for notify in link.carry(&mut rng, std::mem::take(&mut down), &mut late_down, spoil) { changes.extend(app.0.apply(notify)) }
                if let Some(held) = app.read() {
                    let from = shown.unwrap_or(0);
                    let found = steps[from..].iter().position(|step| *step == held);
                    shown = Some(from + found.unwrap_or_else(|| panic!("chat {n} seed {seed}: a state the sender never had, or older")));
                }
                let (opened, asked) = app.reply();
                changes.extend(opened);
                up.extend(asked);
                if feed.at == steps.len() && shown == Some(steps.len() - 1) && resends.values().all(|resend| resend.deadline().is_none()) { break }
            }
            assert_eq!(app.read().as_ref(), steps.last(), "chat {n} seed {seed}");
            assert!(resends.values().all(|resend| resend.deadline().is_none()), "chat {n} seed {seed}: final states acknowledged");
        }
    }
}

/// Over a clean link with every change pushed for what is open, and each state the app opens pushed whole: after each
/// step the app holds exactly the sender's chat (outputs and diffs included) without asking for anything, a sealed
/// block's chunks travel once (the frozen history never again), and everything the sender pushed coming again
/// afterwards, in any order, leaves the app at the last chat.
#[test]
fn travels() {
    let (mut pushed, mut whole, mut blocks, mut raw, mut packed) = (0, 0, 0, 0, 0);
    for (n, steps) in chats().iter().enumerate() {
        let (mut feed, mut app, mut objects, mut log) = (Feed::new(steps), App::default(), BTreeMap::new(), Vec::new());
        let mut counts: BTreeMap<Child, usize> = BTreeMap::new();
        let mut changes = app.0.open(Child::Top, State::default(), None);
        for step in steps {
            let open = |objects: &BTreeMap<u32, Child>, child: &Child| objects.iter().find(|(_, open)| *open == child).map(|(id, _)| *id);
            let mut send: Vec<(u32, Child, Runs)> = feed.next().unwrap().into_iter().filter_map(|(child, runs)| Some((open(&objects, &child)?, child, runs))).collect();
            loop {
                for (id, child, runs) in std::mem::take(&mut send) {
                    *counts.entry(child.clone()).or_default() += positions(&runs).count();
                    for notify in feed.chat.state(&child).unwrap().push(id, &runs) {
                        changes.extend(app.0.apply(notify.clone()));
                        log.push(notify);
                    }
                }
                changes.extend(app.reply().0);
                if changes.is_empty() { break }
                for change in std::mem::take(&mut changes) {
                    if let Change::Open(id, child) = &change { send.push((*id, child.clone(), vec![(0, feed.chat.state(child).unwrap().len() as u64)])) }
                    calls(&mut objects, vec![change]);
                }
            }
            assert_eq!((app.reply(), app.read().as_ref()), ((vec![], vec![]), Some(step)), "chat {n}");
            let states = [&feed.chat.top, &feed.chat.open].into_iter().chain(&feed.chat.blocks).chain(feed.chat.parts.values());
            whole += states.map(State::len).sum::<usize>();
        }
        for (i, block) in feed.chat.blocks.iter().enumerate() { assert_eq!(counts.get(&Child::Block(i)), Some(&block.len()), "chat {n} block {i}") }
        (pushed, blocks) = (pushed + counts.values().sum::<usize>(), blocks + feed.chat.blocks.len());
        for block in &feed.chat.blocks {
            let bytes = block.bytes();
            (raw, packed) = (raw + ChatBlock::decode(&bytes).unwrap().length, packed + bytes.len());
        }
        Rng(n as u64).shuffle(&mut log);
        for notify in log { app.0.apply(notify); }
        assert_eq!(app.read().as_ref(), steps.last(), "chat {n}");
    }
    assert!(blocks > 0, "the recorded chats seal history blocks");
    println!("chunks pushed {pushed}, all states' chunks summed over the steps {whole}; {blocks} blocks, {raw} bytes of records in {packed}");
}

#[test]
fn oversized_block_lengths_are_refused() {
    let mut state = State::default();
    for length in [MAX_BLOCK as u64 + 1, u64::MAX] {
        set(&mut state, Child::Block(0), &ChatBlock { length, data: vec![] }.encoded());
        assert!(block(&state).is_none());
    }
}
