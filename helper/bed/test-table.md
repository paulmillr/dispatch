# Test bed results: ssh vs mosh

Measured with `bed/` (rootless Linux namespaces: client, router, server; the router shapes the link per profile in
`bed/cases.json`). The router is now a NAT, as at home or on a carrier (the client behind it, the server sees the
router's address); the tables below were measured with it as a plain bridge, and the NAT gives the same numbers
(checked on `clean` and `high-latency`). `nat-idle` and `nat-sleep` were measured with the NAT, in the shell only (`nat-sleep` again after a bed fix: tmux used to resume the stopped client within about 10 ms, so it never really slept; now it does, and mosh's first key after waking takes up to 0.9 s while ssh stays stuck as before). 3 runs per case; typing and navigation give one sample per key. Times are from the moment a key is
sent until its effect shows on the client's screen.

- **Typing**: printable keys at 150 ms apart (a person typing); mosh may draw them locally (prediction). Earlier
  the bed read screens as text only, so a typed space counted as shown only when the next key
  showed: shell typing p95s in tables measured before then are about one key interval (~150 ms) too high, for every
  transport alike. The bed now marks the cursor (clean shell typing, mosh: 10 / 161 ms before, 11 / 16 after).
- **Server rendering**: keys only the server can draw (menu, arrow navigation, closing a menu, shell history, a
  command's output); one key at a time, waiting for each effect.
- **Output**: a 20000-line burst until its last line shows. For mosh this means the screen is current, not that the
  output arrived: mosh sends only the visible screen, so the client's scrollback holds 37 of the 20000 lines (the last
  screen) on every profile, `clean` included; ssh delivers all 20000 (see "Delivered lines").
- **Outages**: the first key typed as the link dies, until it is echoed.
- `mosh-nopredict` is mosh with `--predict=never`: mosh's own rendering path, without local echo.
- The network profiles ran 9 beds at once (one physical core per bed, client and server on its two threads); `clean`
  ran alone. CPU-bound steps (bursts, starts) are a little slower in parallel; network delays dominate there.

Notes:

- mosh shows a prediction only after the server confirmed an earlier one, and the server judges a prediction 50 ms
  after delivering the key. Agent TUIs that draw a typed character later, or treat keys arriving together as a paste,
  keep mosh's prediction off from ~150 ms round trip on; a plain shell always gets it.
- Over mosh, codex inside herdr on `devtools-fast-3g` failed to submit its prompt in 3 of 3 runs: mosh's client batches
  the last keys and Enter (it sends at most every ~RTT/2, up to 250 ms), and codex takes the batch as a paste, so
  Enter becomes a newline.
- ssh dies on `roam` (the client's address changes); mosh continues.

## Typing in a shell (per key, median / p95 ms)

| profile          | ssh         | mosh       | mosh-nopredict |
| ---------------- | ----------- | ---------- | -------------- |
| clean            | 16 / 155    | 10 / 161   | 10 / 161       |
| spec-example     | 518 / 1414  | 5 / 212    | 268 / 424      |
| devtools-slow-3g | 2922 / 3822 | 744 / 2094 | 2200 / 2491    |
| devtools-fast-3g | 578 / 837   | 5 / 673    | 774 / 972      |
| devtools-slow-4g | 165 / 306   | 5 / 166    | 203 / 318      |
| 3g-like          | 164 / 307   | 5 / 161    | 197 / 311      |
| 4g-like          | 52 / 196    | 5 / 150    | 52 / 202       |
| high-latency     | 515 / 700   | 5 / 608    | 708 / 856      |
| packet-loss      | 120 / 424   | 5 / 155    | 68 / 254       |
| unstable         | 632 / 2743  | 5 / 155    | 160 / 378      |
| blackout-45s     | 52 / 192    | 5 / 151    | 63 / 223       |
| blackout-90s     | 52 / 191    | 5 / 155    | 54 / 223       |
| roam             | 52 / 197    | 5 / 155    | 52 / 202       |

## Typing in agents: codex, claude, pi, codex in tmux, codex in herdr (per key, median / p95 ms)

| profile          | ssh         | mosh        | mosh-nopredict |
| ---------------- | ----------- | ----------- | -------------- |
| clean            | 31 / 42     | 31 / 42     | 31 / 37        |
| spec-example     | 547 / 1703  | 256 / 324   | 281 / 360      |
| devtools-slow-3g | 2036 / 2049 | 2094 / 2291 | 2187 / 2334    |
| devtools-fast-3g | 592 / 607   | 684 / 877   | 745 / 887      |
| devtools-slow-4g | 181 / 195   | 191 / 248   | 213 / 249      |
| 3g-like          | 183 / 195   | 188 / 246   | 208 / 246      |
| 4g-like          | 70 / 85     | 5 / 78      | 73 / 84        |
| high-latency     | 530 / 542   | 648 / 798   | 672 / 803      |
| packet-loss      | 137 / 943   | 5 / 102     | 73 / 219       |
| unstable         | 358 / 1247  | 117 / 401   | 189 / 550      |
| blackout-45s     | 68 / 83     | 5 / 78      | 73 / 83        |
| blackout-90s     | 69 / 84     | 5 / 75      | 73 / 75        |
| roam             | 68 / 83     | 5 / 76      | 73 / 80        |

## Server rendering: menu, navigation, close, history, command (per key, median / p95 ms)

| profile          | ssh         | mosh        | mosh-nopredict |
| ---------------- | ----------- | ----------- | -------------- |
| clean            | 29 / 240    | 21 / 219    | 21 / 225       |
| spec-example     | 389 / 1474  | 294 / 928   | 292 / 786      |
| devtools-slow-3g | 2030 / 2145 | 2097 / 2209 | 2096 / 2208    |
| devtools-fast-3g | 586 / 628   | 588 / 712   | 589 / 746      |
| devtools-slow-4g | 178 / 250   | 182 / 254   | 181 / 280      |
| 3g-like          | 176 / 238   | 193 / 293   | 188 / 264      |
| 4g-like          | 63 / 245    | 62 / 195    | 58 / 210       |
| high-latency     | 520 / 545   | 588 / 692   | 584 / 696      |
| packet-loss      | 90 / 278    | 63 / 398    | 63 / 292       |
| unstable         | 315 / 2554  | 165 / 739   | 165 / 651      |
| blackout-45s     | 64 / 245    | 58 / 212    | 53 / 203       |
| blackout-90s     | 67 / 267    | 59 / 206    | 58 / 204       |
| roam             | 63 / 250    | 58 / 193    | 53 / 204       |

## Output: 20000-line burst in a shell until its last line shows (median / p95)

| profile          | ssh             | mosh          | mosh-nopredict |
| ---------------- | --------------- | ------------- | -------------- |
| clean            | 0.1 s / 0.1 s   | 0.1 s / 0.1 s | 0.1 s / 0.1 s  |
| spec-example     | 14.0 s / 14.1 s | 0.3 s / 0.3 s | 0.5 s / 0.6 s  |
| devtools-slow-3g | 8.1 s / 8.2 s   | 2.1 s / 2.1 s | 2.3 s / 2.6 s  |
| devtools-fast-3g | 2.2 s / 2.3 s   | 0.8 s / 1.1 s | 0.8 s / 0.8 s  |
| devtools-slow-4g | 1.3 s / 1.3 s   | 0.4 s / 0.4 s | 0.3 s / 0.4 s  |
| 3g-like          | 1.3 s / 1.3 s   | 0.3 s / 0.3 s | 0.3 s / 0.3 s  |
| 4g-like          | 0.3 s / 0.3 s   | 0.1 s / 0.1 s | 0.2 s / 0.2 s  |
| high-latency     | 1.5 s / 2.0 s   | 0.8 s / 1.0 s | 0.8 s / 0.8 s  |
| packet-loss      | 2.7 s / 3.5 s   | 0.1 s / 0.1 s | 0.1 s / 0.1 s  |
| unstable         | 8.2 s / 16.8 s  | 0.3 s / 0.7 s | 0.2 s / 0.6 s  |
| blackout-45s     | 0.2 s / 0.2 s   | 0.1 s / 0.1 s | 0.1 s / 0.1 s  |
| blackout-90s     | 0.2 s / 0.2 s   | 0.1 s / 0.1 s | 0.1 s / 0.1 s  |
| roam             | 0.2 s / 0.2 s   | 0.1 s / 0.1 s | 0.1 s / 0.1 s  |

## Delivered lines: of the burst's 20000 lines, how many the client's scrollback holds (median of 3 runs)

| profile          | ssh   | mosh | mosh-nopredict |
| ---------------- | ----- | ---- | -------------- |
| clean            | 20000 | 37   | 37             |
| spec-example     | 20000 | 37   | 37             |
| devtools-slow-3g | 20000 | 37   | 37             |
| devtools-fast-3g | 20000 | 37   | 37             |
| devtools-slow-4g | 20000 | 37   | 37             |
| 3g-like          | 20000 | 37   | 37             |
| 4g-like          | 20000 | 37   | 37             |
| high-latency     | 20000 | 37   | 37             |
| packet-loss      | 20000 | 37   | 37             |
| unstable         | 20000 | 37   | 37             |
| blackout-45s     | 20000 | 37   | 37             |
| blackout-90s     | 20000 | 37   | 37             |
| roam             | 20000 | 37   | 37             |

## Output: agent reply to a prompt (median / p95 ms)

| profile          | ssh         | mosh        | mosh-nopredict |
| ---------------- | ----------- | ----------- | -------------- |
| clean            | 230 / 341   | 224 / 365   | 230 / 393      |
| spec-example     | 707 / 2450  | 559 / 1064  | 557 / 731      |
| devtools-slow-3g | 2234 / 2382 | 2465 / 2558 | 2467 / 2761    |
| devtools-fast-3g | 794 / 884   | 1062 / 1273 | 1022 / 1322    |
| devtools-slow-4g | 382 / 562   | 416 / 588   | 416 / 549      |
| 3g-like          | 382 / 491   | 411 / 531   | 412 / 562      |
| 4g-like          | 269 / 433   | 267 / 435   | 266 / 414      |
| high-latency     | 733 / 804   | 955 / 1172  | 956 / 1254     |
| packet-loss      | 319 / 408   | 266 / 390   | 271 / 520      |
| unstable         | 750 / 2365  | 380 / 848   | 442 / 1016     |
| blackout-45s     | 271 / 389   | 266 / 399   | 264 / 410      |
| blackout-90s     | 268 / 389   | 267 / 410   | 266 / 427      |
| roam             | 275 / 394   | 280 / 461   | 266 / 402      |

## Connect and start: shell login (median / p95)

| profile          | ssh             | mosh            | mosh-nopredict  |
| ---------------- | --------------- | --------------- | --------------- |
| clean            | 0.1 s / 0.1 s   | 0.4 s / 0.5 s   | 0.4 s / 0.5 s   |
| spec-example     | 5.3 s / 20.1 s  | 5.1 s / 8.1 s   | 6.5 s / 11.0 s  |
| devtools-slow-3g | 22.3 s / 22.3 s | 24.6 s / 24.6 s | 24.6 s / 24.6 s |
| devtools-fast-3g | 6.4 s / 6.4 s   | 7.2 s / 7.3 s   | 7.3 s / 7.3 s   |
| devtools-slow-4g | 1.8 s / 1.8 s   | 2.3 s / 2.4 s   | 2.3 s / 2.4 s   |
| 3g-like          | 1.8 s / 1.8 s   | 2.3 s / 2.3 s   | 2.3 s / 2.3 s   |
| 4g-like          | 0.6 s / 0.6 s   | 0.9 s / 1.0 s   | 0.9 s / 0.9 s   |
| high-latency     | 5.6 s / 5.6 s   | 6.4 s / 6.5 s   | 6.4 s / 6.5 s   |
| packet-loss      | 4.4 s / 6.8 s   | 3.4 s / 3.9 s   | 3.0 s / 9.1 s   |
| unstable         | 3.0 s / 3.8 s   | 4.7 s / 8.1 s   | 3.2 s / 4.5 s   |
| blackout-45s     | 0.5 s / 0.5 s   | 0.9 s / 0.9 s   | 0.9 s / 0.9 s   |
| blackout-90s     | 0.5 s / 0.6 s   | 0.9 s / 0.9 s   | 0.9 s / 0.9 s   |
| roam             | 0.5 s / 0.5 s   | 0.9 s / 0.9 s   | 0.9 s / 0.9 s   |

## Stuck and dropped

Per profile and transport, every step of every run: steps that never completed (nothing shown before the step's timeout, or the connection ended; the steps after one are skipped), and for interactive keys only (typing, navigation, menus, shell history, commands; not connecting, bursts or agent replies): keys that took more than 1 s and the longest wait for one key.

| profile          | transport      | steps never completed | keys over 1 s | longest key |
| ---------------- | -------------- | --------------------- | ------------- | ----------- |
| clean            | ssh            | 0 of 105              | 0 of 303      | 0.3 s       |
| clean            | mosh           | 0 of 105              | 0 of 303      | 0.2 s       |
| clean            | mosh-nopredict | 0 of 105              | 0 of 303      | 0.2 s       |
| spec-example     | ssh            | 0 of 105              | 53 of 303     | 2.2 s       |
| spec-example     | mosh           | 0 of 105              | 2 of 303      | 1.0 s       |
| spec-example     | mosh-nopredict | 0 of 105              | 0 of 303      | 1.0 s       |
| devtools-slow-3g | ssh            | 0 of 105              | 303 of 303    | 3.8 s       |
| devtools-slow-3g | mosh           | 0 of 105              | 261 of 303    | 2.4 s       |
| devtools-slow-3g | mosh-nopredict | 0 of 105              | 303 of 303    | 2.5 s       |
| devtools-fast-3g | ssh            | 0 of 105              | 0 of 303      | 0.8 s       |
| devtools-fast-3g | mosh           | 3 of 105              | 0 of 303      | 0.9 s       |
| devtools-fast-3g | mosh-nopredict | 0 of 105              | 0 of 303      | 1.0 s       |
| devtools-slow-4g | ssh            | 0 of 105              | 0 of 303      | 0.3 s       |
| devtools-slow-4g | mosh           | 0 of 105              | 0 of 303      | 0.3 s       |
| devtools-slow-4g | mosh-nopredict | 0 of 105              | 0 of 303      | 0.4 s       |
| 3g-like          | ssh            | 0 of 105              | 0 of 303      | 0.3 s       |
| 3g-like          | mosh           | 0 of 105              | 0 of 303      | 0.3 s       |
| 3g-like          | mosh-nopredict | 0 of 105              | 0 of 303      | 0.3 s       |
| 4g-like          | ssh            | 0 of 105              | 0 of 303      | 0.3 s       |
| 4g-like          | mosh           | 0 of 105              | 0 of 303      | 0.2 s       |
| 4g-like          | mosh-nopredict | 0 of 105              | 0 of 303      | 0.2 s       |
| high-latency     | ssh            | 0 of 105              | 0 of 303      | 0.7 s       |
| high-latency     | mosh           | 0 of 105              | 0 of 303      | 0.9 s       |
| high-latency     | mosh-nopredict | 0 of 105              | 0 of 303      | 0.9 s       |
| packet-loss      | ssh            | 0 of 105              | 5 of 303      | 1.2 s       |
| packet-loss      | mosh           | 0 of 105              | 0 of 303      | 0.5 s       |
| packet-loss      | mosh-nopredict | 0 of 105              | 0 of 303      | 0.4 s       |
| unstable         | ssh            | 0 of 105              | 48 of 303     | 4.2 s       |
| unstable         | mosh           | 0 of 105              | 1 of 303      | 1.4 s       |
| unstable         | mosh-nopredict | 0 of 105              | 1 of 303      | 1.0 s       |
| blackout-45s     | ssh            | 0 of 192              | 72 of 606     | 77.1 s      |
| blackout-45s     | mosh           | 0 of 192              | 72 of 606     | 47.3 s      |
| blackout-45s     | mosh-nopredict | 0 of 192              | 72 of 606     | 47.3 s      |
| blackout-90s     | ssh            | 0 of 192              | 72 of 606     | 141.8 s     |
| blackout-90s     | mosh           | 0 of 192              | 72 of 606     | 92.3 s      |
| blackout-90s     | mosh-nopredict | 0 of 192              | 72 of 606     | 92.3 s      |
| roam             | ssh            | 18 of 192             | 0 of 303      | 0.3 s       |
| roam             | mosh           | 0 of 192              | 0 of 606      | 0.2 s       |
| roam             | mosh-nopredict | 0 of 192              | 0 of 606      | 0.2 s       |
| nat-idle         | ssh            | 3 of 27               | 0 of 63       | 0.2 s       |
| nat-idle         | mosh           | 0 of 27               | 0 of 126      | 0.2 s       |
| nat-sleep        | ssh            | 3 of 27               | 0 of 63       | 0.2 s       |
| nat-sleep        | mosh           | 0 of 27               | 0 of 126      | 0.9 s       |

## Outages: the first key typed as the link dies, until it is echoed (worst of 3 runs, shell)

| event                 | ssh     | mosh   | mosh-nopredict |
| --------------------- | ------- | ------ | -------------- |
| 45 s blackout         | 65.3 s  | 46.8 s | 46.8 s         |
| 90 s blackout         | 127.3 s | 91.8 s | 91.8 s         |
| client address change | dead    | 0.2 s  | 0.2 s          |

## Burst loss and bufferbloat (3 runs, shell and codex)

**Being re-measured.** The numbers below (and the `lossy-wifi` and `mixed` rows in the later sections) used
netem's Gilbert-Elliott model, whose bursts count packets, not time: a sender with sparse traffic (TCP retries,
heartbeats, keys 150 ms apart) sat in one "burst" for seconds to minutes. The profiles now use time-based fades
(`fades` in `bed/cases.json`); first runs with them show ssh on `lossy-wifi` typing at 36 / 177 ms instead of 86 ms /
1.9 s, and `bad-cell` connecting every time.

Real loss comes in bursts (Wi-Fi at the edge of range, cellular handovers), so these profiles use netem's
Gilbert-Elliott model: everything is lost while the link is in its bad state. Measured on 20000 packets: `lossy-wifi`
loses 4.5% on average in bursts of 5 packets, `bad-cell` 20.9% in bursts of 5, `edge` 49% in bursts of 10. Their
jitter keeps packets in order (netem jitter without a rate reorders most packets, which real links don't).
`bufferbloat` loses nothing: a 1 Mbit uplink and 4 Mbit downlink with about 2 s of queue each way. "Connected" counts
runs whose first login finished within 120 s; the other columns use the runs that connected.

| profile     | transport | connected (shell, codex) | typing shell, median / p95 ms | typing codex  | codex menu      | 20000-line burst |
| ----------- | --------- | ------------------------ | ----------------------------- | ------------- | --------------- | ---------------- |
| lossy-wifi  | ssh       | 3 of 3, 3 of 3           | 86 / 1.9 s                    | 63 / 7.4 s    | 258 / 259       | 4.3 s / 11.6 s   |
| lossy-wifi  | mosh      | 3 of 3, 3 of 3           | 31 / 182                      | 50 / 115      | 229 / 252       | 101 / 121        |
| bad-cell    | ssh       | 1 of 3, 2 of 3           | 1.1 s / 5.3 s                 | 4.7 s / 9.6 s | 20.3 s / 38.7 s | -                |
| bad-cell    | mosh      | 1 of 3, 1 of 3           | 5 / 202                       | 5 / 234       | 177 / 177       | 273 / 273        |
| edge        | ssh       | 1 of 3, 1 of 3           | 2.0 s / 2.1 s                 | -             | -               | -                |
| edge        | mosh      | 1 of 3, 1 of 3           | 5 / 192                       | 1.7 s / 2.4 s | 964 / 964       | 277 / 277        |
| bufferbloat | ssh       | 3 of 3, 3 of 3           | 73 / 223                      | 96 / 126      | 255 / 280       | 545 / 568        |
| bufferbloat | mosh      | 3 of 3, 3 of 3           | 5 / 155                       | 5 / 115       | 167 / 178       | 141 / 141        |

- About 5% loss in bursts is enough to make ssh stall for seconds (typing p95 1.9 s, codex 7.4 s, the burst 4–12 s);
  mosh stays around 0.1-0.2 s.
- At about 20% and 50%, the first login fails within 120 s in most runs for both: mosh starts its server over ssh, so
  it inherits ssh's connection setup. Once connected, mosh still shows typed keys in 5 ms (prediction), while ssh needs
  seconds or never finishes.
- `bufferbloat` shows little difference in these steps, since none of them types while output is flowing; a deep
  queue hurts exactly then. "Flood and Ctrl-C" below measures it: ssh takes 1.7 s to show a command typed after
  Ctrl-C, mosh 84 ms.

## Two clients on one tmux session (3 runs, median / p95 ms)

Clients A and B each log in over their own link (own router and NAT) and attach the same tmux session on the server
(`shared`). `mixed`: A on `4g-like`, B on `lossy-wifi`. "A's output on B": A presses Enter, until B's screen shows the
command's output. B switches its terminal to 100x30 before the burst (tmux follows the latest client's size).

| profile    | transport | A types     | B types    | A's output on B | B's output on A | A's 20000 lines on B |
| ---------- | --------- | ----------- | ---------- | --------------- | --------------- | -------------------- |
| clean      | ssh       | 16 / 171    | 16 / 166   | 16 / 21         | 5 / 21          | 74 / 85              |
| clean      | mosh      | 11 / 162    | 10 / 161   | 10 / 11         | 10 / 10         | 94 / 100             |
| mixed      | ssh       | 55 / 207    | 99 / 1.4 s | 600 / 2.8 s     | 37 / 47         | 14.0 s / 61.7 s      |
| mixed      | mosh      | 5 / 156     | 42 / 197   | 52 / 57         | 38 / 47         | 113 / 150            |
| lossy-wifi | ssh       | 189 / 2.0 s | 44 / 3.6 s | 172 / 200       | 36 / 5.4 s      | 160 / 386            |
| lossy-wifi | mosh      | 16 / 156    | 42 / 193   | 36 / 42         | 26 / 31         | 96 / 179             |

- B's bad link does not slow A down: each client has its own connection, and tmux writes to each separately.
- Over ssh, burst loss on B's link stalls B for seconds (A's 20000 lines took 14 s and up to 62 s to reach B in
  `mixed`); 3 runs of burst loss vary a lot from run to run. mosh keeps both clients under about 0.2 s.
- Two tmux clients on the same machine (`shared-local`, no network): every step passed in 8 of 9 runs; once the bed
  crashed while starting the second client's terminal (not reproduced in 6 more runs; open).

## Flood and Ctrl-C (3 runs, shell, median / p95 ms)

`flood` starts `yes` in the shell, until its first line shows. `interrupt` then presses Ctrl-C and types a new
command, until that command's output shows: the time a person waits after stopping a runaway program. `ssp-client` is
Dispatch's mosh-compatible client against the stock mosh server, `ssp` is Dispatch's on both ends (`helper/interop`).
"Server CPU" is the server's CPU time over the interrupt step.

| profile     | transport  | flood    | interrupt     | bytes to client during interrupt | server CPU |
| ----------- | ---------- | -------- | ------------- | -------------------------------- | ---------- |
| bufferbloat | ssh        | 79 / 100 | 1.7 s / 2.1 s | 858 KB                           | 30 ms      |
| bufferbloat | mosh       | 98 / 105 | 84 / 85       | 461 B                            | 25 ms      |
| bufferbloat | ssp-client | 77 / 99  | 81 / 84       | 452 B                            | 26 ms      |
| bufferbloat | ssp        | 94 / 99  | 84 / 84       | 443 B                            | 14 ms      |
| lossy-wifi  | ssh        | 53 / 58  | 1.1 s / 2.7 s | 598 KB                           | 19 ms      |
| lossy-wifi  | mosh       | 37 / 58  | 42 / 53       | 340 B                            | 11 ms      |
| lossy-wifi  | ssp-client | 36 / 37  | 58 / 234      | 431 B                            | 12 ms      |
| lossy-wifi  | ssp        | 31 / 36  | 47 / 58       | 447 B                            | 6 ms       |

- ssh must deliver every byte `yes` wrote before the new command's output: 0.6-1 MB still queued, 0.5-2.7 s. mosh
  and ours send only the current screen, so Ctrl-C costs one round trip.
- Dispatch's server uses about half the stock server's CPU for the same screens (14 vs 25 ms, 6 vs 11 ms).
- The one slow `ssp-client` interrupt (234 ms, lossy-wifi) is a single run; 3 runs cannot say whether it is a burst of
  loss or a difference. A 10-run repeat with `mosh-nopredict` as the baseline is queued.

## Dispatch's mosh-compatible client and server against stock mosh (3 runs, median / p95 ms)

Each column swaps in Dispatch's side (`helper/interop`) where named: `ssp-client` (our client, stock server),
`ssp-server` (stock client, our server), `ssp` (ours on both ends). Codex in tmux and in herdr, and two clients on one
tmux session (`shared`, client A's numbers). Our client has no local echo yet, so its typing shows the round trip
where stock mosh predicts (5 ms).

| profile    | step               | mosh      | ssp-client  | ssp-server | ssp       |
| ---------- | ------------------ | --------- | ----------- | ---------- | --------- |
| clean      | codex-tmux typing  | 36 / 42   | 37 / 48     | 31 / 42    | 32 / 37   |
| clean      | codex-tmux prompt  | 219 / 230 | 230 / 252   | 229 / 242  | 230 / 231 |
| clean      | shared burst       | 74 / 75   | 78 / 100    | 94 / 100   | 78 / 136  |
| clean      | shared start       | 457 / 463 | 437 / 437   | 307 / 339  | 296 / 299 |
| lossy-wifi | codex-tmux typing  | 52 / 253  | 62 / 363    | 54 / 255   | 62 / 303  |
| lossy-wifi | codex-herdr prompt | 247 / 258 | 272 / 288   | 278 / 302  | 266 / 272 |
| lossy-wifi | shared burst       | 95 / 162  | 121 / 198   | 123 / 193  | 96 / 291  |
| mixed      | codex-tmux typing  | 5 / 83    | 73 / 73     | 5 / 78     | 73 / 89   |
| mixed      | shared burst       | 115 / 234 | 110 / 110   | 110 / 132  | 109 / 114 |
| mixed      | shared start       | 920 / 924 | 913 / 916   | 805 / 840  | 802 / 810 |
| roam       | shared burst       | 125 / 128 | 130 / 131   | 115 / 121  | 104 / 115 |
| unstable   | codex-tmux typing  | 110 / 219 | 165 / 319   | 172 / 381  | 170 / 340 |
| unstable   | codex-herdr prompt | 460 / 490 | 374 / 1.3 s | 526 / 652  | 390 / 610 |
| unstable   | shared burst       | 480 / 828 | 249 / 616   | 456 / 586  | 204 / 235 |

- 216 cells (6 profiles, 3 targets, 4 transports, 3 runs): all steps passed but one (below). Outside typing, our
  sides are within run-to-run noise of stock; our server shows the first screen 100-150 ms sooner (`shared start`).
- **Stock client's local echo engages less with our server on `unstable`** (15% random loss, 50 ± 40 ms): keys
  shown by prediction in codex were 31 of 60 with the stock server and 9 of 60 with ours (`ssp-server` typing above).
  Every other profile and the shell give the same counts. Being checked against stock (differential, mosh-reading
  side).
- **One stall**: `lossy-wifi`, codex in herdr, `ssp-server`, 1 run of 3: codex's reply never showed in 120 s, the
  stock client saying "Last contact 25 seconds ago" while datagrams still flowed both ways. A recorded repeat is
  queued.

## Against the mosh paper's loss test (10 runs, shell, typing per key)

The mosh paper (Winstein and Balakrishnan, USENIX ATC 2012) measured keystroke response over netem with a 100 ms
round trip and 29% random loss each way, mosh without local echo against ssh. Profile `paper-loss` is that link. The
paper replayed recorded user sessions on a 2012 kernel; the bed types 19 keys 150 ms apart on a 6.12 kernel, so only
the shape should match. Our own protocol is shown without local echo, as mosh-nopredict.

| transport                                   | median | mean   | std dev | max    | paper: median / mean / std dev |
| ------------------------------------------- | ------ | ------ | ------- | ------ | ------------------------------ |
| ssh                                         | 1.08 s | 2.15 s | 2.48 s  | 10.4 s | 0.416 s / 16.8 s / 52.2 s      |
| mosh-nopredict                              | 156 ms | 199 ms | 111 ms  | 0.82 s | 0.222 s / 0.329 s / 1.63 s     |
| mosh (local echo)                           | 5 ms   | 32 ms  | 68 ms   | 0.42 s | -                              |
| ssp (Dispatch, mosh's protocol, local echo) | 5 ms   | 28 ms  | 62 ms   | 0.36 s | -                              |
| ours (no local echo)                        | 130 ms | 167 ms | 86 ms   | 0.56 s | -                              |

- Same shape as the paper: ssh stalls for seconds (TCP's backoff), mosh stays near the round trip. ssh never got a
  command through after `yes` within 300 s in any of the 10 runs, and finished the 20000-line burst in 3 of 10.
- Dispatch's own protocol, without local echo, beats mosh-nopredict on every number here (and on Ctrl-C after
  `yes`: 210 / 431 ms against 294 / 493 ms).

## Local echo with wide characters and a frozen server (3 runs, median / p95 ms per key)

Target `wide`: a shell, typing `echo ab日本cd語e🙂f-N` (ASCII, CJK, an emoji), then `echo 漢字ab日本cd🙂-N` with the
server side stopped (SIGSTOP) for 3 s after the second key, so whatever shows of the rest comes from the client alone.
`ssp-client`: Dispatch's mosh-compatible client with its local echo (`helper/predict`) against the stock server.

| profile      | typing, mosh | typing, ssp-client | server frozen, mosh | server frozen, ssp-client |
| ------------ | ------------ | ------------------ | ------------------- | ------------------------- |
| clean        | 10 / 161     | 5 / 156            | 1605 / 2722         | 5 / 158                   |
| 3g-like      | 164 / 217    | 5 / 162            | 2056 / 3180         | 5 / 154                   |
| high-latency | 613 / 808    | 5 / 511            | 2383 / 3506         | 5 / 152                   |
| lossy-wifi   | 32 / 172     | 5 / 152            | 1610 / 2731         | 5 / 153                   |
| unstable     | 110 / 349    | 5 / 153            | 2214 / 3331         | 5 / 152                   |

- Stock mosh does not predict wide characters, so each waits a round trip, and during the freeze every key waits for
  the server. Ours shows them at once; the p95 is the first keys of a line (shown once the program has echoed there).
- Every run's command typed during the freeze ran and showed its output once the server was back (step `settle`).
- Nothing wrong was shown: over all 30 cells, every screen of ours equals a server state except for lines typed ahead
  (text the server drew right after the freeze), checked with `helper/predict/compare`. These p95s predate the
  cursor fix (typed spaces): a rerun on clean / 3g-like gives ours 5 / 11 and 6 / 163 ms typing, 5 / 7 and 6 / 59 ms
  frozen.
