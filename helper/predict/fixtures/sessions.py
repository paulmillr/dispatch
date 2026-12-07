#!/usr/bin/env python3
"""Writes NAME.session fixtures: real programs run in a pty by `record/` (each read of their output and each key, with
its time), typed into at a person's pace. Line editors (bash, zsh, fish, dash, python, vim, nano), prompts that do not
echo (bash read -s, python getpass, openssl passwd, whiptail's password box), tmux with two panes and a second client
typing into the same pane, and random keys into line editors that execute nothing (seeded: the same steps every run).

Each run has a world of its own: a fresh home under SCRATCH (removed before and after), user `user` on host
`hostname` in every prompt, TZ=UTC, C.UTF-8, PATH=/usr/bin:/bin. A recording that holds this machine's user name,
host name or home directory is refused.

Usage: python3 sessions.py [--dry-run] RECORD SCRATCH [NAME...]
  RECORD   the record tool (`cargo build --release` in record/)
  SCRATCH  a directory for the worlds' files"""
import getpass, os, random, shutil, socket, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE = (120, 40)  # the bed's pane
PROMPT = 'user@hostname:~$ '


def bash(*steps):
    return ['bash', '--norc', '--noprofile', '-i'], ['wait ' + PROMPT.strip(), *steps, 'text exit', 'key enter']


def editor(loop, *steps):
    """A shell running `loop`, a line editor that executes nothing typed into it."""
    return ['bash', '--norc', '--noprofile', '-c', loop], list(steps)


def fuzz(seed, count, wide=True):
    """Random keys a person might press while editing a line: text (some of it wide), backspace, delete, left, right,
    home, end, now and then Enter; at random paces, some faster than a round trip."""
    rng, steps = random.Random(seed), []
    words = ['ls', 'echo', 'grep -n', 'a', 'bb', 'ccc', 'x y', '--flag', '"q"', '$v', '1234'] + (['日本', '語', 'é', '🙂'] if wide else [])
    for _ in range(count):
        steps.append(f'pace {rng.choice([15, 40, 80, 150, 250])}')
        roll = rng.random()
        if roll < 0.45:
            steps.append('text ' + rng.choice(words))
        elif roll < 0.6:
            steps.append('key backspace')
        elif roll < 0.68:
            steps.append('key delete')
        elif roll < 0.8:
            steps.append('key ' + rng.choice(['left', 'right']))
        elif roll < 0.86:
            steps.append('key ' + rng.choice(['home', 'end']))
        elif roll < 0.92:
            steps.append('text  ')
        else:
            steps.append('key enter')
    return steps


