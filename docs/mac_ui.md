# Mac interface

What the Mac app shows and how it behaves. The rules behind it that must not break are in
[architecture](architecture.md); exact sizes, delays and colours are constants in the code, and most behaviour is
pinned by tests. The iPhone's interface is in [ios](ios.md). Mockups: [mockups](../mockups/README.md).

## Windows, panes and tabs

- **Layouts.** Single, Side by Side, Stacked, Two Above One, Grid, Grid of Six and Grid of Eight (`LayoutPreset`), from
  the View menu, the layout picker, and ⌃1…4, ⌃6 and ⌃8. A preset moves existing tabs into panes.
  - Each pane goes into the new pane it overlaps most, the focused one first; panes without a place join their tabs to
    the one they overlap most; an empty pane takes a hidden tab of the pane that covered its place
    (`LayoutPreset.arrange`).
  - A space remembers what each preset held when it was last left (`LayoutMemory`), so rows → grid → rows changes
    nothing. A tab the user moved in between stays where it was put.
  - Choosing the layout already shown evens its dividers. A layout that cannot apply beeps and says why
    (`Workspace.layoutRefusal`).
  - Six and eight panes need at least 60 × 24 cells each (`LayoutPreset.fits`). The menus hide a layout that would not
    fit a window filling the screen and disable one that does not fit the window. A layout already applied never
    changes when its room shrinks: its panes get smaller. Nothing listens for displays.
- **Splits.** ⌘D and ⇧⌘D make a new tab in the focused tab's folder, in a new pane beside the focused one, up to four
  panes (`Workspace.splitPane`); in a tmux space the new tab is a server window. View › Merge Panes joins the
  innermost split around the focused pane.
- **Number keys.** With split panes ⌘1…9 focus the panes in reading order. Without, ⌘1…8 select the first eight tabs
  and ⌘9 the last (`Space.tabShortcutNumber`).
- **Closing.** What a close selects is the closed item's neighbor in the order shown: the next one or, for the last,
  the one before (`TabSelection.replacement`). It holds for tabs, server windows, panes and spaces. A tmux
  server's own choice does not move the selection (`TabCloseSelectionTests`).
