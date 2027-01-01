# Dispatch

Minimal & open-source Mac + iOS terminal with native tmux tabs and chat for coding agents.

- 💬 Chat: for Codex, Claude, Pi, Antigravity & Grok: TUI transforms into GUI. Also via SSH!
- 📁 Files: browse, preview, edit and drag files to and from any host, with git commits and diffs
- 🪟 Native tmux: sessions & windows are spaces and tabs, with real scrolling, search and copy
- 🌐 SSH: spaces grouped by host, live stats, auto-reconnect and an optional mosh-like UDP transport
- 🪶 Fast: GPU-accelerated 0-dependency Swift port of libghostty
- 🔋 Efficient: 1% of CPU core for 20 terminals and five Claude agents idle
- 🔍 Verifiable: reproducible builds, so you can [check a release](docs/releasing.md#checking-a-release) against its source
- 🎨 Liquid Glass design, classic themes and a theme creator

> `brew install --cask paulmillr/tap/dispatch`

![](https://github.com/user-attachments/assets/270c821d-6db7-4cd1-8370-e6583ba41edf)

## Under the hood

- **Every agent works the same way.** Codex, Claude, Pi, Antigravity and Grok share one chat. Queue a message or steer the agent mid-turn, approve commands from a card, answer its questions in a form, or ask something on the side without derailing it. Attach files, switch model and effort, and read changes as proper diffs. Drafts are kept per tab.
- **You always know which machine you're on.** Each SSH host gets its own color and live stats. If the connection drops, Dispatch reconnects on its own.
- **You can talk to it.** Dictate prompts, move around by voice, or have replies read aloud. Choose from three speech engines (Apple, Whisper, Parakeet). They all run on your Mac, so your voice never leaves it.
- **It's still a terminal.** There's one window to keep track of. The tmux ⌃B keys work, and native spaces can use them too. It comes with coding fonts, classic themes and an editor for making your own in OKLCH and P3 color. Kitty graphics are there, but off until you want them.
- **A small Rust helper does the heavy lifting.** It runs on your Mac and, if you allow it, on your SSH hosts: Linux (x86-64 and ARM64) or Apple Silicon Macs. It talks over your normal SSH connection and only opens a UDP port if you turn UDP on. Say no, and plain SSH still works.
- **You don't have to trust our builds.** They're reproducible, so you can build a release yourself and compare.

## Comparison with alternatives

- t3code (etc) isn't terminal-first; it's chat-first. We provide more priority to terminals
- Rex is proprietary and has no Chat Mode or Files Mode, so chats look and feel ugly
- Tern is bloated (look at their settings) and sends a lot of data away to their servers
- iTerm2 is old, too bloated (look at their settings), with outdated design, and slow
- Ghostty/Apple Terminal have no productivity-focused features

## Building

Single command:

    ./build.sh --release --run

It needs xcode, xcode needs apple id; easiest way to install xcode: `brew install xcodes; xcodes install 27.2`.

## License

The MIT License (MIT)

Copyright (c) 2026 Paul Miller (https://paulmillr.com)

