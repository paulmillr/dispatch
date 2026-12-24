# Test bed results: ssh vs mosh

What the bed (`helper/bed`: rootless Linux namespaces, profiles and steps in `cases.json`) has shown. Nothing
generates or checks this file. The numbers are from stock ssh and stock mosh 1.4.0, 3 runs per case; Dispatch's helper
transports (`helper`, `helper-ssh`) have no row here.

How to read them: times run from the moment a key is sent until its effect shows on the client's screen, as median /
p95. "Typing" is printable keys 150 ms apart. "Server rendering" is keys only the server can draw (menus, history, a
command's output), one at a time. "Burst" is 20,000 lines until the last one shows. The p95 of typing in a shell is
about 150 ms too high in every column: the bed then saw a typed space only with the next key.

| profile | typing in a shell, ssh | mosh | server rendering, ssh | mosh | burst, ssh | mosh |
| --- | --- | --- | --- | --- | --- | --- |
| clean | 16 / 155 ms | 10 / 161 ms | 29 / 240 ms | 21 / 219 ms | 0.1 s | 0.1 s |
| 3g-like (150 ms round trip) | 164 / 307 ms | 5 / 161 ms | 176 / 238 ms | 193 / 293 ms | 1.3 s | 0.3 s |
| high-latency (500 ms) | 515 / 700 ms | 5 / 608 ms | 520 / 545 ms | 588 / 692 ms | 1.5 s | 0.8 s |
| packet-loss (10% each way) | 120 / 424 ms | 5 / 155 ms | 90 / 278 ms | 63 / 398 ms | 2.7 s | 0.1 s |
| unstable (15% loss, jitter) | 632 / 2743 ms | 5 / 155 ms | 315 / 2554 ms | 165 / 739 ms | 8.2 s | 0.3 s |

- **Loss is what separates them.** ssh stalls for seconds while TCP backs off. On a clean or merely slow link, keys
  the server must draw take about a round trip over either.
- **A burst over mosh means the screen is current**, not that the output arrived: mosh sends only the visible screen,
  so the client's scrollback holds 37 of the 20,000 lines on every profile. ssh delivers all of them.
- **Ctrl-C during a flood** (`yes`, then a new command) costs one round trip over mosh. Over ssh it took 1.7 s
  (median) on a link with deep queues, since every byte already written must be delivered first.
- **Outages.** The first key typed as the link dies is echoed after 65 s over ssh and 47 s over mosh for a 45 s
  blackout, 127 s and 92 s for a 90 s one. When the client's address changes, ssh dies and mosh continues within 0.2
  s.
- **Prediction.** Stock mosh draws a key only after the server confirmed an earlier one within 50 ms of delivering it.
  Agent TUIs that draw later keep it off from about 150 ms of round trip on. It does not predict wide characters.
- **Batched keys are a paste to an agent.** On `devtools-fast-3g` stock mosh's client sent the last keys and Enter
  together, codex in herdr took them as a paste, and Enter became a newline: the prompt was never submitted.
- **Two clients on one tmux session**: a client's bad link does not slow the other, since tmux writes to each
  separately.
- **Dispatch's mosh-compatible client and server** (`ssp-client`, `ssp-server`, `ssp`; `helper/interop`) were within
  run-to-run noise of stock outside typing. Two findings against stock are open: on `unstable`, a stock client's local
  echo engaged less with our server (9 of 60 keys, against 31), and one codex reply in herdr over `lossy-wifi` never
  showed (1 run of 3).
- **Against the mosh paper's loss test** (`paper-loss`: 100 ms round trip, 29% loss each way) the shape is the same: a
  median of 1.08 s over ssh and 156 ms over mosh without local echo.
