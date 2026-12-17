#!/usr/bin/env python3
"""Offline setup preflight and one consent shared by its child downloaders.

`--setup` prepares what the Mac app builds with; `--setup --mobile` also the iPhone app's SSH engine
(scripts/setup_mobile.py), which only DispatchMobile.xcodeproj resolves."""
import importlib.util
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
LOCK = json.loads((ROOT / 'scripts/build.lock.json').read_text())
APPROVAL = 'DISPATCH_SETUP_APPROVED'


def environment():
    build = ROOT / 'build'
    return dict(os.environ, TMPDIR=str(build / 'tmp'), CFFIXED_USER_HOME=str(build / 'user'),
                XDG_CACHE_HOME=str(build / 'cache'), CARGO_HOME=str(build / 'cargo'),
                CLANG_MODULE_CACHE_PATH=str(build / 'modules'), SWIFT_MODULE_CACHE_PATH=str(build / 'modules'),
                PYTHONDONTWRITEBYTECODE='1')


def load_script(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / 'scripts' / (name + '.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def describe(component):
    return {
        'xcodegen': f'XcodeGen   {LOCK["xcodegen"]["version"]}\n'
                    '      Generates the Xcode project · build/tools',
        'rust': f'Rust       {LOCK["rust"]["version"]}\n'
                '      SSH helper compiler and tools; macOS + Linux targets · build/rust',
        'helper-crates': 'Helper crates  helper/Cargo.lock\n'
                         '      The helper builds offline with them · build/cargo',
        'ssh-engine': 'iPhone SSH engine crates  Mobile/Transport/Core/Cargo.lock\n'
                      '      The iPhone app\'s SSH transport · build/cargo, build/mobile-ssh',
    }[component]


def show_consent(message, end='\n'):
    print(message, end=end, file=sys.stderr, flush=True)
    # Support callers that capture stderr and supply a separate prompt descriptor.
    descriptor = os.environ.get('DISPATCH_SETUP_UI_FD')
    if descriptor is not None:
        os.write(int(descriptor), (message + end).encode())


def confirm(components):
    components = list(dict.fromkeys(components))
    if not components:
        return
    if os.environ.get('DISPATCH_SETUP_OFFLINE') == '1':
        raise RuntimeError('Offline setup is missing: ' + ', '.join(components) + '. Run bash scripts/setup.sh online once.')
    if APPROVAL in os.environ:
        unexpected = set(components) - set(os.environ[APPROVAL].split(','))
        if unexpected:
            raise RuntimeError('Setup requirements changed after confirmation: ' + ', '.join(sorted(unexpected)) + '. Rerun setup.')
        return
    show_consent('\n    Dependencies to prepare\n'
                 '    Cached downloads are reused.\n')
    for component in components:
        show_consent('    • ' + describe(component) + '\n')
    show_consent('    Downloads are pinned and SHA-256 verified.\n'
                 '    Package versions and sources: scripts/build.lock.json\n'
                 '    Tools, downloads and caches stay inside this checkout.\n\n'
                 '    Install/download ALL dependencies listed above? [y/N] ', end='')
    answer = sys.stdin.readline().strip().lower()
    show_consent('')
    if answer not in ('y', 'yes'):
        raise RuntimeError('Setup cancelled; no dependencies were downloaded or installed.')


@contextmanager
def progress(label):
    started = time.monotonic()
    print(f'\n    … {label}', file=sys.stderr, flush=True)
    try:
        yield
    except BaseException:
        print(f'    ✗ {label}  {time.monotonic() - started:.1f}s', file=sys.stderr, flush=True)
        raise
    else:
        print(f'    ✓ {label}  {time.monotonic() - started:.1f}s', file=sys.stderr, flush=True)


def succeeds(command):
    return subprocess.run(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def cargo_environment():
    """The pinned toolchain's cargo and rustc (never a rustup shim on PATH), with the checkout's own crate cache."""
    return {**os.environ, 'CARGO_HOME': str(ROOT / 'build/cargo'),
            'PATH': str(ROOT / 'build/rust/bin') + os.pathsep + os.environ.get('PATH', '')}


def helper_crates_ready():
    """Our helper builds offline (build-ssh-helper.py --frozen): its locked crates in build/cargo, for the Mac app as
    for the iPhone's."""
    cargo = ROOT / 'build/rust/bin/cargo'
    if not cargo.is_file():
        return False
    return subprocess.run([str(cargo), 'fetch', '--locked', '--offline'], cwd=ROOT / 'helper', env=cargo_environment(),
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def fetch_helper_crates(offline):
    subprocess.run([str(ROOT / 'build/rust/bin/cargo'), 'fetch', '--locked', *(['--offline'] if offline else [])],
                   cwd=ROOT / 'helper', env=cargo_environment(), check=True)


def plan(mobile=False):
    tools = load_script('setup-build-tools')
    rust = load_script('setup-ssh-rust')
    missing = []
    try:
        tools.resolve('xcodegen', offline=True)
    except RuntimeError as error:
        if not str(error).startswith('Missing compatible '):
            raise
        missing.append('xcodegen')
    if not rust.available():
        missing.append('rust')
    if not helper_crates_ready():
        missing.append('helper-crates')
    if mobile and load_script('setup_mobile').downloads():
        missing.append('ssh-engine')
    return missing


def _setup_stamp_key(mobile):
    """Fast stat-only key for `--setup` so warm builds skip xcodebuild/cargo subprocesses (~10 ms)."""
    watched = [ROOT / 'scripts/build.lock.json', ROOT / 'helper/Cargo.lock',
               ROOT / 'build/rust/bin/cargo', ROOT / 'build/rust/bin/rustc']
    if mobile:
        watched += [ROOT / 'helper/linked/Cargo.lock', ROOT / 'build/mobile-ssh/DispatchHelper.xcframework/Info.plist']
        headers = ROOT / 'helper/protocol/swift/Sources/CDispatchHelper'
        if headers.is_dir():
            watched += sorted(headers.iterdir())
    entries = []
    for path in watched:
        if not path.exists():
            return None
        st = path.stat()
        entries.append([str(path.relative_to(ROOT)), st.st_size, st.st_mtime_ns, st.st_ctime_ns, st.st_ino])
    xcode_link = Path('/var/db/xcode_select_link')
    xcode_select = os.readlink(xcode_link) if xcode_link.is_symlink() else ''
    return {
        'mobile': mobile,
        'developer_dir': os.environ.get('DEVELOPER_DIR', ''),
        'xcode_select': xcode_select,
        'entries': entries,
    }


def _setup_stamp_ready(mobile):
    stamp = ROOT / 'build' / ('setup-ready-mobile.json' if mobile else 'setup-ready.json')
    key = _setup_stamp_key(mobile)
    if key is None or not stamp.is_file():
        return False
    try:
        saved = json.loads(stamp.read_text())
    except (OSError, ValueError):
        return False
    if saved.get('key') != key:
        return False
    xcodegen = saved.get('xcodegen')
    if not xcodegen or not Path(xcodegen).is_file():
        return False
    if mobile and not load_script('setup_mobile').current():
        return False
    return True


def _write_setup_stamp(mobile, xcodegen):
    key = _setup_stamp_key(mobile)
    if key is None:
        return
    stamp = ROOT / 'build' / ('setup-ready-mobile.json' if mobile else 'setup-ready.json')
    stamp.parent.mkdir(parents=True, exist_ok=True)
    stamp.write_text(json.dumps({'key': key, 'xcodegen': str(xcodegen)}) + '\n')


def main():
    if sys.argv[1:] in (['--setup'], ['--setup', '--mobile']):
        wants_mobile = sys.argv[2:] == ['--mobile']
        os.environ.update(environment())
        for key in ('TMPDIR', 'CFFIXED_USER_HOME'):
            Path(os.environ[key]).mkdir(parents=True, exist_ok=True)
        if _setup_stamp_ready(wants_mobile):
            return
        if not (succeeds(['xcodebuild', '-version']) and
                succeeds(['xcrun', '--sdk', 'macosx', '--find', 'swiftc'])):
            raise RuntimeError('Full Xcode is required. Install/select Xcode and complete its first-launch setup.')
        if not succeeds(['xcodebuild', '-checkFirstLaunchStatus']):
            raise RuntimeError('Complete Xcode first-launch setup, then rerun ./build.sh.')
        os.environ.pop(APPROVAL, None)
        components = plan(wants_mobile)
        confirm(components)
        os.environ[APPROVAL] = ','.join(components)
        tools = load_script('setup-build-tools')
        with progress(f'XcodeGen {LOCK["xcodegen"]["version"]} · preparing project generator'):
            xcodegen = tools.resolve('xcodegen')
        with progress(f'Rust {LOCK["rust"]["version"]} · preparing SSH helper toolchain'):
            subprocess.run([sys.executable, str(ROOT / 'scripts/setup-ssh-rust.py')], check=True)
        if 'helper-crates' in components:
            with progress('Helper crates · build/cargo'):
                fetch_helper_crates(os.environ.get('DISPATCH_SETUP_OFFLINE') == '1')
        mobile = load_script('setup_mobile')
        if wants_mobile and not mobile.current():
            # SwiftPM resolves the iPhone package's binary target before any build script runs.
            with progress('iPhone SSH engine · building build/mobile-ssh'):
                mobile.ensure()
        _write_setup_stamp(wants_mobile, xcodegen)
        return
    if len(sys.argv) > 1:
        # Shell download sites must be covered by the original approval, even if
        # prerequisites disappear between preflight and execution.
        if APPROVAL not in os.environ:
            raise RuntimeError('Run bash scripts/setup.sh to approve downloads first.')
        confirm(sys.argv[1:])
        return
    components = plan()
    confirm(components)
    # stdout is exclusively the child-process approval scope, never prompt text.
    print(','.join(components))


if __name__ == '__main__':
    try:
        main()
    except (RuntimeError, OSError, subprocess.SubprocessError) as error:
        raise SystemExit(str(error))