- **Automatic tab names** (`TerminalTab.displayLabel`, `ContainerTab.displayLabel`, the phone's `MobileTab.label`) take
  the first of: what Files shows while the tab shows it (`FilesTab.tabName`: the file opened in the list's
  place, with its folder; else the folder, also while a selected file previews beside the list; the open commit's
  subject, or "Commits" and the branch); the agent's conversation title; the program's title or the multiplexer's name;
  the folder at a prompt. Antigravity's and Grok's own terminal titles show as the conversation they name. A
  launcher's name (`dispatch-helper launch claude`) shows as the agent, with Chat off too.
- **Where a tab is.** The host by its name in its colour, then the folder's name (`build-box · app`). The folder is the
  tab's live one (`Workspace.liveTab`), never a space's launch folder, and none for a plain SSH tab, whose folder this
  Mac does not know. A folder whose name is the title beside it goes unsaid (`SpaceHoverDetails.distinct`).
- **Tabs look the same on every host.** The strip's glass, titles and buttons take no host colour. The host shows in its
  mark at the strip's start and in the sidebar; with the sidebar hidden, a split's panes and a pane without a strip have a
  2 point edge in the host's colour across their top (`PaneView.edgeTint`).
- **Attention banner.** Under the strip, the first agent waiting outside the active terminal. A click shows it, ⌘J
  steps through the waiting ones, and × hides it until that terminal waits for something new (`AttentionCoordinator`);
  the sidebar's marks stay.
- **Terminal menu.** Right-click opens Copy, Paste, Select All, Open Link and Copy Link, Clear Screen, Split Right and
  Split Down, unless the program reads the mouse, which then gets the click. It has no AutoFill or Services
  (`TerminalView.showContextMenu`). Clear Screen (⌘K) is disabled in the alternate screen and in a tmux tab,
  whose history is the server's.
- **One window.** Its close button, Close Window and Quit (⌥⌘W) detach every space and quit, after the close
  confirmation.

## Sidebar

- **Colour.** `SidebarFill` paints the sidebar in the background the terminal and chat share, only while the scheme is
  as dark or light as the app: the sidebar's text keeps the app's palette, which would otherwise be unreadable. The
  column stays opaque under a translucent terminal. The compact sidebar has icons and no text: it takes every scheme's
  background (`SidebarFill.rail`), and its icons, glass and host colours are the ones for that ground (`Chrome.rail`).
- **Vertical tabs** (Settings › General › Tabs & spaces, `Preferences.verticalTabs`) is presentation only: spaces,
  panes, tabs, layouts and every command work as with strips. No pane has a strip; each pane's mode switch floats at
  its top-right corner.
  - The sidebar always lists every space. The shown space's tabs open under its row in one tray (`SpaceTabsList`,
    `SpaceSidebar.spaceGroup`), a row each, its title on one line. A split has a row per pane or window group: the tab it
    shows, led by the pane's place in the layout, with its ⌘ digit. Only the focused pane lists its other tabs,
    under the one it showed as it took focus, whose row stays put (`PaneLead`); another says "+1", after the most urgent
    mark among them. A server window's panes are lines under its row. With two
    tabs or more the space's row has the layout picker before its shortcut, and while the pointer is over the space or
    its tabs a + before that, New Tab; its room is kept, so nothing shifts. Nautical has both on a line after the tabs. Showing
    another space moves the tray. The rail's tray is the same list as chips.
  - While its tray is open a space's row shows no activity: its tabs' rows carry it.
  - A search lists the spaces alone. In tree order a host's heading has a + under the pointer, New Space
    there; flat order has "+ space" and "+ local" under the list instead.
  - An offline host's heading has one ✕, after its name, that removes the host and its cached spaces from the sidebar
    (`HostInformationButton`); the host's mark at the end only opens its widget.
  - The widget's color row picks the host's color (`HostColorPicker`): one of eight, or No color, which
    draws the host in gray wherever its color shows. Logins on one machine share the choice.
  - Hover on headings comes from an AppKit tracking area (`PointerTracker`): the heading's AppKit controls hide it from
    SwiftUI's `onHover`.
- **Keyboard and VoiceOver** (`SidebarKeyboard`). ⌥⌘S (Navigate › Focus Sidebar), ↓ in the space search or, under Full
  Keyboard Access, Tab gives the list the keyboard. ↑ ↓ move a ring over the spaces and the open one's tabs and open
  nothing, so passing a row never marks it read; → opens a space's tabs, ← goes to a tab's space. Return opens the row and
  hands it the keyboard, Esc hands it back. VoiceOver hears each row passed, which space and tab are selected, and
  the hosts as headings.
- **Sidebar rail.** Dragged under halfway between its rail and its minimum, the sidebar snaps to a rail of discs, one
  per space (`SpaceSidebar.railBody`); dragged out past that point it returns to the column. The column's width is kept
  meanwhile (`WindowState.sidebarRail`). ⌘\ hides and shows either.
  - A window too narrow for the column at its minimum and 420 pt beside it shows the rail whatever was chosen
    (`WindowState.sidebarSqueezed`), and the column at its own width again once there is room. Searching the spaces, or
    the keyboard to the sidebar, needs the column: the window widens for it.
  - A disc shows its host's icon. Where the host has two spaces or more, each of its discs shows the first letter of
    its space's name instead, in the host's colour (`SpaceRailDisc.letter`).
  - A disc keeps a column row's ways: click, drag, drop, the space menu. Its activity is a badge, at the same place
    whether the space is selected or not (`SpaceRailDisc`).
  - With Vertical tabs the selected space's tabs are chips under its disc (`RailTabsTray`), which then carry the badges.
    Disc and chips stand on one ground in the host's colour, a card per pane, the focused pane's lifted. The accent
    fills the focused tab alone; a tab another pane shows is outlined. Under a hairline the layout picker (two tabs or
    more), then New Tab, end them; with the sidebar hidden the picker floats beside the top-right pane's mode switch.
  - Under the pointer a card names the space or tab (`SpaceHoverDetails.rail`), with a ✕ that closes it or detaches a
    server's session. A card's panel never becomes key, and stays while the pointer crosses the gap to it.
  - At the foot one disc stands for the hosts (`RailHostsButton`), with a dot while one is disconnected. Hovering or a
    click shows every host's CPU, memory and disk in a non-activating panel, sampled only while it shows.
  - Beside the rail the content lays out as with the sidebar hidden, with the title row across both. In full screen the
    rail leads with the sidebar toggle, and full screen's edge-reveal button stays hidden, or a second toggle would
    draw over it.
