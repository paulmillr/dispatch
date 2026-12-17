#!/usr/bin/env python3
"""What a fresh checkout needs before Xcode builds the iPhone app (docs/ios.md, Building and running): the pinned Rust
with its iOS targets (scripts/setup-ssh-rust.py) and the helper's XCFramework (scripts/build-mobile-ssh.py, which
fetches the locked crates once). Xcode resolves that XCFramework before any pre-build script runs, for every scheme
of DispatchMobile.xcodeproj (the Mac's project has no such package), so `scripts/setup.sh --mobile` calls this, as do
`test/run.sh --platform ios` and test/ios-release.py.

Offline-aware like the Mac's setup: with DISPATCH_SETUP_OFFLINE=1 nothing is downloaded; a missing toolchain or
crate cache then fails with the command to run online once."""
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
FRAMEWORK = ROOT / 'build/mobile-ssh/DispatchHelper.xcframework'
HEADERS = ROOT / 'helper/protocol/swift/Sources/CDispatchHelper'
CARGO = ROOT / 'build/rust/bin/cargo'


def current(framework=FRAMEWORK, headers=HEADERS):
    """Whether every slice of the XCFramework carries the checked-in C header and module map. A pull that changes
    them must rebuild it here: the package compiles against it before the app's pre-build script would."""
    slices = [path for path in framework.glob('*/Headers') if path.is_dir()]
    return bool(slices) and all((folder / file.name).is_file() and (folder / file.name).read_bytes() == file.read_bytes()
                                for folder in slices for file in headers.iterdir())


def downloads():
    """Whether ensure() would download: the XCFramework is stale and the locked crates are not all in build/cargo (or
    there is no toolchain yet to tell). setup.sh asks consent for it with the other downloads."""
    if current():
        return False
    if not CARGO.is_file():
        return True
    env = dict(os.environ, CARGO_HOME=str(ROOT / 'build/cargo'),
               PATH=str(CARGO.parent) + os.pathsep + os.environ.get('PATH', ''))
    return subprocess.run([CARGO, 'fetch', '--locked', '--offline'], cwd=ROOT / 'helper/linked', env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 0


def ensure(offline=None, quiet=False):
    """Prepares what is missing; quick when everything is there."""
    if offline is None:
        offline = os.environ.get('DISPATCH_SETUP_OFFLINE') == '1'
    run = lambda arguments: subprocess.run([sys.executable, *map(str, arguments)], cwd=ROOT, check=True,
                                           stdout=subprocess.DEVNULL if quiet else None)
    # Returns at once when the pinned toolchain (with aarch64-apple-ios and -ios-sim) is ready; links a matching
    # rustup toolchain without the network; downloads only online.
    run([ROOT / 'scripts/setup-ssh-rust.py', *(['--offline'] if offline else [])])
    if current():
        return
    try:
        arguments = [ROOT / 'scripts/build-mobile-ssh.py']
        if not offline:
            arguments.append('--fetch')
        platform = os.environ.get('DISPATCH_MOBILE_PLATFORM')
        if platform:
            arguments += ['--platform', platform]
        if os.environ.get('CONFIGURATION') == 'Debug' or os.environ.get('DISPATCH_HELPER_PROFILE') == 'local':
            arguments += ['--profile', 'local']
        run(arguments)
    except subprocess.CalledProcessError:
        if offline:
            raise SystemExit('The iPhone helper needs its crates: run python3 scripts/build-mobile-ssh.py --fetch '
                             'online once.')
        raise


if __name__ == '__main__':
    ensure(offline='--offline' in sys.argv or None)
