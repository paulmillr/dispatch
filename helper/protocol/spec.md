# Mosh

UDP itself doesn't improve perf by itself, what it gives us:

- ability to change ip easily on client (we still can accept datagram)
- more control over re-trasmission (we can for example send same packet multiple times if it is important in parallel before client ask for re-transmission)
- most important part, we can choose which packets are ok to skip!
  - tcp/ssh requires all packets, so if one packet is missing, whole stream is stuck until we receive it
  - basically we have some state, it was updated twice, first update packet lost, second received, in tcp world we would constantly retransmit old
    update (and probably cannot even send new update!). But that update is obsolete and not needed. So we send only last update, accepting that old
    update is lost. With constant packet loss our queue will grow and everything will halt because we re-transmit old state nobody needs, while actual,
    new state sits very deep in queue. This also means for most things we want to send "current state", not "list of updates how to get to new state"
    as much as possible, because list of updates needs to be sent fully, where state can be "only last one".
  - instead of sending ansi stream for pty or list of "state changes" for tmux/herdr, we can send actual state from time to time,
    with some "sequence" number. client then accepts it/applies only if sequence is larger.
    - we can send state without client asking
    - important part here is to make sure packet we are sending is less than MTU (1400, could be 1300 on mobile network, 1200 feels safe)
      - if datagram consists of multiple packets, then it won't be "received" until all ethernet packets received.
      - 1200 bytes means we can send around 80x24 screen if 1 byte utf8, probably more with compression
      - for herdr state is list of windows/panes, for herdr list of sessions
      - chat should be streamanble too, as files, etc. if we receive part further away from our last, we still add it to list, then we can ask server to
        retrasmit missing parts.
      - for now UI won't show those, later we may show "last message" & loading for non-received messages
      - we also should have per pane/session/window streams (separate), if one session has missing packet, it shouldn't stop other sessions for applying updates
        - basically, we need order of updates only inside session/pty, but not with different ptys
        - client should send from time to time information about which pane/window is open/focused. user may switch frequently, so we need something like "last open"
          - this allows us prioritize updates and send information for focused more frequently
            - if user looked in pane last time 1h ago, we can send updates more rarely
          - important thing: bell/OSC notification inside pane/window should immediately raise priority
          - file transfer should have less priority than other commands/shell updates
          - per-pane agent state (idle, blocked, working), program status, progress, passwordInput are state, we never send old state, only new one even if old message is lost
            - bell set when happens, cleared on tab visit (if we got information that user visited tab after bell, we don't resent bell even if it never went through).
          - for once notifications (desktop notifications, clipboard copy) - we resend those, but "bell" is cleared by visiting tab, but those should have
            time limit. if we very unlucky it is better skip clipboard copy at all, than "lets write user clipboard hours from actual event".
  - commands should work same way as input works in mosh (append only list, strict order)
- stats streamed from server to client (when enabled/available) without client asking
- since packets pretty small one, on priority stuff (commands) we can double/triple send packet if we know there is often packet loss, not much more bw, but
  will significantly increase chance that packet will get received. for that we need information about packet loss in connection state machine.
  - notifications can be stale, we don't resent/retransmit those. if client received newer notification state, there is no point in sending old one.
    state machine should solve that, because we sending state, not "history of how we got that state"
- how it should work:
  - `dispatch-helper ssh` (we already have it!) connects via ssh, `dispatch-helper mosh` wrap command same way and connects via mosh to any mosh capable server
    - if there is helper installed on server, we start "mosh" like server via it (even if connected via ssh)
      - this opens udp port, so should be option/capability (same way as we can install helper, but without stats?)
      - there is no need to support generic mosh client with our server, but we should retain as much protocol as possible and extend it, instead doing
        everything from scratch.
- scrollback stuff from tmux/herdr can be populated slower, main focus/higher priority is main view. which means instead of sending 80x<scrollBuffer> we
  send main view (based on size) then everything else

## Phase 1: test bed

We need to create test env for latency/packet loss/etc. For that we will use linux namespaces, create interfaces inside via unshare, then use tc to add latency/loss/re-order.
This should work without root. We will check later if we can do same on macos, for now linux only seems good enough.
We also need to avoid old test mistakes and create those env with minimal amount of PI leaking: hostname should be 'hostname', user is 'user', TZ=UTC, locale en_US.UTF-8,
no path leaking (maybe `/tmp/dispatch-protocol-test`). On one interface we create userspace ssh, on another we are trying to connect to it.

Then we need to test multiple scenarios:

- codex/claude in plain terminal
- inside tmux
- inside herdr

For both mosh/ssh and later our protocol. At this phase we just need to create test env and verify it works correctly with ssh + mosh, catches cases where mosh is good enough, but ssh fails.
We need collect metrics here: latency, memory usage, traffic usage, cpu usage.

Main goal here is to validate that our tests are close to real (ssh is slow and meh vs mosh is fast and nice) before working on real protocol. Important thing to consider here:
mosh has "predictive input" for some cases, which means latency is not real and we need to test with real apps such as codex/claude.

### Profiles:

```bash
ip netns exec client tc qdisc add dev vc root netem delay 100ms loss 10%
ip netns exec server tc qdisc add dev vs root netem delay 100ms loss 10%
```

Here we need multiple settings:

- ssh/mosh fine
- ssh fails, mosh fine
- ssh fails, mosh fails
- edge/3g/5g maybe? not sure:

```
Profile	Download	Upload	Latency
Slow 3G (historical DevTools)	400 Kbps	400 Kbps	2,000 ms
Fast 3G (historical DevTools)	1.6 Mbps	750 Kbps	562.5 ms
Slow 4G (current Lighthouse)	1.6 Mbps	750 Kbps	150 ms
```

-

```
3G-like	150 ms	0%	1.6 Mbit/s
4G-like	40 ms	0%	10 Mbit/s
High latency	500 ms	0%	Unlimited
Packet loss	40 ms	10%	Unlimited
Unstable network	100 ± 80 ms	15%	2 Mbit/s
```

## Phase 1.2

We use `dispatch-helper ssh` + `dispatch-helper mosh` in test runs (in parallel) to mosh/ssh

- check for any differences in latency/perf

## Phase 2

We start doing protocol, it should consist of multiple state machines:

- herdr/tmux state, per window/pane/pty state (like mosh), command stream, file stream
  - those should be small (500 lines each maximum).

We do those in rust.

- at this point we still use old protocol for communication app<->helper, but helper->helper is new one
- we need collect metrics and see how good it works + collect new protocol captures (those consist of stream of datagrams)
- there is multiple issues with old protocol we need to fix:

  - all time should be relative to start of protocol, we never send timestamps as is, only 'diff vs when started'
  - protocol should be versioned, which means we only add new commands to enums, never delete old ones. if we encounter new
    value we don't know - we skip it and respond with "not supported" error
  - io errors should be exact same for macos/linux
  - there should be no protocol hash in protocol/captures anywhere, otherwise we need to re-capture replays on every protocol changes even if
    replay consist of old commands only
  - protocol should meaningfully fit in MTU=1200, use zstd for compression (replays already use it!)
  - protocol should be "notify", instead of client asking "which panes this window have", server send state/list from time to time and on change.

    - most important part here is ability to skip partial state updates in such way that [update1, update2, update3] - if we got only [update1, update3],
      we just show them in that order. no need to wait/ask for update2.
    - as much as possible should be "state" vs "stream of commands"

  - we should use varint where is possible for size (there won't be u32/4B of different commands in protocol)
    - either QUIC-style prefix varint (1, 2, 4 or 8 bytes, length in the first byte) OR LEB128
      - first one is faster/less branchy, but takes more space on small ints. We need to check which takes more space on our things
      - since most values <127, lets do:
        - first byte is either 0-127 or bit marker and size"? basically [marker, value(0-127) OR size(7 bits free, we can use less if we want to)]
    - u16 seems safe for number of panes/windows (65k panes is enough).
    - at no point u64 except maybe file size (those can be bigger than 4gb) and sequences.
      - even those should be varints where possible
  - each element should be prefixed by varint size before it, this would allow us to add new fields without changing protocol
    - need to check if many objects are less <256 bytes significantly, if so - we can limit them to u8 marker. we always can add new commands/objects like
      'files.read2' for later.
    - we then cast internal object as is without parsing (should be fast) if internal fields are not dynamic
  - protocol structs should be build from per version json files, there should be validator that doesn't allow modifying fields of previous version
    - append only modification: new command, new enum value, new fields
    - then old version files stay frozed forever, all updates go via "add new version file"

- test bed would be slow/fragile, so we need to capture as much as possible replays and then use them to test state machine without io/network code and waiting for timeouts
- we need heavy fuzzing/tests to verify state machine doesn't create broken state even if a lot of packets lost/out of order.
- this part should be done without changing anything in dispatch itself. we create 'protocol/' inside helper, then do all stuff there, without wiring by default yet.

## Phase 3

Same protocol for ssh, state + streams, but we don't handle re-transmit and prioritization here.

- swift (no apple stuff, so can be tested on linux) state machines + sync from helper
  - multiple streams, but we cannot skip/re-transmit via stdin/stdout
- idea is to make term state machine in shape that makes working with ghostty rewrite fast
  - lets say there is huge stream of logs in terminal/etc, there is zero reason to constantly redraw it and block reading, instead we can just
    sample and draw periodically
  - also we have too much ANSI/pty parsers already, should be done once, probably in rust, should be simd and fast.
- "any app that draws a typed character later than ~50 ms after receiving it keeps mosh's prediction switched off"
  - for stuff like codex/claude/pi/nanocodex we probably re-enable this?

## Phase N

- mosh is GPL (poisons app). even if we do clean room implementation (current is not, but useful for tests), we can only advertise "mosh compatible"
  - https://mailman.mit.edu/pipermail/mosh-devel/2022-July/001605.html
  - it is also trademarked?
- drop mosh support? dispatch protocol can be strictly better
- https://github.com/unixshells/mosh-go <- clean room and mit?
- https://github.com/Arunjay4213/mosh-rs/ - gpl, nice tests, scrollback support

### Pty state machine

- alt screen support
- efficient memory/network representation (need to compare on codex,claude,pi,batcat(dispatch theme?),nano,vim,micro (perhaps with dispatch theme?),mc)
- how?
  - {red}A{clear}{red}B{clear} <- can be cannonicalized to single run
  - bg is most likely box (x,y,width,height)
  - fg/bold/italic etc is most likely single line run
  - there is most likely 5-6 colors, even if rgb enabled, this allows more compact representation if we define color once?
  - bitsets: run encoding + bitset on sparse parts (same should be used for "ack" and "retransmit" packages)
- for scrollback we store history compressed in zstd by blocks, each block is single memory page (4k or 16k pages like on mac? probably 16k for uniformity)
  - rows/lines fit fully in block or written to next one, to simplify and not handle cross block parsing
  - tmux scrollback buffer should do same
  - idea here is that scrollback used rarely and we can decompress when user scrolls to it. user is slower than decompression.
    - and we already have zstd, which is fast
  - scrollback is normalized state (no cursor moving events, canonicalized colors), not event stream
  - same for chat scrollback
- for kitty images we don't store those in state machine as huge base64, instead we send it via files stream/channel in binary form, inside pty/state machine only small
  information about file exists. this also means we can prioritize text/keystrokes over kitty images.
  - we don't look inside those either, it is app that decides later to discard or render those. goal is to have minimal state/memory consumption in those cases
    - we may look minimally on size to position cursor but only if app signaled that images are enabled!

### Chat

- chat is state machine too, history compressed
- only last record can be updated (history is frozen), so it is easier
- no resending of stale updates for last message if lost, we send only latest state always (same as with ptys/muxers)
- chat has same binary protocol for all harnesses (claude,codex,pi,nanocodex), app may not know which harness used (we still report name to show user)
- we should have already most of logic in helper and re-use as much as possible?
- tool call outputs are big and should go via file stream/queue

### Git

- git status is state machine too, we send only latest state if previous is not received we don't resend it if status changed
- same for file list, branch list, commit list, etc
  - last list is more correct one, no need to resending old one!

### Stats

- stats are state machine too. not sure if we need to store in memory since stats collection is cheap and we always can re-do it (git status/current branch is too? need to check!)
- when enabled we send stats to client once in 15 min (maybe less? this should be one packet under mtu, small and cheap).
  - when user opens stats tab for server we sending command which triggers two things:
    - send current stats immediately
    - increase rate of updates
      - main idea here (same as with hidden tabs) - if user interacted recently, there is high chance they will interact again and we need prioritize and send more updates
  - pretty much same as with idle tabs. main difference here is that stats always re-read, we cannot skip update if nothing changed.
- stale stas never retransmitted if lost
- how works on low level:
  - we get from 'helper-local' notifications per server with stats we need (cpu/memory/disk/processes) once per Ns in bg (rate depends on "when user last opened stats for this specific server").
  - when user opens stats tab, it triggers 'stats.get' command (empty output/res). it does two things:
    - if app want continuous update, it may send 'stats.get' once per 1min to make sure "rate stays fast"
    - send new notification immediately
    - increase rate of how often we send notifications (1s if opened in last 5 min, 10s if 15 min, 1min if >1h)
    - 'last time opened' (when we last time go 'stats.get' command) changes bg notifications rate
    - when no stats permissions - we don't send those.
- timings:
  - `<5min`: 1s
  - `<15min`: 10s
  - `<1h`: 1min
  - `>= 1h`: 5min

### helper-local

- helper local has structure like this:
  - hosts: {
    local: {
    muxers: {tmux, herdr, local}
    spaces: {
    space1: {type: 'herdr', pane1: {..., chat}, pane2}
    }
    },
    server: {
    muxers: ...
    }
    }
  - on state change (new server via helper ssh/mosh call, new local tab, etc) we update state and send new state/diff
    - this is state machine too and we can skip retransmission of information about stale state if packet is missing
  - each muxer list of panes is own state that transfered separately, so we don't need to sync updates
    - same with ptys: their state is not synced between each other, we want consistency only withing pty itself
- maybe tab ordering (so it will sync with different clients)
- tmux -CC/herdr tabs/spaces are hidden in inside helper itself when opening them
- moving/ordering also exists in helper (there is still "fast path" that applies re-order immediately in app)
- we can skip re-ordering command retransmit if new re-ordering command changes position of same tab in such way that ordering stays consistent
-

### Protocol

- helper handles all ptys, app receives only helper protocol api
- there is:
  `dispatch-helper ssh`
  `dispatch-helper mosh`
  `dispatch-helper local` <- provides "muxer" over local ptys, gives app nice unified interface
  - all autodetect for herdr/tmux -CC goes inside local itself
  - ssh/mosh when run inside local pty open channel to local? can be env var with unix socket, or something else, main idea that app uses only local, ssh from inside attached to same interface. ptys only inside helper.
  - all communications helper<->helper and helper<->app use same protocol
  - helper has extern "C" -> we can either compile it inside swift app or run via command (easy to replace, but probably won't work for appstore)
    - this required for ios, because we cannot start processes here!
    - local ptys stuff are under compilation flags (so appstore won't be angry on them)
    - local helper then needs to provide "start ssh" interface for app
      - which would act as 'dispatch-helper ssh', but without separate process and will use that russh fork from current ios app inside.
      - russh fork should be under compilation flag inside 'dispatch-helper ssh'/'dispatch-helper mosh' to use it instead of 'ssh command' on host
      - both 'dispatch-helper ssh' and 'dispatch-helper mosh' should be usable via local protocol interface (not only when somebody types 'ssh' in chat).
    - basic idea: all protocol types already compiled in swift/rust. So when used via extern C, instead of sending command over wire, we just call function and
      receive same response as we would via protocol
      - one thing: separate "reactor" thing to call (maybe in separate thread if appstore rules allow that) inside helper, if not - integrate with app helper
      - this should be small swift file with two implementation: 'local file + stdin/stdout' and 'extern C', both use protocol objects we created from protocol files
        - on app side it them becomes compile flag. both files have same interface and interchangable. probably even generated from protocol files?
    - swift doesn't implement/care about captures protocol, captures/replays always written by helper, but for "swift/app side" (system.swift) of replays
      we send those structures either inside protocol OR via function with 'extern C'.
- main goal: make it so all "same parts" of logic stay in single place, instead "local->tmux" inside app, "local->mosh->tmux" inside helper

### Ranges/sets

- for stuff like "file chunks", "packets/sequences we got/need to retransmit" we should use this approach:
  - pos is always positive offset over previous pos
  - dense: (pos, len) <- pos varint, len probably varint too
  - sparse: (pos, u64/u128 bitmask) <- need to check which is more efficient. we are not in js and we can have big mask which we will parse via
    simd (skip leading zeros)? overall all bitmask stuff should parse/read them efficiently and skip trailing zeros where possible
  - very sparse: (pos, len, array of positive offsets vs pos)
  - think of roaring bitmaps (but simplier). we may even do (pos, [len=0, bitmask] OR [len=0 bitmask=0] OR [len= >0]), since there shouldn't be zero len ranges.
    - bitmask also cannot be zero. and very sparse cannot be empty either. we need to choose which representation is most often and make encoding it in such way
      that most often used representation is smallest one
  - for range of 0..N (any type of chunks) we can send either 'true' (present) or 'false' (absent). we should choose most optimal encoding
    and send it with small 1bit flag (probably u8 for alignment), if can be folded somewhere else - 1 bit. idea is not to break byte alignment for next structures.
- file download (helper files, kitty images) should have checksum which we check before finalization. maybe even sub-range checksums (per 4kb/1mb?),
  so we can re-download parts that were "broken" without re-starting whole process from scratch

### Timings

- Issue: sending small packet reveals information about size (even if encrypted). When we send packet may reveal information about keystrokes.
  - mosh is pretty fragile here! ssh is better.
- what can we do:
  - batch packets (no point in sending small packet, less than 1200 MTU limit): we always have a lot to say (which sequences/packets we want to retrasmit, which to ack, other streams info), we can add those to keystroke packets to avoid "200 bytes packet", this should also reset timers for "ack/retransmit" information packets
  - when user types password (echo off, passwordInput in Vendor/Term/.../Terminal.swift) we enable ssh-like keystroke timing protection
    - should work on remote panes too (local and remote processed via helper anyway, there should be zero differences for app), we should pass that flag and have it inside state machine.
  - if packed smaller than MTU (nothing we have in queue can fit without splitting) we pad up to 128 bytes increment after compression, before encryption
    with random bytes, so packets can be 128, 256, 384 and so on.
    - we want random bytes padding, because even if zeros would look like random after encryption, they can be used to attack encryption itself,
      since attacker knows fact about plaintext
    - this gives ~10% increment, 64 would give 5% increment, but more information. at most of 10% of wasted space sounds reasonable for security.

### Protocols

- mosh-compat (to work with stock server):
  - outer layer (encryption, compression, sequences): should be configurable (compression, encryption), we should re-use it for our udp helper protocol too.
    - helper protocol uses zstd instead of zlib
    - later we may also change aes to xchacha-poly1305. but not now.
  - inner layer (protobuf conversion) <- used only for communicating with stock mosh server
- replays: small outer layer that stores/re-uses our protocol messages inside (not as raw bytes, but as embedded structure), so we can read/inspect
  - app replays (system.swift)
  - helper replays (local and remote)
  - udp replays - separate for "our udp protocol" and "mosh protocol" only to verify behavior of how we handle packet loss/corruption
    - test bed is slow and fragile, we can capture those replays and test faster.
- app communicates with helper via:
  - local: stdin/stdout of child process `dispatch-helper local` (handles ptys and stuff)
    - local also handles local tmux, local herdr
  - ssh: `dispatch-helper ssh`, mosh: `dispatch-helper mosh`
    those can be inside tmux, it finds and connect to app that called it
    - note: ssh/mosh can be called inside local tmux. which means app should connect to those. even better - `dispatch-helper local` connects to those, for app
      it is opaque, those connections handled by helper. we always have local helper (as binary or embedded in swift via extern C for ios).
    - if called via git/scripts/scp/non interactive mode, we just pass to plain ssh. we use our helper stuff only for interactive sessions
- helper communicates with helper:
  - no udp protocol (disabled):
    - `dispatch-helper ssh` connects to remote server, starts helper there and then communicates with it via stdin/stdout
    - mosh connects and provides pty, everything else goes via ssh (slow and stupid, but we cannot do better, and user decided to not use our protocol, so thats on them)
  - with udp protocol: connect via ssh, start helper, then connect to it via udp protocol
- all protocols should be built from json files into rust and swift versions by codegen as described previously
  - new version should be compat readable by old code without changes: we just skip new fields/enum variants
  - old version should be compat/readable by new code without changes: empty fields gets default/None when struct size is less
    - default should mean "behave as before"
- all protocols are same (other than outer layers)
- even in stdin/stdout and unix socket cases we still should have prioritization for notifications/keystrokes/etc.
  - lets say we read big file, it gives us stream of 1gb/s of chunks (local on very fast nvme). we don't send those chunks before sending any input/notifications
    messages at all
  - basically we have N queues: [keystrokes, commands (move tab, etc), notifications, pty/mux state changes, files]
    - nothing from lower priority queue can be send before previous is exhausted
    - commands/keystrokes are app->helper, notifications/pty/mux/files are helper->app (and helper->helper)
    - queues are for all ptys/terminals, not per single pty, so other ptys cannot spam and block keystroke messages
  - we don't need ack/retransmit messages in this case! (same for ssh, ssh acks itself!)
- compression/encryption is only for our udp protocol and mosh
  - when ssh + stdin/stdout ssh handles both compression and encryption
  - when local (stdin/stdout) - no point in encryption, compression not worth it either (pipes are very fast!)

#### Server roaming

- mostly for dyndns like stuff
- when udp protocol or mosh, we re-resolve server from time to time. if new ip - test in bg if reachable/answers to our udp. if reachable start sending here?
- sounds easy and pretty cool (mosh doesn't support)

#### Server over server

- since pty handling goes to helper, when connected via ssh to server with enabled helper we talk with 'dispatch-helper local' on it, which muxes/handles ptys
  - this has fun implications: when we use our protocol, udp helper acts as tmux pretty much and we can restart/reconnect if we still have session key
    - this means if app is not closed we should be able to connect even after connection lost for long time
    - important here: we need to port "idle session stops" behavior from mosh, otherwise udp helper will exists forever even if new connection started new helper!
      - 'MOSH_SERVER_NETWORK_TMOUT': we should add it to app settings and pass to helpers
        - issue with default 'forever': if mosh tab is closed/app closed/machine rebooted when network is down, helper will stay forever with exposed udp port.
      - reconnecting to old helper is possible, we can get session key from it via local socket connection
        - this exposes surface to extract this key, but it seems safe: for extraction we need access to server/shell on it, which means everything is accessible anyway.
          - same with tmux, we can reconnect to tmux, socket is exposed.
        - but this will require multiplayer support on single connection and probably ref count of clients? different clients may also have different options
          - need to check if this easy, if easy - we do that + reconnect, default timeout stays 'forever' as in mosh. Otherwise we set timeout to 24h by default
            - if nobody touched/sent packet to session in 24h, it closes.
- this means we can handle when server tab does ssh/mosh to another server! (it would be harder/more complex to disable?)
  - one issue: helper installation still needs app connect
  - but local when talks with other "local"'s aggregate their muxers/servers
- important thing to consider: when ssh command is complex (multi-hop ssh to remote server) udp protocol may not work, we should gracefully degrade to ssh
  in this case. same if udp port is blocked by firewall.

### State machines

- all unrechable (or those we think as unreachable) states should have asserts and crash if those were somehow achieved.
- each state machine gets hashed, when we send diff we send hash. client/server then applies that diff only if state matches.
  - if state is different we reject and request full state. if state is older (we keep small history?) - this means something we send is missing?
  - full state for pty doesn't mean "whole scrollback", since each chunk/screen considered its own separate state. same for chat, and files
    - overall structure same for chat/scrollback/files with minimal differences, so code probably should be same and re-used?
    - we split chat/scrollback/pty/file in N chunks (page size? we want single state to fit in MTU limited packet), then each of it has own hash + hash(chunks_hashes)
      - this way we can check/update only parts.
    - since change in hash(chunk_hashes) means we need to get list of chunk hashes and those could be big, we probably should do merkle-tree like structure
      - up to 'whatever fits in plaintext part of packet'? then do tree over, this ways we can quickly find what is wrong
  - hash is sha256 (we already have zerodeps version inside)
  - this also will solve multiplayer: user1 send 'a' to pty, user2 sends 'b' to pty, pty helper synchronizes those changes, but state is now different,
    so both need to get new state. we cannot just send 'b' from user1 and 'a' to user1 because they may apply this with different timings/order?
    - this is state of append only keystrokes thing, but what matters to user is terminal state, so we should send terminal state instead of keypresses.
    - multiplayer is mostly "another device synced and finally send update", but later also "ask agent to re-order my tabs" if we expose this API.
- **_IMPORTANT_**: push only what the receiver doesn't already have, never a pull.

### Predictor

- predicting nice for bash, hard TUIs
- mosh mostly checks "how long app took to redraw", thats weak and fragile.
- we can do quick test: if our prediction matches state change + never predict when wraps
  - where it wraps/does unexpected behavior is also can be detected with "predictor match"? if it failed on N-10, then we don't predict over N-1?
  - multiplayer breaks it, but it changes "state" of append only keypress queue and we can detect this?
- even in tui such as mc, when typing in "command" thing at bottom, we can predict until wrap? less latency, better than mosh?
- we need to learn left padding - when user spamming backspace shouldn’t delete (important even for bash!)
  - Mosh fails on left padding!
- When program changes, we should reset our predictions (was bash, user opened mc inside - tui is different!)

### Small things

- permissions.reduce -> permission.set, the opener supplies the login grant. Later calls replace the active set within that ceiling and return the effective capabilities. Withdrawals take effect immediately. A takeover on the connection's own udp.open clamps the ceiling to the intersection of the admission and takeover grants.
- rename - last one wins
- scroll notification is part of pty state machine. scroll command is state change command (last one wins)
  - if mouse reporting enabled, then 'wheel' is not scroll, it is key
- layout/pane resize, layouts.zoom, same as terminal resize is part of state, we send command (last one wins)
- focus does same as 'stats': we send current state immediately and bump "state update rate" for that pane/terminal for some time. bg/rarely opened tabs still send updates
  when something changed, but with reduced rate. basic idea - when user opens tab, user should see some state (close to real one), not "loading...", that will be updated
  as soon as possible.
  - important thing: claude harness behaves differently when idle/non-idle, so we shouldn't report "focused" if user is outside of that tab.
- queue.update/queue.edit - last one wins
- chat state has model, effort, fast, those are part of state
  - lists of efforts/models - we just send list of models when received, last one wins, we don't re-transmit if already transmitted (client/app should cache!)
  - setting is command, but last one wins.
  - fast is command also, since on harness level it is switch, we send it with fast(on/off), this way we can do "last one wins", but also if something switched fast
    toggle somehow between "user sees fast, clicks to disable" and command arriving, we won't violate user intent of disabling by re-enabling it.
    - this applies to everything, we cannot have anything that works like toggle in protocol.
      - focus/unfocus are separate, but state changes (we can drop previous focus if we unfocused already). those however should send "time from first hello from this client"
        or something like that inside (because we need to know if tab/pane/space/window was visited recently so we can bump state update rate)
      - those then added to last hello time and 'time from start of helper process' and we do Math.max, if another device focused recently, thats active tab!
- queue.reorder - should be same as with tabs/spaces/panes reorder. we can skip retransmitting some stuff but only if re-order consistent (we move same tab again for example)
  - important part here: multiplayer test (two users move different panes at same time), we need consistent state after both applied.
- per-pane activity times - part of pane state
- an agent's hook-install status -> part of server state, last one wins
- last one wins:
  - backends and multiplexers (with versions);
  - launches;
  - the chat list;
  - recent projects;

### Formal verification

- lean + tla+ for state machines
- those don't prove anything, but they allow us to model and catch bugs
- state-machines are tricky, but easy to model, so we should model in order to catch bugs
- should be done after protocol stabilizes, since it is slow and a lot of work

### How protocol works?

- we have "command" (await until result) and "notify" just notification, those are two separate enums
  `Command { git: `GitCommandEnum`, ... }` <- args described inside enum
  `Notify { git: GitNotifyEnum, ... }`
- extern C/via pty then have only small surface:
  - `onNotify()` <- subscribes to notifications, gets them as Notify enum
  - `call(command: CommandEnum)` - call some operation, this is async and can be canceled if not needed. when canceled, but server still sends - we just ignore
    - output - not sure, do we provide output structure to call to fill?
  - enums we get from codegen
  - this wired to captures/replays, because we want them on this level and we can replay captures on this level directly feeding to pty of helper local.
  - app then uses those interfaces only, no other helper communication
- codegen:
  per version directory, inside per struct/object json
  - new version adds more fields/enum variants to existing stuff, never removes old ones
  - codegen agent prepares infrastructure, but doesn't write those json. it knows nothing about "git part" wants anyway.

### Files stream

- used for kitty images also, etc.
- helper returns to app whole file with path inside cache dir
- helper sends notifications about specific file download with progress (how much chunks we have, how much left), this allows drawing progress bar
- file is state machine (with merkle tree), which means when file changed we "sync" it instead of re-downloading whole thing and can re-use old chunks
  - "agent updated file", "user opens again" - only diff is downloaded!
- directory listing is tree of state machines also! which means when we refresh/look inside we just update parts that changed, not whole list
  - there should be link to files state machines inside, so we can "sync" folders recursively (as rsync does pretty much)
- app "releases" file when it shown/used/copied somewhere, we can clean cache at this point
- absolutely same can be used for muxers/ptys! and for chats.
  - main difference here is that we don't store all files/directory listing in memory, actual state is on disk. for ptys/muxers we update state and "truth" is whatever
    state we have, not what is inside pty (because pty have command stream instead of state)
- we link file state machine to directory tree state machine by path, same with git.
- git status information (branch/commits/whatever we support in helper now/etc) is different state machine.

### Parts

- all parts are self contained and don't wait on each other.
- we should branch/spread work by logical parts (one agent handles files, other handles git), those are self contained and don't depend on each other much
  - codegen/protocol does infrastructure, it doesn't write "git command/structures" inside. thats git agent job.
- mosh/our udp outer layer: mostly done? small self contained protocol with swappable encryption/compression
- `generic state machine` (merkle tree for state, as described above): this should be used for ptys/muxers/files/git/etc
  - generic commands like 'cancel', get_hashes on some depth, etc
  - files is basically N chunks, when we request file, server starts streaming it to us without ack. some packets will be lost, we can request re-transmit,
    some will have wrong hash and should be retransmitted too. chunks ensure we can draw progress bar (how much chunks we got?)
    - same applies to chat/pty scrollback - thats N chunks of state. we want consistent state sync, but this is easy/simple.
- on top of this (can be done in parallel, then ported to generic state machine):
  - pty state machine, muxer state machine, git, files, chat state machine, etc <- those are separate parts!
  - those expose commands which then would be described in protocol
    - we write protocol json based on those, then replace internal structures with generated one. if codegen ready, we generate those.
- captures/replays
  - old one useful for testing, but boundary moved we need to re-capture those anyway
  - whats inside: is multiple streams of instructions
    - app/system.swift/io thing (those are small and we moving already a lot of stuff from here, such as pty handling)
      - basically it should be some io and commands we call via pty or extern C
    - helper, helper<->app, helper<->helper
      - we capture raw system io, we capture raw datagrams from test bed (it is raw system io!), then we capture whats inside of protocol in parsed way
    - overall for captures we all only few small types for system.rs/system.swift things

### helper interfaces

- `dispatch-helper local` handles ALL local ptys, used by either app (stdio OR extern C) OR remotely by another `dispatch-helper local`
- it has `ssh.open` that goes either via 'ssh' or 'russh' (depends on compilation flags)
- when permission allows we always run `dispatch-helper local` on remote side
  - when our udp protocol disabled, we just use stdio over ssh
    - in this case we add env variable that signales that helper to start sending heartbeat (once per sec?) about how much bytes it received
      - this allows pacing/prioritization
    - even in mosh we still use ssh for command protocol
  - when our udp protocol is enabled, we do `udp.open` which returns encryption key, forks and starts local as udp server (so we don't get killed when ssh is closed)
    - we then connect to that server
    - it also opens socket in `~/.dispatch` (idk, where our sockets lies)
      - on connect we check if socket exists and if so, we re-connect to existing udp server instead of starting new one
- `dispatch-helper ssh`, `dispatch-helper mosh`
  - `dispatch-helper ssh` may use russh if compile flag sets it
  - when we start, we open socket, and then just work as plain interactive ssh/mosh (if non interactive mode, via scp/git - then forward to plain ssh, no socket)
  - `dispatch-helper local` detect this, connects to that socket and communicates via it instead of pty.
  - why: `dispatch-helper ssh` inside tmux (possible local) may outlive our app/helper local, and we want to reconnect to it.
    - plain tmux client in another terminal just sees plain ssh/mosh, works as is.

### Jumboframes and stuff

- connect could be over very fast link with huge mtu (10gb will be cpu bound on small packets), we need to do whatever quic does regarding “find/infer working mtu”
- rtt: we estimate rtt in bg from time to time and current packet loss for debug, rtt may be used to cap updates by timer (not sure!)
- bw estimate?

### Replays

- replays start based on env flag, we need to start them before we did any IO at all!
- testbed is slow, we should do captures here (worth for investigating also)
- Replay for helper->helper udp parts should have “increased latency”, inscreased “packet loss”, “small bw” modes (like in testbed), then child helper replays over its io, parent helper we verify that it returns to app/other helper exactly same stuff on calls (to make sure we don’t corrupt state under packet loss) - idea to test stuff like this very very fast and quickly check app captures under different network conditions, assess how latency changes (make sure there is no unexplained peaks, etc)
- Replay of helper/helper also have udp stream captured by io and we can verify it is same, no weird race conditions/etc. should be easy (state machines pretty pure)
- Replay of app captures to make sure helper returns exactly same to app given underlying io stream
- Replay of app interactions with helper from tests: same as we had in old helper/app, just to make ui tests faster (no io)
  - This is also used to assess “which test affected by this change” on both helper and app
  - App tests without replay should pass IF helper replays captures successfully, no matter what we changed in helper
    - This allows speed/memory/energy/code size optimizations of helper safely with agents (no need to wait 1h for mac tests)
- test captures:
  - from failed test becomes debug information
  - from success test becomes test for fixes of failed tests (if we changed something and old passing capture doesn't replay it could mean we introduced new bug!)
- Just in case, let me explain why do we do captures and why i insist on them so much:
  - run is super slow (hour)
  - fixing one test may break another, test may move towards different point of failure (like it just did), we won't know until next super slow run
  - what captures buys us:
  - we do fix, check on replays which tests affected/changed/don't replay that previously passed (super quickly)
    - then we do targeted run of only affected tests (faster!)
    - when test pass, after fix we save capture, then as long as it replays we can be semi-sure that we won't break that test if it still replays,
      which means small targeted runs with only failing stuff, instead 1h ones
    - from time to time we still need full run, just to make sure, but more rarely!

### Low-power mode

- app signals via helper local about low power mode which should reduce rate of bg updates
  - for now lets say we halve rate (1s -> 2s and so on), later maybe x10. Need to measure latency somehow

### Testbed metrics

- latency (keypress -> symbol shown/screen changed)
- traffic:
  - how much data we transfer (both bytes and packets)
  - min/max/mean of "speed"
- how much packets we didn't retransmit of those that are lost?
  - this shows us how better our protocol over tcp on skipping stale state updates
- packet queue size
- worth: some interface in helper local that would allow to draw debug overlay with those stats? (including rtt/estimated packet loss/link bw)
  - should be hidden under flag
  - +how much fps we re-draw terminal screen via ghostty metal thing?

### Delivery and shared rules

- The ordered receiver retains every acknowledged byte inside its window until delivery. Sparse pages bound storage even when every other byte is missing. Exceeding the aggregate memory limit ends the link explicitly.
- Large notifications use Stream kind 7 on object zero. The offset is a notification number shared with kind 6. Four varints precede each fragment (lowest outstanding number, byte offset, total size, remaining milliseconds plus one or zero for no expiry). A retry cannot extend the receiver's first deadline. Once a fragment has been sent, kind 5 also carries the lowest outstanding number in its offset so a small replacement can retire unfinished state. Only a complete notification is published. Expiration and replacement retire retransmissions independently of ordered commands. Both peers need kind 7 support to receive large notifications.
- The messages build script generates the tmux prefix binding checks for Swift and Rust from one command list and one set of token restrictions.
- Question IDs identify answers within a form. Repeated display text is valid. The relay omits malformed forms while preserving the rest of the host's updates.
- The helper bounds the parents and refs per commit. Clients keep the complete supported metadata and independently bound graph drawing work.

### Port hold

- In udp mode, if there is no udp packages for 1h, we should stop listening for udp ("no packet that passes authentication for 1h")
  - helper and session stays alive
  - packets with incorrect encryption keys doesn't count for this timeout! if something spams - we just ignore
- If client cannot connect, it goes to server via normal ssh and send message to running helper to enable udp back (same as in multiplayer mode)
  - client knows last valid exchange, so after 1h we go directly to ssh
    - if udp cannot be accessed, after 1m we try ssh also (helper dead? server restart? etc)
  - helper reopens UDP with the same session and keys and replies with the port, since the old port may be taken
- this is different, but more secure than mosh
- 1h seems long enough to pay "ssh reconnect" cost
- helper still itself stops fully after MOSH_SERVER_NETWORK_TMOUT!
- as implemented (no port hold): a server keeps listening until it ends, which is when its viewer says bye, 60 s after
  start if no viewer ever reached it, on SIGTERM/SIGHUP, or after its idle time without an authenticated datagram
  (udp.open's `network_timeout`, the app's MOSH_SERVER_NETWORK_TMOUT; 24 h when unset). Datagrams that fail
  authentication don't count. A client that lost contact asks again over ssh (udp.open): the host's helper finds the
  same server through its discovery socket (`~/.dispatch/u<n>`) and answers its port and key under a new epoch, so
  the session and its terminals are kept (docs/security.md, UDP transport).

### Rebase 0.1.10 (overrides before, recency bias)

- upstream moved from russh to swift ssh port. what does it mean for us?
- we move too!
  - russh may exists only in places where upstream ssh port exists
  - since new ssh is swift, we need to register callbacks in for it inside new helper on ios platform
    - `swift ios app <-> helper (local, extern C, inside ios app) <-> swift ssh [<-> helper (remote)]`
    - for cases where upstream app uses local ssh in app (macos), we still use it inside helper
