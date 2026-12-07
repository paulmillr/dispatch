#!/usr/bin/env python3
"""Writes APP.stream fixtures (corpus.py's format) of real programs in ordinary use: three agents' TUIs against the
bed's fake model APIs (helper/bed/fixtures), a pager, three editors and a file manager on a copy of the helper's
sources (`git archive HEAD helper`). `record/` runs each in a 120x40 pty with this crate's terminal answering it in
Dispatch's colors (extras/ghostty/dispatch) and plays the app's steps (APPS below). Each run has a world of its own,
as helper/bed/bed.py builds one: a fresh home (the helper's sources and the app's configuration, nothing else) and
/tmp, user `user` on host `hostname`, TZ=UTC, en_US.UTF-8, loopback only, the directory holding the real home hidden.
apps.md: each app's version, command and steps.

Usage: python3 apps.py RECORD SCRATCH [--node PREFIX] [--claude FILE] [--pi DIR] [APP...]
  RECORD    the record tool (`cargo build --release` in record/)
  SCRATCH   a directory for the worlds' files (removed before and after)
  --node    a Node.js install prefix with Codex installed globally (bin/codex); codex and pi run on it
  --claude  Claude Code's executable
  --pi      a Pi checkout (packages/coding-agent/dist/cli.js)"""
