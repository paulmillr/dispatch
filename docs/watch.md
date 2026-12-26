# Dispatch for Apple Watch

A WatchConnectivity companion of [Dispatch for iPhone](ios.md). The phone keeps every SSH connection and helper; the
watch shows what the phone has (Agents, approvals, Spaces, host stats) and sends actions back. No Rust and no SSH on the
watch; the link carries no host connection settings, SSH credentials, helper node ids or helper protocol frames.
Mirrored names and conversation text can still contain sensitive information a user or agent put in them. What crosses
the link, and the consent model, are in [security](security.md#dispatch-for-iphone) (Apple Watch). watchOS 26+, embedded
in the phone app (`DispatchMobile.app/Watch`) for local device installs and the phone's Ad Hoc releases
([releasing](releasing.md#iphone)). Sources are in `Watch/`; the phone's side of the link is in `Mobile/Watch`.

## Building and running

```sh
./build.sh --watch --run [--watch-simulator NAME]          # Debug on paired simulators (DISPATCH_WATCH_SIMULATOR)
SIMCTL_CHILD_DISPATCH_MOBILE_SCRIPTED=1 SIMCTL_CHILD_DISPATCH_MOBILE_STORE=memory ./build.sh --watch --run   # scripted hosts
test/run.sh --platform watch [--suite full] [Class]        # Testing, below
```

`--watch` builds the `DispatchMobile` scheme (which embeds the watch app) into `build/ios`; `--run` then boots the pair,
opens DeviceHub, installs the phone app on the phone and `DispatchMobile.app/Watch/DispatchWatch.app` on the watch (a
simulator does not install an embedded watch app by itself), and launches both, phone first. `SIMCTL_CHILD_` variables
reach both launches: the second line runs the phone on its scripted hosts (no SSH) and the watch over WatchConnectivity;
`SIMCTL_CHILD_DISPATCH_WATCH_SCRIPTED=1` gives the watch its own scripted phone instead. A booted phone keeps those
variables for every later launch, UI tests included: shut it down and boot it without them first.

- **Simulator pair** (`scripts/watch_simulator.py`). The watch is found by name or UDID (booted first, then the newest
  runtime). Its phone is the one it is paired with; otherwise "Dispatch Watch iPhone" is made once and paired. An
  existing phone is never paired. To undo: `xcrun simctl unpair <pair>`, `xcrun simctl delete <udid>`.
- Built from an iOS destination, the embedded watch app compiles for arm64 and x86_64 (`ONLY_ACTIVE_ARCH` has no
  watch destination to narrow to): anything arm64-only linked into the watch breaks the phone's simulator build.
- After a `DispatchWatch` test run the Debug watch app's `PlugIns` holds `DispatchWatchTests.xctest`, which the next
  phone build embeds (Debug only).
- Both targets set `MARKETING_VERSION` and `CURRENT_PROJECT_VERSION`: change them together (Apple requires a match; the
  simulator's embedded-binary validation does not check it).
- Right after a simulator boots, WatchConnectivity's daemon can take 25 s to activate the phone's session; the watch
  shows its last context or "Waiting for your iPhone" until then.

**Targets.** `DispatchWatch` is the watch app (single-target SwiftUI, bundle id the phone's + `.watchkitapp`) and embeds
`DispatchWatchWidgets`, the complications' WidgetKit extension (+ `.widgets`). `DispatchMobile` embeds the watch app and
compiles `Watch/Shared` and `Mobile/Watch`. `DispatchWatchTests` are hosted by the watch app; `DispatchWatchUITests`
have their own scheme. The `watchApp` setting group mirrors `mobileApp`: the same team and `DISPATCH_BUNDLE_ID_SUFFIX`.

The watch app and its extension share one App Group, `DISPATCH_APP_GROUP`, by default
`group.yachts.dispatch.pilot.mobile` (docs/ios.md, Bundle ids). A device build needs it on the team, the simulator signs
ad hoc; without its container the complications say "Nothing waiting". The watch app has no `PrivacyInfo.xcprivacy` and
must get one in `Watch/App` as soon as it uses a required-reason API; `test/ios-release.py` checks the embedded
executable against it.

## Architecture and data flow

| Side | Where | What |
| --- | --- | --- |
| Both | `Watch/Shared` (Foundation only) | `WatchProtocol` (version, requests, replies, failures, `WatchLimits`), `WatchSnapshot`, `WatchThread` (a thread page), `WatchCodec` (encoding, `fit`, `WatchText`) |
| Watch | `Watch/App/Model` | `WatchLink` (`SessionWatchLink` over `WCSession`, `ScriptedWatchLink` for previews and tests), `WatchModel` (`@Observable`: lists, notices, thread cache, actions) |
| Phone | `Mobile/Watch` | `WatchBridge` (the `WCSessionDelegate`), `WatchSnapshotBuilder`, `WatchRequestServer`, `WatchThreadBuilder`, `WatchHostStatsFeed` |

**Wire.** Every WatchConnectivity dictionary has one key, `dispatch.watch`, holding a binary property list (it stores
the snapshot's repeated keys once: about half of JSON). The phone pushes `WatchSnapshot` with
`updateApplicationContext` (latest wins; kept for the watch app's next launch) and, while the watch app is reachable,
as a message too. The watch sends one `WatchRequest` per `sendMessage` with a reply handler; the phone answers one
`WatchReply` with the request's `id`. Every message names its `kind`; every field added later is optional; an unknown
request kind is answered `unsupported`, an unknown reply kind or enum value decodes as `unknown`, a row that does not
decode drops only that row. `WatchProtocol.version` changes only for a change an older peer would misread; new
requests and fields are additions (an older phone answers `unsupported` and sends none of the fields; the watch falls
back to what it had). A property list has no null: a CPU gap travels as -1, `stale` only when true.

**Identity.** As the phone keys everything ([ios](ios.md#areas-and-seams), Identity): a host is `HostRecord.id`, a
conversation, space or tab is host plus topology `key`. Approvals and questions are named by the helper's interaction
id, never the phone's card id (new each run). Queue items are `QueueRow.id` (the outbox item's UUID, or `helper:<id>`
from the host's queue store), which survive reconnects. Node ids never cross.

### The bridge

`WatchBridge` (`@MainActor`, made and kept by `MobileComposition.app()`) activates `WCSession.default` synchronously at
launch (a message that wakes the app is delivered only to an activated session with its delegate set) and again after
`sessionDidDeactivate`. Nothing is built, fitted or sent while the session is not activated or `isPaired &&
isWatchAppInstalled` is false (the build's observation is not armed either); activation and `sessionWatchStateDidChange`
push again. Every push, skipped push, request and hold is logged under subsystem `yachts.dispatch.mobile`, category
`Watch`; the watch logs under `yachts.dispatch.watch`, category `Link`.

- **Pushing the snapshot.** The snapshot is built inside `withObservationTracking` over everything it reads, so any change schedules
  the next build; changes coalesce behind a 1 s wait (at most one push a second). It is fitted (`WatchCodec.fit`) and
  skipped when unchanged but for `generated`; pushed at once on scene phase changes, protected-data changes,
  activation, `sessionWatchStateDidChange` and reachability. Plain SSH hosts, Shell spaces and a `sameMachine` host's
  spaces are left out; connection failures are redacted to the host's name (`WatchSnapshotBuilder.redact`, also on
  each reply's reason, failure and notes). A host that is not connected carries `blocked` (`hostKeyChanged`,
  `trustHostKey`, `login`, `faceID`: what only the phone can do); `phoneLocked` is reserved and never sent.
- **Serving a request.** A request hops to the main actor, takes a background task, is served within `WatchLimits.phoneBudget`
  (15 s; the watch waits 20 s; in the background at most `backgroundTimeRemaining` less 1.5 s, since a reply after
  expiry never leaves the suspended app), and is answered with the thread page as it stands. A request that needs a
  host first awaits `HostSessions.hold`, then its conversation, both 2 s under the budget, so the phone answers with
  what it has rather than the bridge timing out. A request that loses to the budget changes nothing afterwards. A
  request id already answered gets the same reply from the last 64, and one in flight is waited for, so a retried
  `sendMessage` never acts twice; failures are not kept.

| Kind | iPhone calls | Reply |
| --- | --- | --- |
| `hello` | none; the snapshot as built now | `snapshot` |
| `refresh` | holds (background) or `retryNow()`s (foreground) the hosts with Chat on, never a plain SSH host; with a host it is the user's Connect and lifts the phone's Disconnect | `snapshot` |
| `thread` | holds the host; `ChatConversations.session(for:)`; waits for a verified, loaded session, else answers with what the phone holds (for a host not reached, after reading its saved copy, Keep history on this iPhone: unreadable while the phone is locked, class B) | `thread` |
| `answer` | the pending approval, question form or side question by interaction id (waited for up to 2 s after a reopen), answered through `MobileChatSession` | `thread` |
| `send` | `MobileChatSession.send(text:steer:)`, the composer's routing without touching the phone's drafts; a host that is down queues on the phone; a prompt the agent refuses stays in the phone's queue, paused (Limits, Refused after Stop) | `thread` |
| `stop`, `resume`, `queue.remove`, `queue.sendNow` | the session's own actions, with the phone's own permission checks; `queue.sendNow` on a paused or uncertain device row is the queue card's Send (`resendQueued`) | `thread` |
| `seen` | `ChatConversations.markSeen` through the item's time; no host needed | `done` |
| `open` | foreground: the thread opens at once; background: a local notification when allowed, else `unavailable` | `opened` |

Failures (`WatchFailure`): `noConversation`, `openPhone` (the host is `blocked`), `hostOffline`, `timedOut`, `failed`
(the paused reason), `requestEnded` (no longer pending), `invalid`, `notSent` (the outbox refused or Send now is not
allowed), `unsupported`. Every action applies on the phone's own objects, so the watch is the phone's extension, not
another device: a seen mark moves the phone's marker, a sent message takes the phone's route.

### Seams

One input is a protocol the phone's features fill:

- `WatchStatsSource` (`stats(for:) -> WatchHostStats?`): `WatchHostStatsFeed` reads each host's `HostStatistics`
  (`summary(at:)`) and publishes a change of numbers at most every 15 s (one bar), appearance, disappearance and
  staleness at once. A host with no reading gives nil, except in Debug's scripted modes, where `WatchSampleStats`
  derives numbers from the host's id.

### Background

In the foreground the live sessions serve everything. In the background a request that needs a host holds it:

- **Quiet, on the real session.** `HostSessions.hold(id)` connects the saved host's own session (so the whole chat
  stack sees its client) with the context background refresh uses: Keychain reads with `interactive: false`, only
  already-trusted host keys, no keyboard-interactive. A Secure Enclave key (or a software key an older build left
  behind Face ID), an untrusted key or a login prompt fails at once and
  the reply is `openPhone`; the refusal is kept per host (`quietRefusals`) until it connects or the app comes to the
  foreground. A held run the foreground takes over asks as usual. `hold` returns once the link is connected,
  failed or retrying, after `holdBudget` (15 s) or when the request gives up; a held host already connected gets a
  `retryNow` (the app may have been suspended).
- **Locked.** The lock refuses nothing: passwords, passphrases and software keys are `AfterFirstUnlockThisDeviceOnly`
  and the app's files class C, so a password or software key host connects while locked. Secure Enclave keys (and a
  software key an older build left behind Face ID, until its first foreground use moves it) fail the quiet read
  locked or not. Before the first unlock since the phone started nothing connects.
- **How long.** A hold lasts 60 s (`holdLength`) after the host's last watch request, then disconnects if the app is
  still in the background. iOS suspends the app soon after the background task ends (0.3 s on the simulator); the
  hold's timer then fires on the next wake, and the next request reconnects. Coming to the foreground clears every
  hold; going to the background disconnects everything, holds included.

### Consent

No switch. A watch request connects one host because the user just asked for it on their wrist, the consent opening
the phone app gives; background refresh, which connects on the system's schedule, stays off until turned on. Settings ›
Notifications has an **Apple Watch** row (under Background refresh, hidden where `WCSession.isSupported()` is false) saying "Not
paired", "Not installed" or "Installed"; uninstalling the watch app is the off switch. An approval from the watch rests
on the watch's own lock (passcode, wrist detection).

## Behaviour

What the model layer (`WatchModel`) guarantees; the screens (`Watch/App/Agents`, `Shell`, `Spaces`, each file's header
naming its mockup) follow it.

- **States** (`WatchModel.notice(at:)`, most pressing first): no snapshot and no phone; phone out of reach (the last
  snapshot, "Updated 25 min ago", nothing sent); trusted host keys unreadable; the phone offline; no hosts; a snapshot
  older than 10 min while reachable. A locked phone alone shows nothing (its password hosts still connect). Per host,
  `blocked` says what only the phone can do; rows of a host not live dim as on the phone.
- **Agents and Spaces** are the phone's lists in the phone's order, with its dots and badge; a row says what the phone's
  row says (`WatchSnapshotBuilder.conversation` reads `MobileComposition.status`, as `AgentRow` does). Agents' rows of
  hosts not reached go apart at the end under "Offline"; a connecting host's stay. Spaces is two pushes (hosts and
  spaces, a space's tabs, a tab) rather than one indented list. An agent's tab opens its thread; any other tab shows its
  facts and "Terminal on your iPhone". Kept the watch's own, unlike the phone:
  - The leading column is the dot alone: the phone's moving glyph would redraw the list for as long as an agent works.
  - Each host's section opens with its statistics card (`HostStatsCard`), then what blocks the host or "Offline since"
    with Connect (`refresh` with that host).
  - Spaces follows the snapshots and its 30-second clock only while it shows. Behind Agents it keeps what it showed and
    reads the model afresh when it comes back, so the snapshots working agents bring cost it nothing.
- **Thread.** A page holds the phone's thread rows: messages (a reply's quote as a card, `WatchItem.quote`), Claude's or
  Pi's thinking until its turn ends on a reply (`ChatThinkingFold`), and notices, repeats folded with a count. No tools:
  an ended turn's caption counts its steps, and the watch hides those an older phone still sends. It opens at the newest
  turn, the page's earlier turns behind an "Earlier · N" row; the split stays where it was when the screen opened, so a
  message sent from it does not hide the answer just read. Opening fetches a page (40 items) and caches it; the cached
  page shows while a newer one loads, and goes when the snapshot no longer lists its conversation. A page on screen
  reloads when its row moves past it, one off screen on its next open. A thread opened before the phone was reachable
  loads once it is; launch greets the phone with one `hello`. Older history stays on the phone.
- **Approvals and questions.** Only pending ones, with the phone's choices (`ApprovalCard.layout`). While one waits the
  composer is Open on iPhone alone. Nothing is sent until every part of a question is answered; a secret question says
  "Answer on your iPhone".
- **Composer and queue.** The bottom of a thread is Reply and Open on iPhone. Reply offers dictation or typing and a
  fixed list of quick replies (`QuickReplies.swift`); either leads to a confirm screen with where the words go: Queue
  and Steer now while a live agent works, otherwise Send. Nothing leaves the watch before one is tapped. The buttons are
  those the screen opened with, so none moves under a finger; a turn that starts or ends meanwhile changes only their
  lines. Queue rows swipe for Remove and Send now where the phone allows it, or Send for one the phone paused or holds
  as uncertain (`MobileChatSession.canResend`). A row the host's queue holds and paused after Stop has neither: Resume
  is its way back, as sending it again would queue it twice.
- **Stop** is a disc on the working line, only while the phone offers Stop (`canStop`), not among the bottom buttons,
  where a crown scroll or a flick ends. It asks first. The confirmation is for the turn it was asked in
  (`ThreadScreen.stopKey`): it closes, and stops nothing, once that turn ended or another began.
- **Double tap** (`handGestureShortcut(.primaryAction)`, `ThreadScreen.primaryAction`): Allow on the thread's first
  approval card that offers it, else Answer on its first question, else Reply. One control holds it at a time.
- **Haptics** (`WatchHaptic`), only while the app is frontmost: `.notification` when a conversation the last snapshot
  listed starts needing you, else `.success` when one's turn finished (working, now not, without needing you); one
  per snapshot, none for working updates or a muted row. None either until the phone answered the launch's or a
  reconnection's `hello` (what changed while the watch was away is not news), nor for a turn the user stopped from the
  watch. In the background the phone's notifications speak.
- **Optimistic, then the phone's page.** An answer removes its card, a message shows as "Sending…", a removed row
  goes, at once; the reply's page replaces the guess. On a failure the page as it was comes back with the reason,
  unless another action's page replaced the guess meanwhile.
- **Seen.** Opening a thread whose row shows an unseen result sends `seen` through its newest item's time; the phone's
  marker moves there and never back. A needs-you row stays blue until answered. Background refresh still never marks
  anything.
- **Complications.** Two widgets, each with an entry file in the App Group container; a tap opens a
  `dispatch-watch://` link. Untested: a face carrying either and a real background wake (simctl can configure neither).
  - *Needs you* (`NeedsYouWidget`: rectangular, corner, circular, inline). The entry (`WatchComplicationEntry`) is a
    JSON file (`WatchComplicationStore`, data protection class C, a plain file so no required-reason API). It is written
    newest-wins from every snapshot the watch app takes and from the phone's `transferCurrentComplicationUserInfo`,
    which wakes the watch app in the background (`.backgroundTask(.watchConnectivity)`). The phone sends one only while
    a complication is on the active face, only when the count or first line changed, within the day's budget of 50. The
    timeline is the entry, then from five minutes past its time the same with "As of …". Once the budget is spent, or
    with the complication only in the Smart Stack, a face can show an old count; its "As of" time says so.
  - *Host* (`HostWidget`: rectangular, circular): one host's CPU % and sparkline. A chosen host the entry lacks shows by
    name as "Not available", never another host's numbers in its place; Busiest host takes the busiest connected one.
    watchOS has no configuration screen, so a face offers recommendations: Busiest host and one per host
    (`HostWidgetIntent`), invalidated when the hosts change. Its entry (`HostWidgetEntry`) is `hosts.json`, written by
    `HostWidgetWriter` from the watch app's snapshots only when what a face could show changed; the phone transfers
    none. Its timelines reload at most every 15 minutes for numbers, every 5 when a host is flagged high (or no longer)
    or goes stale, with a cap of 40 reloads in 24 hours per app run.
- **Notifications.** Background refresh's notifications reach the watch as iOS forwards any iPhone notification.
  `WatchAppDelegate` registers the phone's three categories (`WatchNotification.categories`), with no actions: a refresh
  holds no interaction, and an approval belongs to a live subscription. A tap routes through `WatchRouter` to the
  thread, on a cold launch too. Untested: a forwarded notification and its tap (a simulator cannot forward).
- **Not on the watch.** Hosts, keys, trust and login sheets, Settings, New chat, New space, New tab, the terminal, the
  diff viewer, message details, the model picker, mute and close, editing queued messages, the phone's drafts. A kind it
  does not know, such as an older watch's `review.undo`, is answered `unsupported`.

**Debug hooks** (compiled out of Release): `DISPATCH_WATCH_SCRIPTED=1|empty|unreachable|locked|waiting|mockup|
mockup-offline` (via `SIMCTL_CHILD_`), or the launch argument `-DispatchWatchScripted <value>` (so `xcrun simctl launch
<udid> <bundle id> -DispatchWatchScripted locked` works without a paired phone): `ScriptedWatchLink`'s phone, defined in
`WatchModel` and `WatchFixtures`. `-DispatchWatchShow spaces|spaces:<host>|space:<host>/<key>|
tab:<host>/<key>|host:<host>` opens a screen, `-DispatchWatchSheet question[:<option>]|reply:<text>|stop|quick` a
thread's sheet (`quick`: Reply's quick replies) (the reply confirm screen shows the thread's route: Queue and Steer now
on a working one; `stop` is Stop's confirmation where Stop is offered), `-DispatchWatchOpen <host>/<node>` takes a
notification tap's route, `-DispatchWatchNotify <host>/<node>` posts a local `agent` notification 3 s after launch
(provisional authorization, so no prompt).

### Limits

- **Sizes** (`WatchLimits`). WatchConnectivity refuses a payload over about 64 KiB. The snapshot is fitted to 32 KiB:
  texts clipped (previews, steps, notes and asks 120 characters, names and titles 200), then the hosts' CPU lines
  dropped and steps, notes and asks cut to 40, then rows left out a tenth at a time, least useful first (terminal tabs,
  idle conversations, anything that does not need the user); `truncated` says so and the watch shows "Some rows are on
  your iPhone". 5 hosts × 6 conversations at their longest is about 25 KB, nothing cut. Replies are fitted to 48 KiB
  (item text 1,000 characters, oldest items first).
- **Reachability.** The watch can ask only while `isReachable`; the phone app need not run, `sendMessage` wakes it.
- **Simulator.** A message takes 1 to 3.5 s each way. Not shown by simulators: a locked phone, forwarded notifications
  and their tap, Face ID keys, real SSH hosts, a face with the complication, a device. The watch cannot be tapped from
  `simctl`; the debug hooks and the UI tests stand in.
- **Clocks in lists.** Never wrap a `List` in a `TimelineView` when a row has one of its own (or is an empty
  `TimelineView`): the list then lays out continuously, about 75 % of a core with a static snapshot. Each row keeps its
  own clock (`AgentsScreen`). A running clock shows seconds only in its first minute (`WatchTime.clock`), and every
  clock counting seconds starts its `TimelineView` at `Ticks.anchor` (`Watch/Shared/Ticks.swift`, the phone's too), so
  all of them on screen change on the same tick. Check list performance by CPU in the simulator
  ([benchmarks](benchmarks.md#cpu-of-iphone-and-watch-views-in-the-simulator)).
- **Refused after Stop.** Stop (`chat.stop`) leaves the interrupted prompt in Claude Code's input, and the next
  `chat.send` is refused, naming that text, until it is cleared (in Terminal; the helper does not clear it). A message
  from the watch has no draft on the phone to come back to, so `MobileChatSession.send(text:steer:)` keeps a refused one
  in the phone's queue. Refused for a reason that passes (a menu over the prompt, an agent still starting), it waits there
  and goes by itself ([architecture](architecture.md), Delivery). One that needs the user is paused ("Not sent: Claude's
  prompt in Terminal already has “…”. …"), and one whose connection ended after the request is kept as uncertain; neither
  is sent again by itself: the queue card's Send or the watch's swipe puts it back in the queue. The watch learns of the
  failure from its next page, where the row shows with its reason.

## Testing

- **Suite.** `test/run.sh --platform watch` (`test/ios.py --platform watch`) runs `DispatchWatchTests` on a watch
  simulator (`--simulator`, `DISPATCH_WATCH_SIMULATOR`, default Apple Watch Series 12 (46mm)) with the `DispatchWatch`
  scheme in `build/ios`. Cases are classified in `test/suites.json` as `DispatchWatchTests/<Class>/<test>`; a fast run
  fails on an unclassified case. The watch needs no paired phone; xcodebuild boots it. New tests go in
  `Watch/Tests/<Area>Tests.swift`; after adding files, run `python3 scripts/generate-project.py` and commit
  `DispatchMobile.xcodeproj` (`project.pbxproj` and the `DispatchWatch*.xcscheme` files).
- The phone's side runs in the iPhone suite: `WatchSnapshotTests`, `WatchThreadBuilderTests`,
  `WatchRequestServerTests`, `WatchBridgeTests`, `WatchHostStatsFeedTests`; the pair logic's tests in
  `test/ios-release.test.py`.
- **UI tests** (`DispatchWatchUITests`, own scheme, not in `test/suites.json` or `test/run.sh`):

  ```sh
  xcodebuild -project DispatchMobile.xcodeproj -scheme DispatchWatchUITests \
    -destination 'platform=watchOS Simulator,name=Apple Watch Series 12 (46mm)' \
    -derivedDataPath build/ios test [-only-testing:DispatchWatchUITests/WatchLiveTests/<test>]
  ```

  `WatchLiveTests.testScriptedTapsThroughAgentsAndSpaces` and `testScriptedWorkingThreadSteersAndStops` (a quick
  reply queued, typed words steered, Stop confirmed) need no phone. `testLiveRoundTripWithThePairedPhone` and
  `testLiveSendWithThePairedPhone` run against Dispatch on the paired phone (`XCTSkip` without one); with
  `TEST_RUNNER_DISPATCH_LIVE_FIXTURE` the phone is on the live fixture (`scripts/mobile-live-fixture.py`,
  [ios](ios.md#testing)) and the tests answer, approve, send and stop a real Claude Code turn. Run the send test with
  the phone app in the background (`xcrun simctl launch <phone> com.apple.mobilesafari` first). `WatchFidelityTests`
  opens each mockup screen on the scripted mockup phone and, with `TEST_RUNNER_DISPATCH_WATCH_FIDELITY=<dir>`, saves
  `<ID>.png`; `WatchComplicationTests` renders the faces with `TEST_RUNNER_DISPATCH_WATCH_AGENTS_SHOTS=<dir>`. A watch
  list is lazy: the tests scroll with `XCUIDevice.rotateDigitalCrown`, then drag the frontmost list. A UI test run can
  leave `xcodebuild` waiting about 10 minutes after a failure before it exits.
- **Logs.** `xcrun simctl spawn <udid> log stream --level debug --predicate 'subsystem == "yachts.dispatch.mobile"'`
  (or `yachts.dispatch.watch`), after `log config --subsystem … --mode level:debug` for the debug lines.
- **Verified on simulators only.** Every request kind, a background wake that held a host, and the live actions against
  the fixture have run on simulators. Not run: a signed device build, a real paired watch, a face with the complication.
