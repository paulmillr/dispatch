#!/bin/sh
# herdr's pane "shell" for the codex-herdr target: Codex against the fake Responses API (fixtures/codex_fixture.py).
exec python3 /tmp/dispatch-protocol-test/helper/bed/fixtures/codex_fixture.py launch --state /tmp/dispatch-protocol-test/server/codex --codex /tmp/dispatch-protocol-test/bin/codex
