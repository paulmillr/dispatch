#!/usr/bin/env python3
"""This Mac as a live host for Dispatch for iPhone's end-to-end tests (docs/ios.md, Testing).

  start ROOT        the loopback sshd of scripts/mobile-ssh-fixture.py (ROOT: a short /tmp/sim-… path), plus in
                    ROOT/home a private tmux server with one session ("fixture"), and `claude` on the login PATH:
                    Claude Code from build/test-tools talking to scripts/claude_fixture.py (a local Messages API,
                    never the network), and in its work folder the cases' folders (scripts/files_fixture.py).
                    Writes ROOT/live.json.
  stop ROOT [--captures DIR]
                    ends what start began (only the pids it recorded, after checking their command lines), keeps
                    remote helper captures in DIR when supplied, then removes ROOT
  stop-sshd ROOT    kills the fixture's sshd and its session processes (the phone sees the link drop)
  start-sshd ROOT   starts the same sshd again (same port and host key)
  serve ROOT        runs stop-sshd / start-sshd when a test asks: a file ROOT/requests/<n>-<command> appears, the
                    command runs, ROOT/requests/<n>-<command>.done follows (the simulator cannot start processes)
  state ROOT        prints what the cases share on this host as JSON: whether its sshd runs, the tmux server's windows
                    and panes, the files under the login's work folder (a repository as its HEAD and status), Claude
                    Code's sessions. The runner compares it at the end of a run with its start: a case leaves the host
                    as it found it.

tmux runs only on the explicit socket ROOT/tmux-<uid>/default (the helper's default path for TMUX_TMPDIR=ROOT) and
without $TMUX, so the user's own tmux server is never addressed."""
import contextlib
import datetime
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import runpy
import shutil
import shlex
import select
import signal
import socket
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
TOOLS = ROOT / 'build/test-tools/bin'
SSHD_PATH = '/usr/bin:/bin:/usr/sbin:/sbin'


def command_line(pid):
    return subprocess.run(['/bin/ps', '-ww', '-o', 'command=', '-p', str(pid)], capture_output=True, text=True).stdout.strip()


def kill(pid, fragment):
    """SIGTERM `pid` only when its command line still contains `fragment`."""
    text = command_line(pid)
    if text and fragment in text:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            return False
        return True
    return False


def children(pid):
    rows = subprocess.run(['/bin/ps', '-axo', 'pid=,ppid='], capture_output=True, text=True).stdout.split('\n')
    pairs = [tuple(map(int, row.split())) for row in rows if row.strip()]
    found, frontier = [], [pid]
    while frontier:
        parent = frontier.pop()
        for child, ppid in pairs:
            if ppid == parent:
                found.append(child)
                frontier.append(child)
    return found


def tmux(root, *arguments, env=None):
    socket_path = root / f'tmux-{os.getuid()}' / 'default'
    environment = {k: v for k, v in (env or os.environ).items() if k != 'TMUX'}
    return subprocess.run([str(TOOLS / 'tmux'), '-S', str(socket_path), *arguments], env=environment,
                          capture_output=True, text=True, timeout=10)


def tmux_screens(root):
    """Every pane of the fixture's tmux server with its visible text, into ROOT/tmux-screens.txt (a case's diagnostic)."""
    panes = tmux(root, 'list-panes', '-a', '-F', '#{pane_id} #{session_name}:#{window_index} #{pane_current_command}').stdout
    text = []
    for line in panes.splitlines():
        pane = line.split()[0]
        text.append(f'== {line}\n' + tmux(root, 'capture-pane', '-p', '-t', pane).stdout.rstrip())
    (root / 'tmux-screens.txt').write_text('\n'.join(text) + '\n')