SESSIONS = {
    'padding-bash': bash(
        'text abc日本', *['key backspace'] * 24, 'text def', *['key backspace'] * 24,
        'text echo confirmed', 'key enter', 'wait confirmed'),
    'padding-mc': (['mc', '-u'], [
        'wait Left', 'text abc日本', *['key backspace'] * 24, 'text def', *['key backspace'] * 24,
        'text echo confirmed', 'key enter', 'sleep 300', 'text exit', 'key enter']),
    # Midnight Commander's actual command line, including its horizontal scrolling and edits near the edge.
    'mc': (['mc', '-u'], [
        'wait Left', 'pace 20', 'text echo ' + 'abcd' * 35, *['key left'] * 16, 'text edge',
        *['key right'] * 16, 'text tail', *['key left'] * 16, 'text again', 'key u ctrl',
        'text echo confirmed', 'key enter', 'sleep 300', 'text exit', 'key enter']),
    # Real clients of one tmux pane; neither typed line is executed (Ctrl-U clears it).
    'shared-bash': (['tmux', '-S', 'SOCKET', '-f', 'CONF', 'new-session', '-s', 'work',
                     f"PS1='{PROMPT}' bash --norc --noprofile -i"], [
        'wait ' + PROMPT.strip(), 'attach tmux -S SOCKET -f CONF attach -t work', 'sleep 300',
        'pace 40', 'text echo mine ', 'other text and theirs ', 'text mine again',
        *['key left'] * 8, 'other text shared ', 'text local ', 'key u ctrl',
        'text echo confirmed', 'key enter', 'wait confirmed', 'text exit', 'key enter']),
    'shared-mc': (['tmux', '-S', 'SOCKET', '-f', 'CONF', 'new-session', '-s', 'work', 'mc -u'], [
        'wait Left', 'key b ctrl', 'key %', 'sleep 300', 'key b ctrl', 'key o', 'sleep 300',
        'attach tmux -S SOCKET -f CONF attach -t work', 'sleep 300', 'pace 30',
        'text echo ' + 'abcd' * 20, *['key left'] * 16, 'text near edge', *['key right'] * 16,
        'text again', *['key left'] * 16, 'text repeated', 'other text shared ', 'text local ',
        'key u ctrl', 'text echo confirmed', 'key enter', 'sleep 300', 'text exit', 'key enter',
        'sleep 300', 'text exit', 'key enter']),
    # End of line, mid-line insert and delete, cursor moves, wide characters, history.
    'bash-edit': bash(
        'text echo hello world', 'key enter', 'wait hello world',
        'text echo abc def', *['key left'] * 4, 'text XY', 'key backspace', 'key delete', 'key end', 'text  ok', 'key enter',
        'wait abcX', 'text echo 日本語 ok 🙂', 'key backspace', 'key backspace', 'key enter', 'wait 日本語 o',
        'key up', 'text  again', 'key enter', 'wait ok again'),
    # Wide characters among narrow ones: typed at the end, inserted (the rest moves by two), crossed by Left, Right,
    # Backspace and Delete; a combining mark typed alone (zero width); a pasted emoji whose width terminals' tables
    # disagree on (two columns with clusters, one by wcwidth; last on its line: bash redraws it at the next key, by
    # wcwidth); lines typed past the right edge, a wide character reaching it with one column left (it does not fit) and
    # with two (it fills them).
    'wide': bash(
        'text echo ab日本cd語e🙂f', *['key left'] * 3, 'text 中x', 'key backspace', 'key backspace', 'key right',
        'key delete', 'key left', 'key left', 'key backspace', 'key end', 'text  e\u0301 ok', 'key enter', 'wait ab日本c語ef',
        'text echo $((40+2)) ', 'paste \u263a\ufe0f', 'key enter', 'wait 42 \u263a\ufe0f',
        'text echo wxyz' + '漢字abc' * 15 + ' one', 'key enter', 'wait c one',
        'text echo vwxyz' + '漢字abc' * 15 + ' two', 'key enter', 'wait c two'),
    # Prompts that do not echo, between commands that do.
    'bash-secret': bash(
        "text read -s -p 'Password: ' pw; echo; echo got ${#pw}", 'key enter', 'wait Password:', 'secret hunter2 x',
        'key enter', 'wait got 9',
        "text python3 -c 'import getpass; getpass.getpass()'", 'key enter', 'wait Password:', 'secret s3cret pass',
        'key enter', 'wait ' + PROMPT.strip(),
        'text openssl passwd -6', 'key enter', 'wait Password:', 'secret pa55word', 'key enter', 'wait Verifying',
        'secret pa55word', 'key enter', 'wait $6$',
        'text cat', 'key enter', 'text typed into cat', 'key backspace', 'key enter', 'key d ctrl', 'wait ' + PROMPT.strip()),
    # A password box that shows a mask, not the text.
    'whiptail': (['whiptail', '--passwordbox', 'Passphrase', '10', '40'],
                 ['wait Passphrase', 'secret correct horse', 'key backspace', 'key enter']),
    'zsh': (['zsh', '-f', '-i'], [
        'wait user@hostname', 'text echo one two three', *['key left'] * 6, 'text 2', 'key backspace', 'key e ctrl',
        'text  four', 'key enter', 'wait one two three four', 'text exit', 'key enter']),
    # Autosuggestions (from history) right of the cursor.
    'fish': (['fish', '-N', '-C', 'function fish_prompt; echo -n "user@hostname> "; end; function fish_greeting; end'], [
        'wait user@hostname>', 'text echo suggestion one', 'key enter', 'wait suggestion one', 'text echo sugg',
        'text estion two', 'key enter', 'wait suggestion two', 'text exit', 'key enter']),
    # No line editor: the tty's canonical mode echoes.
    'dash': (['dash', '-i'], ['wait $', 'text echo dash typed', 'key backspace', 'key enter', 'wait dash type', 'text exit', 'key enter']),
    'python': (['python3', '-q'], [
        'wait >>>', 'text print("abc" * 2)', 'key enter', 'wait abcabc', 'text x = [1, 2,', 'text  3]', 'key left',
        'key backspace', 'key enter', 'wait >>>', 'text exit()', 'key enter']),
    'vim': (['vim', '-u', 'NONE', '-N', '-i', 'NONE', 'note.txt'], [
        'wait note.txt', 'key i', 'text first line typed here', 'key enter', 'text second', *['key left'] * 3,
        'text XX', 'key backspace', 'key end', 'text  end', 'key escape', 'text :q!', 'key enter']),
    'nano': (['nano', '--ignorercfiles', 'note.txt'], [
        'wait note.txt', 'text a line in nano', 'key enter', 'text second', 'key left', 'key left', 'text Z',
        'key backspace', 'key x ctrl', 'wait Save', 'key n']),
    # Two panes (typing in each, switching between them) and a second client typing into the same pane.
    'tmux': (['tmux', '-S', 'SOCKET', '-f', 'CONF', 'new-session', '-s', 'work', f"PS1='{PROMPT}' bash --norc --noprofile -i"], [
        'wait ' + PROMPT.strip(), 'text echo left pane', 'key enter', 'wait left pane', 'key b ctrl', 'key %', 'sleep 300',
        'text echo right pane', 'key enter', 'wait right pane', 'key b ctrl', 'key o', 'sleep 300', 'text echo back left',
        'key enter', 'wait back left',
        'attach tmux -S SOCKET -f CONF attach -t work', 'sleep 500', 'text echo mine ', 'other text and theirs ',
        'text mine again', 'key enter', 'wait mine again', 'other text echo theirs', 'other key enter',
        'wait theirs', 'text exit', 'key enter', 'sleep 300', 'text exit', 'key enter']),
    # Random keys into line editors that run nothing.
    'fuzz-bash': editor("while read -e -p '> ' line; do :; done", 'wait >', *fuzz(1, 160)),
    'fuzz-zsh': (['zsh', '-f', '-c', 'x=; while vared -p "> " -c x; do x=; done'], ['wait >', *fuzz(2, 160)]),
    'fuzz-fish': (['fish', '-N', '-c', 'while read -P "> " x; end'], ['wait >', *fuzz(3, 160)]),
    'fuzz-python': (['python3', '-q', '-c', 'while True: input("> ")'], ['wait >', *fuzz(4, 160)]),
    'fuzz-cat': (['cat'], fuzz(5, 120, wide=False)),
    'fuzz-vim': (['vim', '-u', 'NONE', '-N', '-i', 'NONE', 'fuzz.txt'], ['wait fuzz.txt', 'key i', *fuzz(6, 160)]),
}


