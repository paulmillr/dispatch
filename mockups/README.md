# Design mockups

Static SwiftUI screens of the iPhone, iPad and Apple Watch apps as they ship (and as they are meant to become), shot in the
simulator so the chrome (Liquid Glass, bars, sheets) is the real thing. Every screen is fictional data in a throwaway
app; none of it ships, and nothing here is compiled into Dispatch. The screenshots are not tracked (`.gitignore`):
render them.

    python3 mockups/shoot.py build phone        # XcodeGen, xcodebuild, install (phone | ipad | watch)
    python3 mockups/shoot.py H3-commits         # one screen, dark and light → mockups/shots/
    python3 mockups/shoot.py all ipad           # every screen of a platform, then its contact sheets → mockups/sheets/
    python3 mockups/shoot.py list               # the screen ids by group

`build` needs the pinned XcodeGen (`scripts/setup-build-tools.py` fetches it) and a booted simulator whose name fits
the platform (iPhone, iPad, Apple Watch); without one it boots the newest available. `MOCKUPS_DEVICE`
names another. The iPad screens are landscape: `shoot.py rotate` runs the `MockupsRotate` UI test once per simulator
boot, because `simctl` cannot rotate and iPadOS refuses `requestGeometryUpdate`. Contact
sheets come from `contact.swift`.

The Mac's screens are a Swift package of their own, drawn offscreen with no simulator (Mac, below).

## Mac

`Mac/` draws the Mac app's screens: a SwiftUI kit of the main window's chrome and a renderer that draws each screen in
an offscreen window, so AppKit's own controls (toggles, fields, pickers, buttons) come out real and in their focused
look, in the app's accent, without taking focus or activating anything.

    python3 mockups/shoot.py mac list                          # ids, groups, titles
    python3 mockups/shoot.py K2-main-chat                      # one screen, dark and light → shots/mac/<id>-<theme>.png
    python3 mockups/shoot.py mac render --themes dark,nautical K2 --flat   # options: README below, or `mac` alone
    python3 mockups/shoot.py all mac                           # every screen, then sheets/mac-<group>-<theme>.png