- **Mark as Read and Mute** are in a space's menus: its row's or disc's
  (`SpaceReadItems`), as on the phone's Agents rows.
  - *Mark as Read* shows while the space has something unread and clears that mark: results, programs' done and failed
    reports, bells (`TerminalRuntime.markRead`). Approvals and questions stay.
  - *Mute* leaves the space's row, disc or vessel only the marks of its host and of what waits for the user, beside a
    struck bell. Its results have no banner, sound or place in ⌘J; an approval or question has all of them and the
    Dock badge. Its tabs keep their own marks. Unmuting alerts for nothing that finished meanwhile.
  - The space carries its mute (`Space.muted`) across reconnects and in the saved session. The sessions of a tmux server
    on this Mac are not saved with the spaces and get new ids each launch, so theirs are kept by the server's keys
    (`MutedSessions`).
- **Hover.** Under the pointer a control shows a faint fill in its own shape (`HoverFill`), nothing while disabled. The
  cursor stays the arrow on every control: only links, text and resize handles change it. An action is a button, never
  link-coloured text.

## Chat

- **Composer footer.** One row in words, or one row with every optional item folded at once
  (`ChatView.FooterDensity`). Only a pane too narrow for that takes two rows. A folded item keeps its help and
  shortcut.
- **Quick messages** (`ChatQuickMessageRow`, `ChatQuickMessages`) stand in the composer's footer, between the model and the
  buttons, once the agent has answered and is done: a click sends one as if typed, a right click offers Edit First. They
  take only the room the footer has to spare; what does not fit is in a menu at their end (a bolt alone in a narrow
  pane). Typing and another pane's focus only fade them, so nothing moves for either. Settings › Features › Chat mode ›
  Quick messages turns them off and edits the list. ⌥⌘1…9 send the first nine while the focused pane shows Chat
  (Settings › Keyboard › Number keys › Quick messages, `KeyGroups.messages`); one that cannot be sent now beeps.
- **Model and effort picker.** Two lists, in the agent's order (Pi's by name), with a search field past 15 models.
- **Permission cards.** One waits at the end of the transcript. Answered, it is history: it follows the step it was
  about, or what the agent had last written when it asked, and never the whole turn (`PendingApproval.receiptIndex`,
  the iPhone's too).
- **Reply placeholder.** Half a second after a prompt, once the agent acknowledged it, an empty bubble shows the
  activity where the reply will be, while the footer's dims; one light moves at a time. Scrolled out of view, it hands
  the activity back to the footer. Not for a steered message, with Reduce Motion or in the radio log. In Low Power Mode
  nothing laps (`MotionRate.decorates`).
- **Errors.** What stopped an agent's response is a line with a warning mark, whichever agent it is (a notice the helper
  titles "Error"; Claude Code writes it as a reply): it stands for the reply in notifications and list previews. One
  passed on as a status and JSON reads as one line: the status, the provider's
  first sentence and when to try again. A click shows all of it (`HelperChat.Record.providerError`); on the iPhone a
  tap, and a long press copies it.
