# Dispatch for iPhone and iPad

A thin client for SSH hosts. The device has no shell and starts no processes: the Rust helper on each host does the
work, and the app speaks the helper protocol (`helper/protocol/messages/README.md`) over one in-process SSH connection
per host (UDP once a host's UDP transport is on: [security](security.md#udp-transport)). iOS and iPadOS 26+, one app
for iPhone and iPad ([iPad](#ipad)), with local device installs and Ad Hoc releases to registered devices
([releasing](releasing.md#iphone)). Sources are in `Mobile/`; privacy, trust, keys and the helper's grant are in
[security](security.md#dispatch-for-iphone); the Apple Watch companion in [watch](watch.md).

**Hosts need** SSH (password, key or keyboard-interactive), macOS 14+ on Apple silicon or Linux arm64/x86-64, and
tmux 3.7+ ([installing](integrations.md#tmux)). Shells and agents live in tmux windows, so they outlive the connection; the app installs nothing but its helper and, with Chat on, the agents'
hooks. tmux before 3.7 reports no bracketed-paste state: New space warns about such a server, nothing else refuses or
changes typing there, and Chat's sends fall back as on the Mac. Linux with systemd-logind `KillUserProcesses=yes` kills
servers at logout unless the user runs `loginctl enable-linger $USER`. A host without the helper
([Plain SSH](#plain-ssh)) needs only SSH and a login shell.

## Building and running

```sh
./build.sh --ios --run [--simulator "iPhone 18 Pro"]         # Debug in the simulator (DISPATCH_IOS_SIMULATOR)
./build.sh --ios --run --simulator "iPad Pro 11-inch (M5)"   # the same on an iPad
./build.sh --ios --demo                                      # three scripted demo hosts, no SSH (Debug hooks, below)
./build.sh --ios-device ["<name or UDID>"] [--release] --run # paired iPhone or iPad; Debug without --release
test/run.sh --platform ios [--simulator NAME] [--suite full] [Class]   # Testing, below
python3 test/ios-release.py [--simulator NAME]               # Release check, below
./build.sh --archive PATH [--build-number N]                 # Release archive for any iPhone, signed ad hoc
```

- Needs Xcode 27 with an iOS simulator runtime. The simulator window is DeviceHub (`com.apple.dt.Devices`, which
  `./build.sh --ios --run` tries first, falling back to Simulator.app); without either the simulator runs headless
  (`xcrun simctl io booted screenshot`). `--simulator` takes a name or UDID (`scripts/ios_simulator.py`: the booted
  one wins, then the newest runtime); the default is `DISPATCH_IOS_SIMULATOR`, else iPhone Air.
- **Two iOS 27.2 runtimes**: `iOS-27-2-iPhone19-4` has only the iPhone Duo, `iOS-27-2` every other device. Name the
  runtime when creating one: `xcrun simctl create my-ipad "iPad Pro 11-inch (M5)"
  com.apple.CoreSimulator.SimRuntime.iOS-27-2`.
- **Two projects.** The iPhone and Watch apps are `DispatchMobile.xcodeproj` (`project-mobile.yml`), the Mac app
  `Dispatch.xcodeproj` (`project.yml`); both include `project-shared.yml`, and `scripts/generate-project.py` generates
  both. Only the iPhone project has the `MobileTransport` package, so the Mac app never needs the SSH engine.
- **Fresh checkout.** Xcode resolves `build/mobile-ssh/DispatchHelper.xcframework` (the helper linked into the app,
  `helper/linked`) for every scheme before any build script runs, so the pinned Rust with its iOS targets and that
  XCFramework must exist first. `scripts/setup.sh --mobile`, which `./build.sh --ios` and
  `test/run.sh --platform ios` run, makes them through `scripts/setup_mobile.py`: `setup-ssh-rust.py`, the only network
  step, then `build-mobile-ssh.py`. `DISPATCH_SETUP_OFFLINE=1` fails with the command to run when the toolchain is
  missing. Setup rebuilds the XCFramework whenever its headers differ from
  `helper/protocol/swift/Sources/CDispatchHelper`.

### Signing and a device

The team lives in git-ignored `build/signing.xcconfig` (included by `Mobile/Config/Signing.xcconfig`; the simulator
needs none): `python3 scripts/ios-signing.py --teams`, then `ios-signing.py TEAMID --suffix .you`; `--check [--xcode]`,
`--remove`. A free Apple ID works but needs `DISPATCH_BUNDLE_ID_SUFFIX` (`yachts.dispatch.pilot.mobile` is registered
elsewhere), expires after 7 days (rerun the install; data stays) and allows three such apps per phone. Changing team
or suffix makes a new app with empty data.

Once per device: pair by cable and Trust, turn on Developer Mode (Settings, Privacy & Security), and on a free account
trust the developer on first launch (General, VPN & Device Management). `--ios-device` refuses without a valid signing
config, finds real devices only, builds with `-allowProvisioningUpdates -allowProvisioningDeviceRegistration`, then
installs and launches through `devicectl`.

### Bundle ids

Every bundle id starts with `DISPATCH_BUNDLE_ID_PREFIX` (`project-shared.yml`), `yachts.dispatch.pilot`: the Pilot
account's apps (`yachts.dispatch.pilot.app`, `yachts.dispatch.pilot.mobile`, `….mobile.watchkitapp`,
`….mobile.watchkitapp.widgets`, `group.yachts.dispatch.pilot.mobile`), the ones the GitHub release and Homebrew
publish. `build/signing.xcconfig` holds the team that signs them for a device.

### Release

`./build.sh --ios-device --release` and `test/ios-release.py` build the helpers with Cargo's `release` profile
(`DISPATCH_HELPER_PROFILE=release`); a plain `xcodebuild -configuration Release` uses the faster `local` one. Release
strips the executable after making its dSYM. The bundled helpers are gzipped (`helper/<name>.gz`,
`scripts/build-ssh-helper.py`) because App Store Connect refuses a Mach-O file that is not a bundle's executable
("Invalid bundle structure"); the linked helper's bootstrap expands the host's one before the upload, and the size and
SHA-256 it checks are the expanded file's.

`test/ios-release.py` (`--simulator`, `--helper-profile local`, `--skip-build`, `--no-launch`, `--with-fast-suite`)
builds Release for simulator and device and checks the helpers' architectures and versions, Info.plist's device keys
and the privacy manifest: every required-reason API the executable imports must be declared in
`Mobile/App/PrivacyInfo.xcprivacy`; the same for the embedded watch app. The fast suite cannot run against Release
(`@testable`, Debug-only demos). `./build.sh --archive` builds Release for any iPhone without signing
(`CODE_SIGNING_ALLOWED=NO`; Xcode signs iOS code only with a team). The Ad Hoc release makes its own archive the same
way, from `adhoc.json`'s prebuild ([releasing](releasing.md#iphone)).

## Architecture and data flow

| Target | What |
| --- | --- |
| `DispatchMobile` | The app, bundle id `yachts.dispatch.pilot.mobile` + suffix (Bundle ids). Embeds the watch app. |
| `DispatchMobileTests` | Unit tests hosted by the app: `Mobile/Tests` plus the Mac's Foundation-only tests by path. |
| `DispatchMobileUITests` | XCUITests, own scheme so unit runs never start the app. |
| `TermMobile`, `TermAppleMobile` | `Vendor/Term` and `TermApple` for iOS, without `Launch`, `Pty`, `Frames`, `Session`, `TerminalView`. Fonts are `TermFonts`: a top-level `Resources` folder breaks an iOS bundle's signature. |
| `MobileTransport` | Local package (`Mobile/Transport`): the SSH engine and its bridge to the helper linked into the app. |
| `DispatchCore` | Local package (`Packages/DispatchCore`) shared with the Mac: Foundation and protocol models, parsers and theme math, no AppKit, UIKit or SwiftUI. |
| `Dictation` | Local package (`Packages/Dictation`) shared with the Mac ([dictation](dictation.md)). |

The iOS settings group sets `ARCHS = $(ARCHS_STANDARD)` (the project's native arch is the Mac's arm64e). Zstd is not
linked: `AppReplay` compiles for its types, but no journal ever starts.

### Shared sources

Platform-neutral cores live in `Packages/DispatchCore` (`swift test --package-path Packages/DispatchCore`). Shared
sources that need Apple frameworks or app globals stay in `Dispatch/` and are listed by path in `project-mobile.yml`
("Shared with the Mac app"). They change only by `#if canImport(AppKit)` guards or additive, behaviour-preserving
helpers; `test/ios.py` is the build that catches a Mac-only type leaking in. `Mobile/Shared/System.swift` stands in for
the Mac's AppKit-only `System`. Native fonts, views, display links and transport ordering stay in each app; Mac views
built on the Mac chat stack are ported, not shared.

Rules the shared code keeps for both apps:

- A model selection is confirmed only by the agent's subsequent state; a failed read never substitutes the requested
  choice. An uncertain question reply stays blocked until the helper resolves it.
- Question selection uses stored choices (`ChatQuestionPolicy`), so commas in labels do not change which chips are
  selected, and an invalid custom answer never falls back to an old option.
- `ChatMarkdownPolicy` filters links; file links are the Mac's explicit allowance. Cached parses have count and byte
  limits.
- Text is strict UTF-8: invalid trailing bytes are rejected, and only an incomplete valid scalar at a read boundary is
  trimmed. Image and preview limits stay with each client.
- A missing file is distinct from a failed or offline read. A deletion, or staged content changed again in the working
  tree, has no working-tree Source (`GitSourcePolicy`).
- Capability groups are shared, grants are not: the phone has no file-write capability.
- A colour scheme with no definite side appears in both picker sections.

### Areas and seams

| Area | Directory | Owns |
| --- | --- | --- |
| Hosts | `Mobile/Hosts`, `Keys`, `Store` | Host, key and known-host stores, `HostSession(s)`, plain SSH shell tabs (`ShellSessions`), New host and Edit host, trust sheet |
| Tabs | `Mobile/Tabs`, `Mobile/App` | Shell, Spaces tree, a space's tabs, `TabScreen` and its header menu, the iPad split, its panes and strip (with the space switcher), the menu bar (`MobileCommands`) |
| Chat | `Mobile/Chat`, `Mobile/Agents` | `MobileChatSession`, Agents list, thread, approvals, queue, side conversations, New chat |
| Terminal | `Mobile/Terminal` | `TerminalHostView`, `TerminalFeed` (`MobilePaneFeed`), `TerminalPresence`, key capsule, search |
| Transport | `Mobile/Transport` | The linked helper's library; `Integration`: opening a host through the helper's `ssh.open` (credentials, host key, plain SSH as an ordinary route) |
| Code, Files, Commits | `Mobile/Code`, `Files`, `Commits` | Diff viewer and code composer; Files listing and preview; the Commits log with a commit or the uncommitted changes (`MobileWorkingTree`) unfolded in it, a commit's file |
| Stats | `Mobile/Stats` | `HostStatistics` per `HostSession`, the host sheet and popover |
| Resilience, Settings, Watch | `Mobile/Resilience`, `Settings`, `Watch` | Network watching, launch cache, background refresh, notifications; Settings; the phone's side of the watch link |

- `HostSession` is the one object the UI observes per host. Other areas get its route and its topology
  (`Mux.Tree`), on a plain SSH connection a `ShellOpener` instead, and never see SSH: only
  `Mobile/Transport/Integration` opens a host. Every connection-state mapping is in `HostLinkMapping.swift`.
- `MobileComposition` is the root: on every `HostSessions.changed` (same main-actor turn) it feeds `MobileTabs.sync`
  and `ChatConversations.update`; Chat's urgency flows back into Spaces' dots.
- **The root** (`MobileRoot`) is one `NavigationStack` titled "Dispatch" over both sections: a `TabView` with its bar
  hidden, so each section keeps its list and scroll position, switched by the chips under the title
  (`MobileSectionChips`, Agents with the needs-you count). The app draws the title itself, pinned with the chips
  (`SectionHeaderBar`): the system's large title moves with the list, behind the chips on a pull. On a phone's side the
  bar's inline title stands instead. The stack's bar cannot find the lists through the tab
  bar controller, so each section's list hands its scroll view to the stack's root when it comes on screen
  (`SectionScrollLink`); without it the bar has no edge effect over the rows. The bar ends with "+" (`NewToolbar`): New
  space in Spaces (in Edit, Settings instead; none without a host, when the empty states offer Add host), New chat in Agents, and starts with Edit
  (Done's checkmark in it, the chips gone) or Agents' menu; in the Duo's sidebar the title starts it and those stand
  before "+". The iPad's
  sidebar keeps its New at the foot, since its bar has no room for another control; in Edit, Settings takes its
  filter's place.
- **Identity.** Node, tab, space and backend ids change with every helper connection. Everything kept on the phone
  (activity times, seen markers, split memory, the launch cache) is keyed by host plus topology `key`. A cached or
  previous-helper snapshot is listed but not live (`topologyIsLive`) until the connection's first own topology. A new
  helper reports its first snapshots before its agent discovery has run: for 2 s after `ready` a terminal it reports
  unbound keeps the binding the kept snapshot showed (`HostSession.bindingGrace`), then the helper's own snapshot
  stands.
- Tests use one scripted peer (`ScriptedHelper`) and `ScriptedHostSessionDriver`.

### Transport

The helper linked into the app (`helper/linked`) is the connection layer: `ssh.open`, its questions to the app, the
link, UDP and the terminals are `helper/ssh`'s (feature `swift`). It has no SSH engine of its own: it calls the Swift
engine (`Mobile/Transport/Sources/SSHEngine`, whose README is its spec) through a C table. The targets, the table and
its tests are in [Mobile/Transport](../Mobile/Transport/README.md). The Mac app keeps the system `ssh`.

- **Text over the table** is borrowed UTF-8 with an explicit length (users, passwords, answers, commands, key
  identifiers, passphrases); a null data pointer means absent. The host and terminal type are C strings and reject
  embedded NUL bytes before Swift is called.
- **Key inspection** (`ssh.key`) reads public keys and `openssh-key-v1` files with `helper/ssh`'s own code and checks
  framing only. What needs a key's arithmetic is asked of the system: a new key's public half comes from CryptoKit,
  and an imported file's passphrase and key pair are checked by the engine at import (`parse_key`).
  `src/client/vectors.test.rs` records the answers and the intended differences from the `ssh-key` crate.
- Each login hands the phone's own helper (linked into the app, never one on a host) its key as material, in `ssh.open`
  (`MobileHostSessionDriver.login`): an ED25519 seed, a Secure Enclave key's reference, or an imported file and its
  passphrase; the Swift engine in the app signs with it (CryptoKit, the Secure Enclave) and parses imported files
  (`parse_key`, `SSHEngine/Keys`). The helper delegates composite OpenSSH and standalone ML-DSA PKCS#8 imports to that
  parser and inspects the public blobs for key records and host trust. No key leaves the phone. RSA signs
  `rsa-sha2-512/256`, never `ssh-rsa`.
- One opened Secure Enclave key serves a run's logins and reconnects: the helper keeps it while the app holds the run's
  client (`AppHelper.open` to `retire`, `dispatch_helper_ssh_client`; helper/ssh `keys.rs` `Held`). That word does not
  come over the link, so an opening cancelled on its way in, heard after its run's end, keeps nothing.
- The host key is asked as `ssh.trust`, answered later, so the trust sheet can wait; the handshake deadline pauses
  meanwhile. Rekeys never ask: each must present the first exchange's key and algorithm, or the connection ends ("The
  host key changed during the connection", `HostKeyChanged`: final, like a mismatch, so the host waits for Connect,
  whose connection checks the key as usual). The connection ends exactly once.
- A plain SSH host is an ordinary `ssh.open` route: its shells are panes of its native backend, each a session channel
  with a PTY (`pty-req` with the TERM and grid, no pixel size, no terminal modes, no `env` requests, then `shell`). A
  resize is a `window-change`, the latest wins; closing a pane closes its channel; a refused `pty-req` fails that shell
  only.
- `SSHSession.peerAddress` gives the helper the address it reached, for the UDP route to a named host.
- Limits: host certificates refused, user certificates not wired; no x86_64 simulator or Intel Mac slice;
  `panic = "abort"`; release-built even in Debug.

### Connection

`MobileHostSessionDriver` opens the host with the linked helper's `ssh.open` (host key through `KnownHostStore`):
it logs in, uploads the helper for the host's `uname` to `~/.dispatch/bin/versions/<sha256>/` (or the runtime folder,
[Helper contract](#helper-contract)) and starts it; the app reads the host's multiplexers (`Mux.backends`), then is
ready. There is no ping: on ssh's channel the two helpers exchange heartbeats (`ssh.received`) once a second, and the
host's latency is the round trip its helper reports (`ssh.rtt`). A host with its Helper switch off stops after the
login, and a helper that cannot be installed, started or used leaves the connection up without it: both are
[plain SSH](#plain-ssh).

- **Traffic.** The phone's own timers wait for one clock (`HostTraffic`): 15 s ticks of the wall clock, the stats
  chart's bars. The stats' samples (`HostStatistics`, 30 s ticks under Low Power Mode) and the branch poll
  (`SpaceGitFacts`) end their waits on them, so what the phone does on a timer happens together. The stats the helper
  pushes come at its own rate (Host stats, below); the link's heartbeats and the SSH keepalive (15 s × 3) are the
  transport's own.
- **Frugal mode** (`Frugal`, `Mobile/App`). One phone-wide switch, on in Low Power Mode or while the network path is
  constrained (Low Data Mode, `NWPath.isConstrained`). Cellular or a Personal Hotspot alone (`isExpensive`) does not
  turn it on. The phone's helper hears it (`local.power`, `HostSessions.frugalToHelper`): every background period of
  that helper and its hosts runs at half the rate, interactive commands stay immediate. The phone's own reads follow:
  stats every 30 s, viewed or not, and the uncommitted changes' and branches' polls every other tick
  (`HostTraffic.cadence`). Other senders read `Frugal.active` and `Frugal.changed` (posted on the main queue). What is
  pre-warmed, kept or drawn does not change with it.
- **Lost link or helper**: `reconnecting` at once (keepalive 15 s × 3), backoff 1 s up to 60 s, raced by `retryNow()`
  (network change, foregrounding, pull to refresh; on a connected link it asks the route `ssh.host` within 3 s and
  closes a dead one). Refusals (host key, login, missing key) are final; after a host-key mismatch nothing retries
  until the user acts. A failed attempt 5 minutes or more after the loss ends the retries too
  (`HostConnection.giveUpAfter`): the host is offline with Connect, and a network change, foregrounding or pull to
  refresh starts a new run. Each connection decides again between the helper and plain SSH.
- **Foreground connects every host, background disconnects**: hosts still on their way at once, connected ones after
  25 s of background time (`HostSessions.lingerLength`, `beginBackgroundTask`; sooner when iOS takes the time back), so
  a switch to another app and back keeps the connections; returning, each checks that it still answers.
- **Disconnect** (`HostSession.park`; while connecting or reconnecting it stops the retries) leaves the host alone
  until a Connect or Reconnect the user asks for (`connectByUser`). Nothing else lifts it: not network changes, pull to
  refresh, background refresh, a watch request other than its Connect, or a relaunch (`HostRecord.parked` in
  `hosts.json`).
- **Direct key logins** (`KeyLogins`). The app remembers per address, port and user which key logged in there last, by
  fingerprint, and offers that key first as a direct attempt: one round trip instead of three. A refused direct attempt
  forgets the mark, so the next connection asks first; one whose signer declined, or that was cancelled, changes
  nothing. A key is not sent direct to an endpoint again in that run once a direct attempt there went unanswered (the
  connection ended, or no answer within 10 s; the connection ends as a loss), or was refused while the same key, asked
  first, then logged in. That bar is never saved: a connection lost during one login must not cost every later launch
  its direct login. A refused direct attempt still costs a signature: a Secure Enclave key's Face ID prompt, and one
  failed attempt against the server's `MaxAuthTries`. Password, keyboard-interactive and a key that only partially logs
  in never go direct. What is saved, and when it is forgotten: [security](security.md#dispatch-for-iphone).
- **Its tmux.** Connecting never starts a server. The phone follows the host's running tmux; a server started later and
  a failed follow are looked for again 2 s after the last change, then half as often each time down to every 30 s
  (`MuxLookups`), and at once when the helper's catalog changes: a look is a round trip, and one every 2 s kept an idle
  host's link, and the phone's radio, awake.

## Helper contract

The linked helper starts the host's one over an exec channel with no PTY and no `env` requests
(`helper/bin/src/bootstrap.rs`, shared with the Mac); the scripts and what they touch on the host are in
[security](security.md#dispatch-for-iphone). What matters to a change here:

- **From the cache.** Each connection first sends one `/bin/sh` script that knows every bundled helper's size and
  SHA-256, picks the one for the host's `uname`, checks the cached copy and `exec`s it, so a reconnect needs no probe.
  Nothing in the cache, a failed check or an unknown platform starts nothing; then the probe, the upload and the start
  run as separate steps and say what is wrong.
- **Install root.** Helpers live in `~/.dispatch/bin/versions/<sha256>/`. When the home folder cannot run programs
  (`test -x` refuses a copy that verifies: a `noexec` mount or a policy), the helper goes to
  `$XDG_RUNTIME_DIR/dispatch/bin/versions/<sha256>/` only if the grant installs no agent hooks, that is with the host's
  Chat off, because hooks run the helper from the home folder. With Chat on the host opens as plain SSH and the reason
  says to turn hooks off.
- **A helper that ends before it greets** is started once more while the 60 s setup deadline lasts, except after exit
  126 or 127 or a setup step's own reason. After that the host opens as plain SSH with the reason. A lost connection
  reconnects instead, and a host key that changed is final.

**The grant** is the Mac's full profile with hooks (`HelperGrant`), sent with
`permission.set` once the helper has said which machine and account it is. Two per-host switches narrow it: Chat off
drops `hooks.configure` and `agent.*`, Files & git off drops `git.read`, `file.read`,
`file.text` and `file.write`. A saved host
without a Files choice decodes as off. Turning either off or back on sends the complete grant to the live helper. A
feature the login did not authorize, a failed call or an answer with another set reconnects instead
(`HostSessions.grantChanged`). **UDP transport** (`HostRecord.udp`, off by default) adds `udp`, the carrier only;
changing it reconnects.

The client must:

- **Liveness.** The phone sends no ping: the link's heartbeats keep it (Connection, above). A drop can reach the host
  late, so a reconnect may briefly meet the old helper. During a flood of terminal output the helper still reads
  keystrokes and cancels, even though their replies wait behind the output.
- **Host screens.** Chat's sends and typed answers are verified against the terminal's screen, which the helper reads
  only while a client attaches the terminal. So a conversation keeps its terminal attached (`TerminalPresence`) even
  when only Chat shows, and Reset terminal waits for a send in flight: its reattach would end the attach the send is
  verified through. Any refused command ends an attach, so a terminal in use attaches again, 0.5 s to 30 s later
  (`TerminalPresence.retries`); until then messages queue, and from the second failure in a row the thread says why.
- **Held output.** A terminal only a conversation holds (the Chat segment, the tab list) attaches hidden: its
  `pty.open` names no grid, `mux.show(false)` follows it, and it sends no `mux.resize` (`TerminalPresence.hidden`,
  `MobilePaneFeed.attach(_:hidden:)`). The helper paces a pane nobody shows, and a tmux window another client shares
  keeps its size. A view that shows it sends `show(true)` and its own size, or the attach does when the view came first:
  what the helper hears last decides the pace, down to a screen every 5 minutes. Input, chat sends and exits go on
  throughout.
- **Steady sizes, bound first topology, no busy.** The phone's `mux.open` names `sizes.steady`, `topology.bound` and
  `busy.omitted` (`Mux.swift`); the Mac's names none. Without the first, attaching one tmux terminal at the phone's size resizes
  every other window of the session. With the second, a tmux server's first topology waits at most 1 s for the helper's
  agent discovery, so a reconnect's tabs come back as the agents they are. `HostSession.bindingGrace`
  covers what is not bound yet. With the third, a tree leaves out each pane's `busy`, which the phone never
  shows (closing asks the helper): it changes with every tool an agent runs, and each change sent the whole tree, 14 of
  16 pushes for one working agent on a tab not shown. An older helper ignores the name and sends it.
- **Agent activity.** The helper pushes the host's chat list over the route's shared `.list` subscription
  (`ChatLink.watchList`), and the phone applies it as it comes (`ChatConversations.receive`). Nothing polls; the
  backstops are in Agents.
- **Pacing.** `HostSession.notificationPace` sends `chat.pace {ms}`: the helper then holds what nothing waits for (chat
  list rows whose busy and attention did not change, the records of chats marked background) until something else goes
  either way or the interval ends (`helper/bin/src/pacing.rs`). No policy sets it, so everything goes at once. A chat
  session marks its subscription background whenever no thread shows it (`MobileChatSession.markBackground`).
- **Reattach by key**, not id: after a reconnect, open the multiplexer again, find terminals by topology key, then open
  their chats and terminals again.
- **Follow binding changes.** A Codex conversation gets its thread id with the first prompt: open the chat again on a
  new binding.
- **Re-enable integrations per connection.** What `chat.setup` turned on is in helper memory: every connection with
  Chat on installs Claude Code's, Codex's and Antigravity's hooks and Pi's extension (Grok needs neither; inert outside the terminals
  Dispatch can show: [security](security.md#agent-chat)); New chat installs a missing one before it starts. A per-host
  refusal given on the Mac stays on the Mac; the phone's consent is its Chat switch.
- **Surface native trust steps.** Codex shows "Hooks need review" after the helper installs hooks; until the user picks
  "Trust all" in its terminal, approvals stay in Codex's TUI. While one waits there (the helper's `chat.state`
  `dialog` "approval") the thread and the watch say so and how to bring the next ones to the phone; otherwise nothing.
- **Keep the outbox.** A Claude Code, Pi, Antigravity or Grok queue of a named conversation lives in the host's queue store
  and survives the helper; after reconnecting the device matches its items by id, and an item the host no longer holds
  was sent or removed there. Only a queue of a conversation the agent has not named yet dies with its helper; the device
  re-adds those, and anything possibly in flight at the drop is paused for the user, never sent twice.
- **Expect input refusals** right after an agent starts (`input`: nothing was typed); send once more shortly after. One
  refused again for a reason that passes waits in the device queue ([architecture](architecture.md), Delivery).
- **History is the helper's.** The helper parses every terminal and sends its screen as whole states (`pty`); the phone
  draws them and asks for a scroll step (`TerminalFeed.scroll`), whatever the multiplexer.

**Replays.** Phone-only helper behaviour stays behind an opt-in the Mac never sends (as `mux.open`'s features), so
the Mac's recorded sessions replay unchanged.

## Behaviour

The policies below are the ones a change must keep; the screens themselves are described where they are built
(each view's header comment names its mockup).

- **Hosts and trust.** Trust on first use per host and port; a changed key is a hard stop with only Remove and retry. An
  unreadable `known_hosts.json` fails closed, never read as empty. New keys are ED25519 or Secure Enclave P-256.
  Software keys (ED25519, imported), passwords and passphrases are `AfterFirstUnlockThisDeviceOnly` and the app's files
  class C, so connecting, reconnecting, background refresh and watch requests log in without a prompt, also while the
  phone is locked. Secure Enclave keys require biometrics at signature time. Older protected software keys retain Face
  ID for each key read. Temporary copies left by older builds restore missing keys behind Face ID. A key record an older
  build saved without the details the helper reads from the key shows its kind's label (`KeyRecord.typeLabel`) until it
  is read, record by record, so Edit host and the key screens never wait on it. A host saved without a name takes its
  address's first label, and `user@` before it when another user's host there has that name. A new host takes
  the colour the fewest hosts show and keeps it until Edit host's Color picks another or No color (gray).
  Colours are drawn per machine (`HostColorStore`). Two hosts reaching one machine and account
  show its spaces and agents once, under the first in the list (`sameMachine`), as the Mac keys a host by machine and uid.
- **Key storage.** A key's Keychain accounts are named by `KeyRecord.secrets`, not its id: importing its file again
  stores the new pair under a new id, then switches the record. Removals go through `KeyStore.discard`, which keeps what
  the Keychain refuses in `removals`. A screen that shows or takes secrets is marked `privacyCovered()`
  (`PrivacyCover`). Attach a form's sheets outside its `ScrollViewReader`: inside, they lose their state when the app
  comes back from the background.
- **Windows.** Layout follows the window's size, never the size class or the screen (`MobileSplit`). A window at
  least 600 points both ways (the unfolded iPhone Duo), or an iPad window from 655.5 points wide, shows a sidebar beside
  the open tab; narrower windows are the phone's stack. Both columns show the one `SpacesNavigator.path`, so folding
  and unfolding keep the screens. The iPad's sidebar has no tab bar: its title switches between Spaces and Agents
  (`PadSectionSwitch`). Its button, or a drag of its edge past halfway, folds it to a rail 84 points wide (`PadRail`,
  `PadSidebarForm`): a disc per space of the online hosts with its name, whatever the tree filters, then "+", Agents
  (which unfolds it) and the hosts' stats; held, a disc shows the space's tabs and menu. The button, held, and ⌃⌘S hide
  the sidebar; it comes back in the form it left. Without a tab the sidebar is always whole. Its detail column has a strip of the space's tabs and one mode button (`PadStrip`,
  `PadModeButton`, `PadMode`) and can split (iPad, Panes). The strip always keeps the selected tab and moves what does
  not fit to an overflow menu. An iPad remembers the shown tab, mode, sidebar state and panes across launches
  (`restoreSplit`, before the first body), keyed by topology key. The vertical bar of iOS 27.1 is off on windows wide
  enough for the split (`MobileVerticalBar`).
- **Landscape.** A phone's window wider than tall that does not split (`MobileLandscape`, by the window's size, which
  the keyboard does not change) gives a tab the whole window: no navigation bar, no header, no composer row, no key
  capsule at rest. The chrome is one rail (`TabRail`) on the Dynamic Island's side: Back, the menu, the four modes and
  the mode's action at its foot (Terminal's keyboard, Chat's Reply). A mode without an action keeps the foot's place
  empty, so the modes never move. A file's preview and the host sheet use the same rail. The segment and Files mode
  chosen on its side are the ones upright shows. Upright, a tab and a preview ask for the navigation bar explicitly
  (`.visible`, not `.automatic`): after a turn back from the side, `.automatic` sometimes left the bar hidden.
- **Spaces.** tmux sessions are spaces and their windows are tabs. The helper's native multiplexer never counts: its sessions die with the connection. A split
  tmux window shows one pane: the app never creates or shows server splits.
  - *Closing* follows the Mac's policy ([integrations](integrations.md#tmux)): a tab whose every pane runs an
    agent with its turn over ends at once; otherwise the helper checks it (`mux.dismiss` with `check`), verified idle
    work closes, and busy work, or a check that cannot answer, asks first. The tab leaves the lists while the check
    runs and comes back for the question or a failure. A space never ends by itself: it offers Detach and Terminate….
  - *Detach* hides a tab on this connection only; it is back after a reconnect. So the swipe offers Close alone and
    Detach is in the row's menu, not in the header of the tab that would leave.
  - *Renames* show at once everywhere until a snapshot after the answer names the tab, the server's name winning; a
    refusal or a lost connection puts the server's back (`MobileWorkspace.renaming`). A tab's or space's menu
    (held, or its header's) renames in a dialog (`TabsActions.rename`); Edit, from Spaces' title or a space's sort menu,
    renames in the rows.
  - *New tab* sends no folder, so the multiplexer opens it in its focused pane's directory. *New chat* at the foot of a
    space opens a menu of the host's agents and starts none by itself; *New tab* beside it opens a shell on a tap; its
    held menu lists the agents only where no New chat stands beside it (the iPad strip's "+", the switcher).
  - *New space* always makes a space of its own. Its tab counts only once it shows in a space that was not there
    before: a tmux window placed into a new space is waited for, one left in an existing space is closed again. So a
    space with the same folder or name is never reused.
  - *Order.* A space's tabs list by time: working agents first, by when their turn began, longest first, so a write
    never moves one; then the rest by activity (Times), tabs without a time last. Manual (`MobileTabs.tabSort`) and the
    iPad strip use server order. Reorders go to the server (`mux.move`), and the rows keep the new order until the
    answer or a snapshot naming the moved tab. The order of the spaces is this device's.
  - *Move to* sends `mux.move` with the target space as parent and no `before` (after its last tab); tmux refuses a move
    across sessions, which shows as other failures do.
  - *Edit* asks before it ends a space through a button of its own: a list's delete takes the row away before the
    question is answered. Edit is one `ForEach` (`SpacesEditRow`), since a list moves rows only within one.
  - Branches show beside space names only with Settings › Appearance › Show git branches (`spaces.gitBranches`, off); off,
    the rows read no branch.
  - Paths shorten to `~` by the home and login-home paths `ssh.host` reports, never by guessing `/Users/<name>`.
- **A tab's header.** A capsule with the host's disc, the title and `host · folder` opens the tab's one menu
  (`TabMenuItems`), which the landscape rail and the iPad open too. The folder is its last component, never its path,
  and goes unsaid when it is the title beside it (`TabScreenHeader.distinct`); the same `host · folder` names a tab
  row's place, the iPad's header and a space on the watch (`SpacesText.folder`). VoiceOver reads titles and paths in
  full. The mode button is a menu, not a button-style Toggle: a Toggle draws as a prominent pink disc and takes no menu
  (`TabModeButton`). The header must fit beside the bar's items (`TabsScreenHeader.leadingWidth`), or the system moves
  them into an overflow menu.
- **Times.** A chat tab's time is its agent's newest record. A terminal's, and a chat's whose agent has written nothing
  yet, is the last change the phone saw between two live snapshots of one connection: a new title, folder, agent or
  window name; kept per host and topology key (`TabActivityStore`). Changes found across a gap (cache against live, a
  reconnect) happened at an unknown time and move nothing. The server's output times (`MuxPane.activity`, tmux's
  `#{window_activity}`) are not used: any resize redraws a window, and one client sizing a window resizes its siblings,
  so every tab beside the one just opened would read "now".
- **Files and Commits** read through `MobileFilesSource`, `CommitsQueries` and `WorkingTreeReader`, only with a connected
  helper and the host's Files & git switch on. Only the editor and New File write. Off revokes general reads, saves and Git;
  Chat still has its own stored attachments. The commands, bounds and cadences are in
  [security](security.md#dispatch-for-iphone).
  - A folder's repository and branch are `SpaceGitFacts`, once per folder and connection, the branch on the shared
    ticks (Traffic) only while something shows it.
  - **Commits** is the Mac's one column ([mac_ui](mac_ui.md#files-and-commits)) with the same rules from `DispatchCore`
    (`GitHistory`, `GitFolder`, `GitCommitSize`) and the same graph (`GitRail`): dots as large as their commits, main and
    each tag over their commits, other branches in lanes of their own colour. A tapped commit unfolds where it stands
    (`CommitsLog.pick`), once its files are read or after a quarter second. Its hash is a menu of copies (so is a long
    press on a row), its author and age open who and when.
  - A file's code shows beside the log where the tab is at least 800 points wide, and on a phone on its side; the log is as
    wide as the tab until then. Else it is a sheet over the log: a drag closes it, a swipe goes to the commit's next file.
    One route says which file is open (`MobileTabs.paneRoutes`) and the tab's width where it shows (`CommitsHost`,
    `CommitFileSheet`), so turning the device or hiding the sidebar moves it, with Diff or Source and how far it was read kept (`CommitReading`).
  - From 460 points the log's rows have initials, from 900 names and the files columns; a large commit
    shows its largest files first, as on the Mac. A list with room (460 by
    600 points) opens on its first commit, once; a phone opens on the history.
  - The sizes are read for the rows in sight, together (`CommitsLog.appeared`), and main's own commits only where it went
    on past the log.
  - "Not committed", the first row, unfolds to the working tree's changes. Their status is one list per host and repository
    root (`WorkingTreePlace`), read when it unfolds, on the shared ticks while it shows, on foregrounding, on pull to
    refresh and when an agent's turn on that host ends; a failed read keeps the last list. Source is the working tree's
    file only where `GitSourcePolicy` lets it stand for the change.
  - *Open in Terminal* (`FilesTerminalTyping`) types a `cd` into the pane's shell, so it must know what it types into.
    It works only on tmux, only while the
    pane's program is a shell with no full-screen program up, and never for a folder name with control characters. It
    waits up to 5 s for the server's screen, reads the alternate screen and bracketed paste from it, awaits the
    helper's answer to the input (10 s in all) and shows Terminal only once it was taken. Leaving the preview first
    types nothing. A refused send and one with an unknown outcome are said apart, and neither is retried. A program
    that takes the pane after the helper answered still gets the `cd`; only the helper could close that window.
  - *Editing.* The pencil beside Find (⌘E) puts the editor in the text's place: `FileEdit`, as the Mac's
    ([architecture](architecture.md#files-and-commits)), in a `FileEditTextView` (TextKit 1). Lines always wrap there. ✕
    closes and asks about unsaved edits, ✓ (⌘S) saves; both are the rail's on a phone's side. A key row stands over the
    software keyboard; Find is the system's. Swiping back is off meanwhile (`tabsPushedScreen(swipeBack:)`).
    A file is coloured as on the Mac, Markdown and diffs included (`CodeSyntax.fileTokens`); chat's code blocks leave
    those two plain, having renderers of their own.
    `FileEditRecovery` keeps unsaved edits as the app goes to the background or the screen goes without asking (another
    tab on an iPad); the preview then offers Restore or Discard. The edited file's version is asked every 5 s while it
    shows, and as the app comes back.
  - *New File* is in the listing's "…" menu; the preview opens it in the editor (`FilesPreferences.created`).
  - *Share and Save to Photos* take only the whole revision the preview read, with the helper's metadata: a file past
    the limit (4 GB, in 8 MB reads), a short read or a file changed since fails instead of sharing part of it. The copy
    on the phone is removed after. A video by name (`.mp4`, `.mov`, `.m4v`) reads nothing until Play.
  - A path that turns out to be a folder shows its listing. Folder rows' item counts wait while the host is offline
    and are asked again when it reconnects, four at a time.
- **Markdown files** render through the shared `FileMarkdownDocument` in `FileMarkdownReader`, in chat's font; Outline
  opens the folded sections around its target, and folds belong to the screen. Show source keeps the file's text, with
  Find, Wrap lines and Line numbers.
- **Agents** (`Mobile/Agents`). One row per agent-bound terminal on every host with Chat on; a machine reached through
  two host entries is listed once, under the connected one (`sameMachine`, also while the other entry reconnects).
  - *Sections*: Needs you, Working, Recent (by newest record, else when the row first appeared), Offline (last-known
    rows). Working keeps the order in which the turns began (`ChatConversation.workingStarted`), so a write never moves
    a row. The list can group by host or by host and space instead (`agents.grouping`), and show only what needs you or
    is unread; both are in the bar's one menu (`AgentsGroupMenu`), pink while either is on. An iPad's sidebar has the
    filter as chips over the list instead. Spaces has a filter only there (`PadFilterMenu`): the phone's stack shows
    every space, whatever an iPad's sidebar was left at.
  - *A working row's line* is what the agent last said in the turn (`TabsStatus.note`); its reasoning instead, in
    italics, when that is newer (an open thread's only); else the step. With no thread open, the list's preview counts
    as said in the turn only when its `reply_ms` is newer than the row's newest record when the list first saw it busy,
    a mark in the host's clock. Quotes mean the user's prompt, never the agent's words. Reasoning is never news and
    never a finished row's line. The turn's time shows only when its beginning is known.
  - *Motion.* The working mark moves, but stands still under Reduce Motion and is a plain dot in Low Power Mode: a
    moving glyph a row is most of what the list costs while agents work.
  - *Not live.* A row whose data is the cache's, or the previous connection's until the first list over the new one
    answers, or whose read the helper could not complete, dims whole. A closing row leaves at once with its tab
    (`MobileWorkspace.closes`) and comes back with it. The empty state says why it is empty.
  - *Freshness.* Rows not open as a thread come from the chat list the helper pushes (its first on each connection,
    then every change: `HostSessionEvent.chatList`), from pull to refresh, and from one read of every connected host as
    the app becomes active. Nothing reads on a clock. A subscription that ends while its connection stays up opens
    again after a pause (1 s doubling to 30 s), so the rows never freeze on its last list. A request made while one is
    on its way runs after it; a failed one keeps the rows, stale.
  - *Unread.* `activity` "waiting" (Claude at a prompt in its terminal) is needs you; `state_error` and
    `history_error` keep the row's previous state and message. Unread compares `reply_ms` (the newest message or turn
    end), not `time_ms`, with the seen marker, which a shown thread moves through its newest record counting its turn's
    end (`MobileTranscript.lastActivity`), so a thread read through its end is not unread again once released.
  - *Kept threads.* The three threads shown last keep their subscription, besides the one on screen; older ones are
    released unless sending, queueing, holding a side conversation or an open approval. A thread whose agent exits
    stays readable. A session's lifecycle, warm to released, is in `ChatConversations`' type comment.
  - *Kept transcripts.* A released thread's transcript stays in memory for its next open (`ChatTranscriptStore`, 8 MiB,
    dropped on a memory warning). With Settings › Privacy & data › Keep history on this iPhone (on) it is also saved
    (`ChatHistoryArchive`): only what the thread showed, never fetched for the save, never the agent's state, requests
    or queue. A chat with nothing in memory whose host is not reached opens on that copy, marked "Saved copy", until
    the host's history reconciles it. Sizes, protection and removal: [security](security.md#dispatch-for-iphone).
  - *Warm sessions.* While the list shows in the foreground, its first six rows on connected hosts are opened ahead of
    a tap, one `chat.open` at a time, none while a thread the user opened is still opening, and never a row with
    messages in the device's queue. A warm session is no thread shown: it attaches no terminal until its thread's first
    frame is committed, its row stays the chat list's, it marks nothing seen, silences no banner, and the watch does
    not see it. The host does the same work for it as for any open chat, including the prompt watch
    ([security](security.md#dispatch-for-iphone), Chat reads on the phone). It goes 10 s after its row or the list left
    the screen, at once in the background or when its connection, node or binding changes. One whose `chat.open` failed
    or went unanswered for 10 s is not warmed again on that connection.
- **Chat.** `chat.open` only for a bound terminal; the conversation is accepted once `chat.history` names the same
  process. Losing link or binding pauses input and keeps transcript and drafts. Composers are
  `ChatEditorTextView`-based, as on the Mac.
  - *Seen.* A conversation's first sight is its baseline, unless its newest message is later than the host's last answer
    before this launch or the conversation had said nothing yet. A thread marks seen only while the app is in the
    foreground. Markers stay per device, are written at most once a second and when the app leaves the foreground, and
    go with their host. Needs you is an open approval or question or the agent's own attention.
  - *Commands* (`/…`, `!…`) go at once when the agent is idle, otherwise queue: `/…` in the helper's queue, `!…` on the
    device until it reaches the head of an idle queue.
  - *Queue.* Queued messages belong to the agent process they were typed for. Stop pauses the device's own until Resume;
    Send now refuses paused or uncertain ones. Remove and Send now take the row out at once, back if the helper refuses.
    Editing one sets the draft aside, on disk (`ChatDraftCollection.setAside`), saves the text in the message's place by
    revision and brings the draft back; a message that went out meanwhile keeps the edit as the draft; leaving the
    conversation cancels the edit. Queued messages draw as faded bubbles at the thread's end (`ChatQueuedBubbles`),
    where a long press has their actions.
  - *Side conversations* (`/btw`, `/side`) are forks the helper lists. A lost link ends one on the phone, and the next
    verified connection of that conversation closes the orphaned fork (`closeOrphanedSides`). The list is in memory: a
    fork left when the app quits or the session goes is not closed by the phone.
  - *Background shells* (Claude Code's `State.shells`) show as a badge on the working row, beside the subagents', while
    any runs; a tap lists them. With no turn beside them the row says "working" and a message goes at once.
  - *Send.* The tap sends as the draft goes now; the long press only presents what the tap can do
    (`CodeComposer.sendOptions`): Send; Send now and Queue while the agent can take the draft into its turn; Queue alone
    while it cannot, since "Send" would promise what the tap does not do. Settings › Chat › While the agent works can
    make the tap Send now.
  - *Quick messages* (`ChatQuickMessageRow`; the Mac's stand in its footer, `ChatQuickMessages`) stand over the composer once the agent
    has answered and is done, while the composer is empty (`MobileChatSession.offersQuickMessages`): "Work on this",
    "Swarm it" and "TL;DR" until Settings › Chat › Quick messages changes them or turns the row off. A tap sends one as if
    typed, with a reply's quote; a hold offers Edit First. They are this device's own.
  - *Keyboard.* As on the Mac: Return sends in compact mode, Option-Return and Shift-Return insert a newline,
    Command-Return and Control-Return send in either mode, Command-Option-Return takes the alternate way. A multi-line
    paste or ⌘E turns editor mode on; a typed newline does not. The first Esc arms the stop for a second, the second
    stops the agent.
  - *Stop* is on the working row, beside the chevron, and stops only once held 3 s where it is
    (`ChatStopHold`; VoiceOver has Stop Now). The row then reads "stopping"; a refused stop, or an agent still working
    15 s later, gives it back.
  - *Working row.* It says what the Mac's activity says ([architecture](architecture.md), Agent activity) over the
    step the agent is on. Unfolded, that second line counts the steps since the turn's last message, and the log
    keeps its height as steps come (`ChatStepWindow`): a window four steps tall that scrolls to the earlier ones,
    the next of which peeks in at the edge, every step one line named by what the agent said it is for. The plan's
    weekly limit stands before Stop, and a tap lists every window with its reset. Once the agent counts tokens, a
    line has them (Pi's price too), with the 5-hour limit and the next reset at its end. The limits are read through
    `chat.limits` ([integrations](integrations.md#chat), Agent limits) as the row unfolds, only after Show Limits
    was accepted there for that agent, and at most every 10 minutes per host and agent.
  - *A checklist in the row.* While the agent works through a list it sets whole (Antigravity's steps, Claude Code's
    `TodoWrite`; `MobileTranscript.workingChecklist`, the Mac's rule), the row's hairline is its progress, a segment
    per step, and the line the step the agent is on over "2 of 5 done" and the clock. Unfolded, the line says the
    activity again and the whole list comes before the log. The line says what the agent waits for, as without a
    list.
  - *Busy and records arrive apart.* For 3 s after the agent stops the row stays until the turn's end comes, and after
    the turn ends a busy state that ran through it keeps the row away. Busy work that starts after the end (another
    device's prompt) shows the row at once, a running background shell keeps it throughout, and a turn left open by an
    idle agent shows neither.
  - An opened step (`ChatStepOutput`) follows the Mac's: the command wrapped over its output in one block
    (`ChatStepCommandBlock`), a failed command's output from its last 24 lines, the folder only when it is not the
    conversation's, and Tool details only where the raw call says more.
  - *Thinking* is a step, for every agent: the working row's log lists it while the turn runs, message details afterwards.
    The thread keeps the thoughts under each message as a stack of cards (`ChatThoughtBubble`): the newest in front on up
    to three lines, the edges of at most two before it behind, during the turn and after it. A tap opens the stack: older
    thoughts recede above the front one and a vertical drag travels through them, a selection tap at each. At either end
    the same drag scrolls the thread (`ChatThoughtPan`), and only the front card's text changes the height. A front card
    past ten lines opens whole on a tap. A new thought comes to the front unless the reader is further back. Open stacks
    are kept per session (`openedThoughts`). Thoughts never count into the jump button, and search leaves them out. A side
    conversation shows the same stacks, but no tools.
  - *Reply* puts the message's first sentence before the draft as one `> ` quote line (`ChatReplyQuote`, at most 140
    characters: the agent has the message already). A user's message that starts with a quote shows it as a card, so a
    reply read back from the transcript does too. A command goes without it.
  - *Tables* (`ChatTables.swift`) align each column as its divider row says or, with no colons, a column of numbers on
    the right (`ChatMarkdownBlock.columnAlignments`). The full-screen viewer pages with a SwiftUI paging scroll view,
    not a page-style `TabView`, whose collection view adds the safe area to its own inset and shifts the page on a
    phone's side.
  - *Loading.* An agent this phone starts shows "Starting Claude…" until the conversation is verified, at most 15 s.
    Opening says its stage (`ChatLoadingLine`); the helper reports nothing finer.
  - *Reopening.* A conversation read before opens on its kept rows and reading place in the first frame, while
    `chat.open` reconciles. The same conversation's newest page continues them: matching rows keep their ids, rows paged
    in stay, the kept cursor is never sent. Another conversation's page, or one sharing no row with them, replaces them.
    Records that come live while the helper reads that page (`history_pending`) wait for it, so nothing is lost. Until
    the helper answers, nothing of the kept rows is live: no working row, no approval, no paging, input to the device's
    queue.
  - *Opening at the tap.* A tab pushed on Chat opens its session in the tap's turn (`SpacesNavigator.routed`,
    `ChatConversations.opening`), so `chat.open` leaves at the tap. What the helper answers before the thread's first
    frame is committed applies just after it (`MobileChatSession.holdUpdates`, ended by `firstFrameShown`, at most 1 s).
    The session is not trimmed before it shows; a push that never shows it within 5 s lets it go as any other.
  - *Following.* The thread follows its end until something other than the app scrolls it toward older rows
    (`ChatFollow`): a drag, VoiceOver's scroll, the status bar's tap or Page Up. Rows, the keyboard and the composer
    changing height never do. A drag that only took the keyboard down keeps following; a send or Jump to latest returns
    to the end. The scroll view answers a change of its insets, height or rows in several steps, so a move of the offset
    within three frames of one is the layout's too (`ChatFollow.Layout`). A thread opening at its end keeps following through its first 0.6 s whatever its layout does
    (`settlingTime`): without it, layout moves read as the user's and the thread opened short of its end. A thread that
    comes to rest away from the end it follows goes there (`ChatFollow.rested`).
  - *Reading place.* Left scrolled up, the thread opens again at the row that was at the visible top and how far past
    its top (`MobileChatSession.readingPosition`, in memory), puts it back through the first layouts until the user
    scrolls, and does not follow. Left at its end, or with that row gone, it opens at its end.
  - *Drawing the last rows.* The stack is not lazy, so rows keep their real heights for following the end; opening
    therefore draws only the last rows, about two screens by an estimate from their text (`ChatThreadView.tailStart`).
    Older rows draw in steps as the user's scroll nears the top, moving the offset by their height so the rows being
    read stay put; past the first of them the helper's earlier page is asked for, never on opening. Parsed text is
    cached per text and font; a reply still streaming is kept apart, so a stream never empties the cache.
  - *Loops* (the working glyph, the glint, the reconnect dots) run in Core Animation (`CompositorView`,
    `ChatMotion.swift`): SwiftUI draws their artwork once and the compositor moves it. As `TimelineView(.animation)`
    loops they cost about 12 % of a core in the app and as much in the render server. Nothing runs in the background,
    scrolled out of sight or under a sheet (`coversLoops`). They normally ask for 30 frames a second (`MotionRate.loops`).
    At 60 a working chat or a list of working agents cost about 1.7 times the CPU, in the app and the render server.
    In Low Power Mode the glint and label shimmer stand still. After ten seconds without a presented transcript
    change, the working row's diamond and orbit ask for 15 frames a second, keeping their speed. New output restores
    30 immediately. The reconnect dots keep their usual pace. The background is followed from its notifications:
    `applicationState` still reads background when `willEnterForeground` arrives. Tests draw a chosen instant
    (`animationDateOverride`).
  - *Counters.* Every counter that changes each second starts its `TimelineView` at one anchor, `Ticks.anchor` (shared
    with the watch), so they all change on the same tick.
  - The thread asks for the soft scroll edge at both ends: left to the system, an iPhone drew the header's edge as a
    hard band where the simulator drew the soft one.
  - *Voice* is in [dictation](dictation.md). Conversation mode never grants a permission by voice, and it and Read Aloud
    keep the phone from auto-locking (`ScreenAwake`): the lock would send the app to the background, where it may
    neither listen nor speak.
  - *Search* (`ChatThreadSearch`) has a Mine scope: only the user's own messages stay, with approvals, questions and the
    working row. Dragging the thread down onto the composer takes a software keyboard down.
- **A sent message** shows at once as a bubble until the agent's record of it takes its place, live or in a page: a long
  conversation's recent page comes again as a prompt starts a turn, and may be the first to hold it
  (`MobileChatSession.receive(page:)`). An earlier message of the same words never does.
- **Thread updates.** The helper's records apply to the session's transcript as they land (`MobileChatSession.latest`,
  which its own logic reads) and reach what the thread and the lists draw (`transcript`) at once for a turn's start or
  end, the user's own message, an approval or question (with everything held before it), a history or earlier page, a
  step's full output, a pause, and the thread appearing or following its end again. A record that
  only streams on waits for the next presentation (`presentSoon`), at most 0.25 s (`recordsHold`); the typed reveal
  runs about 0.3 s behind, so it never stops for one. So a reply streamed in many small records rebuilds the thread a few times a second, not once
  per record. The hold is off while testing (`recordsHoldEnabled`); its own tests turn it on per session
  (`holdsRecords`). Rows are built once per presented revision and an ended turn's summary once per change to that turn.
  A `chat.state` assigns only what changed: a subagent's token count comes about once a second and must reach only the
  views that show it, and the lists' step and notes are read again only when what they read changes.
- **Attachments** are offered while the host is connected and the conversation is verified (`attachmentsAvailable`).
  Images lose their metadata before upload, as on the Mac ([security](security.md#agent-chat)). Uploads are session
  state, and stored thumbnails live in drafts only. A draft with attachments can go without text. A queued message
  counts as delivered after a reconnect only with as many attachments.
- **Typed reveal.** Streaming text types out by the Mac's clock ([architecture](architecture.md), Typed reveal), at 60
  frames a second, 30 in Low Power Mode (`MotionRate.typing`). A text block is a UIKit view (`ChatTypingParagraph`):
  SwiftUI draws it into an image per arrival and layout width. A second sizing pass that offers back the same
  pixel-rounded image width reuses the first drawing and its glyph positions for unchanged text and style. A narrower
  proposal gets its own layout. Each frame only moves a Core Animation mask and the caret, with
  no SwiftUI update. SwiftUI lays the view out again only when text arrives or the reveal reaches a new line. The image
  is the text SwiftUI would draw there, so nothing changes on screen when the block becomes SwiftUI text. Code, tables
  and right-to-left text are cut by SwiftUI each frame. The blocks before the typing one read only the reveal's stage
  (`ChatTypingStage`), so a frame never lays out the rest of the reply. A row scrolled out of sight stops typing: the
  stack is not lazy, so the row stays in the view tree. A covered thread (`coversLoops`) shows the latest stable
  Markdown directly and releases its share of the clock. A second visible pane can keep typing. Uncovering the
  thread resumes from the arrived text without replaying it. In Low Power Mode a streaming reply switches to
  those same direct presentations once a code block reaches 12 lines or a table reaches 12 rows, through the end
  of that reply or until Low Power Mode ends. The 250 ms hold, immediate events and final Markdown are unchanged.
- **Terminal.** The helper parses; the phone draws whole states (`MobilePaneFeed`) and keeps no parser of its own for a
  host's terminal. All commands of a pane keep their order, attach and close included. A run of size changes reaches the
  server once, 100 ms after the last (`TerminalPresence.resizeQuiet`): the redraws of sizes the view has left would
  otherwise repaint the screen at the wrong size. A program's copy (OSC 52, kitty) never reaches the pasteboard from a
  tmux pane; from a plain shell it does only with **Plain SSH programs can copy** on; reads are denied
  everywhere. Reset terminal reattaches (an unattached one resets the emulator alone) and is refused while Chat sends
  through the terminal. The cursor blinks in 600 ms phases; one that does not blink draws no frame for them
  (`TerminalSession.blinkTick`). The iPad's rules (software keyboard placement from `keyboardLayoutGuide`, the hardware
  keyboard taking every key without ⌘, pointer selection) are in `TerminalAdaptation` and `TerminalHostView`.
- **Terminal frames** are paced as on the Mac, with the differences [architecture](architecture.md) lists (Terminal
  output is paced; input is not). States that come faster than the frames wait and only the newest is drawn
  (`TerminalStates`), with no wait within a second of input. The next output deadline advances from the preceding
  target on a monotonic clock. A rate change, a flush or a delay of half a frame or more starts a fresh interval
  from the actual draw. Any other event (an exit, the clipboard, the end of an attach) takes the state before it
  along first. Its superseded wake cannot take a later state. Each draw writes only the rows that changed
  (`MobileDrawing.draw(_:on:over:)`). An idle terminal's display link is paused.
- **The first terminal.** What every terminal shares is made at launch, off the main thread, not inside the SwiftUI
  update that creates the first one (`TerminalSession.prewarm`, once per process, on a dispatch queue because the
  compile blocks its thread): the renderer's shader library and pipelines, compiled from source after an install or an
  update, and meanwhile the bundled fonts, mapped once and shared (`FontCollection.shareBundledFonts`). It starts from
  `willEnterForeground` (`MobileAppDelegate`), not the app's `init` or `didFinishLaunching`: `applicationState` reads
  background in every launch's `didFinishLaunching`, and a launch for background refresh or a watch request shows no
  terminal and must compile nothing. The compile takes the renderer's lock first, so a terminal made meanwhile waits for
  it instead of compiling itself. A failed compile is left to the first terminal, which fails as it would without.
  Timings: [benchmarks](benchmarks.md#the-first-terminal-on-the-iphone).
- **The host sheet** (`HostStatsSheet`) is a host's one screen besides Edit host: status, stats, connection and one
  action. An iPad shows its content as a popover, a phone's side as a chart screen (`HostStatsLandscape`), where no
  processes are asked for. Everything the user sets is Edit host's, saved with Save.
- **Host stats.** `HostStatistics`, one per `HostSession`. The host's helper pushes `stats.sample`, `stats.processes`
  and `stats.disk` together, newest only, at a rate set by the last `stats.get`: every second for 5 minutes after, then
  every 10 s until 15 minutes, every minute until an hour, then every 5 minutes. The phone sends `stats.get` only while
  a sheet or popover shows the host, at once and every minute. It takes the newest push on every 15 s tick of the shared
  clock in the foreground, every 2 s while a sheet or popover shows the host, every 30 s under frugal mode (a chart bar
  without its own sample takes the next one, `barHold`). Nothing in the background, on plain SSH or before something
  shows the stats. Numbers are `live` only after the connection's own first sample; the last sample and 15 minutes of
  history stay through a drop, stale. Those 15 minutes are the host's own record of its CPU, memory and disk
  (`Stats.history`), kept there also while no app is connected ([security](security.md#what-the-helper-reads)): read as a
  view opens and once per bar while it shows, else with a push that came anyway, and put in place of what the phone saw
  (`StatisticsHistory.merge`). Without a record the chart holds what the phone saw. Red thresholds are the Mac's. The
  watch reads `summary(at:)` through `WatchHostStatsFeed` ([watch](watch.md#seams)).
- **Resilience.** `HostCache`, in `cache.sqlite` (last hello, multiplexers, topology, Agents rows with previews of at
  most 280 characters, a plain host's shell tabs without screens), is read synchronously at launch so the first frame
  lists every host; live data reconciles in place and cached entries decode leniently, one by one. Pull to refresh calls
  `retryNow()` on every host, waits at most 10 s, then reads every host's Agents rows again.
- **Background refresh.** A `BGAppRefreshTask` (`<bundle id>.refresh`), off by default. It connects hosts with Chat
  and the helper on through a session that asks nothing (Secure Enclave key hosts, a key an older build left behind
  Face ID, and parked hosts are skipped), reads
  `chat.list`, notifies as Settings allows (`AgentAlerts`) and sets the badge. Connecting waits at most 25 s
  (`BackgroundRefresh.budget`); the `chat.list` read after it has no deadline of its own, so a host that connected
  but does not answer holds the run until iOS ends the task, which cancels it. It never touches
  seen markers.
- **Notifications** (`AgentAlerts`). Events between two looks at a conversation: newly needs you, Finished (was busy,
  now idle and not waiting), Failed or disconnected (was busy, and its agent left the terminal or the terminal closed
  in a live topology). While the app is open the same banners post for live rows only, except the thread on screen
  while the app is in the foreground, a muted conversation (an approval or question still posts, here and in the
  background refresh), a terminal the user closed from the phone in the last minute, or a stop the agent recovers from
  within 10 s. Permission is asked once a run. There is no Allow or Deny in a banner: an approval belongs to a live
  subscription.
- **Settings.** Light or dark, the color scheme, the terminal's font and its size, then a screen each: Appearance, Chat,
  Notifications (with background refresh and the Apple Watch) and Privacy & data (`SettingsScreens.swift`). Everything is `MobileSettings` in UserDefaults. The Settings app's Dispatch page
  (`Mobile/App/Settings.bundle`) has the main choices of Appearance and Notifications on the same keys and by the app's
  names; the rest is in the app alone. What it changes arrives as `UserDefaults.didChangeNotification` when the app is back and goes
  through the setters (`MobileSettings.reload`); `SettingsTests` keeps the page's values and defaults equal to the
  models'. Per host, in Edit host: Helper, Chat, Files & git, UDP transport.
  - *Terminal style.* Each change posts `TerminalStyle.changed` and every open presence restyles at once, keeping its
    own size. The font size is stored
    at the standard text size and drawn scaled as body text scales (`TerminalAdaptation.fontSize`, capped at XXXL's).
  - *Color scheme* is a pair, as on the Mac: one for the app's dark side (`terminal.scheme`) and one for its light
    (`terminal.scheme.light`), `dispatch-black` for both by default. Without a stored light one the dark one draws both
    sides, as when there was one scheme (`TerminalSchemes.chosen`). Settings lists a scheme on the side its background
    has, and Dispatch on both. When the app turns light or dark the root's probe posts `TerminalStyle.changed`, except
    in the background, where iOS turns it both ways for the app switcher. What floats over the terminal (keys, search)
    takes the terminal's side, not the app's (`TerminalPresence.isDark`).
  - *Chat follows the scheme* (`ChatPalette`), except Dispatch's own and a scheme on the other side from the appearance:
    those keep the app's colours. The palette is worked out once per scheme and side, so a scrolling thread only reads
    values.
  - *The app follows the scheme* (`SchemeColors`) under the same two exceptions; Dispatch's own three, Night and
    Darkroom too, leave every screen outside chat in the asset catalog's colours. Other schemes redraw the named
    colours (`MobileColors`): background, cards, hairlines, code. The app's tint (`dispatchPink`) becomes the scheme's
    blue, as the Mac's links and controls; chat's own marks (`chatAccent`: bubbles, Send, Allow, the spark, the caret)
    its magenta, as the Mac's chat. Added, removed, failed and amber keep
    their hue, moved toward the text only as far as contrast needs; host colours and the unread and working dots stay.
    It is a trait on the window, bridged to SwiftUI like the colour vision, so views use `Color.canvas` and the like
    and never ask for the scheme. New named colours: add a `SchemeColors.Role`, or they stay the catalog's. A list or
    form in the system's style takes `schemeRows()` on its sections and `schemeForm()` around it. Never set a
    `foregroundStyle` around a whole screen for it: that also repaints button tints, list headers and values.
  - *Colour vision* (`colorVision`): hosts, diffs and git marks take that vision's colours, Color scheme lists only the
    schemes made for it, and changing it swaps each side's scheme for the vision's.
  - *Times on swipe* (`ChatReveal`): bubbles keep no room for times and VoiceOver still reads them. The pan begins only
    sideways, so scrolling is untouched.
- **Appearance.** Dark by default, every colour with a light variant. System menus and segmented controls replace the
  mockups' custom ones.

**Debug hooks** (compiled out of Release). Environment through `SIMCTL_CHILD_`: `DISPATCH_MOBILE_STORE=memory`
(nothing saved, no Face ID), `DISPATCH_MOBILE_SCRIPTED=1|empty|trust|mismatch|nomux` (scripted hosts, no SSH),
`DISPATCH_MOBILE_DEMO=1` (the demo hosts), `DISPATCH_MOBILE_CHAT_DEMO=<screen>` (with
`DISPATCH_MOBILE_CHAT_DEMO_ECHO=<seconds>` its peer answers what is sent, streamed after that long),
`DISPATCH_MOBILE_AUTHORIZE_KEYS`, `DISPATCH_MOBILE_HOST_ENV`. Launch arguments open screens and pin state for tests and
screenshots, among them `-DispatchTabsSample`, `-DispatchTabsShow …` (`SpacesRoot`), `-DispatchTabsScript`,
`-DispatchTabsFilesRoute` (`commits:<revision>[:<path>]`, `commits:uncommitted[:<path>]`), `-DispatchHostStats`,
`-DispatchHostEdit`, `-DispatchSettingsShow G1|scheme|appearance|G2|G3|chat|G5|privacy`,
`-DispatchHardwareKeyboard YES|NO` and `-DispatchLowPower YES`;
`grep -rn 'forKey: "Dispatch' Mobile` lists them with their parsers. The demo (`Mobile/Demo`) runs the app's own code
against an in-process `DemoHelper` on the real wire codec; `test/mobile-demo-fixtures.py` regenerates its fixtures, all
fictional. To force a background refresh, pause in lldb:

```
e -l objc -- (void)[[BGTaskScheduler sharedScheduler] _simulateLaunchForTaskWithIdentifier:@"yachts.dispatch.pilot.mobile.refresh"]
```

### Plain SSH

A host can go without the helper: the phone opens interactive login shells on its own SSH connection, each with a PTY,
and runs nothing else there. Terminal only: no Chat, Agents, server spaces, latency, background refresh or watch
snapshot (`HostSession.plainSSH`). `HostSession.mode` says how the current connection reaches the host, `.helper` or
`.plain(reason:)`.

- **The Helper switch** (`HostRecord.helper`, on by default) is in New host and Edit host. Off turns Chat and
  Files & git off with it and hides them. Turning the switch on, or off on a helper connection, reconnects; turning it
  off on a connection that is already plain keeps the shells. With the switch off nothing is probed or uploaded, and
  nothing goes into `~/.dispatch`.
- **Fallback.** With the switch on, a helper that cannot be installed, started or used while the SSH connection stays up
  leaves the connection as plain SSH with the failure's text (`helper/bin/src/bootstrap.rs`, `parts/ssh.rs`): an
  unsupported platform, a missing bundled binary, a failed upload (a transient failure is tried once more), a refused
  exec channel, a helper that ended before greeting or does not answer. Login, host key and missing-key refusals stay
  final, and a connection that ended meanwhile is a loss that reconnects. The host sheet gives the reason with Try again
  and **Use plain SSH**, which turns the switch off. Each connection decides again.
- **The Shell space.** A plain host shows one synthetic space, "Shell" (`MobileSpace.Kind.plainShell`), whose tabs are
  the phone's own shells (`ShellSessions`, keyed `shell:<uuid>`). New tab opens a shell, only while plain-connected;
  Close tab ends a live shell without asking; Close space asks while one is live; there is no New space. A shell ends
  with its channel or the connection (a drop, the background, an edit that reconnects), and its tab stays as a card
  with the last screen and exit status (`TerminalEndedCard`); nothing restarts a shell. The launch cache keeps the tabs
  without screens, listed as ended cards. TERM is `xterm-256color`.
- **Liveness.** Only the SSH keepalive watches the link. `retryNow()` asks `ssh.host` as on any route, but the phone's
  own stand-in answers it (`helper/bin/src/plain.rs`), so it does not find a dead link.

## iPad

The same app with the iPad's conventions; every iPhone screen and the Duo's split stay as they are. One window
(`UIApplicationSupportsMultipleScenes` off: the composition and host sessions are app-wide), resizable under iPadOS
windowing and Stage Manager; a narrow window is the iPhone's stack. Two kinds of iPad are first class: **touch only**
(software keyboard and the terminal's key capsule) and **with a keyboard and trackpad** (the menu bar, ⌘ shortcuts,
every other key straight into the terminal). `HardwareKeyboard.shared.attached` is the one detector; Debug's
`-DispatchHardwareKeyboard YES|NO` pins it. Sheets are the system's form sheets on an iPad, the phone's detents on a
phone (`mobilePhoneDetents`). Nothing has run on a real iPad yet.

### Keyboard and menu bar

`MobileCommands` (`Mobile/App`) puts the Mac's menus where the phone has the same thing into iPadOS's menu bar; one
table, `MobileCommand`, holds every item and chord and feeds the menu bar, the ⌘-hold overlay and Help › Keyboard
Shortcuts. The chords work on the phone too with a keyboard.

- Commands act on the screen on top, in the stack and the split alike (`SpacesNavigator+Commands`); items that do not
  apply are disabled, and everything is while a sheet is up. Find, Clear Screen and the font sizes go down the responder
  chain to the focused terminal or the chat search. Every app chord has ⌘ and the terminal claims no ⌘ chord, so a
  focused terminal gets Esc, Tab, Control and Option chords, arrows and function keys.
- **Esc does not go back.** SwiftUI commands never get Esc, and in the simulator no Esc press reached the app's own
  first responder either; a field's or the terminal's own Esc is theirs.
- SwiftUI's menu-group quirks (why the sections sit where they do, why Find is not a submenu) are documented in
  `MobileCommands.swift`.

### Panes

The detail column splits as the Mac's panes do (`PadPanes`, `SpacesNavigator+Panes`, `PadSplitDetail`): a tree of splits
across and down, at most four panes, each one tab with its own strip over its own stack. Only an iPad's split has panes;
elsewhere the focused pane shows alone, and the panes come back when the window splits again.

- **The focused pane is the path.** Its tab and what is pushed over it are `SpacesNavigator.path` (`splitPath`), so
  every command, Close Tab, the sidebar's mark, Agents and notifications act on it; the other panes keep their tab and
  stack in `PadPanes` until focused. A touch anywhere in a pane focuses it, beside what the touch does. Opening a tab
  another pane shows focuses that pane; any other tab shows in the focused pane.
- **Splitting.** Split Right and Split Down make a new tab in the focused tab's space, in its folder, in a new pane that
  takes half the focused one's share and the focus. A split needs both halves at least 375 × 280 points
  (`PadPanes.minimum`: the tab still lays out as on a phone). The panes keep their shares when the window shrinks. A
  hairline drags only the two panes beside it, each kept at `PadPanes.dragMinimum`.
- **Layouts** are the Mac's presets that fit four panes (`PadLayout`), from the layout button, the View menu (no keys:
  the Mac's ⌃ digits are the terminal's here) or the mode button's menu. A layout moves existing tabs and starts nothing
  (`PadPanes.arranged`): each pane goes into the new pane it overlaps most, the focused one first; panes still empty
  take the focused space's tabs no pane shows, in strip order; a pane that finds no place stops showing its tab, which
  stays in its strip. A layout needs that many tabs and `PadPanes.minimum` for every pane; the menus dim it and say why.
  A tree that is a preset's reads as it.
- **Closing.** A pane whose tab closes, here or on the host, shows the next tab of its strip that no pane shows, else
  the one before; without one the pane goes and the pane taking its place takes the focus. Merge Panes joins the
  innermost split around the focused pane into it.
- **Keys.** Only the focused pane's terminal or chat composer takes a hardware keyboard's keys; a pane losing the focus
  gives them up (`padPaneFocused`, `TerminalController.takeKeys`, `ChatThreadView`).
- **Inactive panes fold their input**: a chat's empty composer folds away (`ChatThreadView.composerFolded`); a draft,
  attachments or a reply's quote keep it. A tap focuses the pane and unfolds it.
- **Kept** with the shown tab (`tabs.panes`: the tree and the other panes' tabs); a tab the cached topology no longer
  has leaves its pane out.
- Debug: `-DispatchTabsScript` takes `right:<tab key>`, `down:<tab key>`, `pane:<n>` (reading order), `layout:<name>`
  (`PadLayout`'s raw value), `merge`, `sidebar` and `rail`, e.g. `./build.sh --ios --demo`, then relaunch with
  `-DispatchDemo YES -DispatchTabsScript "tab:tmux:web:1,sidebar,right:tmux:web:2,down:tmux:web:3"`.
- Not yet: dragging a pill into a pane, layout memory per space. Not checked: a docked software keyboard under panes
  stacked down (the column may shrink every pane by its share rather than only the bottom one).

## SwiftUI and UIKit pitfalls

Found while building the thread and its animations; each cost a debugging session.

- **Scrolling.** `onAppear` in a non-lazy `VStack` fires at once for every row. `onScrollVisibilityChange` never
  reported a child visible after a programmatic `setContentOffset`; scroll geometry does. `defaultScrollAnchor(for:
  .sizeChanges)` does not hold after a drag, so rows drawn above the reader move `UIScrollView.contentOffset`
  explicitly (`ChatScrollViewProbe`, `grew(by:)`). SwiftUI's `ScrollGeometry.contentOffset` is UIKit's raw offset:
  add `contentInsets.top` to compare with the end.
- **Pushes.** A pushed thread lays out at its end with no top inset; the navigation bar's inset arrives later and UIKit
  lowers the offset by it, which reads like the user scrolling up (`ChatFollow.moved(resized:)` ignores drops while
  insets or the container height change). Mid-push geometry is inconsistent, `onScrollGeometryChange` can merge changes,
  and on a device that sample can come before the probe attaches (the simulator never does this), so the probe
  re-applies the end on `didMoveToWindow`. On a device, tapping the composer is a quick check: a snap to the end means
  the thread was still following.
- **State set in the tap** that pushes reads stale in the destination's first body (same update): pass such decisions
  through a plain `@MainActor` object.
- **Work that must start at the tap.** A push builds its destination 75–100 ms after the tap, so work its first body
  starts leaves that late: start it from the path's change (`SpacesNavigator.routed`) with `Task.immediate`. Then a fast
  answer can arrive before that first layout and be built into it, which made the push's first commit slower (94 → 140
  ms). Hold what arrives until just after the first frame is committed: `DispatchQueue.main.async` from the thread's
  window entry (a `UIView`'s `didMoveToWindow` inside its scroll view), not from `onAppear`, which on a push over an
  existing screen can run before the view is in a window. This relies on the destination being in its window during the
  layout of the frame it first draws in; that holds in the simulator, and the 1 s backstop bounds it on a device.
- **Animations in the thread.** Height changes inside the thread cannot animate: the scroll content lays out at once
  and an inserted card draws over the composer. Snap the layout and fade or transform only the inserted view
  (`Transition.animation(...)`), or animate only same-height changes. `withAnimation` around a session call animates
  every view reading that state; scope with `.animation(_:value:)` on the view. `navigationSubtitle` takes no content
  transition.
- **Type-checking.** Long `body` modifier chains in `ChatThreadView` hit "unable to type-check"; an optional ternary in
  `.environment(\.key, cond ? nil : x)` is the usual trigger. Split into functions and type the value in a property.
- **Reading state in `body`.** Read collections inside the `ScrollView` content closure, not in `body` above it:
  reading `entries` in `body` made the working-row handoff test jitter. Accessibility frames lag a scroll; wait until
  they stop changing before comparing positions.

## Testing

- **Suites.** `test/run.sh --platform ios` (`test/ios.py`) runs the fast suite on the simulator, an iPhone by default;
  `DISPATCH_IOS_SIMULATOR="<iPad simulator>"` runs the same cases on an iPad (family-specific cases `XCTSkip` on the
  other). Cases are classified in `test/suites.json` as `DispatchMobileTests/<Class>/<test>` and
  `DispatchMobileScripts/<Class>/<test>` (Python tests of the release tooling); a fast run fails on an unclassified
  case. Runs shard over simulators (`--shards`, default `auto`), each with its own live fixture, balanced by each case's
  recorded time (`build/logs/ios-timings.json`). The runner boots the simulators beside the
  build and shuts down those it booted when it ends; one that was up before, or that another run uses, stays up.
  `--derived-data PATH` builds elsewhere than `build/ios`, so two runs do not wait on one build database. New tests go
  in `Mobile/Tests/<Area>…Tests.swift`; after adding files, run `python3 scripts/generate-project.py` and commit
  `DispatchMobile.xcodeproj/project.pbxproj`.
- **What a simulator allows and a device does not.** A simulator app is a Mac process. The tests lock the top of the
  app's container (`DispatchMobileTestObserver`): only `Documents`, `Library` and `tmp` are writable on a device, and a
  cache at HOME's top once ended the linked helper on every real iPhone while every test passed. The rest of a device's
  sandbox is not imitated, so a change to connecting, keys, files or background work needs a run on a device too.
- **Replays.** As the Mac's ([replay](replay.md)), with the iPhone and iPad's own corpus,
  `replays/ios/<TestFile>/<test>/` (one for both: an iPad replays what an iPhone recorded). The runner gives the tests
  the Mac's test root (`/tmp/dt-journal`): the installed app is seen through one link there, so what it sends names the
  same path in every run. A case with a recording replays it, one without runs live. `--capture` records the live cases
  in `build/ios-captures/` and stores the passed ones scrubbed (`test/scrub.py store`), `--replay` replays only that
  capture's cases, `--live` ignores the corpus. Not every passing case replays: one that ends or
  closes a connection while calls on it are still in flight depends on timing, so its replay stalls ("coordinator
  stalled on an admitted request"), some runs only. Leave such recordings out of the corpus: replay a new capture twice
  before keeping it (`--corpus <folder>` captures into, and replays from, a folder outside `replays/`; it is not
  scrubbed there).
- **Remote helpers' captures.** The live fixture keeps its remote helpers' raw captures under
  `<captures>/remote-helper/fixture-<pid>/<case-folder-hash>/` before deleting `/tmp/sim-<pid>` (`<captures>` defaults
  to `build/ios-captures`). They stay byte-for-byte, unscrubbed, including failed and cut recordings, beside the app
  replay corpus and never in it. An export error fails teardown and keeps the fixture root; earlier exports are never
  overwritten.
- **UI tests.** `xcodebuild -project DispatchMobile.xcodeproj -scheme DispatchMobileUITests
  -destination 'platform=iOS Simulator,name=iPhone Air' -derivedDataPath build/ios test`, against the scripted hosts;
  `test/run.sh` skips them. The scheme can hang after its result line: wrap it in
  `perl -e 'alarm 595; exec @ARGV' --`. Known simulator limits: XCUITest's `typeKey` never delivers Return, Esc,
  Delete, Home, End or Page keys and shifts F-keys down by one (those rules are unit tested through the commands); a
  synthesized ⌘ hold shows no overlay; pointer events and window resizing (Split View, Slide Over, Stage Manager
  sizes) cannot be synthesized, except through SpringBoard's window controls (`IPadLayoutUITests`); iPadOS keeps a
  floating software keyboard across launches, so cases dock it first and in teardown (`KeyboardDocking.swift`).
  iPadOS 27.2 answers Move & Resize › Left with the Home screen, the window peeking in from the side until it is tapped,
  and sometimes brings an earlier half back on a turn; `IPadLayoutUITests`' `arrange` and `rotate` handle both.
  `TEST_RUNNER_DISPATCH_UI_SHOTS=<folder>` keeps screenshots.
- **Live fixture.** Makes this Mac a host: a loopback sshd with private HOME and sockets, a private tmux server, and
  Claude Code from `build/test-tools` against a local Messages API. The simulator cannot start processes, so `serve`
  restarts sshd when a test asks. A case that needs a host without tmux asks for `no-multiplexer`: the
  sessions then run under `sandbox-exec` refusing to read any path ending in `/tmux`, since the helper
  would otherwise find this Mac's own (the login shell's PATH, which `/etc/paths.d` extends, and the well-known
  folders it trusts, `helper/bin/src/launch/search.rs`).

  ```sh
  python3 scripts/mobile-live-fixture.py start /tmp/sim-int
  python3 scripts/mobile-live-fixture.py serve /tmp/sim-int &
  TEST_RUNNER_DISPATCH_LIVE_FIXTURE=/tmp/sim-int/live.json test/run.sh --platform ios SSHDriverLiveTests
  TEST_RUNNER_DISPATCH_LIVE_FIXTURE=/tmp/sim-int/live.json TEST_RUNNER_DISPATCH_LIVE_LINUX='{"name":…,"host":…,"port":…,"user":…,"key":…,"root":"/tmp/dt-int"}' \
    xcodebuild -project DispatchMobile.xcodeproj -scheme DispatchMobileUITests \
    -destination 'platform=iOS Simulator,name=<device>' -derivedDataPath build/ios \
    -collect-test-diagnostics never test -only-testing:DispatchMobileUITests/MobileLiveTests
  python3 scripts/mobile-live-fixture.py stop /tmp/sim-int
  ```

  The Linux entry is the Lima VM (`build/host-linux-ssh.json`, [vm_testing](vm_testing.md)).
- **Helper over stdio.** `python3 test/helper-stdio.py --live [--lima NAME | --remote user@host:port --identity KEY]
  [-k case] [--keep]` runs the helper exactly as the phone does, in a private root. Not in `test/suites.json`.
- **Transport.** The engine's and the C table's tests: [Mobile/Transport](../Mobile/Transport/README.md#tests).
- **Dictation.** [dictation](dictation.md#testing).
- **Same turn.** That a request leaves in the turn that asked for it (not from a later `Task`) shows by blocking the
  main thread right after the call, without `await`, and polling the `ScriptedHelper`'s requests: its transport reads
  on its own thread (`ChatSessionTests.testChatOpenLeavesInTheTurnTheSessionOpens`).
- **Frame checks.** No transient wrong state, frame by frame: `TransitionUITests` and `-DispatchTabsScript` drive
  recordings (`xcrun simctl io <device> recordVideo`); `scripts/transition-frames.swift` and
  `scripts/tab-bar-frames.swift` split and judge them.
- **Fidelity.** `FidelityUITests`, `IPadFidelityUITests` and `SpacesUITests.testFidelity` pair every mockup screen
  with the app's screenshot in `build/mockup-review` (`scripts/fidelity-pairs.swift`); the mockups are SwiftUI
  screens in `mockups/`, rendered by `mockups/shoot.py`. `AppearanceUITests` runs the accessibility audit in both
  schemes; accepted reports are listed in the test.
- **Animation frames by hand.** For a frame-by-frame look at one animation, append a throwaway extension to a test class
  (`ChatRedesignTests` has the helpers), host the real view in a 402×874 `UIWindow`, and save
  `window.drawHierarchy(afterScreenUpdates: false)` every ~16 ms as a numbered sheet
  ([benchmarks](benchmarks.md#animations-frame-by-frame)). Activate buttons with `accessibilityActivate()`; drags cannot
  be driven. "No UIWindowScene" is a simulator hiccup: rerun.
- **Exploring the app headlessly.** Start the live fixture, add a throwaway XCUITest that adds the host like
  `MobileLiveTests.addHost`, drives the screens and writes `XCUIScreen.main.screenshot().pngRepresentation` (and
  `app.debugDescription`) to a folder, and delete it afterwards. The fixture's Claude echoes prompts ("Local Claude
  fixture reply: …"); "permission tool please" yields an approval. In forms: New host defaults to Key file (pick
  Password under Sign in with first); a text field's `value` comes back truncated and a tap lands mid-text, so clear a field by tapping
  it, then tapping near its trailing edge (`coordinate(withNormalizedOffset: (0.97, 0.5))`) and deleting its length plus
  a margin. Use `192.0.2.1` (TEST-NET-1) for a host that never answers, and don't match failure text on words the form's
  own helper text contains.
- **Simulator window.** DeviceHub owns the iPhone Duo's hinge (its Closed, Partially Open and Open toolbar buttons;
  `simctl` has none). System Events sees no DeviceHub windows, but the accessibility API does
  (`AXUIElementCreateApplication(pid)` + `AXUIElementPerformAction`, retried when SwiftUI redraws); its title names only
  the model, so with two Duos check which one changed. `xcrun simctl io <udid> screenshot --display=3` takes the inner
  screen, `--display=primary` the cover. Device ▸ Orientation works where repeated Rotate Right does not.

## Device checklist

Release build on a real iPhone, by hand. Nothing below has been run on a device yet.

1. Launch opens Spaces' empty state.
2. ED25519 key: no Face ID on connect or reconnect, also with the phone locked. A key made by a build before
   2026-10-31 that still has Face ID protection must prompt on each interactive read and refuse background reads.
3. Secure Enclave key: one Face ID prompt per signature.
4. Copy and Share public key give the exact `authorized_keys` line.
5. Local Network prompt on the first LAN host; Don't Allow fails LAN hosts only.
6. Lock or switch apps for a minute: sessions drop and reconnect within seconds; agents kept running.
7. Background refresh with a password host, an ED25519 key host and a Secure Enclave key host all waiting, the phone
   locked: the password and ED25519 hosts notify, the Secure Enclave one does not.
8. Wi-Fi off while connected: reconnects over cellular in about 4 s.
9. A backup restored onto another phone brings no host, key or password.
10. Free account: after 7 days the app stops opening until reinstalled, with data intact.
11. iPad with a Magic Keyboard: the menu bar shows its items, holding ⌘ lists them, ⌘W closes the shown tab, Esc
    reaches vim in a terminal; without the keyboard the key capsule is back.
12. After installing an update, open a terminal tab as soon as a host connects, and a chat after it: neither freezes
    (the shaders compile at launch, The first terminal); Instruments' Hangs shows none in `TerminalSession.init`.

## Known limitations

- Stock mosh is not offered (a host's UDP transport is the helper's own); push notifications
  (need a relay) are out of scope; iCloud never.
- iPad: one window only (multi-window needs per-scene compositions and host sessions); no Mac Catalyst and no
  "Designed for iPad" on the Mac. Esc does not go back.
- Keyboard-interactive is untested against a real multi-round server (OTP, PAM).
- Linux is covered on one arm64
  Ubuntu VM; x86-64, other distributions and a real remote Mac with Homebrew tmux are untested.
- tmux times are whole seconds and per window, not per pane.
- Codex offers no "This session" approval: Codex rejects `updatedPermissions` in PermissionRequest hooks.
- A program's copy (OSC 52) is denied behind the helper: the phone has no consent surface for it, unlike the Mac's
  "Programs can copy".
