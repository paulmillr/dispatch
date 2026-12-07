#!/bin/sh
# Many windows on the server, for the bed's scale targets (run as the server's user).
#   scale.sh tmux N      a detached tmux session `bed` on $SOCK with N windows, each a plain sh with prompt "w$ "
#   scale.sh all-tmux    every window but the active one prints 3000 lines at once
#   scale.sh herdr N     a headless herdr (session `scale`, socket $HERDR_SOCKET_PATH) with N tabs of sh, prompt "w$ "
#   scale.sh all-herdr   every pane but the focused one prints 3000 lines (16 at a time)
set -e
SOCK=/tmp/dispatch-protocol-test/t.sock  # short: a unix socket path has at most 108 bytes
HERDR=/tmp/dispatch-protocol-test/bin/herdr
export HERDR_SOCKET_PATH=/tmp/dispatch-protocol-test/h.sock HERDR_SESSION=scale HERDR_CONFIG_PATH=/tmp/dispatch-protocol-test/helper/bed/herdr/scale.toml
case $1 in
  tmux)
    tmux -S $SOCK -f /dev/null new-session -d -s bed -x 120 -y 40 "env PS1='w\$ ' sh"
    i=1
    while [ $i -lt "$2" ]; do tmux -S $SOCK new-window -d -t bed "env PS1='w\$ ' sh"; i=$((i + 1)); done ;;
  all-tmux)
    active=$(tmux -S $SOCK display-message -p -t bed '#{window_index}')
    for w in $(tmux -S $SOCK list-windows -t bed -F '#{window_index}'); do
      [ "$w" = "$active" ] || tmux -S $SOCK send-keys -t "bed:$w" 'seq 1 3000' Enter
    done ;;
  herdr)
    PS1='w$ ' SHELL=/bin/sh nohup $HERDR server >/dev/null 2>&1 &
    i=0
    while [ ! -S "$HERDR_SOCKET_PATH" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i + 1)); done
    $HERDR workspace create --label scale >/dev/null
    i=1
    while [ $i -lt "$2" ]; do $HERDR tab create --workspace w1 >/dev/null; i=$((i + 1)); done ;;
  all-herdr)
    $HERDR pane list | python3 -c 'import json, sys
print("\n".join(pane["pane_id"] for pane in json.load(sys.stdin)["result"]["panes"] if not pane["focused"]))' |
      xargs -P 16 -I PANE $HERDR pane run PANE 'seq 1 3000' >/dev/null ;;
esac
