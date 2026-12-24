#!/usr/bin/env python3
"""Real git repositories for Dispatch for iPhone's Commits cases on the live fixture (scripts/mobile-live-fixture.py
start makes them in the login's work folder):

  web          the Commits mode's sample (upstream's CommitsFixture.sample, Mobile/Commits/CommitsFixture.swift at
               2dc162c9): `dark-mode` checked out with a merged `router-upgrade`, `main` and `origin/main` at the merge,
               the tag v1.4.0, Alex Rivera's commits signed with an SSH key, an untracked file
  linear-450   450 commits in a line on `main`, an hour apart, every third signed (paging)
  linear-3000  3000 unsigned commits in a line (a filter that matches nothing for many pages)
  empty        a repository without commits, with an untracked file

Everything is made by git itself. Authors and dates are fixed (ages from NOW, CommitsTests' `now`); the SSH key is
the shared dispatch-test-key and named in the login's allowed signers, so `git verify-commit` answers for it. Commit
hashes are deterministic. A file whose commit names its diff lines (the sample's
c81a2f4) has those lines; the other files' lines are made to their counts.

  python3 scripts/commits_fixture.py WORK HOME   makes them in WORK (HOME: the login's, for its git config)"""
import hashlib
import tempfile
import shutil
from pathlib import Path
import subprocess
import sys
import zlib

NOW = 1_790_000_000
DAY = 24 * 60
ALEX, SAM, PRIYA = ('Alex Rivera', 'alex@example.com'), ('Sam Example', 'sam@example.com'), ('Priya Example', 'priya@example.com')

SIDEBAR = [
    ' import { NavLink } from "react-router";', '-import { useSettings } from "../settings";',
    '+import { ThemeToggle } from "./ThemeToggle";', '+import { useTheme } from "../theme";', ' ',
    ' export function Sidebar({ spaces }: SidebarProps) {', '-  const { theme } = useSettings();',
    '+  const { theme, setTheme } = useTheme();', '   return (', '-    <nav className={`sidebar sidebar-${theme}`}>',
    '+    <nav className="sidebar" data-theme={theme}>', '       <ul>', '         {spaces.map((space) => (',
    '-          <li key={space.id} className={space.unread ? "unread" : ""}>', '-            <NavLink to={space.path} end>',
    '-              {space.unread && <span className="dot" />}', '+          <li key={space.id}>', '+            <NavLink',
    '+              to={space.path}', '+              className={({ isActive }) =>',
    '+                [isActive && "active", space.unread && "unread"].filter(Boolean).join(" ")', '+              }',
    '+            >', '               {space.name}', '             </NavLink>', '           </li>', '         ))}',
    '       </ul>', '+      <footer className="sidebar-footer">', '+        <ThemeToggle value={theme} onChange={setTheme} />',
    '+      </footer>', '     </nav>', '   );', ' }',
]
TOGGLE = ['+' + line for line in [
    'import { Theme } from "../theme";', '', 'const options: { value: Theme; label: string }[] = [',
    '  { value: "system", label: "System" },', '  { value: "light", label: "Light" },', '  { value: "dark", label: "Dark" },',
    '];', '', 'export function ThemeToggle({', '  value,', '  onChange,', '}: {', '  value: Theme;',
    '  onChange: (theme: Theme) => void;', '}) {', '  return (',
    '    <div className="theme-toggle" role="radiogroup" aria-label="Theme">', '      {options.map((option) => (',
    '        <button', '          key={option.value}', '          role="radio"', '          aria-checked={value === option.value}',
    '          className={value === option.value ? "selected" : ""}', '          onClick={() => onChange(option.value)}',
    '        >', '          {option.label}', '        </button>', '      ))}', '    </div>', '  );', '}', '',
]]
TOKENS = [
    ' :root {', '   --canvas: #f2f2f7;', '-  --ink: #111;', '+  --ink: #1c1c1e;', '+  --row: #ffffff;', '+  --accent: #d16ba5;',
    ' }', ' ', '-[data-theme="dark"] {', '-  --canvas: #000;', '+:root[data-theme="dark"] {', '+  --canvas: #000000;',
    '+  --ink: #f2f2f7;', '+  --row: #1c1c1e;', ' }', '+', '+@media (prefers-color-scheme: dark) {',
    '+  :root[data-theme="system"] { --canvas: #000000; --ink: #f2f2f7; --row: #1c1c1e; }',
    '+  .sidebar-footer { border-color: var(--row); }', '+}',
]
MAIN = [
    ' import { createRoot } from "react-dom/client";', ' import { App } from "./App";',
    '+import { applyStoredTheme } from "./theme";', '+import "./styles/tokens.css";', ' ', '+applyStoredTheme();',
    ' createRoot(document.getElementById("root")!).render(<App />);',
]

