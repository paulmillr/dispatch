# Design mockups

Static SwiftUI screens of the iPhone (the Duo too), iPad and Apple Watch apps as they are meant to become, shot in the
simulator so the chrome (Liquid Glass, bars, sheets) is the real thing. Every screen is fictional data in a throwaway
app; none of it ships, and nothing here is compiled into Dispatch. The screenshots are not tracked (`.gitignore`):
render them.

    python3 mockups/shoot.py build phone        # XcodeGen, xcodebuild, install (phone | ipad | duo | watch)
    python3 mockups/shoot.py H3-commits         # one screen, dark and light → mockups/shots/
    python3 mockups/shoot.py all ipad           # every screen of a platform, then its contact sheets → mockups/sheets/
    python3 mockups/shoot.py list               # the screen ids by group

`build` needs the pinned XcodeGen (`scripts/setup-build-tools.py` fetches it) and a booted simulator whose name fits
the platform (iPhone, iPad, iPhone Duo, Apple Watch); without one it boots the newest available. `MOCKUPS_DEVICE`
names another. The iPad screens are landscape: `shoot.py rotate` runs the `MockupsRotate` UI test once per simulator
boot, because `simctl` cannot rotate and iPadOS refuses `requestGeometryUpdate`; `shoot.py rotate landscape` turns an
iPhone the same way. Contact sheets come from `contact.swift`.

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
chat in San Francisco, Tool steps at Current step), except that the sidebar's order is flat unless a screen sets
`tree`:

| Piece | Draws |
| --- | --- |
| `DispatchWindow`, `MacWindow` | the main window with traffic lights and shadow |
| `Sidebar`, `SidebarTopRow`, `SpaceRow`, `NewSpaceCircle`, `NewSpaceRow` | the sidebar: header row, spaces flat or by host (`tree`), the footer's hosts |
| `Pane`, `TabStrip`, `TabCell`, `Split` | a pane's strip (alone, in a split, leading the window with `titleRow`) and splits |
| `TerminalScreen`, `T`, `c` | a terminal in Source Code Pro with the scheme's ANSI colours; `focused: false` gives the hollow cursor |
| `ChatPane`, `AgentBubble`, `ToolGroupHeader`, `ToolRow`, `ComposerCard` | the transcript grouped as the app's rows are (`live`, `shown:`, `.pending`), and the composer |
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
`Screens.all` (`Screen.swift`). Start from `Reference.swift`'s screens (K0–K4); K9 redraws the app's own capture
(`build/ui-audit/main-sidebar-dark.png` from `MainMockupPresentationTests`) to check the kit against the app. Ids are a
letter and number, then a name; ones the iOS screens use cannot be reused. Once a design ships, delete its exploration
screens: the kit draws what shipped.

**The app's captures** to check against come from its presentation tests, run in the test VM (no host focus taken):
`python3 test/vm.py --vm NAME test MainMockupPresentationTests ChatToolGroupingTests ChatPresentationTests
FilesPresentationTests GitCommitsPresentationTests` (more in `DispatchTests/*Presentation*`);
the PNGs land in the run's `build/vm-tests/<run>/build/` (`ui-audit`, `chat-group-validation`, `chat-footer-validation`,
`files-audit`, …). Check a capture's date against the app's commits before trusting it.