import argparse, os, shutil, socket, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TREE = HERE.parents[3]
SIZE = (120, 40)  # the bed's pane
PARENT = Path.home().parent  # hidden; the world's home and tools live in a fresh one
HOME, TOOLS = PARENT / 'user', PARENT / 'tools'
FILE = 'helper/core/src/system/capture/screen.rs'
FIXTURE = HOME / 'fixture'  # the fake APIs' state; agents work in its work/
CLAUDE = ['python3', TOOLS / 'bed/claude_fixture.py', 'serve', '--state', FIXTURE]
APPS = {
    'batcat': {
        'version': ['batcat', '--version'],
        'command': ['batcat', '--theme=dispatch', '--paging=always', FILE],
        'steps': [('wait', 'screen.rs'), ('key', 'page_down'), ('key', 'page_down'), ('key', 'j'), ('key', 'j'), ('key', 'j'),
                  ('text', '/erase_line'), ('key', 'enter'), ('wait', 'erase_line'), ('key', 'n'), ('key', 'page_up'),
                  ('key', '>'), ('wait', 'END'), ('key', '<'), ('key', 'q')],
    },
    'nano': {
        'version': ['nano', '--version'],
        'command': ['nano', FILE],
        'steps': [('wait', 'screen.rs'), ('key', 'page_down'), ('key', 'page_down'), ('key', 'down'), ('key', 'down'),
                  ('key', 'w', 'ctrl'), ('text', 'fn feed'), ('key', 'enter'), ('key', 'end'), ('key', 'enter'),
                  ('text', '    // a note'), ('key', 'k', 'ctrl'), ('key', 'u', 'ctrl'), ('key', 'page_up'),
                  ('key', 'o', 'ctrl'), ('wait', 'Write to File'), ('key', 'enter'), ('wait', 'Wrote'), ('key', 'x', 'ctrl')],
    },
    'vim': {
        'version': ['vim', '--version'],
        'command': ['vim', FILE],
        'steps': [('wait', 'screen.rs'), ('key', 'f', 'ctrl'), ('key', 'f', 'ctrl'), ('key', 'j'), ('key', 'j'),
                  ('text', '/fn feed'), ('key', 'enter'), ('key', 'n'), ('text', 'o// a note'), ('key', 'escape'),
                  ('text', ':vsplit ' + 'helper/core/src/date.rs'), ('key', 'enter'), ('wait', 'date.rs'),
                  ('key', 'w', 'ctrl'), ('key', 'w'), ('key', 'b', 'ctrl'), ('text', ':set number'), ('key', 'enter'),
                  ('text', 'u'), ('text', ':qa!'), ('key', 'enter')],
    },
    'micro': {
        'version': ['micro', '--version'],
        'command': ['micro', FILE],
        'steps': [('wait', 'screen.rs'), ('key', 'page_down'), ('key', 'page_down'), ('key', 'down'), ('key', 'down'),
                  ('key', 'f', 'ctrl'), ('text', 'fn feed'), ('key', 'enter'), ('key', 'end'), ('key', 'enter'),
                  ('text', '// a note'), ('key', 'e', 'ctrl'), ('text', 'vsplit helper/core/src/date.rs'),
                  ('key', 'enter'), ('wait', 'date.rs'), ('key', 'page_down'), ('key', 'q', 'ctrl'), ('key', 'q', 'ctrl'),
                  ('wait', 'Save changes'), ('key', 'n')],
    },
    'mc': {
        'version': ['mc', '--version'],
        'command': ['mc'],
        'steps': [('wait', 'Quit'), ('key', 'end'), ('key', 'enter'), ('wait', 'PROTOCOL.md'), ('key', 'down'), ('key', 'down'),
                  ('key', 'down'), ('key', 'enter'), ('wait', 'build.rs'), ('key', 'down'), ('key', 'down'), ('key', 'enter'),
                  ('wait', 'dispatch.rs'), ('key', 'tab'), ('key', 'down'), ('key', 'down'), ('key', 'tab'), ('key', 'end'),
                  ('key', 'up'), ('key', 'f3'), ('wait', 'helper/core/src'), ('key', 'page_down'), ('key', 'q'), ('key', 'f9'),
                  ('key', 'escape'), ('sleep', 1500), ('key', 'f10')],
    },
    'codex': {
        'version': [TOOLS / 'node/bin/codex', '--version'],
        'serve': (['python3', TOOLS / 'bed/codex_fixture.py', 'serve', '--state', FIXTURE, '--codex', TOOLS / 'node/bin/codex',
                   '--no-hooks'], 'Local Codex endpoint'),
        'command': ['python3', TOOLS / 'bed/codex_fixture.py', 'launch', '--state', FIXTURE, '--codex', TOOLS / 'node/bin/codex'],
        'steps': [('wait', '›'), ('text', 'Explain the screen module with formatting'), ('key', 'enter'),
                  ('wait', 'Formatting preview'), ('text', 'Run the tool'), ('key', 'enter'), ('wait', 'Tool result received'),
                  ('text', '/status'), ('key', 'enter'), ('sleep', 1000), ('key', 'c', 'ctrl'), ('key', 'c', 'ctrl')],
    },
    'claude': {
        'version': [TOOLS / 'claude', '--version'],
        'serve': (CLAUDE, 'Local Claude endpoint'),
        'command': ['python3', TOOLS / 'bed/claude_fixture.py', 'launch', '--integration', '--state', FIXTURE, '--claude',
                    TOOLS / 'claude'],
        'steps': [('wait', '❯'), ('text', 'Show formatting with thinking'), ('key', 'enter'), ('wait', 'Formatting preview'),
                  ('text', 'Use the tool with permission'), ('key', 'enter'), ('wait', 'Do you want'), ('key', 'enter'),
                  ('wait', 'Tool result received'), ('text', 'A long answer'), ('key', 'enter'), ('wait', '80. Local'),
                  ('text', '/exit'), ('key', 'enter')],
    },
    'pi': {
        'version': [TOOLS / 'node/bin/node', TOOLS / 'pi/packages/coding-agent/dist/cli.js', '--version'],
        'serve': (CLAUDE, 'Local Claude endpoint'),
        'command': ['python3', TOOLS / 'bed/pi_fixture.py', '--state', FIXTURE, '--pi', TOOLS / 'pi/packages/coding-agent/dist/cli.js'],
        'limit': 256 << 10,  # Pi redraws most of the screen on every streamed piece: 0.8 MB whole
        'steps': [('wait', 'dispatch-fixture'), ('text', 'Show formatting with thinking'), ('key', 'enter'),
                  ('wait', 'Formatting preview'), ('text', 'Use the tool'), ('key', 'enter'), ('wait', 'Tool result received'),
                  ('text', 'A long answer'), ('key', 'enter'), ('wait', '80. Local'), ('key', 'c', 'ctrl'), ('key', 'c', 'ctrl')],
    },
    # Pi shows an image a tool read inline (kitty graphics, as in Dispatch: TERM_PROGRAM=ghostty): images.py.
    'pi-image': {
        'version': [TOOLS / 'node/bin/node', TOOLS / 'pi/packages/coding-agent/dist/cli.js', '--version'],
        'serve': (['python3', TOOLS / 'apps/images.py', TOOLS / 'bed', 'serve', '--state', FIXTURE], 'Local Claude endpoint'),
        'command': ['python3', TOOLS / 'apps/images.py', TOOLS / 'bed', 'launch', '--state', FIXTURE, '--pi',
                    TOOLS / 'pi/packages/coding-agent/dist/cli.js', HOME / 'images/icon.png', HOME / 'images/small.png'],
        'images': {'icon.png': 'Dispatch/Resources/Assets.xcassets/AppIcon.appiconset/icon_256x256.png',
                   'small.png': 'Dispatch/Resources/Assets.xcassets/AppIcon.appiconset/icon_16x16-2x.png'},
        'steps': [('wait', 'dispatch-fixture'), ('text', 'Show icon.png'), ('key', 'enter'), ('wait', 'reply: Show icon.png'),
                  ('text', 'Show small.png'), ('key', 'enter'), ('wait', 'reply: Show small.png'), ('size', 100, 40),
                  ('sleep', 1000), ('text', 'Show icon.png'), ('key', 'enter'), ('sleep', 2000), ('key', 'c', 'ctrl'), ('key', 'c', 'ctrl')],
    },
}


