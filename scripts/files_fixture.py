#!/usr/bin/env python3
"""Folders for Dispatch for iPhone's Files cases on the live fixture (scripts/mobile-live-fixture.py start makes them
in the login's work folder):

  files/web    the web app of upstream's FilesListingTests.tree (2dc162c9): its root, `src`, `src/components`, `docs`
               and a `node_modules` the search never enters, each file of its size and age (minutes before NOW); a git
               repository whose status is upstream's records: src/main.tsx modified, src/theme.ts added, src/app.tsx
               in a merge conflict, src/components untracked
  files/status upstream's ReviewChangesTests porcelain as a real repository (branch dark-mode, 2 ahead and 1 behind its
               upstream): src/theme.ts staged (+31), src/components/Sidebar.tsx unstaged (-6), src/frame.ts renamed to
               src/layout.ts staged (+2 -1), assets/logo.png an unstaged binary (49152 -> 52224 bytes), src/merge.ts in
               a merge conflict, docs/theming.md (4 lines, no final newline) and assets/icon.bin (5 bytes) untracked,
               node_modules/ ignored; files/status-outside is a folder in no repository; files/status-broken a
               repository whose HEAD names a missing commit
  files/empty  an empty folder
  files/folders/  trees of folders for the listing's and the search's bounds: `deep` (three folders in every folder),
               `chain` (one in each, deeper than the search goes), `wide` (two in each), `f/0…59` (one each) and
               `bad/x`, which the login may not list

  python3 scripts/files_fixture.py WORK   makes them in WORK"""
import os
from pathlib import Path
import subprocess
import sys
import textwrap

NOW = 1_800_000_000
# path -> size in bytes and age in minutes; a path ending in / is a folder
WEB = {
    '.env': (12, 600), 'README.md': (2_200, 120), 'node_modules/': (0, 3_000), 'node_modules/theme-lib/': (0, 3_000),
    'src/': (0, 4), 'src/theme.ts': (1_800, 25), 'src/app.tsx': (2_400, 2_880), 'src/main.tsx': (912, 2_880),
    'src/components/': (0, 4), 'src/components/ThemeToggle.tsx': (1_500, 4), 'src/components/Sidebar.tsx': (3_400, 4),
    'docs/': (0, 60), 'docs/theming.md': (1_400, 60),
}


def git(folder, *arguments, check=True):
    environment = dict(os.environ, GIT_AUTHOR_NAME='Sam Example', GIT_AUTHOR_EMAIL='sam@example.com',
                       GIT_COMMITTER_NAME='Sam Example', GIT_COMMITTER_EMAIL='sam@example.com',
                       GIT_AUTHOR_DATE=f'{NOW - 3_000 * 60} +0000', GIT_COMMITTER_DATE=f'{NOW - 3_000 * 60} +0000')
    subprocess.run(['git', '-C', str(folder), '-c', 'commit.gpgsign=false', *arguments], env=environment, check=check,
                   capture_output=True)


