# Architecture

What the Mac app must keep true: who owns what, and the rules that lose sessions, misdeliver input, leak data or cost
frames when broken. What the interface shows and does is in [mac_ui](mac_ui.md); tmux, SSH and agent lifecycles
in [integrations](integrations.md); build and test mechanics in the [README](../README.md#building) and
[test/README.md](../test/README.md).

| Owner | Owns |
| --- | --- |
| [AppDelegate](../Dispatch/AppDelegate.swift) | Wiring, restoration, shutdown order. |
| [Workspace](../Dispatch/Workspace.swift) | Spaces, panes, tabs, selection, host placement. Related mutations publish together through `updateLayout`. |
| [TerminalRuntime](../Dispatch/Terminal/TerminalRuntime.swift) | The terminal engine and its surfaces, keyed by stable UUID. |
| [Hosts](../Dispatch/Hosts/) | Presentation identity, kept separate from live process ownership and connection recipes. |
| [SSH](../Dispatch/SSH/) | Enhanced-connection authentication and per-connection feature grants. |
| [Helper](../Dispatch/Helper/) | The client of the Rust helper, whose [tmux](../helper/multiplexers/src/tmux/) adapter maps server-owned sessions into native spaces and tabs. |
| [Chat](../Dispatch/Chat/) | Agent discovery, per-surface sessions, drafts, submissions, approvals. |
| [Views](../Dispatch/Views/) | Presentation only. Views never own shell lifetime. |

The Mac and iPhone apps share platform-neutral code through the `DispatchCore` package, with no AppKit, UIKit or
SwiftUI in it, and some files of `Dispatch/` by path ([shared sources](ios.md#shared-sources)). Terminal rendering
shared by the native adapters lives in `TermApple`. Presentation, connection generations and process ownership stay
with each app.

## Invariants

### Threads and processes

- **Threading.** Workspace and UI coordinators are `@MainActor`. Blocking I/O, process inspection, and heavy parsing
  run on transport actors or background workers that report back to the owning coordinator.
- **Release optimizer.** Swift 6.4.2 (Xcode 27.2) at `-O` loses the result of a task group child whose `do` and
  `catch` each `return`: the group yields nothing, while Debug works. Assign the outcome to a local inside the
  `do`/`catch` and return once after it (`FilesLoader.load`). XCTest never builds Release, so check such a change in
  the Release app ([test/README.md](../test/README.md#bugs-only-a-release-build-or-a-real-home-shows)).
- **Shutdown.** Save the remote workspace, unmount native views, stop coordinators, destroy surfaces, release the
  terminal engine, then await SSH/launcher cleanup.
- **Quit runs in two passes.** After `applicationShouldTerminate` answers `.terminateLater`, AppKit waits in a nested
  event loop that runs no `DispatchQueue.main.async` work and no main-actor task continuations (timers in `.common`
  modes and posted events do run), so a reply that depends on main-actor work never comes. A user's quit therefore
  answers `.terminateCancel`, finishes the cleanup on the outer loop and calls `terminate` again, which answers
  `.terminateNow`. A logout or shutdown (an Apple event with `keyAEQuitReason`) saves the session and is granted at
  once. Never await main-actor work from inside an AppKit nested loop; modal sessions behave the same.
- **Render threads keep their run loop.** A terminal's render thread (`Frames`) runs its own run loop, kept alive by a
  port: AppKit invalidates a view's display link when the view leaves its window, and a run loop with no sources left
  returns, ending the thread and leaving the tab undrawn while its shell keeps running.

### Identity, trust and delivery

- **Identity.** Host changes, reorders, splits, and Terminal↔Chat switches preserve surface and conversation identity.
  Presentation changes, layout presets included, never relaunch a shell or acquire input authority.
- **Server-owned sessions.** Detaching a native view from tmux is not terminating server work. Backend snapshots
  reconcile existing presentation identities in place.
- **Remote trust.** A host is one login: a machine and the account on it. Aliases of one account group; two accounts on
  one machine are two hosts that share the machine's color. The one `ssh host` reaches without naming a user keeps the
  bare name; the others are named `account@host` (`HostRegistry.nameLogins`). A host saved without its account learns it
  from its connection (`HostRegistry.learn`). Grouping is presentation, not a permission boundary: grouped
  aliases can have different grants. Remote operations carry authenticated connection/process identities and
  generations, and a remote PID is never a local PID. Agent hooks on a remote connection need that connection's grant.
  Ordinary SSH works without the helper.
- **Delivery.** After async work or reconnect, a submission revalidates its destination. Uncertain delivery is never
  retried automatically. What a failed send means is one rule for both apps (`ChatDeliveryPolicy.refusal`):
  - *It passes* (nothing was typed: the prompt is not showing yet, a menu covers it, another input is being typed, the
    connection ended before the request left). The message waits in the queue and goes again, less often each time
    (`ChatRetry`); what only the agent's screen ends is waited out, anything else for about a minute.
  - *It needs the user* (text in the agent's own prompt, another conversation, a command's arguments): said, draft kept.
  - *Uncertain*: kept for the user, unless a row that is new since the send shows it in the transcript
    (`ChatUnsettled`). Words sent or shown shortly before never count: they may be the earlier message's.
- **A chat leaves a stuck state by itself.** `ChatWatchdog` notices an open nothing answers (15 s), a message the agent
  took and never showed (30 s) and a working agent nothing is heard of (90 s, only while shown), again each time that
  lasted twice as long, then each 16 times the limit. A terminal the host's list names no agent for is not an open
  (`ChatLink.unlisted`): every plain shell would be opened again and again. It opens the chat again, or asks the
  helper for its state, whose answer decides; it never types or resends. An open that failed for a reason that can pass
  is tried again for about five minutes (`ChatRetry.opening`). Tests run without it unless they set
  `ChatRecovery.enabled`.
- **The chat log** (`ChatLog`) has each open, send, refusal, retry and recovery of both apps with its reason code. An
  entry's fields are fixed words, numbers and codes: never pass it text (`ChatLog.word` drops it).
- **Terminal input order.** Each attached pane sends its calls in typing order, each as soon as the one before it is on
  the wire, not when its reply comes: waiting would cost a round trip per key (`HelperInputQueue`, `PaneBackend`). Each
  call goes on its own; nothing is joined in the app. What is typed before the pane is bound, or refused because its
  route ended before it left the app, goes first and in order to the pane bound next; what went out is never sent
  again, and a failed call is dropped alone. While a control client holds the pane's PTY the helper keeps its input
  waiting. The helper joins scroll steps of one kind (page, cell, modifiers) that wait for a multiplexer
  (`parts/pty/view.rs`, `step`).
- **Agent requests.** Chat attaches only after discovery establishes process and conversation ownership. Approvals and
  question replies belong to a live request and never migrate with presentation state. Losing verification pauses input
  but keeps history and drafts.
- **Held queues live on the host.** A Claude Code, Pi, Antigravity or Grok queue is the host's queue store
  (`helper/bin/src/parts/chat/queue/store.rs`): one private file per conversation that every helper of the account
  shares, changed only by checked replaces, so what the host accepted survives the helper and every client sees one
  queue. Any helper bound to the agent sends the head item once a claim on it lands in the file; a claim whose helper
  is gone becomes an uncertain item.
  - A helper sends only for the chats its app has open, and ends with its connection. So whoever stores a message for an
    agent in tmux also starts the queue drainer (`helper/bin/src/drain.rs`), a headless client of an ordinary helper that
    keeps those chats open until nothing waits. Sending depends on no device, and has one implementation.
  - Codex holds its own queue in its App Server and sends it itself. An agent in a helper's own terminal ends with that
    helper; over UDP that helper stays and sends.
  - Turning Chat off (for a host, an agent or this Mac) takes back what this Mac handed over
    (`ChatCoordinator.withdrawQueued`): the rows return here, paused, before the host's permissions change
    (`withdrawn`). The host can only pause its own store, never what Codex holds. That takes a round trip, so
    a row the agent takes meanwhile leaves the queue, and one that went unanswered is marked uncertain. Messages queued from another device stay on the host.
  - `ChatOperations.run` starts a task per call, so requests of one session reach the helper in any order: a row is
    marked pending when its upload is scheduled and checked again right before the call, and Stop waits for an upload
    on its way (`ChatSession.upload`), so the helper stops what it was just given.
  - A reopened chat hears of a stored queue only when it holds something. A Mac still showing host rows reads the queue
    again once the chat's history arrives, and after any change the host refused as `expired`
    (`refreshHelperQueue`).

### What crosses the link

- **State is the newest value, at the link's pace.** A value that describes something as it is now (a chat's records
  and state, a tool's output, a file listing, a git status, the tmux tree, a terminal's screen) goes to a client as its
  newest version, never once per change: made from the current state when it is sent, the changes in between coalesced,
  a large one paced ([helper/bin](../helper/bin/README.md), Chats). Sending a whole value at every small
  change grows with the square of what changed, and one link serves every terminal and chat of a host.
  - Events are not values: an approval, a question, a result or an error is never merged or dropped.
  - `helper/bin/tests/process/neighbours.rs` floods each such feature over a slow link while a shell in another pane is
    typed into, and fails when its echo lags or the flood's traffic is too large. A feature that changes as fast as its
    source adds its case there; the ignored cases are the known gaps.
- **Hidden terminals.** The host keeps a hidden terminal's screen, so nothing is dropped silently.
  - A terminal is hidden while its tab is not shown in its pane, the tab shows Chat or Files, or its window is fully
    covered or minimized (`TerminalView.onScreen`). The app says so with `mux.show`, and the helper then sends that
    pane's newest screen at a falling rate: at most one a second for five minutes, then every 10 s, every minute after
    a quarter of an hour, and every 5 minutes after an hour (`parts/pty/view.rs`, `Shown::wait`). Shown again, its
    screen comes at once.
  - The app can read a hidden pane's screen with `mux.read`, which makes the pane's screens come as a shown one's for
    2 s, as typed input, a bell, a notification or a chat that comes to need the user do. It is not a show: alerts,
    focus and visits stay.
  - Terminal output goes as whole screens. A view's next screen waits until its link has taken the last one, so a flood
    sends the newest screen about once a round trip, never a backlog (`surface.rs`, `Paced`). Meanwhile the helper
    still reads and runs requests (up to 256 waiting, or 1 MiB), so a flood delays replies, not keystrokes.
- **Screens.** The Mac sends no terminal's screen to a helper. The helper reads agents' prompts and menus from its own
  copy of the pane ([security](security.md#terminal-content-clipboard-and-links)).

### Memory and drawing

- **Hidden terminals' GPU memory.** A terminal whose tab is not shown keeps its process, screen and history but gives
  back its drawing memory 5 s after it was first reported hidden (`HiddenResources.retention`; repeated reports do not
  restart it). Showing it again draws a frame synchronously before the view appears, so no empty frame shows. A
  terminal shown in its tab whose window is covered or minimized releases only on memory pressure, and then keeps its
  last frame as the layer's contents: the window server can show it again before the app hears it is visible. Every
  hidden terminal releases at once on a memory pressure warning. Terminals on one GPU share the shader library and
  pipelines, made under one lock held for the whole compile (`MetalRenderer.pipelines`); the phone makes them at launch
  ([iPhone](ios.md#behaviour), The first terminal).
- **History memory.** Page blocks no page uses are marked `MADV_FREE_REUSABLE` (`PageBlockMemory`) until a page takes
  one again, which zeroes what it uses. Scrollback in use is not compressed.
- **Off-screen chats.** While a chat's window is ordered out or the app hidden (not minimized), its transcript keeps
  the rows it showed (`ChatSession.holdTranscript`): records, unread state, approvals and notifications go on in the
  model, but no row is laid out. `MainWindow` posts `willShow` before it is ordered in or its app unhides; the
  transcript applies what it held there and commits it first, so no stale frame shows. A covered window keeps updating:
  the window server shows it again before the app hears of it.
- **Terminal output is paced; input is not.** A change from output alone (a program printing, a spinner, the cursor's
  blink, a changed scrollbar) draws at the display's rate on the adapter with Dispatch in front, and at most 30 frames
  a second on battery, behind another app or in Low Power Mode (`MotionRate.terminalOutput`). The host's own actions
  (`Session.pump()`: keys, scrolling, resizing, selection), and output for 0.25 s after one, draw at the next refresh
  (`FrameDemand`). The phone's differences are in [ios](ios.md#behaviour), Terminal frames.
- **One state per frame.** A change the user sees lands in one main-actor turn: two layout commits split across turns
  or tasks, or a pending round trip, let the window draw the state in between, and even one frame of it is a visible
  flicker. Tests sample state after each changing turn rather than polling for the final state
  (`TmuxWalkthrough.sidebarShown()`).
- **Animations are scoped.** `.animation(_:value:)` sits on the smallest subtree, keyed to a value that changes only
  with what it animates: on a container it also animates its children's changes, and around `glassEffect` it animates
  the layout of everything inside the glass. A blanket `.transaction { $0.animation = nil }` kills every animation
  inside; scope it with `.transaction(value:)`. The model and coordinators use no `withAnimation`, so a `.transition`
  whose condition flips there runs only if an ancestor's `.animation(value:)` or the transition's own `.animation(…)`
  covers it, and a child inserted together with its parent never runs its own.
- **Typography.** Every text font draws at Source Code Pro's lowercase height at its size, measured at run time by
  [`TerminalFontScale`](../Dispatch/Terminal/TerminalFontScale.swift); `PlanOneTests` holds them to it and
  `swift scripts/measure-fonts.swift [size]` prints every role.
  - From macOS 26 chat prose and interface text also take Source Code Pro's line height (`AppFont.lineHeight`), so
    switching fonts moves no line or row. The line height is an environment value: window, pane and sidebar roots set a
    plain font and leave it to the views that set a role.
  - Sizes are offsets from Settings' font size (`AppTypography.Role`). Settings itself draws at a fixed 13.5, so its
    controls stay put while the slider moves. Text that changes in place reserves its widest variant (`ReservedText`).
  - The interface font is San Francisco or Same as code (the terminal font, `InterfaceFontStore.codeFamily`). Text that
    is code (paths, commands, color values) is always the terminal font (`AppFont.code`).
  - Activity marks are SF Symbols (`ActivityMark`), never characters: San Francisco lacks ◌ ◆ ◐ and would take them
    from mismatched fallback fonts.

### Terminal engine

- **Engine.** The terminal is the Swift terminal (`Vendor/Term`, ported from Ghostty) behind
  [`TerminalBackend`](../Dispatch/Terminal/TerminalBackend.swift). It reads a Ghostty-syntax config and bundles
  Ghostty's themes and shell integration (`Vendor/Term/Resources`), without the integration's `cursor` feature, whose
  blinking bar at every prompt would override Settings' cursor. The themes ship as one file in
  both apps, `ghostty/themes.conf` (`scripts/pack-themes.py`, `ThemePack`); the checkout keeps one each.
- **The Mac app's resources.** Fonts are all in `Fonts/`, the engine's own (`FontCollection`) and those Settings and chat
  offer (`AppFont`); the license texts are one page, `Licenses.html` (`scripts/pack-licenses.py`). A release fails on a
  file `scripts/release/contents.py` does not expect.
- **Terminal links.** Hovering and drawing links use the same [matcher](../Vendor/Term/Sources/Term/Regex.swift). It
  keeps backtracking on an explicit stack, so a wrapped URL cannot consume the render thread's call stack, and each
  search shares a 100,000-step budget; exhaustion ends the search without a match.

### Chat

- **Agent activity.** One rule for the Mac and the iPhone (`ChatActivity` in DispatchCore): "thinking" while a turn
  runs, whatever it runs; "working" while only subagents or background shells run, which outlive their turn; "waiting
  for your answer" or "waiting for your approval" while the work waits for the user; "stopping" from Stop until the turn
  ends; and on the Mac "loading conversation…" during a history read. Only "thinking" and "working" move and carry the
  clock (`ChatActivity.started`). It is one clock per request (`ChatRequestClock`), read from the transcript: it starts
  with the user's message that opened a turn (at this device's send when it was sent here) and runs on through its
  subagents and shells and the turns the agent begins by itself, when a background task reports or within 5 seconds of
  the last turn. The next message that opens a turn starts it again; a steered one does not, and a turn woken later (a
  schedule) has its own. Where the transcript does not tell, it is the running turn's reported start, else when the
  agent was first seen working, or with only shells left the oldest shell's start. Subagents and shells running alone are
  no turn: a message goes to the agent at once, nothing steers, and Stop is not offered, since stopping them would mean
  driving each agent's own panel. So what decides how a message goes reads the turn (`busy`, `turnRunning`), never the
  indicator. Shells show as working only in the chat itself: a server can run for hours, so the radar, the iPhone's rows
  and the watch count the agent's own work (`agentWorks`).
- **One reading of a chat.** What a chat's records mean is decided once, in files the Mac, the iPhone and the watch
  share; each keeps its own views, disclosure, scrolling and queue.
  - `ChatTurnBlock` reads a turn as messages with the steps, tools and thoughts, under each. A message, a prompt sent mid-turn or a notice
    starts the next steps. `ChatTurnLoan` joins a turn's first steps to the last block of an earlier one when that is the
    agent's; a row keeps the turn it came from, and time between turns is not counted. `ChatItem.row(in:)` names an item's row everywhere.
  - `ChatTranscript` merges records. `gone(from:in:)` says what a page that reads the conversation again proves gone;
    the rest stays, with the earlier pages read. A page that shares nothing is another branch.
  - `ChatPromptBoundary` is what the conversation held at a send: only a record it did not hold can be the prompt's.
    Times are compared on the agent's machine, never with this device's clock.
  - `ChatRetry.next(after:)` says when a refused message goes again. The queues stay apart: the iPhone's survives a
    launch without a connection, the Mac's hands rows to the host and can type them itself.
- **Chat text.** `DispatchCore` parses it for both apps into blocks (`ChatMarkdownBlock`, `IncrementalMarkdownDocument`
  while it streams) and inline Markdown with only web links active (`ChatMarkdownPolicy.inline`). Inline math
  (`ChatInlineMath`) is approximate: `$…$` and `\(…\)` by pandoc's rule, so prices and shell variables stay text, never
  in code, and `$$…$$` is left as typed. Its TeX becomes Unicode before Foundation parses the Markdown, so `_` and `\`
  inside it are never Markdown. Everything that counts or previews inline text goes through it too
  (`ChatInlineMath.plain`). The source is never changed, so Copy Message copies it.
- **Chat layout and scrolling.** The transcript is an AppKit scroll view over an owned virtualized document
  (`ChatTranscriptScrollView`, `ChatTranscriptDocument`) that hosts the SwiftUI rows. The numbers of its lookahead and
  cache are documented on their constants there.
  - One layout entry point (`layoutTranscript`) owns row frames, heights and the clip. A pass builds and measures every
    row the clip shows, places them, and restores either the latest output or a message at its pixel offset before
    drawing. There is no periodic watchdog, no per-row scroll marker and no SwiftUI item scrolling.
  - `ChatScrollPosition` holds one positioning intent: the latest output, a message held at an offset until a layout
    mounts it, or nothing, which leaves the reader where they are. User input cancels a pending one.
  - Estimated heights never move what is visible. Removing or prepending rows keeps a visible neighbour in place.
  - During AppKit's live scroll (a gesture, its momentum or bounce) following never moves the clip. AppKit applies its
    own origin on every frame, so a correction starts a fight that never ends and flings the clip far past the
    document. The end of the live scroll lays out once and settles a followed bottom.
  - An overscroll past either edge is left for AppKit to return. A clip less than half a point above the top is the
    top, not an overscroll (`overscrollSlop`); taken for a bounce, the rows that came next stayed below the fold.
  - Following settles 22 points above AppKit's bottom edge. A followed clip below that which AppKit moved in the last
    0.5 s is left alone; one the passes left there is corrected in the same pass, or the text drops 22 points for a
    frame.
  - Hosts that leave the lookahead are hidden and kept briefly for a reversal. A hidden host takes no hits, is no
    anchor and does not count as mounted (`mountedRows`). A host keeps its SwiftUI root while its row's
    `ChatTranscriptRowRevision` is unchanged.
  - The representable takes the size SwiftUI proposes, never AppKit's `fittingSize`, which builds a constraint engine
    over every hosted row on each layout.
  - Every host checks its ideal height after its own layouts, so content that grows by itself is measured again.
    An invalidation made inside the document's own layout still gets its pass.
  - While the reader is more than two viewports above the end, records that change only the end reach the views at most
    every 0.25 s (`ChatSession.TranscriptHold.reading`); off while testing.
- **Reply placeholder.** The empty bubble shown while an acknowledged prompt waits for its reply
  (`ChatSession.pendingReply`). The turn's first reply or step takes the placeholder's row ID, so it
  fills the same row without a second entrance. Content of an earlier turn never takes it over, and a turn that ends, a
  failed prompt or a reset removes it. Lights and fades: [mac_ui](mac_ui.md#chat).
- **Steps fold.** A group the agent leaves (`ChatSession.holdSteps`: its turn ends, the agent goes idle, or newer steps
  start under another message) keeps its steps listed until `foldSteps` lets them go; off under XCTest. The animation
  (`prepareStepsFold`) snapshots the rows once and measures nothing per frame. A tick between an update and its layout
  pass moves nothing: the rows' indices are new and their positions still old.
- **Typed reveal.** A reply that streams into the live turn while its chat shows types out through a per-message clock
  (`ChatTypingClock`) instead of landing in bursts; a short whole message from Claude Code, Antigravity or Grok does too.
  What types and how it looks is in [mac_ui](mac_ui.md#chat).
  - It cuts the rendered text, never the source, and never inside a half-arrived construct
    (`ChatTypingLayout.stableEnd`). The rest of the word being typed is laid out undrawn, so it never jumps lines.
  - Its state lives beside the session's view state (`ChatSession.typingReveals`), never in the model or on disk.
  - It is off in every test run (`ChatTypingReveals.enabled`), so recorded waits on a reply never depend on display
    time; its own tests step the clock by hand. XCUITest launches of the iPhone app keep it on.
  - One display link runs only while a shown reveal types, fades or blinks (at most 6 s): an idle chat runs nothing.
    On [iOS](ios.md#behaviour) a pane that presents the arrived text directly releases its share of the clock.
    The store forgets that reveal only after the last reader lets go, so another pane can keep typing.
  - On the Mac the link is the transcript view's own (`NSView.displayLink`), never a screen's
    (`NSScreen.displayLink`): a screen's link belongs to one display id, and once that id is gone it stays silent while
    reporting itself unpaused, which froze every later reply at its first character. The steps fold's link is the
    document's own for the same reason.
  - Only the block holding the caret changes from frame to frame (`ChatTypingStage`), so other blocks are not redrawn.
- **Unread mark.** A tab's activity mark ranks a finished turn above work in progress, but output arriving while an
  agent works is not a finished turn: unread counts while the agent is idle, or once a turn ended out of sight
  (`ChatSession.finishedUnseen`), so a queued message that starts the next turn at once leaves the unread mark until
  the output is seen.
  - The same mark shows a program's own report of having finished (OSC 7501 `done` or `error`) and a bell rung while
    the terminal was not on screen, each until someone types in that terminal (`ProgramStatusStore`).
  - An agent Chat follows is the exception, since nobody types in a terminal whose tab shows Chat. Codex 0.178 reports
    itself to its terminal (`state=working:app=codex`, then `state=done:app=codex`): the followed agent's own `done`
    and `error` records are not shown (`ProgramStatusStore.agent`), because Chat's mark stands for that turn and clears
    when its output is seen. Its `working` and `blocked` records, and other programs' records, still are.
  - A bell behind such a Chat is heard at once while the Chat shows the newest output in the front window, and
    otherwise cleared when it does (`ChatSession.outputSeen`).
- **Model and effort picker.** Chat shows model names in lowercase with spaces for hyphens; selections keep the agent's
  original model ID. Choosing an effort sends it with the model in one `chat.model`, and the picker finishes
  with the state read back, never the requested choice. Choosing a model never runs Codex's `/daybreak`
  ([integrations](integrations.md#per-agent)). The controls are in [mac_ui](mac_ui.md#chat).
- **Attachments.** A file the user picks, drops or pastes is read once, in the app, and uploaded to the conversation's
  host. Messages and queue items name the host's copy, never the original; what is stripped, stored and removed is in
  [security](security.md#agent-chat), delivery per agent in [integrations](integrations.md#attachments).
  - Only helpers that offer attachments are asked, and never for commands, side conversations (`/btw` and `/side`
    refuse a draft with attachments) or queued edits (refused while the draft's uploads run).
  - An upload belongs to the draft it was started for, wherever the user switched meanwhile, and goes to the host's
    helper rather than the chat's subscription, so a reopened chat does not drop it.
  - While a file is dragged over the pane, the composer's text view and SwiftUI's drop take turns holding it; the drag
    counts while either has it (`ChatSession.attachmentDrag`). A files view's rows dropped on the composer stay text:
    their quoted host paths.
- **Chat composers.** The main, `/btw`, and `/side` composers use `ChatCaretTextView`/`ChatEditorTextView`. Never
  revert one to a SwiftUI `TextField`: its native caret rendering made Chat slow on 120 Hz Adaptive-refresh displays.
  `ChatSideComposerTests` guards caret, IME, focus, and drafts.
- **Drafts.** A chat has one draft, saved as it is typed (`ChatDraftCollection`, `ChatDraftRepository`), by
  conversation. It follows its tab when discovery names the conversation or the tab moves to another one, after that
  conversation's own draft if it had one. A send consumes it once delivery is accepted; a failed one puts its text back
  ahead of whatever was typed since (`ChatDraft.merging`), once per revision. Several saved drafts (a quit during a
  delivery, a queue edit on the iPhone, an older file) load folded into one, oldest first.

### Files and Commits

- **Guarded folders.** A folder whose size count would be this Mac's first read of a place macOS guards
  (`ProtectedFolders`) previews without counting, with Count size, until the session has listed inside that place
  (`FilesSession.countNeedsConsent`); opening and expanding still read it. A repository whose top holds such places
  runs its status without them (`GitQueries.unscanned`). A refusal the helper words as the system's ("Operation not
  permitted") is `FilesSourceError.privacyBlocked`, worded for this Mac or a remote one, apart from a file's own
  permissions ([security](security.md#agent-chat)).
- **Previews off.** With Settings › Features › Files › Disable file previews, `FilePreviewLoader` reads nothing of a
  file: no text, image, video or bytes, nor anything read before the setting changed. A file shows its kind, size and
  date from its listing entry. A folder still shows its summary.
- **Previews.** A preview reads its file once. When the listing shows the file at another size or time, it is read into
  a state of its own and shown in place (`FilePreviewLoader.refresh`), without blanking and with the scroll position
  kept (`FilePreviewState.scroll`). A copy is plain text exactly as shown, so hidden characters come out spelled
  (`⟦RLO⟧`, `⟦ESC⟧`) and cut lines keep their " …".
- **Editing.** `FileEdit` (DispatchCore, shared with the iPhone) holds the version a text came from, whether there is
  something to save and what happened to the file since; it writes only in `save`, through `files.save`, which names that
  version. A failed save reads the file again: the text may have landed though its answer was lost.
  - The Mac's `FileEditor` owns the text view (`FileEditorTextView`), so undo, selection and scroll outlive the SwiftUI
    view. `FilesSession.leaveEdit` is the one way past unsaved edits; everything that changes `preview` goes through it.
  - `FileTextFormat.read` refuses a file whose text would not write back its own bytes.
  - `FileTextTracking` moves the line starts and colours on with each edit instead of reading the text again. The colours
    are the layout's temporary attributes on the Mac and the storage's on the iPhone (which has no temporary ones).
  - The loader compares the edited file with each listing (`checkEdit`); a symlink is checked by the save alone.
- **Markdown preview.** `FileMarkdownView` draws a document, never `ChatMarkdown`, whose blocks, code blocks and tables
  it borrows. Folds belong to the tab, by the file's path and the heading (`FilesSession.previewFolds`), and are never
  written anywhere.
- **Diffs.** A diff's lines are parsed off the main thread where it is read (`GitDiffParsed`); a hunk is coloured when
  one of its rows first draws, one over 8 KB off the main thread. A commit's files are a lazy list.
- **Commits read only.** Choosing another branch or Only tagged commits reads that history; nothing is checked out.
  Where git cannot run (missing, older than 2.16, not granted, dubious ownership) Commits still opens and says why. A
  status or log that fails later shows git's error with Try Again, and status retries back off to about a minute.
- **Uncommitted changes.** The first row of Commits is selected like a commit (`FilesSession.uncommitted`). The picked
  file follows the status as it moves (`GitChangesText.reconciled`); once nothing is uncommitted the selection moves to
  HEAD's commit when the log holds it. `GitSourcePolicy` decides where a diff's Source reads the working tree.
- **Around the log.** Beside the log's pages the loader reads (`GitLoader.overview`) the sizes of the rows in sight, a batch
  in one git process and kept by hash (`GitItem.sizes`), and main's own newest commits when it has moved past what the log
  holds (`trunkKnown`).
  - `FilesSession.history` (`GitHistory`, the iPhone's too) is the log in sections, at main and at each tag, kept until the log, the refs or `trunkKnown`
    change. Sections go by what a tag or main reaches, not by date, in an order where no commit comes before its children.
  - No diff is read until a file is opened (`fileOpened`), and another commit closes it.
  - A commit opens in one step: `FilesSession.pick` keeps the one open now until the new one's files are read
    (`GitLoader.ahead`, at most `pendingDelay`), and sets the selection and its detail together (`open`). The row under a
    resting pointer and the next one for the arrow keys are read ahead; details are kept by hash (`commitDetails`).
  - A diff (`GitDiffView`) has no scroll view of its own. Beside the files its lines are in the history's lazy stack; in the
    panel over it (`GitCommitsView.panel`) they are in the panel's.
- **Copy and download.** Files copies and never moves. Both fetch through `FileTransferEngine` into a private folder
  ([security](security.md#agent-chat), Files copied or downloaded). Only cd Here types into the tab's terminal, at a
  prompt only (`FilesTerminalCommand`). Closing a tab or quitting asks first while a copy runs or
  a file has unsaved edits.

### What is saved

- **Persistence.** Settings, workspace restoration, saved terminal output and drafts belong to `SettingsStore`,
  `HostSessionStore`, `TerminalHistoryStore` and `ChatDraftRepository`; grants, host identities, consent choices and
  window state also persist in UserDefaults ([stored data](security.md#data-stored-on-your-mac)). Dispatch never
  restores shell processes. Sensitive files go through `PrivateFile` (owner-only, atomic). Agent histories and
  tmux sessions belong to those tools.
- **Settings keys.** Only current preference keys are read; removed settings take today's defaults and are not
  translated. The clipboard and SSH-consent keys stay unchanged, so explicit permission choices survive. An unknown
  theme resets only that choice. `verticalTabs` is stored under the older key `tabsOnly`. The files older builds left
  (`reviews.json`, `HostRegistry.keys.v1`) are deleted at launch.
- **Diagnostics.** `ChatViewportTrace` is opt-in, bounded, and never records conversation text, host/user details,
  paths, or original row IDs.
