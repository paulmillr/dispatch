#!/bin/sh
# Many windows on the server, for the bed's scale targets (run as the server's user).
#   scale.sh tmux N      a detached tmux session `bed` on $SOCK with N windows, each a plain sh with prompt "w$ "
#   scale.sh all-tmux    every window but the active one prints 3000 lines at once
set -e
SOCK=/tmp/dispatch-protocol-test/t.sock  # short: a unix socket path has at most 108 bytes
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
esac