def sh(argv, **options):
    return subprocess.run([str(word) for word in argv], check=True, **options)


def user(argv, **options):
    """`argv` as `user` in the world's home with only the world's environment."""
    path = f'{TOOLS / "node/bin"}:/usr/bin:/bin'
    return subprocess.Popen([str(word) for word in ['unshare', '--map-user=1000', '--map-group=1000', 'env', '-i', f'HOME={HOME}',
                             'USER=user', 'LOGNAME=user', f'PATH={path}', 'TZ=UTC', 'LANG=en_US.UTF-8', 'TERM=xterm-256color',
                             'COLORTERM=truecolor', 'SHELL=/bin/bash', *argv]], cwd=HOME, **options)


def world(scratch, binds):
    """As root of fresh namespaces: what the run reads (read only) and writes bound into a fresh directory where the
    real home's parent was, the bed's identity, /tmp and /run of its own, loopback up."""
    handles = {target: os.open(path, os.O_PATH) for target, path in binds.items()}
    sh(['mount', '-t', 'tmpfs', '-o', 'size=1m,mode=755', 'tmpfs', '/run'])
    sh(['mount', '--bind', scratch / 'tmp', '/tmp'])
    for name in ['passwd', 'group']:
        sh(['mount', '--bind', scratch / 'etc' / name, f'/etc/{name}'])
    sh(['mount', '-t', 'tmpfs', '-o', 'size=1m,mode=755', 'tmpfs', PARENT])
    for target, handle in handles.items():
        path = PARENT / target
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch() if Path(f'/proc/self/fd/{handle}').is_file() else path.mkdir()
        sh(['mount', '--bind', f'/proc/self/fd/{handle}', path], pass_fds=[handle])
        if target != 'tools/out':
            sh(['mount', '-o', 'remount,bind,ro', path])
        os.close(handle)
    # The home on a small file system of its own (a file manager shows the disk's size).
    HOME.mkdir()
    sh(['mount', '-t', 'tmpfs', '-o', 'size=64m,mode=755', 'tmpfs', HOME])
    sh(['cp', '-a', f'{TOOLS}/home/.', HOME])
    socket.sethostname('hostname')
    sh(['ip', 'link', 'set', 'lo', 'up'])


def inside(args):
    app, scratch = APPS[args.apps[0]], args.scratch
    binds = {'tools/home': scratch / 'home', 'tools/out': scratch / 'out', 'tools/record': args.record.parent,
             'tools/bed': TREE / 'helper/bed/fixtures', 'tools/extras': TREE / 'extras', 'tools/apps': HERE}
    binds.update({f'tools/{name}': path for name, path in [('node', args.node), ('claude', args.claude),
                                                            ('pi', args.pi)] if path})
    world(scratch, binds)
    out = TOOLS / 'out'
    with open(out / 'version', 'wb') as version:
        user(app['version'], stdout=version, stderr=subprocess.STDOUT).wait()
    if args.apps[0] == 'batcat':
        user(['batcat', 'cache', '--build'], stdout=subprocess.DEVNULL).wait()
    if 'serve' in app:
        argv, ready = app['serve']
        log = out / 'serve.log'
        user(argv, stdout=log.open('wb'), stderr=subprocess.STDOUT)
        for _ in range(600):
            if ready in log.read_text():
                break
            time.sleep(0.1)
        else:
            raise SystemExit(f'{argv[1]} did not start: {log.read_text()}')
    steps = out / 'steps'
    steps.write_text(''.join(' '.join(map(str, step)) + '\n' for step in app['steps']))
    code = user([TOOLS / 'record' / args.record.name, out / 'app.stream', *SIZE, TOOLS / 'extras/ghostty/dispatch', steps,
                 *app['command']]).wait()
    sys.exit(code)


def cut(data, limit):
    """The stream's records up to `limit` output bytes (the last `out` record cut there)."""
    out, at, sent = bytearray(), 0, 0
    while at < len(data) and sent < limit:
        end = data.index(b'\n', at)
        header = data[at:end].split(b' ')
        if header[0] not in (b'out', b'in'):
            out += data[at:end + 1]
            at = end + 1
            continue
        count = int(header[1])
        body = data[end + 1:end + 1 + count]
        at = end + 2 + count
        if header[0] == b'out':
            body = body[:limit - sent]
            sent += len(body)
        out += header[0] + b' %d\n' % len(body) + body + b'\n'
    return bytes(out)