- **Steps.** An agent's thoughts and tools are steps of its message, never messages (`ChatItem.isStep`), whichever agent
  wrote them. A thought is a Think row with its headline, and opening the row shows the whole text; the group's header
  counts thoughts apart ("4 steps, 1 thought").
  - Settings' Tool steps is a switch, on by default: while the agent works, the turn's newest group lists its steps. It
    folds 1.2 s after the turn ends, or once the agent takes steps under a newer message. Off, groups stay folded until
    opened.
  - A list shows its newest 4 steps (`ChatStepsShown`); "14 earlier steps" before them lists the rest until the group
    closes. A step the user opened stays listed, and a reader scrolled up keeps the steps they are reading.
  - An opened group with both thoughts and other steps has a brain button in its header: it lists the thoughts alone,
    in every group of the chat, until it is clicked again (`ChatSession.thoughtsOnly`, not kept).
  - A command's row says what the agent said it is for (Claude Code's and Grok's description, Antigravity's `toolSummary`), and
    opening it shows the command. A read, a search or a test run keeps its own label, which says more. Without a
    description (Codex, Pi) the command itself shows, a script handed to an interpreter as its first comment or
    "Python script · 24 lines". A permission card always leads with the command.
  - An opened command and its output share one block, as in a terminal (`ChatCommandBlock`): the command wraps, the output
    scrolls sideways and fades at the right while its lines go on. Closed, a long output shows its first lines, a failed
    command's its last ones under "Show 140 Earlier Lines". Output of several parts, or in Markdown, keeps a part each
    under one Copy.
  - An opened step leaves out what it would repeat: its folder when that is the chat's own (else shown from "~"), and Tool
    details, or either half of it, when the raw input or output says no more than the step (`ToolPresentation.showsRawInput`,
    `showsRawOutput`). An argument shown nowhere else, a result's envelope or an image keeps it. A permission card always
    shows the folder, and the agent's description counts as not shown there.
  - A step's time shows from 5 s, as its group's does.
  - An opened group's step names share one column of 47 points at the default size, so each has a short name that fits it
    (`ToolStepName`): "Review changes" is Diff, "Create task" is "Task  new · …", an MCP tool goes by its server. The full
    name is its tooltip, and shows whole on a step with nothing after it, a running one and one outside a group.
  - A thought that opens a turn stands in for the message: its first 960 characters show until the agent writes one, or
    the user closes it; Show all shows the rest.
  - A diff never opens by itself: its row says the file and the counts.
  - An agent's checklist (Antigravity's steps, Claude Code's and Grok's tasks) opens as a list with a mark per step
    (`ChatChecklist`), on the iPhone too.
  - While the agent works through a checklist it sets whole (Antigravity's steps, Claude Code's `TodoWrite`, Grok's `todo_write`), a line over
    the composer says the step under way and "2 of 5", wherever the transcript is scrolled; a click opens the list above
    it (`ChatChecklistBar`). It leaves as the turn's steps fold. In the message its updates are one step, the newest,
    where it was updated last.
  - Steps go on with the agent's last message, whatever turn they belong to: a turn it starts by itself (a background
    task reported) adds its first steps there, and while it works lists only those. The user's message or a notice in
    between gives them a bubble of their own.
  - A reader scrolled up to the steps keeps them until they are back at the end, and an opened step keeps its group
    open. Reduce Motion, Low Power Mode and turns out of view fold without animation.
- **Typed reveal.** Codex's and Pi's streamed replies type about 0.3 s behind what has arrived,
  faster as more waits, pausing at punctuation, with an accent caret. A Claude Code, Antigravity or Grok message that would
  type within 2 s does so too; a longer one shows at once. Code shows by line and tables by row. Everything else shows
  at once: history, other turns, messages shown again, and everything with Reduce Motion.
