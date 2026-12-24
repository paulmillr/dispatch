#!/usr/bin/env python3
"""Fails when the Mac app holds a file it should not, or lacks one it needs (scripts/release/app.sh runs it):

    python3 -I scripts/release/contents.py APP

Whatever is added to a source folder or a package's resources otherwise lands in the app unnoticed. A file that belongs
there gets a line in EXPECTED; `*` stays within one folder.
"""
from pathlib import Path
import re
import sys

EXPECTED = (
    'Contents/Info.plist',
    'Contents/PkgInfo',
    'Contents/_CodeSignature/CodeResources',
    'Contents/MacOS/Dispatch',
    'Contents/Resources/AppIcon.icns',
    'Contents/Resources/Assets.car',
    'Contents/Resources/Licenses.html',
    'Contents/Resources/dispatch-helper',
    'Contents/Resources/Fonts/*.otf',
    'Contents/Resources/Fonts/*.ttf',
    'Contents/Resources/ghostty/themes.conf',
    'Contents/Resources/ghostty/shell-integration/bash/bash-preexec.sh',
    'Contents/Resources/ghostty/shell-integration/bash/ghostty.bash',
    'Contents/Resources/ghostty/shell-integration/elvish/lib/ghostty-integration.elv',
    'Contents/Resources/ghostty/shell-integration/fish/vendor_conf.d/ghostty-shell-integration.fish',
    'Contents/Resources/ghostty/shell-integration/nushell/vendor/autoload/ghostty.nu',
    'Contents/Resources/ghostty/shell-integration/zsh/.zshenv',
    'Contents/Resources/ghostty/shell-integration/zsh/ghostty-integration',
    'Contents/Resources/helper/darwin-arm64',
    'Contents/Resources/helper/darwin-universal',
    'Contents/Resources/helper/linux-aarch64.gz',
    'Contents/Resources/helper/linux-x86_64.gz',
    'Contents/Resources/helper/version',
)


def problems(files):
    patterns = {line: re.compile(re.escape(line).replace(r'\*', '[^/]*')) for line in EXPECTED}
    unexpected = [file for file in files if not any(p.fullmatch(file) for p in patterns.values())]
    missing = [line for line, p in patterns.items() if not any(p.fullmatch(file) for file in files)]
    return [f'unexpected: {file}' for file in unexpected] + [f'missing: {line}' for line in missing]


if __name__ == '__main__':
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_dir():
        sys.exit('usage: release/contents.py APP')
    app = Path(sys.argv[1])
    files = sorted(str(path.relative_to(app)) for path in app.rglob('*') if path.is_symlink() or not path.is_dir())
    found = problems(files)
    if found:
        sys.exit('\n'.join([f'error: {app.name} does not hold what scripts/release/contents.py expects', *found]))
    print(f'{app.name}: {len(files)} files, as expected')