`mac` builds the package first (incremental: about a second, then under a second a screen). Options: `--themes` (dark,
light, nautical), `--flat` (flat chrome; Liquid Glass is the app's default), `--font code` (Same as code interface:
Source Code Pro, the mockups' terminal font), `--size` (Settings › Font size, 14), `--scale`, `--out`, `--scheme
"Catppuccin Latte"` (the terminal and chat in a bundled scheme from `Vendor/Term/Resources/ghostty/themes` instead of
dispatch-black, without the theme's overrides, as the app does; the file name gains `-catppuccin-latte`; the glowing
schemes, Root Access, Red Alert and Bluescreen, get the terminal's phosphor pass, `PhosphorGlow` after
`GlowShaders.swift`). A selector is an id, its part before the first dash (`K2`), or a group.

**Drawn with the app's values, not copies.** `Mac/Sources/MacMockups/App/` links the app's `Chrome.swift` (every
theme's palette, `Chrome` metrics), `AppFont.swift` (typography roles, SF Rounded at Source Code Pro's size, line
heights), `HostTint.swift` (host colours), `TerminalFontScale.swift` and `ColorVision.swift`; `Shims.swift` stands in
for what they reach elsewhere, at the app's defaults. The terminal and chat colours come from
`extras/ghostty/dispatch-black` under the theme's overrides, as the app derives them. When one of those sources gains
a dependency, the build names it: add it to `Shims.swift`.

 **The kit** (`Kit/`) draws at the app's defaults (content size 14, icons sidebar, git branches hidden, Liquid Glass,
chat in San Francisco, Tool steps on, the sidebar grouped by host):

| Piece | Draws |
| --- | --- |
| `DispatchWindow`, `MacWindow` | the main window with traffic lights and shadow |
| `Sidebar`, `SidebarTopRow`, `SpaceGroup`, `SpaceRow`, `NewSpaceRow` | the sidebar: header row, spaces by host or as one list (`tree: false`), vertical tabs (`tabs`), the footer's hosts |
| `Rail`, `RailWindow`, `VerticalTabsPane` | the sidebar folded to its rail, the window around it, a pane without a strip |
| `Pane`, `TabStrip`, `TabCell`, `Split` | a pane's strip (alone, in a split, leading the window with `titleRow`) and splits |
| `TerminalScreen`, `T`, `c` | a terminal in Source Code Pro with the scheme's ANSI colours; `focused: false` gives the hollow cursor |
| `ChatPane`, `AgentBubble`, `ToolGroupHeader`, `ToolRow`, `ComposerCard` | the transcript grouped as the app's rows are (`live`, `shown:`, `.pending`), thoughts (`ToolStep.think`) and checklists among the steps, and the composer |
| `SheetOver`, `MacMenu`, `Callout` | a sheet over a window, an opaque menu, numbered notes for review |
| `PlainTerminalWindow`, `CapturedScreen`, `R` | another terminal app's window; a screen captured with `tmux capture-pane -e` |
| `Hosts`, `Activity`, `Sample` | fictional hosts, agent states, sample spaces, terminal and chat |

Real SwiftUI controls (`Toggle`, `TextField`, `Picker`, `Button`, `Form`) go straight into a screen. Materials and
Liquid Glass do not draw offscreen: glass surfaces are drawn as `GlassTone`'s tones, sampled from the app's capture as
ColorSync renders it into sRGB (`build/ui-audit/main-sidebar-*.png` carries the test VM display's profile: read it
through a `CGContext` in sRGB, not `NSColor.usingColorSpace`, which reads it lighter). The glass changes with macOS:
after a macOS update, take the capture again (below) and resample. `Mock.controlsInset` (where the title row's
controls start) is measured from the same capture.

**A new topic** is a file in `Mac/Sources/MacMockups/Screens/` with `static let screens: [Screen]`, listed in
`Screens.all` (`Screen.swift`). Start from `Reference.swift`'s screens (K0–K7); K9 redraws the app's own capture
(`ui-audit/main-sidebar-dark.png` from `MainMockupPresentationTests`) to check the kit against the app. Ids are a
letter and number, then a name; ones the iOS screens use cannot be reused. Once a design ships, delete its exploration
screens: the kit draws what shipped.

**The app's captures** to check against come from its presentation tests, run in the test VM (no host focus taken):
`python3 test/vm.py --vm NAME test MainMockupPresentationTests ChatToolGroupingTests ChatPresentationTests
FilesPresentationTests GitCommitsPresentationTests` (more in `DispatchTests/*Presentation*`);
the PNGs land in the run's `build/vm-tests/<run>/build/` (`ui-audit`, `chat-group-validation`, `chat-footer-validation`,
`files-audit`, …). Check a capture's date against the app's commits before trusting it.

**Groups** (`shoot.py mac list` prints each screen's title): `kit` is the reference, `files` draws Files and Commits as
the app ships them, `git`, `git-graph` and `git-wide` Commits at 700 points, under 460 and in a whole window (they draw this
checkout's own commits, read from git while rendering by `Kit/Repo.swift`; Q is Chat's quick messages in the composer),
`rail` three ways to tell spaces apart by a letter in the compact sidebar (a proposal, not in the app), `landing` the
landing page. What ships is specified in [mac_ui](../docs/mac_ui.md), not here.

- `landing`, K3, J1 and J3 are the landing page's shots (dispatch.yachts, the `gh-pages` branch): L1 is rendered once per
  scheme for the theme picker, L6 is the app's own `ThemeMakerView`, and shots are cropped 80 pixels on each side to the
  window.

## Screens

`shoot.py list` prints the ids by group, and an id's name says what it draws. What the screens show is specified in
[docs/ios.md](../docs/ios.md) and [docs/watch.md](../docs/watch.md); this is what the ids do not say.

| Platform | Ids | Notes |
| --- | --- | --- |
| iPhone | H, F, C, P, A, W, S, G, T, B | A tab's and a space's screens draw the app's header (`Sources/TitleCapsule.swift`), Spaces and Agents the root's chips (`SectionChips.swift`). |
| iPhone | H3, C2, C2b, C2c | Commits: the history, a commit unfolded in it, what is not committed, a commit's file in a sheet. |
| iPad | I3, I3b | Commits across the column with a commit unfolded, and a file of it opened beside the log. |
| iPhone | C1–C5, C6–C11 | The composer's modes; a thread's own states (`ChatThread.swift`, `QuickMessages.swift`): the working row, thoughts, an approval, queued messages, message details, quick messages. |
| iPhone | W0–W7 | W1a–c the small stats sheet, W1–W3 the large one, W5–W7 disconnected, plain SSH, Low Power Mode. |
| iPad | I1–I9, I11 | Landscape, the same target. I6 is Split View at 507 points, the phone's stack; I9 the space switcher; I11 two panes. |
| iPad | I10c | The sidebar folded to a rail of icons, as the Mac's (`PadRail`). |
| Apple Watch | K1–K7 | `Watch/`. K7 is the complication layouts as a note. |

## Decisions these screens carry

- Glyphs: Chat is the app's own capsule, `dispatch.chat` (`.fill` lit; drawn with `Image(symbol:)`), Commits
  `scroll`. Every agent's tab carries the Chat capsule, a shell the terminal glyph: the agent is not told
  apart by its mark.
- Agent tabs are titled by the conversation's title; the line under it is the current step while working (the time counts
  the turn, in amber), the question while waiting, the last message when done.
- An agent's thoughts are one stack of cards between its messages, the newest in front; opened, it recedes and is dragged
  through. Its steps stay in the working row's log and in message details.
- Commits are one line each under a graph whose dots say how large they are, main's under its name; one tapped unfolds
  where it stands. There is no Review mode.
- Host stats are a Stocks-style strip over one 15-minute sparkline; offline, the small sheet shows the connection facts and
  Connect instead.
- The phone's root is one title over Spaces and Agents as chips, with no tab bar. Offline hosts gather under an Offline
  group as header rows only. There is no flat Spaces list; the filter is the iPad sidebar's, Agents' is in its Group menu.
- Bubbles are the app's (`ChatBubble`), with nothing in their corners: times come in on a swipe, steps and duration stay in
  message details, and the working row tells the work.

## Layout of this folder

`Mac/` (the Mac screens: a Swift package, built into `build/mac`), `project.yml` (three targets: `Mockups` for iPhone
and iPad, `MockupsRotate`, `MockupsWatch`; the `.xcodeproj` is generated and ignored), `Sources/` (the iOS screens;
`Chrome.swift` holds the shared pieces, `Data.swift` the fictional repo and hosts), `Rotate/`, `Watch/`, `shoot.py`,
`contact.swift`. The app's bundled fonts come from `Dispatch/Resources/Fonts`. Fictional data only: hosts `mba2`, `studio`, `ai`; authors Alex
Rivera, Sam Example, Priya Example.