def home(scratch, name):
    """The world's files: a home holding a copy of the helper's committed sources and the app's configuration."""
    shutil.rmtree(scratch, ignore_errors=True)
    for path in ['home', 'out', 'tmp', 'etc']:
        (scratch / path).mkdir(parents=True)
    (scratch / 'tmp').chmod(0o1777)
    (scratch / 'etc/passwd').write_text(f'root:x:0:0:root:/root:/bin/sh\nuser:x:1000:1000:user:{HOME}:/bin/bash\n')
    (scratch / 'etc/group').write_text('root:x:0:\nuser:x:1000:\n')
    archive = sh(['git', '-C', TREE, 'archive', 'HEAD', 'helper'], capture_output=True).stdout
    sh(['tar', '-x', '-C', scratch / 'home'], input=archive)
    if name == 'batcat':
        (scratch / 'home/.config/bat/themes').mkdir(parents=True)
        shutil.copy(TREE / 'extras/bat/dispatch.tmTheme', scratch / 'home/.config/bat/themes')
    if 'images' in APPS[name]:
        (scratch / 'home/images').mkdir()
        for target, path in APPS[name]['images'].items():
            shutil.copy(TREE / path, scratch / 'home/images' / target)
    if name == 'vim':
        (scratch / 'home/.vim/colors').mkdir(parents=True)
        shutil.copy(TREE / 'extras/vim/colors/dispatch.vim', scratch / 'home/.vim/colors')
        # extras/README.md's setup.
        (scratch / 'home/.vim/vimrc').write_text("syntax enable\nif has('termguicolors')\n  set termguicolors\nendif\ncolorscheme dispatch\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('record', type=Path)
    parser.add_argument('scratch', type=Path)
    parser.add_argument('apps', nargs='*', default=list(APPS))
    parser.add_argument('--node', type=Path)
    parser.add_argument('--claude', type=Path)
    parser.add_argument('--pi', type=Path)
    parser.add_argument('--inside', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    for name in ['record', 'scratch', 'node', 'claude', 'pi']:
        if getattr(args, name):
            setattr(args, name, getattr(args, name).resolve())
    if args.inside:
        return inside(args)
    commit = sh(['git', '-C', TREE, 'rev-parse', 'HEAD'], capture_output=True, text=True).stdout.strip()
    notes = HERE / 'apps.md'
    rows = {line.split(' ')[1]: line for line in notes.read_text().splitlines() if line.startswith('| ') and '.stream' in line} \
        if notes.exists() else {}
    for name in args.apps:
        home(args.scratch, name)
        flags = [f'--{key}={value}' for key in ['node', 'claude', 'pi'] if (value := getattr(args, key))]
        sh(['unshare', '--user', '--map-root-user', '--net', '--mount', '--uts', '--pid', '--fork', '--mount-proc', sys.executable,
            __file__, args.record, args.scratch, name, *flags, '--inside'])
        data = (args.scratch / 'out/app.stream').read_bytes()
        (HERE / f'{name}.stream').write_bytes(cut(data, APPS[name]['limit']) if 'limit' in APPS[name] else data)
        version = (args.scratch / 'out/version').read_text().strip().splitlines()[0]
        command = ' '.join(str(word).replace(str(TOOLS), 'TOOLS') for word in APPS[name]['command'])
        steps = ', '.join(' '.join(map(str, step)) for step in APPS[name]['steps'])
        kept = f'first {APPS[name]["limit"]} output bytes' if 'limit' in APPS[name] else 'all'
        rows[f'{name}.stream'] = f'| {name}.stream | {version} | `{command}` | {steps} | {kept} |'
        print(name, version, (HERE / f'{name}.stream').stat().st_size)
    notes.write_text('\n'.join([
        '# App fixtures', '', f'Written by `apps.py`; do not edit. Each program ran in a 120x40 pty with this crate\'s terminal answering it',
        '(`record/`, with the colors of extras/ghostty/dispatch), in a world of its own: a fresh home holding',
        f'`git archive {commit} helper`, user `user` on host `hostname`, TZ=UTC, en_US.UTF-8, loopback only. bat with',
        'extras/bat/dispatch.tmTheme, vim with extras/vim/colors/dispatch.vim (extras/README.md\'s vimrc), nano, micro and mc',
        'with their defaults; the agents against the fake model APIs of helper/bed/fixtures (TOOLS: where the world binds',
        'them and the agents). Steps (record/src/main.rs): keys 60 ms apart, `wait` for text on the screen.', '',
        '| fixture | version | command | steps | kept |', '| --- | --- | --- | --- | --- |', *[rows[key] for key in sorted(rows)]]) + '\n')
    shutil.rmtree(args.scratch)


main()