# label, parents, author, minutes before NOW, subject, body, signed, files: path -> diff lines, or (additions, deletions)
SAMPLE = [
    ('0e3a7c9', [], ALEX, 21 * DAY, 'Initial Vite scaffold', '', False, {'index.html': (13, 0)}),
    ('6f8b1d2', ['0e3a7c9'], ALEX, 8 * DAY, 'Header: collapse search on narrow widths', '', False, {'src/components/Header.tsx': (28, 11)}),
    ('a19c4b3', ['6f8b1d2'], PRIYA, 6 * DAY, 'CI: cache pnpm store between jobs', '', False, {'.github/workflows/ci.yml': (14, 3)}),
    ('d7e2f58', ['a19c4b3'], ALEX, 5 * DAY, 'Spaces list: keyboard navigation', '', True, {'src/components/Spaces.tsx': (73, 21)}),
    ('b0c7e26', ['d7e2f58'], PRIYA, 4 * DAY, 'Docs: deployment notes for the preview environment', '', False, {'docs/deploy.md': (37, 0)}),
    ('41f0d9a', ['b0c7e26'], ALEX, 3 * DAY, 'Release 1.4.0', '', True, {'package.json': (1, 1)}),
    ('e5a4b73', ['b0c7e26'], SAM, 2 * DAY, 'Fix nested route links losing the active class', '', False, {'src/components/NavLink.tsx': (9, 6)}),
    ('2c9d8e0', ['e5a4b73'], SAM, DAY + 60, 'Upgrade react-router to v7', '', False, {'src/router.tsx': (231, 190)}),
    ('9b7ac11', ['41f0d9a', '2c9d8e0'], SAM, DAY + 30, "Merge branch 'router-upgrade'", '', False, {}),
    ('f3e1c02', ['9b7ac11'], ALEX, 300, 'useTheme hook with system preference tracking', '', True, {'src/theme.ts': (54, 0)}),
    ('7d04e9b', ['f3e1c02'], ALEX, 120, 'Theme tokens: dark palette and contrast fixes', '', True, {'src/styles/tokens.css': (88, 14)}),
    ('c81a2f4', ['7d04e9b'], ALEX, 25, 'Sidebar theme toggle and unread rows',
     'Moves the theme switch out of Settings into the sidebar footer so it is one tap away.\n\n'
     'The unread state now renders on the row instead of a dot in the link, matching the mobile app.', True,
     {'src/components/Sidebar.tsx': SIDEBAR, 'src/components/ThemeToggle.tsx': TOGGLE, 'src/styles/tokens.css': TOKENS,
      'src/main.tsx': MAIN}),
]


def linear(count, signed_every):
    """CommitsFixture.linear: `count` commits, the newest "Change <count>", authors alternating from Alex Rivera on
    the newest, an hour apart, every `signed_every`th from the newest signed (none for None). Each changes one line
    of one file (the fixture's own file per commit would make 3000 trees of up to 3000 entries)."""
    commits = []
    for index in reversed(range(count)):
        signed = signed_every is not None and index % signed_every == 0
        parents = [str(index + 1)] if index + 1 < count else []
        commits.append((str(index), parents, ALEX if index % 2 == 0 else SAM, index * 60, f'Change {count - index}', '',
                        signed, {'src/change.ts': (1, 1 if parents else 0)}))
    return commits