def leaks(data):
    """This machine's names in a recording (none may be there)."""
    needles = {getpass.getuser(), socket.gethostname(), str(Path.home())}
    return [needle for needle in needles if needle and needle.encode() in data]


def main():
    dry = '--dry-run' in sys.argv
    if dry:
        sys.argv.remove('--dry-run')
    record, scratch, names = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), sys.argv[3:] or list(SESSIONS)
    for name in names:
        command, steps = SESSIONS[name]
        world = scratch / 'world'
        if dry:
            print(f'{name}: recreate {world}; run {command}; save {HERE / (name + ".session")}')
            print('\n'.join(steps))
            continue
        shutil.rmtree(world, ignore_errors=True)
        home = world / 'home'
        home.mkdir(parents=True)
        terminal = 'vt100' if name in ('mc', 'shared-mc', 'padding-mc') else 'xterm-256color'
        (world / 'tmux.conf').write_text(f"set -g status off\nset -g default-terminal {terminal}\n"
                                         f"set -g default-command \"PS1='{PROMPT}' bash --norc --noprofile -i\"\n")
        # Relative to the home (programs start there): a socket's path must fit in 108 bytes.
        fill = lambda word: word.replace('SOCKET', '../tmux.sock').replace('CONF', str(world / 'tmux.conf'))
        (world / 'steps').write_text('\n'.join(fill(step) for step in steps) + '\n')
        env = {'HOME': str(home), 'PATH': '/usr/bin:/bin', 'TERM': terminal, 'LANG': 'C.UTF-8', 'TZ': 'UTC',
               'USER': 'user', 'LOGNAME': 'user', 'SHELL': '/bin/bash', 'PS1': PROMPT, 'HISTFILE': '/dev/null',
               'PROMPT': 'user@hostname %# ', 'XDG_CONFIG_HOME': str(home / '.config'), 'XDG_DATA_HOME': str(home / '.local')}
        out = world / 'out.session'
        subprocess.run([record, out, *map(str, SIZE), world / 'steps', *map(fill, command)], cwd=home, env=env, check=True,
                       timeout=600)
        subprocess.run(['tmux', '-S', '../tmux.sock', 'kill-server'], cwd=home, env=env, stderr=subprocess.DEVNULL)
        data = out.read_bytes()
        if found := leaks(data):
            raise SystemExit(f'{name}: the recording holds this machine\'s {found}')
        command_line = ' '.join('WORLD/' + Path(word).name if word.startswith(str(world)) else word for word in map(fill, command))
        (HERE / f'{name}.session').write_bytes(f'command {command_line}\n'.encode() + data)
        print(f'{name}: {len(data)} bytes')
        shutil.rmtree(world)


if __name__ == '__main__':
    main()
