# Cases

Observed stock mosh 1.4.0 behavior (stock mosh-server, stock mosh-client 1.4.0 in tmux 3.5a, `LANG=C.UTF-8`) for
reduced inputs, from black-box captures; data only.

- `E1.json`: a stock client's outer terminal row shifts where the client's character widths (its C library's
  `wcwidth`) and the outer terminal's disagree; later partial updates leave stale glyphs until a repaint. Happens with a
  stock server too.
- `E2.json`: for program output with a joined emoji, a flag, VS16 and a skin-tone modifier, a stock server sends every
  code point the program printed, in order, one cell each (zero-width ones attached to the cell before).