def wait_port(port, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(('127.0.0.1', port), timeout=0.2):
                return True
        except OSError:
            time.sleep(0.05)
    return False


def start(root, agent=True, password=False, readback=False):
    subprocess.run([sys.executable, str(ROOT / 'scripts/mobile-ssh-fixture.py'), 'start', str(root)], check=True,
                   stdout=subprocess.DEVNULL)
    profile = json.loads((root / 'profile.json').read_text())
    home = Path(profile['home'])
    bin = home / '.local/bin'
    bin.mkdir(parents=True, mode=0o700)
    (bin / 'tmux').symlink_to(TOOLS / 'tmux')
    # Only the login shell's profile names the folder, as on a user's machine; the helper asks the login shell.
    for name in ('.zprofile', '.bash_profile'):
        (home / name).write_text('export PATH="$HOME/.local/bin:$PATH"\n'
                                 + ('[ ! -f "$HOME/.zshenv" ] || . "$HOME/.zshenv"\n' if name == '.zprofile' else ''))
    work = home / 'work'
    work.mkdir(mode=0o700)
    sys.path.insert(0, str(ROOT / 'scripts'))
    import files_fixture
    files_fixture.make(work)
    import commits_fixture
    commits_fixture.make(work, home)
    live = dict(profile, root=str(root), work=str(work), uid=os.getuid())
    if readback:
        relay = mobile_fixture_program()
        with (root / 'sshd_config').open('a') as stream:
            # A session without a command (a plain shell) gets the login shell, as without ForceCommand; the relay would
            # run `sh -c ''`, which exits at once.
            stream.write('ForceCommand [ -n "$SSH_ORIGINAL_COMMAND" ] || exec -l "$SHELL"; exec '
                         + shlex.join([str(relay), 'relay', str(root)]) + '\n')
    else:
        with (root / 'sshd_config').open('a') as stream:
            # A failing run's helper stderr (test/ios.py keeps the root's *.log): each command's stderr still reaches its
            # session, and a copy goes to helper-stderr.log. A plain shell is untouched.
            stream.write('ForceCommand [ -n "$SSH_ORIGINAL_COMMAND" ] || exec -l "$SHELL"; exec "$SHELL" -c "$SSH_ORIGINAL_COMMAND" '
                         + '2> >(exec tee -a ' + shlex.quote(str(root / 'helper-stderr.log')) + ' >&2)\n')
    stop_sshd(root)
    start_sshd(root)
    if agent:
        state = root / 'cl'
        log = open(root / 'claude.log', 'w')
        server = subprocess.Popen([sys.executable, str(ROOT / 'scripts/mobile-claude-fixture.py'), 'serve', '--state', str(state),
                                   '--delay', '0.02'], stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        live['claudePid'] = server.pid
        # Known to stop before live.json is written: a start failing after this point still ends it (test/ios.py stops it).
        (root / 'claude.pid').write_text(str(server.pid))
        deadline = time.monotonic() + 15
        while not (state / 'endpoint.json').is_file():
            if time.monotonic() > deadline:
                raise SystemExit('the Claude fixture did not start')
            time.sleep(0.1)
        port = json.loads((state / 'endpoint.json').read_text())['port']
        import claude_fixture
        config = home / '.claude'
        claude_fixture.prepare_integration(state, config)
        settings = json.loads((config / 'settings.json').read_text())
        # Manual permission prompts (approvals reach the phone) and no auto-mode opt-in dialog.
        settings['permissions'] = {'defaultMode': 'default', 'disableAutoMode': 'disable'}
        (config / 'settings.json').write_text(json.dumps(settings))
        projects = json.loads((config / '.claude.json').read_text())
        projects.setdefault('projects', {})[str(work)] = {'hasTrustDialogAccepted': True}
        projects['projects'][str(work.resolve())] = {'hasTrustDialogAccepted': True}
        (config / '.claude.json').write_text(json.dumps(projects))
        environment = claude_fixture.environment(state, port, config)
        environment = {k: v for k, v in environment.items()
                       if k.startswith(('ANTHROPIC_', 'CLAUDE_', 'DISABLE_', 'GIT_SSH')) or k.lower().endswith('_proxy')}
        exports = ''.join(f"export {key}='{value}'\n" for key, value in sorted(environment.items()))
        wrapper = bin / 'claude'
        wrapper.write_text('#!/bin/sh\n'
                           '# Claude Code from build/test-tools against scripts/claude_fixture.py: a local Messages API.\n'
                           + exports + f'export PATH="{state}/offline-bin:$PATH"\n'
                           + f'exec "{(TOOLS / "claude").resolve()}" "$@"\n')
        wrapper.chmod(0o700)
        live['claudeState'] = str(state)
    # The private tmux server: the session the Spaces tree shows. Its environment is the fixture's.
    directory = root / f'tmux-{os.getuid()}'
    directory.mkdir(mode=0o700)
    env = {'HOME': str(home), 'HOST': 'hostname', 'PATH': f'{bin}:{SSHD_PATH}', 'SHELL': '/bin/zsh', 'TMUX_TMPDIR': str(root),
           'LANG': 'en_US.UTF-8', 'TERM': 'xterm-256color', 'USER': profile['user'], 'LOGNAME': profile['user'],
           'DISPATCH_TEST_ROOT': str(root / 'dt')}
    result = tmux(root, 'new-session', '-d', '-s', 'fixture', '-n', 'zsh', '-c', str(work), env=env)
    if result.returncode != 0:
        raise SystemExit('tmux: ' + result.stderr)
    # tmux seeds a pane title from gethostname(); every fixture pane starts with the same neutral title.
    for hook in ('after-new-session', 'after-new-window', 'after-split-window'):
        result = tmux(root, 'set-hook', '-g', hook, 'select-pane -T hostname')
        if result.returncode:
            raise RuntimeError(result.stderr)
    result = tmux(root, 'select-pane', '-T', 'hostname')
    if result.returncode:
        raise RuntimeError(result.stderr)
    live['tmuxSocket'] = str(directory / 'default')
    live['tmuxPid'] = int(tmux(root, 'display-message', '-p', '#{pid}').stdout.strip())
    live['tmuxPanes'] = tmux(root, 'list-panes', '-a', '-F', '#{pane_id}').stdout.splitlines()
    if password:
        live['password'] = password_login(root)
    (root / 'live.json').write_text(json.dumps(live, indent=2))
    print(root / 'live.json')


def mac_cargo():
    """The Mac's target, the iPhone helper build's cargo environment for it (scripts/build-mobile-ssh.py) and its output."""
    spec = importlib.util.spec_from_file_location('mobile_helper_build', ROOT / 'scripts/build-mobile-ssh.py')
    build = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(build)
    target, sdk, variable, minimum = next(item for item in build.TARGETS if item[1] == 'macosx')
    environment = dict(build.environment(), SDKROOT=build.sdk(sdk), CARGO_BUILD_JOBS='4', **{variable: minimum})
    return target, environment, build.OUTPUT


def password_fixture_program():
    """The test-only password SSH server (test/password-ssh-fixture: russh, as upstream 0.1.10 proves password logins),
    built offline; its locked crates are fetched into build/cargo (network) only when they are not there yet."""
    target, environment, output = mac_cargo()
    manifest = str(ROOT / 'test/password-ssh-fixture/Cargo.toml')
    cargo = str(ROOT / 'build/rust/bin/cargo')
    build = [cargo, 'build', '--offline', '--frozen', '--release', '--target', target, '--manifest-path', manifest]
    if subprocess.run(build, env=environment).returncode:
        subprocess.run([cargo, 'fetch', '--locked', '--manifest-path', manifest], env=environment, check=True)
        subprocess.run(build, env=environment, check=True)
    return output / 'target' / target / 'release/password-ssh-fixture'


def mobile_fixture_program():
    """Build the readback relay (helper/ssh example mobile-ssh-fixture) before starting a device test, always offline."""
    target, environment, output = mac_cargo()
    subprocess.run([str(ROOT / 'build/rust/bin/cargo'), 'build', '--offline', '--frozen', '--profile', 'local',
                    '--target', target,
                    '--manifest-path', str(ROOT / 'helper/ssh/Cargo.toml'),
                    '--features', 'swift', '--example', 'mobile-ssh-fixture'], cwd=ROOT / 'helper/ssh',
                   env=environment, check=True)
    return output / 'target' / target / 'local/examples/mobile-ssh-fixture'


def password_login(root):
    """A real password SSH server (test/password-ssh-fixture), beside the key-auth sshd and sharing its fixture home."""
    program = password_fixture_program()
    home = root / 'home'
    # The same neutral environment as the fixture sshd's SetEnv, with no user agent or shell startup files.
    environment = dict(HOME=str(home), PATH=SSHD_PATH, SHELL='/bin/zsh', USER='phone', LOGNAME='phone',
                       TZ='UTC', LANG='en_US.UTF-8', LC_ALL='en_US.UTF-8', HOST='hostname', HOSTNAME='hostname',
                       DISPATCH_TESTING='1', DISPATCH_TEST_ROOT=str(root / 'dt'), TMUX_TMPDIR=str(root),
                       HERDR_SOCKET_PATH=str(root / 'herdr.sock'), ZDOTDIR=str(home), ENV=str(home / '.shrc'),
                       PS1='fixture%#')
    with (root / 'password.log').open('w') as log:
        server = subprocess.Popen([str(program), str(root / 'password'), str(home)], env=environment,
                                  stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    (root / 'password.pid').write_text(str(server.pid))
    profile = root / 'password/profile.json'
    deadline = time.monotonic() + 15
    while not profile.is_file():
        if server.poll() is not None or time.monotonic() >= deadline:
            stop_password(root)
            raise RuntimeError('password fixture did not start: ' + (root / 'password.log').read_text())
        time.sleep(0.05)
    return json.loads(profile.read_text())


def stop_password(root):
    pid_file = root / 'password.pid'
    if not pid_file.is_file():
        return
    pid = int(pid_file.read_text())
    if str(root / 'password') in command_line(pid):
        (root / 'password/stop').touch()
        deadline = time.monotonic() + 10
        while str(root / 'password') in command_line(pid):
            if time.monotonic() >= deadline:
                raise RuntimeError('password fixture did not stop')
            time.sleep(0.05)
    pid_file.unlink()


def state(root):
    live = json.loads((root / 'live.json').read_text())
    home, work = Path(live['home']), Path(live['work'])
    panes = tmux(root, 'list-panes', '-a', '-F',
                 '#{session_name}:#{window_index}:#{window_name}:#{pane_index}:#{pane_current_path}').stdout.split('\n')
    files = {}
    for folder, names, children in os.walk(work):
        here = Path(folder)
        if '.git' in names:
            names.remove('.git')
            status = subprocess.run(['/usr/bin/git', '-C', str(here), 'status', '--porcelain=v1', '-b'],
                                    capture_output=True, text=True).stdout
            head = subprocess.run(['/usr/bin/git', '-C', str(here), 'rev-parse', '-q', '--verify', 'HEAD'],
                                  capture_output=True, text=True).stdout.strip()
            files[str(here.relative_to(work)) + '/.git'] = f'HEAD {head}\n{status}'
        for name in children:
            path = here / name
            files[str(path.relative_to(work))] = ('-> ' + os.readlink(path) if path.is_symlink()
                                                  else hashlib.sha256(path.read_bytes()).hexdigest())
        names.sort()
    projects = home / '.claude/projects'
    sessions = sorted(str(path.relative_to(projects)) for path in projects.rglob('*.jsonl')) if projects.is_dir() else []
    pid = root / 'sshd.pid'
    sshd = pid.is_file() and str(root) in command_line(int(pid.read_text().split()[0]))
    return {'sshd': ['listening'] if sshd else [], 'tmux': sorted(filter(None, panes)), 'work': dict(sorted(files.items())),
            'claude': sessions}


def stop_sshd(root):
    pid_file = root / 'sshd.pid'
    if not pid_file.is_file():
        return
    master = int(pid_file.read_text().split()[0])
    if str(root) not in command_line(master):
        return
    # Session processes first (sshd-session, the helper under it): the phone's connection drops at once.
    for pid in reversed(children(master)):
        if 'sshd' in command_line(pid):
            try:
                os.kill(pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
    kill(master, str(root))
    deadline = time.monotonic() + 5
    while command_line(master) and time.monotonic() < deadline:
        time.sleep(0.05)
    pid_file.unlink(missing_ok=True)


def start_sshd(root):
    pid = root / 'sshd.pid'
    if pid.is_file() and str(root) in command_line(int(pid.read_text().split()[0])):
        return
    profile = json.loads((root / 'profile.json').read_text())
    subprocess.run(['/usr/sbin/sshd', '-f', str(root / 'sshd_config'), '-E', str(root / 'sshd.log')], check=True)
    if not wait_port(profile['port']):
        raise SystemExit('sshd did not listen again')


def stop(root, captures=None):
    git_signature(root, 'restore')
    fixture_helper(root, 'resume')
    if (root / 'live.json').is_file():
        fixture_herdr(root, 'stop')
    chat_readback(root, 'restore')
    stop_password(root)
    live = json.loads((root / 'live.json').read_text()) if (root / 'live.json').is_file() else {}
    restore_error = None
    if 'codexPid' in live:
        try:
            codex_fixture(root, 'stop')
        except Exception as error:
            restore_error = error
    for saved in (root / 'chat-threads').glob('*/process.json'):
        try:
            chat_thread(root, json.dumps({'session': saved.parent.name, 'action': 'restore'}))
        except Exception as error:
            restore_error = error
    if (root / f'tmux-{os.getuid()}' / 'default').exists():
        tmux(root, 'kill-server')
    if 'tmuxPid' in live:
        kill(live['tmuxPid'], 'tmux')
    claude = live.get('claudePid') or ((root / 'claude.pid').is_file() and int((root / 'claude.pid').read_text()))
    if claude:
        kill(claude, 'serve --state ' + str(root / 'cl'))
    stop_sshd(root)
    stop_strays(root)
    git_gate(root, '')
    # Folders the login may not list (files_fixture's `bad/x`) would stop the root's removal: they get their modes back.
    for folder, names, _ in os.walk(root):
        for name in names:
            if not os.access(os.path.join(folder, name), os.R_OK | os.X_OK):
                os.chmod(os.path.join(folder, name), 0o700)
    # Bootstrap records remote helpers here by case-folder hash. Keep every raw file (including cuts), after
    # the SSH sessions close but before mobile-ssh-fixture removes their private HOME. Never scrub evidence.
    recorded = root / 'home/.cache/dispatch-capture'
    if captures is not None and recorded.is_dir():
        shutil.copytree(recorded, captures)
    subprocess.run([sys.executable, str(ROOT / 'scripts/mobile-ssh-fixture.py'), 'stop', str(root)], check=False)
    if restore_error is not None:
        raise restore_error


def wait_agents(root):
    """Until the agents the phone launched here have ended (each runs under its helper's `launch`, from the login's
    helper cache): an agent writes its transcript as it exits, so what it leaves is known only then."""
    # External panes intentionally survive a phone disconnect. Their test owns them even after its route closes:
    # end only panes added to this private server during the case, preserving its initial fixture shell.
    baseline = set(json.loads((root / 'live.json').read_text()).get('tmuxPanes', []))
    if baseline:
        panes = tmux(root, 'list-panes', '-a', '-F', '#{pane_id}')
        if panes.returncode == 0:
            for pane in set(panes.stdout.splitlines()) - baseline:
                ended = tmux(root, 'kill-pane', '-t', pane)
                if ended.returncode and pane in tmux(root, 'list-panes', '-a', '-F', '#{pane_id}').stdout.splitlines():
                    raise RuntimeError('the fixture pane did not end: ' + ended.stderr)
    launches = lambda: [row for row in subprocess.run(['/bin/ps', '-axww', '-o', 'command='], capture_output=True,
                                                      text=True).stdout.split('\n')
                        if f'{root}/home/.dispatch/' in row and ' launch ' in row]
    deadline = time.monotonic() + 10
    while launches():
        if time.monotonic() >= deadline:
            raise RuntimeError('agents still running after 10 s: ' + '; '.join(launches()))
        time.sleep(0.05)


def bootstrap_fault(root, action):
    """Refuse or hold a real private-sshd command; ordinary shells still run."""
    if action == 'drop':
        deadline = time.monotonic() + 20
        while not (root / 'bootstrap-started').exists():
            if time.monotonic() >= deadline:
                raise RuntimeError('the real SSH bootstrap command did not start')
            time.sleep(0.01)
        stop_sshd(root)
        return
    if action not in ('', 'refuse', 'hold-probe', 'hold-helper', 'helper-exit'):
        raise ValueError(action)
    config, saved = root / 'sshd_config', root / 'sshd_config.bootstrap'
    before = saved.read_text() if saved.exists() else config.read_text()
    stop_sshd(root)
    (root / 'bootstrap-started').unlink(missing_ok=True)
    if not action:
        config.write_text(before)
        saved.unlink(missing_ok=True)
        (root / 'bootstrap-command').unlink(missing_ok=True)
    else:
        if action in ('refuse', 'hold-probe'):
            # The probe comes only without a cached helper: an earlier case's install in the shared fixture home would be
            # started in one command (cachedLaunch) that never reaches this stage.
            shutil.rmtree(root / 'home/.dispatch/bin/versions', ignore_errors=True)
        saved.write_text(before)
        stage = '*DISPATCH_START*' if action in ('hold-helper', 'helper-exit') else '*DISPATCH_PLATFORM*'
        if action == 'refuse':
            effect = "printf 'exec request refused\\n' >&2; exit 1"
        elif action == 'helper-exit':
            effect = "printf 'DISPATCH_START\\n'; printf 'dispatch-helper: cannot open the socket folder\\n' >&2; exit 1"
        else:
            effect = 'touch ' + shlex.quote(str(root / 'bootstrap-started')) + '; exec /bin/sleep 60'
        command = root / 'bootstrap-command'
        command.write_text('#!/bin/sh\ncase "$SSH_ORIGINAL_COMMAND" in ' + stage + ') ' + effect
                           + ';; esac\nexec /bin/sh -c "$SSH_ORIGINAL_COMMAND"\n')
        command.chmod(0o700)
        # First: sshd keeps the first ForceCommand, and a --readback-relay fixture already has one.
        config.write_text('ForceCommand ' + str(command) + '\n' + before)
    start_sshd(root)


# What no_multiplexer's sessions cannot read: any path ending in /tmux or /herdr (programs and links alike).
NO_MULTIPLEXER = '(version 1)(allow default)(deny file-read* (regex #"/(tmux|herdr)$"))'


def no_multiplexer(root, action):
    """A host with neither tmux nor herdr ('on'), or the fixture's usual host (''). Moving the fixture's own links away
    is not enough: the helper also takes the login shell's PATH (on macOS /etc/zprofile adds /etc/paths.d, Homebrew's
    folder among them) and appends the well-known folders it trusts (helper/bin/src/launch/search.rs `known`), so this
    Mac's own tmux would be found. Every session instead runs the usual ForceCommand inside a sandbox that refuses to
    read those names wherever they are installed; nothing outside the fixture changes."""
    if action not in ('', 'on'):
        raise ValueError(action)
    config, saved = root / 'sshd_config', root / 'sshd_config.no-multiplexer'
    before = saved.read_text() if saved.exists() else config.read_text()
    command = root / 'no-multiplexer-command'
    stop_sshd(root)
    if not action:
        config.write_text(before)
        saved.unlink(missing_ok=True)
        command.unlink(missing_ok=True)
    else:
        saved.write_text(before)
        forced = next(line.split(' ', 1)[1] for line in before.splitlines() if line.startswith('ForceCommand '))
        command.write_text('#!/bin/sh\nexec /usr/bin/sandbox-exec -p ' + shlex.quote(NO_MULTIPLEXER) + ' "$SHELL" -c '
                           + shlex.quote(forced) + '\n')
        command.chmod(0o700)
        # First: sshd keeps the first ForceCommand.
        config.write_text('ForceCommand ' + str(command) + '\n' + before)
    start_sshd(root)


def platform(root, name):
    """Change the fixture login's uname through PATH, leaving the real helper/SSH untouched."""
    profile = root / 'home/.zshenv'
    if not name:
        profile.unlink(missing_ok=True)
        return
    directory = root / 'platform-bin'
    directory.mkdir(exist_ok=True)
    program = directory / 'uname'
    program.write_text('#!/bin/sh\nif [ "$1" = -s ]; then printf "%s\\n" '
                       + shlex.quote(name) + '; else exec /usr/bin/uname "$@"; fi\n')
    program.chmod(0o700)
    profile.write_text(f'export PATH="{directory}:$PATH"\n')


def git_gate(root, command):
    """Hold a real Git subcommand; its executable must be outside world-writable /tmp ancestors."""
    directory = ROOT / 'build/mobile-git' / root.name
    profile = root / 'home/.zshenv'
    marker = root / 'git-held'
    if not command:
        marker.unlink(missing_ok=True)
        if directory.exists():
            if profile.exists() and str(directory) in profile.read_text():
                profile.unlink()
            shutil.rmtree(directory)
        return
    directory.mkdir(parents=True, mode=0o700, exist_ok=True)
    marker.touch()
    program = directory / 'git'
    program.write_text('#!/bin/sh\nfor argument do\n  if [ "$argument" = '
                       + shlex.quote(command) + ' ]; then\n    while [ -f '
                       + shlex.quote(str(marker)) + ' ]; do /bin/sleep 0.05; done\n    break\n  fi\ndone\nexec /usr/bin/git "$@"\n')
    program.chmod(0o700)
    profile.write_text(f'export PATH="{directory}:$PATH"\n')


def git_audit(root, enabled):
    """Observe actual Git arguments for iOS assertions; always execute the real Git."""
    directory = ROOT / 'build/mobile-git-audit' / root.name
    profile = root / 'home/.zshenv'
    if not enabled:
        if profile.exists() and str(directory) in profile.read_text():
            profile.unlink()
        if directory.exists():
            shutil.rmtree(directory)
        return
    directory.mkdir(parents=True, mode=0o700, exist_ok=True)
    log = root / 'git-commands.jsonl'
    log.write_text('')
    program = directory / 'git'
    program.write_text('#!/usr/bin/python3\nimport json,os,sys\n'
                       + f'with open({str(log)!r}, "a") as log: log.write(json.dumps(sys.argv[1:])+"\\n")\n'
                       + 'os.execv("/usr/bin/git", ["git", *sys.argv[1:]])\n')
    program.chmod(0o700)
    profile.write_text(f'export PATH="{directory}:$PATH"\n')


def claude_reply(root, text):
    path = root / 'cl/reply.json'
    if text:
        json.loads(text)
        path.write_text(text)
    else:
        path.unlink(missing_ok=True)


def git_cut(root, action):
    target = Path(json.loads((root / 'live.json').read_text())['work']) / 'files/truncated-status'
    if action == 'clear':
        if target.exists():
            shutil.rmtree(target)
        return
    assert action == 'make' and not target.exists()
    target.mkdir()
    subprocess.run(['/usr/bin/git', 'init', '-q', str(target)], check=True)
    # Real untracked names exceed the helper's 8 MiB Git status cap (helper/plugins/git/src/lib.rs STATUS).
    # Each porcelain-v2 row is '? ' + the 236-byte name + NUL; the files themselves are empty.
    for index in range((8 << 20) // 239 + 2):
        (target / ('x' * 230 + f'{index:06d}')).touch()


def codex_fixture(root, action, dry_run=False):
    """The existing local Responses fixture, advertised only for cases that start Codex."""
    assert action in ('start', 'stop'), action
    live = json.loads((root / 'live.json').read_text())
    # Under the helper's test root (DISPATCH_TEST_ROOT): a test's helper installs hooks only in its test folders
    # (helper process.rs `contained`).
    state = root / 'dt' / 'cx'
    home = Path(live['home'])
    wrapper = home / '.local/bin/codex'
    profile_line = f'export CODEX_HOME={shlex.quote(str(state / "codex-home"))}\n'
    if dry_run:
        print(json.dumps({'action': action, 'state': str(state), 'wrapper': str(wrapper)}, sort_keys=True))
        return
    if action == 'stop':
        if 'codexPid' not in live:
            return
        import codex_fixture as fixture
        fixture.stop(state / 'codex-home', str(TOOLS / 'codex'))
        pid = live['codexPid']
        kill(pid, 'serve --state ' + str(state))
        deadline = time.monotonic() + 10
        while command_line(pid):
            try:
                if os.waitpid(pid, os.WNOHANG)[0]:
                    break
            except ChildProcessError:
                pass
            if time.monotonic() > deadline:
                raise RuntimeError('the private Codex endpoint did not stop')
            time.sleep(0.05)
        wrapper.unlink(missing_ok=True)
        for name in ('.zprofile', '.bash_profile'):
            profile = home / name
            profile.write_text(profile.read_text().replace(profile_line, ''))
        if state.exists():
            shutil.rmtree(state)
        live.pop('codexPid')
        (root / 'live.json').write_text(json.dumps(live, indent=2))
        return
    assert 'codexPid' not in live and not wrapper.exists()
    with (root / 'codex.log').open('w') as log:
        server = subprocess.Popen([sys.executable, str(ROOT / 'scripts/codex_fixture.py'), 'serve', '--state', str(state),
                                   '--no-hooks', '--codex', str(TOOLS / 'codex'), '--delay', '0.02'],
                                  stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    live['codexPid'] = server.pid
    (root / 'live.json').write_text(json.dumps(live, indent=2))
    deadline = time.monotonic() + 10
    while not (state / 'endpoint.json').is_file():
        if server.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError('the private Codex endpoint did not start')
        time.sleep(0.05)
    import codex_fixture as fixture
    metadata = json.loads((state / 'endpoint.json').read_text())
    config = Path(metadata['home'])
    with (config / 'config.toml').open('a') as stream:
        stream.write(f'\n[projects.{json.dumps(live["work"])}]\ntrust_level = "trusted"\n')
    # Dispatch configures hooks before the program wrapper runs; its checked
    # writes require the actual settings directory, not a symlink alias.
    for name in ('.zprofile', '.bash_profile'):
        with (home / name).open('a') as stream:
            stream.write(profile_line)
    environment = fixture.environment(config)
    exports = ''.join(f'export {key}={shlex.quote(str(value))}\n' for key, value in sorted(environment.items())
                      if key.startswith('CODEX_') or key in ('ZDOTDIR', 'NO_PROXY', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'))
    wrapper.write_text('#!/bin/sh\n' + exports + f'exec {shlex.quote(str((TOOLS / "codex").resolve()))} "$@"\n')
    wrapper.chmod(0o700)



def codex_goal(root, text, dry_run=False):
    """Call the fixture TUI's native API; counters are read-only, never seeded in its store.

    WebSocket framing follows scripts/codex-patch-fixture.py. FilesLink reads the actual response.
    """
    import base64
    import struct
    import uuid
    request = json.loads(text)
    session, action = request['session'], request['action']
    assert str(uuid.UUID(session)) == session
    assert action in ('set', 'get'), action
    live = json.loads((root / 'live.json').read_text())
    # A typed launcher gives its TUI a private --remote socket. Address that exact process, not a second daemon.
    arguments = shlex.split(command_line(int(request['pid'])))
    assert '--remote' in arguments, arguments
    endpoint = arguments[arguments.index('--remote') + 1]
    assert endpoint.startswith('unix://'), endpoint
    endpoint = Path(endpoint.removeprefix('unix://'))
    assert endpoint.is_relative_to(root), endpoint
    # Codex may publish this owned socket as a symlink into its private daemon directory (launch.rs server()).
    import stat
    assert endpoint.lstat().st_uid == os.getuid()
    endpoint = endpoint.resolve()
    metadata, parent = endpoint.stat(), endpoint.parent.stat()
    assert metadata.st_uid == parent.st_uid == os.getuid() and stat.S_ISSOCK(metadata.st_mode)
    assert not parent.st_mode & 0o022, endpoint.parent
    output = Path(live['work']) / 'codex-goal.json'
    if dry_run:
        print(json.dumps({'socket': str(endpoint), 'action': action, 'output': str(output)}, sort_keys=True))
        return
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(8)
        client.connect(str(endpoint.resolve()))
        with client.makefile('rb') as incoming:
            key = base64.b64encode(os.urandom(16)).decode()
            client.sendall(('GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: '
                            + key + '\r\nSec-WebSocket-Version: 13\r\n\r\n').encode())
            assert b'101' in incoming.readline(), 'Native Codex API rejected WebSocket upgrade'
            headers = {}
            while True:
                line = incoming.readline()
                if line == b'\r\n': break
                assert line, 'Native Codex API closed during handshake'
                name, value = line.decode().split(':', 1)
                headers[name.lower()] = value.strip()
            assert headers['sec-websocket-accept'] == base64.b64encode(hashlib.sha1(
                (key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()

            def exact(length):
                data = incoming.read(length)
                assert len(data) == length, 'Native Codex API closed mid-frame'
                return data

            def frame(data, opcode=1):
                mask = os.urandom(4)
                length = len(data)
                assert length < 65536
                head = bytes([0x80 | opcode])
                head += bytes([0x80 | length]) if length < 126 else bytes([0xfe]) + struct.pack('!H', length)
                client.sendall(head + mask + bytes(byte ^ mask[index % 4] for index, byte in enumerate(data)))

            def call(identifier, method, params):
                frame(json.dumps({'id': identifier, 'method': method, 'params': params}).encode())
                fragments = b''
                while True:
                    head = exact(2)
                    opcode, length = head[0] & 15, head[1] & 127
                    if length == 126: length = struct.unpack('!H', exact(2))[0]
                    elif length == 127: length = struct.unpack('!Q', exact(8))[0]
                    assert length <= 4194304, 'Native Codex frame is too large'
                    data = exact(length)
                    if opcode == 9: frame(data, 10); continue
                    if opcode == 8: raise RuntimeError('Native Codex API closed')
                    if opcode == 10: continue
                    fragments += data
                    if not head[0] & 0x80: continue
                    response = json.loads(fragments)
                    fragments = b''
                    if response.get('id') == identifier:
                        if 'error' in response: raise RuntimeError(response['error'])
                        return response['result']

            call(1, 'initialize', {'clientInfo': {'name': 'dispatch-goal-test', 'version': '1'},
                                   'capabilities': {'experimentalApi': True}})
            frame(json.dumps({'method': 'initialized', 'params': {}}).encode())
            params = {'threadId': session}
            if action == 'set':
                params.update(objective='All webhook routes idempotent', status='active', tokenBudget=200000, origin='user')
            output.write_text(json.dumps(call(2, 'thread/goal/' + action, params), sort_keys=True))


def chat_readback(root, action, dry_run=False):
    """Withhold the real native registration after its model ACK; restore its unchanged file on every exit."""
    assert action in ('arm', 'denied', 'restore'), action
    armed, denied, saved = (root / name for name in ('readback-armed', 'readback-denied', 'readback-registry.json'))
    if action == 'arm':
        assert not armed.exists() and not denied.exists() and not saved.exists()
        if not dry_run: armed.touch()
    elif action == 'denied':
        assert denied.is_file(), 'The real model ACK never reached the relay gate'
    else:
        if dry_run:
            print('Restore the exact native registration and remove this fixture gate', saved)
            return
        if saved.exists():
            info = json.loads(saved.read_text())
            registry = Path(info['path'])
            held = Path(info['held'])
            directory = Path(json.loads((root / 'live.json').read_text())['home']) / '.claude/sessions'
            assert registry.parent == directory and registry.suffix == '.json' and registry.stem.isdecimal()
            assert held == root / 'readback-registration'
            # The native program may have refreshed its own registration meanwhile; restore the exact held file.
            if held.exists(): held.replace(registry)
            saved.unlink()
        armed.unlink(missing_ok=True)
        denied.unlink(missing_ok=True)


def chat_thread(root, text, dry_run=False):
    """Upstream's raw thread through a paused private Claude; the helper parses and delivers every change."""
    import uuid
    request = json.loads(text)
    session, action = request['session'], request['action']
    assert str(uuid.UUID(session)) == session
    assert action in ('open', 'answer', 'step', 'shells', 'shells-ended', 'end', 'busy', 'idle', 'restore', 'transcript'), action
    saved = root / 'chat-threads' / session
    if action == 'open':
        home = Path(json.loads((root / 'live.json').read_text())['home'])
        matches = [(path, json.loads(path.read_text())) for path in (home / '.claude/sessions').glob('*.json')]
        [(registry, value)] = [(path, value) for path, value in matches if value.get('sessionId') == session]
        [transcript] = list((home / '.claude/projects').rglob(session + '.jsonl'))
        pid = value['pid']
        birth = subprocess.check_output(['/bin/ps', '-o', 'lstart=', '-p', str(pid)], text=True).strip()
        command = command_line(pid)
        assert birth and 'claude' in command and not saved.exists()
        metadata = {'pid': pid, 'birth': birth, 'command': command,
                    'registry': str(registry), 'transcript': str(transcript)}
    else:
        if action == 'restore' and not (saved / 'process.json').exists():
            return
        metadata = json.loads((saved / 'process.json').read_text())
        registry, transcript = Path(metadata['registry']), Path(metadata['transcript'])
    if dry_run:
        print(json.dumps({'action': action, **metadata}, sort_keys=True), flush=True)
        return
    pid = metadata['pid']
    birth = subprocess.run(['/bin/ps', '-o', 'lstart=', '-p', str(pid)], capture_output=True, text=True).stdout.strip()
    same = birth == metadata['birth'] and command_line(pid) == metadata['command']
    if action == 'restore':
        try:
            for name, path in [('registry', registry), ('transcript', transcript)]:
                if path.exists():
                    path.write_bytes((saved / name).read_bytes())
        finally:
            if same:
                os.kill(pid, signal.SIGCONT)
        shutil.rmtree(saved)
        work = Path(json.loads((root / 'live.json').read_text())['work'])
        (work / 'chat-shell-started').unlink(missing_ok=True)
        return
    assert same, 'the private Claude process changed'
    if action == 'open':
        saved.mkdir(parents=True)
        (saved / 'registry').write_bytes(registry.read_bytes())
        (saved / 'transcript').write_bytes(transcript.read_bytes())
        (saved / 'process.json').write_text(json.dumps(metadata))
        os.kill(pid, signal.SIGSTOP)
    if action in ('open', 'answer', 'end'):
        source = runpy.run_path(str(ROOT / 'test/mobile-chat-fixtures.py'))['claude_thread']()
        rows = [json.loads(line) for line in source.splitlines()]
        for row in rows:
            row['sessionId'] = session
        if action != 'end':
            rows[-1]['message']['stop_reason'] = None
        if action == 'open':
            if not request.get('answered', True):
                rows.pop()
            if request.get('thinking', False):
                native = [json.loads(line) for line in (saved / 'transcript').read_text().splitlines()]
                thinking = [index for index, row in enumerate(native)
                            if isinstance(row.get('message'), dict) and isinstance(row['message'].get('content'), list)
                            and any(block.get('type') == 'thinking' for block in row['message']['content']
                                   if isinstance(block, dict))]
                assert thinking, 'the real Claude session wrote no thinking block'
                # Keep the native user and its complete parent chain through the thinking record, then the upstream tools.
                rows = native[:thinking[-1] + 1] + rows[1:]
                # 0.1.9 shows thinking as a bubble only in a turn still open (an ended turn moves it to message details):
                # the open last turn ends with the same thinking.
                still = dict(native[thinking[-1]], uuid='open-thinking', parentUuid=rows[-1].get('uuid'), sessionId=session)
                rows.append(still)
            transcript.write_text(''.join(json.dumps(row) + '\n' for row in rows))
        else:
            with transcript.open('a') as stream:
                stream.write(json.dumps(rows[-1]) + '\n')
    if action == 'transcript':
        rows = request['records']
        assert isinstance(rows, list) and all(isinstance(row, dict) for row in rows)
        for row in rows:
            assert row.get('type') in ('user', 'assistant') and isinstance(row.get('message'), dict)
            row['sessionId'] = session
        transcript.write_text(''.join(json.dumps(row, sort_keys=True) + '\n' for row in rows))
    if action == 'step':
        rows = [json.loads(line) for line in runpy.run_path(str(ROOT / 'test/mobile-chat-fixtures.py'))['claude_thread']().splitlines()]
        rows = [row for row in rows if row.get('uuid') in ('ad1', 'rd1')]
        for row in rows:
            row['sessionId'] = session
            row['uuid'] = row['uuid'].replace('d1', 'd5')
            row['timestamp'] = '2000-01-01T09:32:53.000Z'
            for block in row['message']['content']:
                for key in ('id', 'tool_use_id'):
                    if key in block:
                        block[key] = block[key].replace('d1', 'd5')
        with transcript.open('a') as stream:
            stream.write(''.join(json.dumps(row) + '\n' for row in rows))
    if action == 'shells':
        # A native shell must start after this real Claude process registered, not at the old synthetic epoch.
        started = time.time_ns() // 1_000_000
        timestamp = time.strftime('%Y-%m-%dT%H:%M:%S', time.gmtime(started // 1_000)) + f'.{started % 1_000:03d}Z'
        work = Path(json.loads((root / 'live.json').read_text())['work'])
        (work / 'chat-shell-started').write_text(str(started))
        rows = []
        for task, command, name in [('b1', 'python3 -m http.server 8000', 'Serve the docs'), ('b2', 'make test', None)]:
            inputs = {'command': command, 'run_in_background': True}
            if name:
                inputs['description'] = name
            rows += [{'type': 'assistant', 'uuid': 'shell-' + task, 'sessionId': session,
                      'timestamp': timestamp, 'message': {'role': 'assistant', 'stop_reason': 'tool_use',
                      'content': [{'type': 'tool_use', 'id': task, 'name': 'Bash', 'input': inputs}]}},
                     {'type': 'user', 'uuid': 'shell-result-' + task, 'sessionId': session,
                      'timestamp': timestamp, 'promptId': 'p2',
                      'toolUseResult': {'backgroundTaskId': task}, 'message': {'role': 'user',
                      'content': [{'type': 'tool_result', 'tool_use_id': task, 'content': 'Running in background'}]}}]
        with transcript.open('a') as stream:
            stream.write(''.join(json.dumps(row) + '\n' for row in rows))
    if action == 'shells-ended':
        row = {'type': 'queue-operation', 'operation': 'enqueue', 'sessionId': session,
               'content': '<task-notification><task-id>b1</task-id></task-notification>'
                          '<task-notification><task-id>b2</task-id></task-notification>'}
        with transcript.open('a') as stream:
            stream.write(json.dumps(row) + '\n')
    if action in ('open', 'busy', 'idle'):
        value = json.loads(registry.read_text())
        busy = request.get('busy', True) if action == 'open' else action == 'busy'
        value['status'] = 'working' if busy else 'idle'
        temporary = registry.with_suffix('.held')
        temporary.write_text(json.dumps(value))
        temporary.replace(registry)


def fixture_process(pid):
    return {'pid': pid, 'command': command_line(pid),
            'birth': subprocess.check_output(['/bin/ps', '-o', 'lstart=', '-p', str(pid)], text=True).strip()}


def same_fixture_process(process):
    return (command_line(process['pid']) == process['command'] and
            subprocess.run(['/bin/ps', '-o', 'lstart=', '-p', str(process['pid'])], capture_output=True,
                           text=True).stdout.strip() == process['birth'])


def helper_age(process):
    """Older first: start time (ps lstart, to the second), then pid."""
    try:
        started = datetime.datetime.strptime(' '.join(process['birth'].split()), '%a %b %d %H:%M:%S %Y')
    except ValueError:
        started = datetime.datetime.min
    return started, process['pid']


def home_helpers(root):
    """The pids of processes running a helper installed in the fixture's private home (`<home>/.dispatch/...`), whatever
    their arguments: only this fixture's, never anything else on this Mac."""
    live = root / 'live.json'
    home = (Path(json.loads(live.read_text())['home']) if live.is_file() else root / 'home').resolve()
    found = []
    for row in subprocess.check_output(['/bin/ps', '-axo', 'pid=,command='], text=True).splitlines():
        words = row.strip().split(None, 1)
        if len(words) == 2 and words[1].split() and Path(words[1].split()[0]).resolve().is_relative_to(home / '.dispatch'):
            found.append(int(words[0]))
    return found


def stop_strays(root):
    """Helpers that outlived their SSH session (the daemonized `dispatch-helper udp`, an agent launch it kept): ended,
    after a grace period killed, so a stopped fixture leaves nothing of its own running."""
    pids = home_helpers(root)
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    deadline = time.monotonic() + 3
    while pids and time.monotonic() < deadline:
        time.sleep(0.05)
        pids = [pid for pid in pids if pid in home_helpers(root)]
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def udp_helpers(root):
    """The pids of the fixture home's `dispatch-helper udp` processes."""
    home = Path(json.loads((root / 'live.json').read_text())['home']).resolve()
    found = []
    for row in subprocess.check_output(['/bin/ps', '-axo', 'pid=,command='], text=True).splitlines():
        words = row.strip().split(None, 1)
        if len(words) != 2:
            continue
        argv = words[1].split()
        if len(argv) >= 2 and Path(argv[0]).name == 'dispatch-helper' and argv[1] == 'udp' and Path(argv[0]).resolve().is_relative_to(home):
            found.append(int(words[0]))
    return found


def fixture_helper(root, action, dry_run=False):
    """Hold only this login's real UDP helper while an attachment is pending; cleanup always resumes it first."""
    saved = root / 'paused-helper.json'
    assert action in ('pause', 'resume', 'list')
    if action == 'resume':
        if not saved.exists():
            return
        process = json.loads(saved.read_text())
        if dry_run:
            print('Resume owned helper', process['pid'])
            return
        if same_fixture_process(process):
            os.kill(process['pid'], signal.SIGCONT)
        saved.unlink()
        return
    if action == 'list':
        # The fixture host's UDP helpers now, for a case that checks which of them end (udp-helpers.txt).
        (root / 'udp-helpers.txt').write_text(' '.join(map(str, udp_helpers(root))))
        return
    assert not saved.exists(), 'the fixture helper is already paused'
    found = udp_helpers(root)
    assert found, 'expected a fixture UDP helper, found none'
    # Every case opens its own host, so its helper is the newest here. An earlier case's can still run (a UDP server
    # outlives its client, spec "Server over server"; an iOS run: [1599, 1688], so the old assertion of exactly
    # one failed FilesTerminalTyping): it is left as it is.
    candidates = sorted((fixture_process(pid) for pid in found), key=helper_age)
    process = candidates[-1]
    if len(candidates) > 1:
        print('fixture-helper: pausing the newest UDP helper', process['pid'], 'of', [other['pid'] for other in candidates],
              file=sys.stderr, flush=True)
    if dry_run:
        print('Pause owned helper', process['pid'])
        return
    # Persist before STOP, so failed tests and the runner's cleanup can always resume it.
    process['until'] = time.monotonic() + 10
    saved.write_text(json.dumps(process))
    os.kill(process['pid'], signal.SIGSTOP)


def fixture_herdr(root, action, dry_run=False):
    """A private real Herdr server, with the same neutral paths/environment as this fixture's sshd."""
    assert action in ('start', 'stop')
    saved = root / 'herdr-process.json'
    live = json.loads((root / 'live.json').read_text())
    home, work = Path(live['home']), Path(live['work'])
    link, binary = home / '.local/bin/herdr', (TOOLS / 'herdr').resolve()
    if dry_run:
        print(action, 'private Herdr', root / 'herdr.sock', binary)
        return
    if action == 'stop':
        if not saved.exists():
            return
        process = json.loads(saved.read_text())
        if same_fixture_process(process):
            try:
                with socket.socket(socket.AF_UNIX) as peer:
                    peer.settimeout(2)
                    peer.connect(str(root / 'herdr.sock'))
                    peer.sendall(b'{"id":"stop","method":"server.stop","params":{}}\n')
                    peer.recv(4096)
            except OSError:
                pass
            for stop in (signal.SIGTERM, signal.SIGKILL):
                end = time.monotonic() + 2
                while same_fixture_process(process) and time.monotonic() < end:
                    time.sleep(0.05)
                if not same_fixture_process(process):
                    break
                os.kill(process['pid'], stop)
        if link.is_symlink() and link.resolve() == binary:
            link.unlink()
        saved.unlink()
        return
    assert not saved.exists() and not link.exists()
    directory = root / 'herdr'
    directory.mkdir(exist_ok=True)
    config = directory / 'config.toml'
    config.write_text('[update]\nversion_check=false\nmanifest_check=false\n[terminal]\ndefault_shell="/bin/zsh"\nshell_mode="login"\n'
                      + 'new_cwd=' + json.dumps(str(work)) + '\n[server]\nheadless_cols=100\nheadless_rows=30\n')
    link.symlink_to(binary)
    environment = dict(HOME=str(home), PATH=f'{home / ".local/bin"}:{SSHD_PATH}', SHELL='/bin/zsh', TERM='xterm-256color',
                       USER=live['user'], LOGNAME=live['user'], TZ='UTC', LANG='en_US.UTF-8', LC_ALL='en_US.UTF-8',
                       HOST='hostname', HOSTNAME='hostname', PS1='fixture%#', ZDOTDIR=str(home), DISPATCH_TESTING='1',
                       DISPATCH_TEST_ROOT=str(root / 'dt'), TMUX_TMPDIR=str(root), HERDR_SOCKET_PATH=str(root / 'herdr.sock'),
                       HERDR_CONFIG_PATH=str(config), XDG_CONFIG_HOME=str(directory), XDG_STATE_HOME=str(directory / 'state'),
                       XDG_DATA_HOME=str(directory / 'data'), XDG_CACHE_HOME=str(directory / 'cache'))
    with (directory / 'server.log').open('w') as log:
        server = subprocess.Popen([str(binary), 'server'], cwd=work, env=environment, stdin=subprocess.DEVNULL,
                                  stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    saved.write_text(json.dumps(fixture_process(server.pid)))
    end = time.monotonic() + 10
    while not (root / 'herdr.sock').exists():
        if server.poll() is not None or time.monotonic() >= end:
            raise RuntimeError('private Herdr did not start: ' + (directory / 'server.log').read_text())
        time.sleep(0.05)


# Only this fixture's signer file is held; a writer-reader handshake acknowledges the real verification read.
SIGNATURE_WRITERS = {}


def git_signature(root, action):
    if action == 'restore' and not (root / 'profile.json').is_file():
        return
    home = Path(json.loads((root / 'profile.json').read_text())['home'])
    signers = home / '.config/git/allowed_signers'
    saved = signers.with_name('.allowed_signers.saved')
    marker = root / 'signature-read.json'
    key = str(root)
    if action == 'restore':
        writer = SIGNATURE_WRITERS.pop(key, None)
        if writer is not None:
            os.close(writer)
        if saved.exists():
            # Restore the original file, including its exact contents and mode, even after a failed case.
            if signers.exists():
                if not signers.is_fifo():
                    raise RuntimeError('the private signer FIFO was replaced unexpectedly')
                signers.unlink()
            saved.replace(signers)
        marker.unlink(missing_ok=True)
        return
    if action == 'prepare':
        if saved.exists() or signers.is_fifo():
            raise RuntimeError('a previous private signature hold was not restored')
        signers.rename(saved)
        try:
            os.mkfifo(signers, 0o600)
            marker.write_text(json.dumps({'until': time.monotonic() + 30}))
        except BaseException:
            if signers.exists():
                signers.unlink()
            saved.replace(signers)
            raise
        return
    if action == 'hold':
        if not saved.is_file() or not signers.is_fifo() or key in SIGNATURE_WRITERS:
            raise RuntimeError('prepare the private signer hold first')
        def expired(_signum, _frame):
            raise TimeoutError('no real signature reader opened the private signer FIFO')
        previous = signal.signal(signal.SIGALRM, expired)
        try:
            signal.setitimer(signal.ITIMER_REAL, 10)
            # This returns only after git/ssh-keygen has opened the FIFO for reading. Keeping the writer
            # open without bytes holds that real read until the test drops its SSH carrier.
            SIGNATURE_WRITERS[key] = os.open(signers, os.O_WRONLY)
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, previous)
        return
    raise ValueError('git-signature expects prepare, hold, or restore')


COMMANDS = {'git-signature': git_signature, 'bootstrap-fault': bootstrap_fault, 'chat-readback': chat_readback, 'codex-goal': codex_goal, 'fixture-helper': fixture_helper, 'herdr-fixture': fixture_herdr, 'codex-fixture': codex_fixture, 'chat-thread': chat_thread, 'git-cut': git_cut, 'review-index': lambda root, action: subprocess.run(
                ['/usr/bin/git', '-C', str(Path(json.loads((root / 'live.json').read_text())['work']) / 'files/review')]
                + (['add', '-N', '.'] if action == 'intent' else ['reset', '-q', 'HEAD', '--', '.']), check=True), 'claude-reply': claude_reply, 'git-audit': git_audit, 'git-gate': git_gate, 'platform': platform,
            'no-multiplexer': no_multiplexer,
            'authorize': lambda root, text: (root / 'authorized_keys').write_text(
                (root / 'user_ed25519.pub').read_text() if text == 'allow' else ''),
            'stop-sshd': lambda root, _: stop_sshd(root), 'start-sshd': lambda root, _: start_sshd(root),
            'wait-agents': lambda root, _: wait_agents(root), 'tmux-screens': lambda root, _: tmux_screens(root)}


def serve(root):
    requests = root / 'requests'
    requests.mkdir(exist_ok=True)
    # Register first: a request arriving between the scan and the sleep must still wake the server.
    # The root watch also wakes a stopped fixture. Keep the 100 ms timer for the two safety sweeps.
    if not hasattr(select, 'kqueue'):
        return serve_inbox(root, requests, lambda: time.sleep(0.1))
    with contextlib.closing(select.kqueue()) as queue, contextlib.ExitStack() as stack:
        def watch(path):
            fd = os.open(path, os.O_RDONLY)
            stack.callback(os.close, fd)
            return select.kevent(fd, filter=select.KQ_FILTER_VNODE,
                                 flags=select.KQ_EV_ADD | select.KQ_EV_CLEAR,
                                 fflags=select.KQ_NOTE_WRITE | select.KQ_NOTE_DELETE | select.KQ_NOTE_RENAME)
        queue.control([watch(root), watch(requests)], 0, 0)
        serve_inbox(root, requests, lambda: queue.control(None, 2, 0.1))


def serve_inbox(root, requests, wake):
    handled = set()
    while (root / 'live.json').is_file():
        signature = root / 'signature-read.json'
        if signature.exists() and time.monotonic() >= json.loads(signature.read_text())['until']:
            git_signature(root, 'restore')
            print('Safety restored the expired private signer file', flush=True)
        paused = root / 'paused-helper.json'
        if paused.exists() and time.monotonic() >= json.loads(paused.read_text())['until']:
            fixture_helper(root, 'resume')
            print('Safety resumed the expired fixture helper pause', flush=True)
        for request in sorted(requests.iterdir()):
            # A name starting with '.' is a request still being written (it is renamed when whole).
            if request.suffix == '.done' or request.name.startswith('.') or request.name in handled:
                continue
            handled.add(request.name)
            command = request.name.split('-', 1)[-1]
            started = time.monotonic()
            # .done is empty when the command ran, else why it did not (the test fails with that text).
            try:
                COMMANDS[command](root, request.read_text())
                failure = ''
            except Exception as error:
                failure = f'{command}: {error!r}'
            done = requests / ('.' + request.name + '.done')
            done.write_text(failure)
            done.rename(requests / (request.name + '.done'))
            print(f'{command} done in {time.monotonic() - started:.2f}s {failure}', flush=True)
        wake()

if __name__ == '__main__':
    if len(sys.argv) < 3 or sys.argv[1] not in ('start', 'stop', 'stop-sshd', 'start-sshd', 'serve', 'state'):
        sys.exit(__doc__)
    target = Path(sys.argv[2])
    if not str(target).startswith('/tmp/sim-'):
        sys.exit('ROOT must be a short /tmp/sim-… path')
    action = sys.argv[1]
    if action == 'start':
        start(target, agent='--no-agent' not in sys.argv, password='--password' in sys.argv, readback='--readback-relay' in sys.argv)
    elif action == 'state':
        print(json.dumps(state(target), indent=1))
    else:
        if action == 'stop':
            captures = Path(sys.argv[4]) if len(sys.argv) == 5 and sys.argv[3] == '--captures' else None
            stop(target, captures=captures)
        else:
            {'stop-sshd': stop_sshd, 'start-sshd': start_sshd, 'serve': serve}[action](target)
