# Session fixtures

Written by `sessions.py` with the record tool (`record/`); do not edit. Each is a real program run in a 120x40 pty, the
term crate's terminal answering its queries, typed into at a person's pace (120 ms a key unless a step sets another;
the random sessions 15 to 250 ms), in a world of its own: a fresh home, user `user` on host `hostname` in every
prompt, TZ=UTC, C.UTF-8. `sessions.py` holds every command and step; the random sessions' steps come from fixed seeds
(the same steps every run). A re-recording is a new recording (timing differs), not a byte-equal copy.

Format (`src/session.rs`): a `command` line, then records `KIND N MICROSECONDS` and N bytes: `out` (the program's
output), `key` (typed), `secret` (typed into a prompt that does not echo), `reply` (the terminal's answer to a query),
`other` (typed by a second client of the same tmux session), `wait` (the screen showed this text; the keys after it
were typed once it did); `size COLUMNS ROWS MICROSECONDS`.

Programs (Debian packages): bash 5.2.37, dash 0.5.12, zsh 5.9, fish 4.0.2, python3 3.13.5 (its new REPL), vim 9.1.1230
(`-u NONE -N`), nano 8.4 (`--ignorercfiles`), whiptail 0.52.25, openssl 3.5.7, tmux 3.5a.

| fixture                                                         | what it exercises                                                                                                                                                                                                                                                                                                          |
| --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| bash-edit                                                       | typing at the end of a line, cursor keys and an insert in the middle, Delete, wide characters (CJK, emoji), history                                                                                                                                                                                                        |
| wide                                                            | wide characters (CJK, emoji) among narrow ones in bash: typed at the end, inserted, crossed by Left, Right, Backspace and Delete; a combining mark typed alone; a pasted emoji whose width terminals' tables disagree on; lines typed past the right edge, a wide character reaching it with one and with two columns left |
| bash-secret                                                     | prompts that do not echo between commands that do: `read -s`, Python's getpass, `openssl passwd`; `cat` (the tty echoes)                                                                                                                                                                                                   |
| whiptail                                                        | a password box that echoes `*` for each character                                                                                                                                                                                                                                                                          |
| zsh                                                             | zsh without a configuration: an insert in the middle, Ctrl-E                                                                                                                                                                                                                                                               |
| fish                                                            | autosuggestions from history right of the cursor                                                                                                                                                                                                                                                                           |
| dash                                                            | no line editor: the tty's canonical mode echoes                                                                                                                                                                                                                                                                            |
| python                                                          | Python 3.13's REPL                                                                                                                                                                                                                                                                                                         |
| vim                                                             | insert mode: typing, cursor keys, an insert, Escape, a command                                                                                                                                                                                                                                                             |
| nano                                                            | typing, cursor keys, an insert, its save prompt                                                                                                                                                                                                                                                                            |
| tmux                                                            | two panes (typing in each, switching), a second client typing into the same line                                                                                                                                                                                                                                           |
| fuzz-bash, fuzz-zsh, fuzz-fish, fuzz-python, fuzz-cat, fuzz-vim | random keys (text, wide characters, Backspace, Delete, cursor keys, Home, End, Enter) into line editors that run nothing: `read -e`, `vared`, fish's `read`, `input()` without readline, `cat`, vim's insert mode                                                                                                          |

## Agents (derived)

Written by `apps.py` from the term crate's recordings of agents in ordinary use (helper/term/fixtures/apps/, their
provenance: helper/term/fixtures/apps/apps.md); do not edit. Those hold the order of keys and output, not their times:
keys are placed 60 ms apart (the pace they were typed at), each read of output 1 ms after what it follows, the
terminal's replies 0.1 ms after. How late an agent really echoes is measured in the bed, not here.

| fixture            | source                                    | SHA-256 of the source                                            |
| ------------------ | ----------------------------------------- | ---------------------------------------------------------------- |
| app-codex.session  | helper/term/fixtures/apps/codex.stream  | d974b266206401cc9ba301959ce6c9da2e1aab0e0263304fe0eafa32a93c9f14 |
| app-claude.session | helper/term/fixtures/apps/claude.stream | ff5f949ecabfb265601ff60dc1ba7bf990c4988bfa43fd0e40acee7da3a83135 |
| app-pi.session     | helper/term/fixtures/apps/pi.stream     | 119778809b5e2845e877f6997f4b8681d381a977e774cc6c98a5a8f05b38dbf0 |

## Command lines and shared input

Recorded by the same `sessions.py` / `record/` tools (steps are in `SESSIONS`), at 120×40. Bash 5.2.37,
tmux 3.5a, GNU Midnight Commander 4.8.33 (`mc -u`: no subshell); a second real tmux client supplies `other` keys.
mc uses TERM=vt100, including inside tmux, so it does not emit private host/user/cwd metadata in xterm title or cwd
sequences. Output and keys are unmodified program bytes; the generator's private-name check runs before publishing.

| fixture | scenario | SHA-256 of the fixture |
| --- | --- | --- |
| mc.session | command line past the visible edge, repeated left/right and inserts, then a fresh command | cf1ef8c82760817cf7a2cf46693d74747c42b34109fd142c8808e29b449495c6 |
| shared-bash.session | two real clients edit the same command line, then clear it and run a fresh command | 84a53553e8be71450b1683293300647d7773394bc797dfb28d6b1a18abf57e6c |
| shared-mc.session | mc in one half of a split tmux window; repeated edge edits and a second real client typing on that line | 4cf606645921508dfb20bcc090b120e5b1cdb7419fd3f72291efff193514b0bf |
| padding-bash.session | bash prompt; narrow and CJK input, 24 Backspaces, more text, 24 Backspaces, then a fresh command | 7c6ff895fd661d415b2903f1b8f49c2c083dd699a88c54d65a3740de19fadc7b |
| padding-mc.session | mc command field; the same repeated deletion through the start of the field | 065e92787673222a0cce8abbb90219704dd45a88c415b0f5d8137cae76fbb5f7 |

The padding sessions use bash 5.2.37 and mc 4.8.33, recorded by `sessions.py` / `record/` with the same isolation and
unmodified-byte checks. `padding-mc` also uses TERM=vt100.