**Groups** (`shoot.py mac list` prints each screen's title). `kit` is the reference. `files`, `onboarding`,
`minimal-sidebar`, `sidebar-tone` and `updates` draw what the app ships, except X3 (the strip following the sidebar's
colour) and U2, which were not built. `ladder` and `limits` are explorations of the model picker
and of plan limits. What ships is specified in [mac_ui](../docs/mac_ui.md), not here.

- `landing`, K3, J1 and J3 are the landing page's shots (dispatch.yachts, the `gh-pages` branch): L1 is rendered once per
  scheme for the theme picker, L6 is the app's own `ThemeMakerView`, and shots are cropped 80 pixels on each side to the
  window.
- Render `sidebar-tone` with `--scheme Nord` or another coloured scheme: dispatch-black is near the glass's own tone.
- A stroked `Capsule` comes out offscreen with a flat nub at each end: `PillStroke` (`Screens/ModelLadder.swift`) draws
  the outline in a canvas instead.

## Screens

`shoot.py list` prints the ids by group, and an id's name says what it draws. What the screens show is specified in
[docs/ios.md](../docs/ios.md) and [docs/watch.md](../docs/watch.md); this is what the ids do not say.

| Platform | Ids | Notes |
| --- | --- | --- |
| iPhone | H, F, C, P, A, W, S, G, T, Q, N, Y, M, B | Every tab screen draws the app's header (`Sources/TitleCapsule.swift`). |
| iPhone | H3, C2b | The uncommitted changes are Commits' first row and open as a commit does. |
| iPhone, iPad | F3–F8, I11 | Proposal: editing a file (`Sources/FileEditor.swift`); the Mac's are J4–J9, group `editor`. |
| iPhone | W0–W7 | W1a–c the small stats sheet, W1–W3 the large one, W5–W7 disconnected, plain SSH, Low Power Mode. |
| iPhone | N4a–e | Plan limits in the unfolded working row; c and e an account with a 5-hour window, d and e under 80%. |
| iPhone | Z0–Z3 | Night themes darker than true black, on one chat screen: today, outline, dim fills, red. |
| iPhone | P4, P5 | Exploration: Spaces and Agents switched by the tab bar (P4), or by chips under the app's name (P5). |
| iPhone | L12–L15, L19 | On its side (`Sources/FullHeight.swift`, `Landscape.swift`, `HostStatsLandscape.swift`): `shoot.py rotate landscape`, then `shoot.py all landscape`. |
| iPad | I1–I9 | Landscape, the same target. I6 is Split View at 507 points, the phone's stack. |
| iPad | I10a–e | The sidebar folded to a rail of icons, as the Mac's: c shipped (`PadRail`), the others are explorations. a–c name the spaces three ways, d is touch and hold, e the rail with names beside four panes. |
| iPhone Duo | V1–V8 | `shoot.py all duo`. V4–V6 are the cover screen. |
| Apple Watch | K1–K7 | `Watch/`. K7 is the complication layouts as a note. |

`simctl` has no hinge, so `shoot.py` folds and unfolds the Duo simulator through DeviceHub's hinge buttons
(`hinge.swift`, the accessibility API: the shell running it needs Accessibility access) and shoots the inner screen as
display 3, the cover as the primary display.

## Decisions these screens carry

- Glyphs: Chat is the app's own capsule, `dispatch.chat` (`.fill` lit; drawn with `Image(symbol:)`), Commits
  `clock.arrow.circlepath`. Every agent's tab carries the Chat capsule, a shell the terminal glyph: the agent is not told
  apart by its mark.
- Agent tabs are titled by the conversation's title; the line under it is the current step and time while working, the
  question while waiting, the last message when done.
- Commits are one line each with a continuous two-colour graph; there is no Review mode.
- Host stats are a Stocks-style strip over one 15-minute sparkline; offline, the small sheet shows the connection facts and
  Connect instead.
- Offline hosts gather under an Offline group as header rows only. There is no flat Spaces list and no sort menu; the
  filter is All · Needs you · Agents.
- Bubbles are the app's (`ChatBubble`), with nothing in their corners: times come in on a swipe, steps and duration stay in
  message details, and the working row tells the work.

## Layout of this folder

`Mac/` (the Mac screens: a Swift package, built into `build/mac`), `project.yml` (three targets: `Mockups` for iPhone
and iPad, `MockupsRotate`, `MockupsWatch`; the `.xcodeproj` is generated and ignored), `Sources/` (the iOS screens;
`Chrome.swift` holds the shared pieces, `Data.swift` the fictional repo and hosts), `Rotate/`, `Watch/`, `shoot.py`,
`contact.swift`, `hinge.swift` (the Duo's hinge). Fictional data only: hosts `mba2`, `studio`, `ai`; authors Alex
Rivera, Sam Example, Priya Example.