- **Message actions.** Right-clicking a message has Copy Message (its Markdown), Reply, Info, and for an agent's message
  Extend Message, which shows it at the chat's whole width; the content never re-wraps while the border moves.
  - A drag selects across a message's blocks as through one text, never into another message (`ChatMessageSelection`).
  - Info (also a click on the message's time) shows who and when, the raw message, the turn's outcome, changes, tokens
    and steps (`ChatMessageDetailsView`). Before macOS 26 the menu has Copy Message and Reply only.
- **Attachments.** While files are dragged over the pane the composer grows to its top (`ChatComposerDropWell`) and
  shows them as chips, the host they go to, or that they pass a message's limit.

### Composer keys

| Key | Does |
| --- | --- |
| ⏎ | Sends in compact mode; a new line in editor mode, except that a one-line agent command is sent |
| ⌥⏎, ⇧⏎ | New line, without changing mode |
| ⌘⏎, ⌃⏎ | Sends from either mode |
| ⌥⌘⏎ | The other send: steer by default, queue when Settings makes ordinary send steer. Holding ⌥⌘ shows it on the button |
| ⏎ or Tab with the command list open | Takes the highlighted command, unless the draft already is it |
| ↑ in an empty compact draft | Selects a queued message: then ⌥⌘⏎ sends it, E edits it, ⌘⌫ deletes it |
| ⌘E, or a multiline paste | Editor mode (in Files ⌘E edits the previewed file) |
| Esc | Leaves a queue selection or edit first. While the agent works, two presses within a second stop it; while idle it leaves editor mode |
| ⇧⌘⏎, ⇧⌘⌫ | Allow Once and Deny the newest pending permission card, from anywhere in the pane |
| ⏎, Esc in a question form | Next, then Send Answers; Skip while nothing is answered |
| ⌃D twice in an empty compact draft | Quits an idle agent and closes the tab ([integrations](integrations.md#tmux)); shows Terminal while it works |
| Tab, ⇧Tab | Indent and outdent the selected lines |

A row under the pointer shows its buttons but takes no keys. The tab and space steps (⌘[ ] and ⇧⌘[ ] by default) and
⌘/ always reach the app; in editor mode only ⌘D and ⌘P stay the editor's
(`ChatEditorTextView.reservesMultilineShortcut`).

## Files and Commits

- **Switching.** The strip's mode button names the mode shown and opens the menu of the four: Terminal, Chat, Files,
  Commits (⌃⌘1…4). ⇧⌘C, ⇧⌘F and ⇧⌘L switch at once; on its own mode each goes back to where Files was entered from
  (`FilesCoordinator.leaveFiles`).
- **Focus.** A click anywhere in an unfocused pane's Files or Commits focuses the pane and still does what it does
  there (`PaneClickFocus`): these are AppKit views whose clicks SwiftUI's taps never see.
- **One view or two** (`FilesView.shape`), Files only. In a space of four panes or more, one view at a time. Otherwise side
  by side from 900 pt wide, the list over its preview when narrower and at least 560 pt tall, else one view. The header's
  toggle and ⌥⌘P override it for the tab wherever both fit (`FilesView.fitsBoth`).
  - Side by side the list takes 35% (320–520 pt) until its divider is dragged; a double-click resets it.
  - With one view, a chosen file shows its preview in the list's place. The header's crumbs then lead down to the file:
    each goes to its level, the mode's name to the list, and esc goes back one. They fold in their middle. A folder's
    crumb lists that folder with what was open in it selected.
  - Files follows the shell's folder until another is chosen; a crumb's right click has Follow the Shell's Folder then.
- **An opened file's bar.** Where the file is on the left (`/` between the parts, the file in the ink), and on the right
  at most three buttons, only what is used file after file: "…", source (Markdown) and Edit. "…" opens what is set once or
  looked up (`FilePreviewInfo`): wrap lines, line numbers; Copy Path (⌥⌘C without opening it); size and date; a Markdown
  file's outline, which goes to a heading rendered or in the source.
  - Between them only what needs a look: a dot for unsaved edits, "Saving…", "Has hidden characters".
  - The Single view button is the list's. With a file open the way back or ⌥⌘P switches.
- **Preview.** Wrapping, line numbers and hidden files (the list header's eye, ⇧⌘.) each hold for the tab. Text whose encoding can be told shows as text with the encoding named; other bytes show as hex.
- **Editing.** The Edit button at the bar's end, ⌘E, or Edit in the list's menu, puts the editor in the text's place on the same rows, for text up to
  2 MB with no line over 100 KB; where it cannot, the button is off and its help says why.
  - While editing the bar ends in Cancel and Save (⌘S, File › Save), with a dot by the name (in the list too) once there
    is something to save. Save is off until then, and while it could not run: the host away, a version on disk to answer
    for, a save running.
  - Leaving unsaved edits for another file, Cancel and ⌘E ask: Save, Don't Save, Cancel. Another folder in the list, an
    empty selection and the tab's other modes keep them without asking. Closing the tab and quitting name the file.
  - A version written by someone else replaces the text at once while nothing is unsaved; else a bar offers Reload or Keep
    Mine. A file that is gone comes back only with Keep Mine and Save.
  - Return keeps the indentation, Tab and ⇧Tab step the file's own (`FileIndent.unit`), ⌘F finds. Nothing is corrected or
    completed. Characters that do not show are kept, and the header says there are some.
- **The list's menu** fits what was clicked (`FilesOutlineController.fill`): a file has Preview and Edit, a folder Open and
  New File, several rows neither; then Copy Path and a host's Copy scp Command; then Download… and this Mac's Reveal in
  Finder. Beside the rows it has only New File. Refresh (⌘R) is a key alone.
- **New File** is in the menu of a folder, beside the rows for the shown folder, and in a crumb's menu. Its name is
  typed in the list; Return makes it and opens the editor, Esc drops it, and a name that will not do says why under the
  list.
- **Markdown preview.** A Markdown file opens rendered, in a column at most 36 em wide; the `</>` button, lit on
  source, switches the tab to source. A heading's chevron folds its section, and the "…" panel lists the headings.
  Find shows every section while it has a query.
- **Copying out.** Copy Path (⌘C: the paths as text, which another Files list pastes as the files), Copy scp Command (a
  host's rows, `FilesScpCommand`), Download…, and Reveal in Finder for this Mac's rows. A drag within a list copies only
  with ⌥; a plain one is refused and says so.
- **A list's tools are with the list** (`FilesSearchSlot`). Files' column header has hidden files and the search before the
  sorts; Commits' header has the search and the filter. ⌘F opens the shown list's.
- **Commits' filter** (`GitLogFilterMenu`). Its glyph alone over the checked-out branch, lit and by name over anything
  else. The current branch, all branches, another branch, or Only tagged commits.
  It is kept with the tab.
- **Commits** (`GitCommitsView`) is one column that opens on the overview: the picked commit unfolds in the history where
  it stands, its message (wrapped to the view, its first lines, More after their last words), then its total over a rule and
  its files. A file's letter stands after its name unless it is only modified. Its one
  header says the repository, the branch and how far it is from its upstream.
  - **Which files** (`GitFilePreview`, the iPhone's and iPad's too). A commit of up to 8 files lists them by folder, under
    Files' folder icon and its path; a folder's only file carries the path. A larger one lists the files it changed most,
    8 in two columns or 5 in one, the folder after the name; what tools write (lock files, Xcode projects, minified code)
    comes last. "Show all 37 files +752 −14" over them lists all by folder. ↑ ↓ and the panel's arrows go through the
    files in the order shown, past the last one too, which then has its row.
  - **A file's code** opens in a panel over the history, which stays where it was (`GitOverviewCode` in `GitCodeWindow`, a window of its own): one gutter, its
    lines wrapped. Its bar says the file's place ("2 of 12") and goes on to the next one, as ↑ ↓ do, and switches
    between the diff and the whole file, the commit's lines marked. esc, ✕ and a click beside it close it. A right click
    copies a hunk, and a file's row its path. From 900 points on the code stands beside the files instead.
  - **Opening.** A commit opens once its files are read, in a quarter of a second at most, and only its title's weight
    changes, so the history moves once.
  - **Who and when.** An open commit's age at the row's end (and its author, where the rows say them) is a glass button
    (`GitEndGlass`): the author's says who made it with their email, who committed it where that was someone else, and the
    signature (`GitCommitInfo`); the age's says when in this Mac's time, "Yesterday at 14:23", a line for when it was
    written and one for when it was committed where that was later. A small line has the author's own time, "8:23 GMT-5",
    where they were in another zone, other than UTC (`GitWhen`). The text in both can be selected, with no button to copy
    it. The line under the title has the hash, a button too, the
    signature and the refs. A signature reads
    "Verified", "Signed · key not certified" or "Checking…", and shows with its commit, never in the log.
  - **Authors** in the rows as the pane has room: initials from 460 points on, names in a wide pane (a column as wide as
    the longest loaded, 100 points at most), where the hash is a button before the author, the signature's glyph one
    between the author and the age (every row leaves its room where the log has a signed commit), and the line under the
    title goes unless a commit has refs. Under 460 points the open commit's line says the author after the hash.
  - **Wide** (`GitCommitsView.wide`, 900 points on). The picked commit's message shows four lines. All its files, or a small
    commit's, fill two to four columns (`GitFolder.columns`): every column starts with a folder, and every file stands under
    its folder's name, a folder's only one too; too few for two columns are a list as in a narrow pane, as wide as one. Once a file is chosen they are one list, as wide as a column,
    with its code beside it (`GitOverviewCode`), and a switch there shows its diff or the whole file. That list stays in sight while the code scrolls by; ↑↓ in it change the
    code.
  - **Main and tags apart** (`GitHistory`). Main's commits stand under its name after the branch's own (`main`, else
    `master`, here or on the remote; `origin/main` where only the remote's is at that commit), and each tag over the commits it was the first to hold; a
    commit made for its tag ("0.1.8", "Release 0.1.8") is that heading itself, with the tag's glyph. Main's own history has only
    the tags; every branch's, a search and the tagged commits are one list, where a row says its tags.
  - **Branches.** A row with another branch on it has the branch's glyph by its age, no name: the open commit says all of
    its branches and tags in words (`GitRefWords`). The checked-out branch has none, as the header says it.
  - **Graph** (`GitRail`, in `GitGraph`'s lanes). Where the history branches each branch has a lane and a colour, and the
    titles move on by a step per lane (five lanes at most, eight in a wide pane). The dots of the branch shown (its first
    parents down; in all branches' history the checked-out one's) say their commits' sizes, another branch's are all
    alike, in its lane's colour. A search and the tagged commits have one line.
  - **Sizes.** A commit's dot on the line of the branch shown (`GitHistoryDot`) is as wide as the square root of its changed lines,
    widest from 10,000 on, cut into added and, from the top, removed; what is not committed is a ring. The line keeps the
    branch's colour. A file's bar (`GitSizeBar`) is full at 200 lines. Numbers stand for the commit's total, and for the
    file under the pointer or opened.
  - **Keys.** ↑ ↓ the commits, → or ⏎ into the files and ← back, ⏎ opens and closes a file, esc goes back a step.
- **Colours.** Files and Commits stand on the terminal scheme's background and take a chosen scheme's colours from it
  (`Chrome.content`, `ChatTheme.scheme`): its foreground for text, dimmer text as far into the background as still reads
  at 4.5:1, its accent, its green for the branch's line. Under Dispatch's own scheme they have the app's palette.
  Added and removed (letters, counts, bars, dots) are the app's own green and red for that side, as a scheme's may be
  alike or swapped; the scheme's in colorblind mode, and in the code of a diff.
- **Uncommitted changes.** Commits' first row, "Not committed", while the working tree has changes and the log shows the
  checked-out branch or all branches. Its files are by folder as a commit's are, a staged one marked; a path changed in
  two areas is listed in each.