def snapshots(commits):
    """Each commit's files (path -> lines). A file a commit changes has its old side in the parent (its diff lines'
    old side, or the lines it deletes): the commit that last wrote it (or the first one) is made to leave exactly that,
    so the change is a modification, as the sample's letters say."""
    exact, ancestors = {}, {}
    for label, parents, *_ in commits:
        ancestors[label] = {label}.union(*(ancestors[p] for p in parents))
    # Each round settles one file's old side: at most one per change.
    for _ in range(sum(len(commit[7]) for commit in commits) + 1):
        made, conflict = {}, None
        for label, parents, _, _, _, _, _, files in commits:
            tree = dict(made[parents[0]]) if parents else {}
            for other in parents[1:]:
                # A merge takes what the other side changed since the two sides parted.
                base = made[next(c[0] for c in reversed(commits) if c[0] in ancestors[parents[0]] & ancestors[other])]
                tree.update({path: lines for path, lines in made[other].items() if lines != base.get(path)})
            for path, change in files.items():
                # The old side the change needs in the parent: its diff lines', or as many lines as it deletes.
                if isinstance(change, list):
                    old = [line[1:] for line in change if line[0] in ' -']
                    missing = tree.get(path, []) != old
                    tree[path] = [line[1:] for line in change if line[0] in ' +']
                else:
                    added, deleted = change
                    old = tree.get(path) or [f'{path} {n}' for n in range(deleted)]
                    missing = path not in tree and deleted > 0
                    tree[path] = old[deleted:] + [f'{path} {label} {n}' for n in range(added)]
                if missing and conflict is None:
                    conflict = (label, path, old)
            tree.update({path: lines for (writer, path), lines in exact.items() if writer == label})
            made[label] = tree
        if conflict is None:
            return made
        # The commit before it that last wrote the file (by counts), else the first commit, leaves the old side.
        label, path, old = conflict
        before = [commit for commit in commits[:[c[0] for c in commits].index(label)]]
        writer = next((c[0] for c in reversed(before) if path in c[7] and not isinstance(c[7][path], list)), commits[0][0])
        exact[(writer, path)] = old
    raise SystemExit('commits_fixture: the diff lines cannot all hold')


def git(folder, *arguments, env=None, input=None):
    return subprocess.run(['git', '-C', str(folder), *arguments], env=env, input=input, capture_output=True, text=True,
                          check=True).stdout.strip()


def build(folder, commits, branches, head, key, untracked=None):
    """The repository in `folder`: `commits` (oldest first), `branches` (ref -> label), HEAD on `head`'s ref, its work
    tree checked out, and `untracked` (path -> text). Objects are written as git stores them (one git process per
    commit would take minutes for 3000); a signed commit's signature is ssh-keygen's over the commit, as git signs."""
    folder.mkdir(parents=True)
    git(folder, '-c', 'init.defaultBranch=main', 'init', '-q')
    objects, written, blobs = folder / '.git/objects', set(), {}

    def store(kind, body):
        data = f'{kind} {len(body)}\0'.encode() + body
        name = hashlib.sha1(data).hexdigest()
        if name not in written:
            written.add(name)
            (objects / name[:2]).mkdir(exist_ok=True)
            (objects / name[:2] / name[2:]).write_bytes(zlib.compress(data, 1))
        return name

    def blob(lines):
        # A file's lines are one list from the commit that wrote them on: hashed once.
        if id(lines) not in blobs:
            blobs[id(lines)] = (lines, store('blob', ''.join(line + '\n' for line in lines).encode()))
        return blobs[id(lines)][1]

    def tree(files):
        """The tree of `files` (path -> lines): folders as trees, git's order (a folder sorts as its name + '/')."""
        entries, folders = {}, {}
        for path, lines in files.items():
            first, _, rest = path.partition('/')
            if rest:
                folders.setdefault(first, {})[rest] = lines
            else:
                entries[first] = (b'100644', blob(lines))
        entries.update({name: (b'40000', tree(inner)) for name, inner in folders.items()})
        order = sorted(entries, key=lambda name: name + '/' if entries[name][0] == b'40000' else name)
        return store('tree', b''.join(entries[n][0] + b' ' + n.encode() + b'\0' + bytes.fromhex(entries[n][1]) for n in order))

    trees, hashes = snapshots(commits), {}
    for label, parents, who, minutes, subject, body, signed, _ in commits:
        person = f'{who[0]} <{who[1]}> {NOW - minutes * 60} +0000'
        header = f'tree {tree(trees[label])}\n' + ''.join(f'parent {hashes[p]}\n' for p in parents)
        header += f'author {person}\ncommitter {person}\n'
        message = '\n' + subject + (f'\n\n{body}' if body else '') + '\n'
        if signed:
            signature = subprocess.run(['/usr/bin/ssh-keygen', '-q', '-Y', 'sign', '-n', 'git', '-f', str(key)],
                                       input=(header + message).encode(), capture_output=True, check=True).stdout.decode()
            header += 'gpgsig ' + signature.rstrip('\n').replace('\n', '\n ') + '\n'
        hashes[label] = store('commit', (header + message).encode())
    for ref, label in branches.items():
        git(folder, 'update-ref', ref, hashes[label])
    git(folder, 'symbolic-ref', 'HEAD', head)
    git(folder, 'reset', '-q', '--hard')
    for path, text in (untracked or {}).items():
        (folder / path).parent.mkdir(parents=True, exist_ok=True)
        (folder / path).write_text(text)
    # The mobile fixture's per-case cleanup walks this work tree even for tests that
    # never use Git. Pack the same history so it does not walk one file per object.
    git(folder, 'repack', '-ad')
    return hashes