def text(path, size, mark=''):
    """`size` bytes of lines naming the file (and `mark`), the last one cut to fit."""
    line = f'{path} {mark}'.strip() + '\n'
    return (line * (size // len(line) + 1))[:size]


def web(root):
    root.mkdir(parents=True)
    for path, (size, _) in WEB.items():
        if path.endswith('/'):
            (root / path).mkdir(parents=True, exist_ok=True)
    git(root, '-c', 'init.defaultBranch=main', 'init', '-q')
    (root / '.gitignore').write_text('node_modules/\n')
    for path in ['.env', 'README.md', 'src/app.tsx', 'src/main.tsx', 'docs/theming.md']:
        (root / path).write_text(text(path, WEB[path][0]))
    git(root, 'add', '-A')
    git(root, 'commit', '-q', '-m', 'Web app')
    # A conflict in app.tsx: both sides change its first line.
    git(root, 'checkout', '-q', '-b', 'other')
    (root / 'src/app.tsx').write_text(text('src/app.tsx', WEB['src/app.tsx'][0], 'other'))
    git(root, 'commit', '-q', '-a', '-m', 'Other side')
    git(root, 'checkout', '-q', 'main')
    (root / 'src/app.tsx').write_text(text('src/app.tsx', WEB['src/app.tsx'][0], 'main'))
    git(root, 'commit', '-q', '-a', '-m', 'This side')
    git(root, 'merge', '-q', 'other', check=False)
    (root / 'src/theme.ts').write_text(text('src/theme.ts', WEB['src/theme.ts'][0]))
    git(root, 'add', 'src/theme.ts')
    (root / 'src/main.tsx').write_text(text('src/main.tsx', WEB['src/main.tsx'][0], 'changed'))
    for path in ['src/components/ThemeToggle.tsx', 'src/components/Sidebar.tsx']:
        (root / path).write_text(text(path, WEB[path][0]))
    # Ages last, deepest first: writing a file moves its folder's.
    for path in sorted(WEB, key=lambda p: -p.count('/')):
        stamp = NOW - WEB[path][1] * 60
        os.utime(root / path, (stamp, stamp))


def status(root, origin):
    """Upstream's ReviewChangesTests porcelain, made by git itself (see the module's docstring)."""
    for folder in ['src/components', 'assets', 'docs', 'node_modules']:
        (root / folder).mkdir(parents=True)
    git(root, '-c', 'init.defaultBranch=dark-mode', 'init', '-q')
    lines = lambda name, count: ''.join(f'{name} line {index}\n' for index in range(count))
    (root / '.gitignore').write_text('node_modules/\n')
    (root / 'src/frame.ts').write_text(lines('frame', 20))
    (root / 'src/components/Sidebar.tsx').write_text(lines('sidebar', 20))
    (root / 'src/merge.ts').write_text('base\n')
    # A tracked file in docs/, so git lists the untracked docs/theming.md itself rather than the folder.
    (root / 'docs/index.md').write_text('# Docs\n')
    (root / 'assets/logo.png').write_bytes(bytes(range(256)) * (49152 // 256))
    git(root, 'add', '-A')
    git(root, 'commit', '-q', '-m', 'Status fixture')
    git(origin.parent, 'init', '-q', '--bare', origin.name)
    git(root, 'remote', 'add', 'origin', str(origin))
    # Behind 1: a commit only the upstream has.
    (root / 'README.md').write_text('upstream\n')
    git(root, 'add', 'README.md')
    git(root, 'commit', '-q', '-m', 'Upstream only')
    git(root, 'push', '-q', '-u', 'origin', 'dark-mode')
    git(root, 'reset', '-q', '--hard', 'HEAD~1')
    # Ahead 2, the second one this side of a conflict in src/merge.ts.
    git(root, 'checkout', '-q', '-b', 'other')
    (root / 'src/merge.ts').write_text('other\n')
    git(root, 'commit', '-q', '-a', '-m', 'Other side')
    git(root, 'checkout', '-q', 'dark-mode')
    (root / 'notes.txt').write_text('notes\n')
    git(root, 'add', 'notes.txt')
    git(root, 'commit', '-q', '-m', 'Notes')
    (root / 'src/merge.ts').write_text('mine\n')
    git(root, 'commit', '-q', '-a', '-m', 'This side')
    git(root, 'merge', '-q', 'other', check=False)
    (root / 'src/theme.ts').write_text(lines('theme', 31))
    git(root, 'add', 'src/theme.ts')
    git(root, 'mv', 'src/frame.ts', 'src/layout.ts')
    layout = lines('frame', 20).replace('frame line 3\n', 'layout line 3\n') + 'layout line 20\n'
    (root / 'src/layout.ts').write_text(layout)
    git(root, 'add', 'src/layout.ts')
    (root / 'src/components/Sidebar.tsx').write_text(lines('sidebar', 14))
    (root / 'assets/logo.png').write_bytes(bytes(range(256)) * (52224 // 256))
    (root / 'docs/theming.md').write_text('# Theming\n\nTokens.\nLast line')
    (root / 'assets/icon.bin').write_bytes(bytes([0, 255, 1, 2, 3]))
    (root / 'node_modules/lib.js').write_text('ignored\n')


def tree(root, children, depth):
    """`children` folders d0, d1, … in every folder, `depth` levels down."""
    if depth == 0:
        return
    for index in range(children):
        (root / f'd{index}').mkdir(parents=True)
        tree(root / f'd{index}', children, depth - 1)


def make(work):
    work = Path(work)
    web(work / 'files/web')
    session = work / 'files/session'
    session.mkdir()
    (session / 'a.ts').write_text('let a = 1\n')
    review = work / 'files/review'
    review.mkdir()
    git(review, '-c', 'init.defaultBranch=dark-mode', 'init', '-q')
    git(review, 'commit', '--allow-empty', '-q', '-m', 'Review fixture')
    # ReviewChangesTests.testDiffsAndText: real tracked, renamed, literal-path and untracked changes.
    reader = work / 'files/reader'
    for folder in ['src/components', 'docs', 'assets']:
        (reader / folder).mkdir(parents=True, exist_ok=True)
    git(reader, '-c', 'init.defaultBranch=main', 'init', '-q')
    for path, content in {'src/components/Sidebar.tsx': 'old\n', 'src/frame.ts': 'frame\n',
                          'src/[id].ts': 'old\n', 'src/theme.ts': 'one\ntwo\n'}.items():
        (reader / path).write_text(content)
    git(reader, 'add', '.')
    git(reader, 'commit', '-q', '-m', 'Reader fixture')
    git(reader, 'mv', 'src/frame.ts', 'src/layout.ts')
    (reader / 'src/components/Sidebar.tsx').write_text('new\n')
    (reader / 'src/[id].ts').write_text('new\n')
    (reader / 'docs/theming.md').write_text('# Theming\n\nTokens.\nLast line')
    (reader / 'assets/icon.bin').write_bytes(bytes([0, 255, 1, 2, 3]))
    status(work / 'files/status', work / 'files/status-origin.git')
    (work / 'files/status-outside').mkdir()
    broken = work / 'files/status-broken'
    broken.mkdir()
    git(broken, '-c', 'init.defaultBranch=main', 'init', '-q')
    git(broken, 'commit', '--allow-empty', '-q', '-m', 'Broken fixture')
    (broken / '.git/refs/heads/main').write_text('1234567890123456789012345678901234567890\n')
    (work / 'files/empty').mkdir()
    preview = work / 'files/preview'
    preview.mkdir()
    # Use the same upstream sample as FilePreviewTests, preserving Swift multiline-string indentation/newlines.
    sample = (Path(__file__).resolve().parent.parent / 'Mobile/Files/FilesSample.swift').read_text()
    doc = sample.split('static let themingDoc = """\n', 1)[1].split('        """', 1)[0]
    (preview / 'README.md').write_text(textwrap.dedent(doc).removesuffix('\n'))
    (preview / 'app.bin').write_bytes(bytes([0, 1, 2, 3]))
    # WebAssembly's magic and version: FilePreviewTests names its format.
    (preview / 'app.wasm').write_bytes(bytes([0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]))
    # FilePreview.wholeLimit is 8 MiB; one byte beyond it must not offer Load all.
    (preview / 'huge.log').write_bytes(b'a' * (8 * 1024 * 1024 + 1))
    folders = work / 'files/folders'
    # 3^6 folders under deep: more than the search's 400; chain: past its 12 levels; wide: 2^7 folders.
    tree(folders / 'deep', 3, 6)
    tree(folders / 'chain', 1, 16)
    tree(folders / 'wide', 2, 7)
    for index in range(60):
        tree(folders / 'f' / str(index), 1, 1)
    (folders / 'bad/x').mkdir(parents=True)
    (folders / 'bad/x').chmod(0)


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    make(sys.argv[1])
