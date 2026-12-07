"""A participant's terminal: a tmux pane on its machine, driven and read through a control-mode client."""

import itertools
import os
import re
import select
import subprocess
import threading
import unicodedata

from net import ROOT, suffix

SIZE = ("120", "40")  # agents' TUIs need room; the same pane for every transport
ANSWER = 30  # seconds a tmux command may take; tmux answers in milliseconds, this only catches one that never does
MARK = "\ue000"  # a private-use character the screen shows where the cursor is


def marked(rows, x, y):
    """The rows as one text, MARK at the cursor (column x of row y; tmux prints a wide character once for its two
    columns), trailing blanks dropped: text alone cannot tell a typed space from a blank cell, the cursor past it can."""
    row = rows[y] + " " * x  # the cursor may stand past the row's last printed cell
    starts = itertools.accumulate((2 if unicodedata.east_asian_width(char) in "WF" else 0 if unicodedata.combining(char)
                                   else 1 for char in row), initial=0)
    at = next(index for index, column in enumerate(starts) if column >= x)
    lines = [*rows[:y], row[:at] + MARK + row[at:], *rows[y + 1:]]
    return "\n".join(line.rstrip() for line in lines)


KEYS = {"Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right"}  # tmux key names; other items are text


class Tmux:
    """The client's terminal: a tmux pane of fixed size running the transport, read and typed into through one
    control-mode client (each command one round trip)."""

    def __init__(self, bed, command, who=0, side="client"):
        socket_path, conf = ROOT / side / f"tmux{suffix(who)}.sock", ROOT / side / f"tmux{suffix(who)}.conf"
        self.who = who
        capture = []
        if bed.record:
            directory = bed.record / f"frontend-{who}"
            directory.mkdir(exist_ok=True)
            capture = ["env", f"DISPATCH_CAPTURE={directory / 'system-%p.rpl.zst'}"]
        # history-limit: a burst's 20000 lines must fit to be counted (tmux keeps 2000 by default).
        conf.write_text("set -g remain-on-exit on\nset -g default-terminal xterm-256color\nset -g history-limit 50000\n")
        # `; exit`: the shell stays the pane's process and the transport its child. tmux resumes a stopped pane
        # process at once, so a sleep event could never freeze a client the shell had exec'd into.
        bed.user(side, [*capture, "tmux", "-S", socket_path, "-f", conf, "new-session", "-d", "-s", "bed", "-x", SIZE[0],
                        "-y", SIZE[1], f"{command}; exit"]).wait()
        # no-output from the attach on: tmux 3.5a once applied a later `refresh-client -f no-output` but never answered it
        self.client = bed.user(side, ["tmux", "-S", socket_path, "-C", "attach", "-f", "no-output", "-t", "bed"],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.out, self.pending = self.client.stdout.fileno(), b""
        self.reply()  # the attach's own block
        # A control client sets no size of its own (tmux 3.5a's `window-size manual` would crash the server).
        if self("display-message", "-p", "-t", "bed", "#{window_width}x#{window_height}") != ["x".join(SIZE)]:
            raise RuntimeError("the control client resized the pane")
        self.size = [int(value) for value in SIZE]
        bed.note(size=self.size, who=who)
        self.watch(bed, side, socket_path, who)

    def resize(self, bed, size):
        """The terminal takes this size, as a person's window would (`resize-window` with this control client
        attached works on tmux 3.5a)."""
        if size != self.size:
            self("resize-window", "-t", "bed", "-x", str(size[0]), "-y", str(size[1]))
            self.size = size
            bed.note(size=size, who=self.who)

    def reply(self):
        """The lines of the next command's answer. A tmux that stops answering ends the run with an error instead of
        hanging it (read raw: a buffered reader could hold lines a select on the pipe would not see)."""
        lines, tag = [], None
        while True:
            while b"\n" not in self.pending:
                if not select.select([self.out], [], [], ANSWER)[0]:
                    raise RuntimeError(f"tmux did not answer within {ANSWER} s")
                chunk = os.read(self.out, 65536)
                if not chunk:
                    raise RuntimeError("tmux control client ended")
                self.pending += chunk
            raw, self.pending = self.pending.split(b"\n", 1)
            line = raw.decode(errors="replace")
            words = line.split()
            if tag is None and words[:1] == ["%begin"]:
                lines, tag = [], words[1:3]
            elif tag is not None and words[:1] in [["%end"], ["%error"]] and words[1:3] == tag:  # a row may start "%end"
                if words[0] == "%error":
                    raise RuntimeError("tmux: " + "\n".join(lines))
                return lines
            elif tag is not None:
                lines.append(line)

    def __call__(self, *words):
        self.client.stdin.write((" ".join(word if re.fullmatch(r"[\w%./:=,@+-]+", word) else f"'{word}'"
                                          for word in words) + "\n").encode())
        self.client.stdin.flush()
        return self.reply()

    def send(self, keys):
        for key in keys:
            if key in KEYS or re.fullmatch(r"C-[a-z]", key):
                self("send-keys", "-t", "bed", key)
            else:
                self("send-keys", "-t", "bed", "-H", *(f"{byte:02x}" for byte in key.encode()))

    def screen(self):
        """The visible rows with MARK at the cursor (`marked`)."""
        x, y = self("display-message", "-p", "-t", "bed", "#{cursor_x} #{cursor_y}")[0].split()
        return marked(self("capture-pane", "-p", "-t", "bed"), int(x), int(y))

    def history(self):
        """Everything the pane holds, scrolled-off lines first, wrapped lines joined."""
        return self("capture-pane", "-p", "-J", "-S", "-", "-E", "-", "-t", "bed")

    def dead(self):
        return self("display-message", "-p", "-t", "bed", "#{pane_dead}") == ["1"]

    def watch(self, bed, side, socket_path, who):
        """Into the timeline (with a record), each screen a participant's terminal shows: its own control client
        asks for one after the pane's output, one at a time (output meanwhile asks again), kept when anything
        changed."""
        if not bed.record:
            return
        client = bed.user(side, ["tmux", "-S", socket_path, "-C", "attach", "-t", "bed"],
                           stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        ask = b"capture-pane -p -e -t bed\ndisplay-message -p -t bed " \
              b"'#{pane_width} #{pane_height} #{cursor_x} #{cursor_y} #{cursor_flag} #{keypad_cursor_flag} #{pane_title}'\n"

        def loop():
            blocks, lines, asked, wanted, last, tag = [], None, False, True, None, None
            for raw in client.stdout:
                line = raw.decode(errors="replace").rstrip("\n")
                if lines is None and line.startswith("%begin"):
                    lines, tag = [], line.split()[1:3]  # its %end repeats these: a row may start with "%end"
                elif lines is not None and line.split()[:1] in [["%end"], ["%error"]] and line.split()[1:3] == tag:
                    blocks, lines = blocks + [lines], None
                elif lines is not None:
                    lines.append(line)
                wanted |= line.startswith("%output")
                if len(blocks) == 3:  # the attach's own block, then each ask's two
                    width, height, x, y, visible, keypad, title = blocks[2][0].split(" ", 6)
                    screen = {"size": [int(width), int(height)], "cursor": [int(x), int(y)], "visible": visible == "1",
                              "keypad": keypad == "1", "title": title, "rows": blocks[1]}
                    if screen != last:
                        bed.note(screen=screen, who=who)
                    blocks, asked, last = blocks[:1], False, screen
                if wanted and not asked and blocks:
                    try:
                        client.stdin.write(ask)
                        client.stdin.flush()
                    except OSError:  # the bed is going down
                        return
                    asked, wanted = True, False
        bed.threads.append(threading.Thread(target=loop, daemon=True))  # a failed bed never reaches `down`
        bed.threads[-1].start()