REPOSITORIES = ('web', 'linear-450', 'linear-3000')


def cached(shared):
    """The built repositories under build/fixture-cache, keyed by this script and the signing key: made once (in a
    folder of its own, renamed into place, so lanes starting together never see a half-built one)."""
    digest = hashlib.sha256(Path(__file__).read_bytes() + shared.read_bytes()).hexdigest()[:16]
    target = Path(__file__).resolve().parent.parent / 'build/fixture-cache' / f'commits-{digest}'
    if target.is_dir():
        return target
    target.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix='commits-', dir=target.parent))
    try:
        key = staging / 'key'
        shutil.copyfile(shared, key)
        key.chmod(0o600)
        build(staging / 'web', SAMPLE, {'refs/heads/dark-mode': 'c81a2f4', 'refs/heads/main': '9b7ac11',
                                        'refs/remotes/origin/main': '9b7ac11', 'refs/tags/v1.4.0': '41f0d9a'},
              'refs/heads/dark-mode', key, {'docs/theming.md': 'Theming notes.\n'})
        build(staging / 'linear-450', linear(450, 3), {'refs/heads/main': '0'}, 'refs/heads/main', key)
        build(staging / 'linear-3000', linear(3000, None), {'refs/heads/main': '0'}, 'refs/heads/main', key)
        key.unlink()
        try:
            staging.rename(target)
        except OSError:
            pass  # Another lane renamed its build first: the same repositories.
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    return target


def make(work, home):
    work, home = Path(work), Path(home)
    key = home / '.ssh/commits_ed25519'
    key.parent.mkdir(mode=0o700, exist_ok=True)
    # Shared public test vector; the fixture alone installs its private copy with SSH permissions.
    shared = Path(__file__).resolve().parent.parent / 'test/keys/dispatch-test-key'
    shutil.copyfile(shared, key)
    key.chmod(0o600)
    shutil.copyfile(shared.with_suffix('.pub'), key.with_suffix('.pub'))
    signers = home / '.config/git/allowed_signers'
    signers.parent.mkdir(parents=True, exist_ok=True)
    signers.write_text('alex@example.com,sam@example.com namespaces="git" ' + (key.with_suffix('.pub')).read_text())
    with open(home / '.gitconfig', 'a') as config:
        config.write(f'[gpg "ssh"]\n\tallowedSignersFile = {signers}\n')
    # The three repositories are the same every time (fixed clock, the shared key's deterministic signatures): built once
    # per version of this script and key, then cloned (APFS copy-on-write) into each fixture. Built afresh for every
    # start, four simulator lanes starting together wrote 4 x 14,000 objects at once and waited on the disk.
    for name in REPOSITORIES:
        subprocess.run(['/bin/cp', '-c', '-R', '-p', str(cached(shared) / name), str(work / name)], check=True)
    empty = work / 'empty'
    empty.mkdir()
    git(empty, '-c', 'init.defaultBranch=main', 'init', '-q')
    (empty / 'README.md').write_text('Not committed yet.\n')


if __name__ == '__main__':
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    make(*sys.argv[1:])
