# Fake model APIs

Copied unchanged from Dispatch (https://github.com/paulmillr/dispatch), commit 6624e1d1b0bbc5f31ec25a89a2f2530c983ae2e9,
`scripts/`: deterministic, loopback-only Responses (Codex) and Messages (Claude, also used by Pi) endpoints, standard library only.
The bed runs `codex_fixture.py serve --no-hooks`: its hooks point into a Dispatch checkout.
`paint.py` is the bed's own (the screen target's full-screen paint), not a copy.

| file                  | sha256                                                             |
| --------------------- | ------------------------------------------------------------------ |
| `claude_fixture.py`   | `7277e896f6fe29ea1558f81feb7bfc7561d7cb5b2c15e1810d163c7cbddd69a4` |
| `codex_fixture.py`    | `f6a201863aec0d7edb87f3c0e68394593cf2e2278a851b55319c1aa21e5dccc4` |
| `codex_pty.py`        | `ed13eb6b9715fb14b981993dae619dc57478aac373335f2bdce92cd03b026d3a` |
| `pi_fixture.py`       | `a097b7d23373c1be95ce9e9c665a34aa9ba2f6ccbaede2df773212d30534b9cc` |
| `fixture_barriers.py` | `b88993847c1d89284ecbd83536c254541ff9e6f2098118b1d633a7cd9145b8bf` |
