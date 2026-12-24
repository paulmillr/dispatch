#!/usr/bin/env python3
"""What a fresh checkout needs before Xcode builds the iPhone app (docs/ios.md, Building and running): the pinned Rust
with its iOS targets (scripts/setup-ssh-rust.py) and the helper's XCFramework (scripts/build-mobile-ssh.py, built
offline: the helper takes no package from a registry). Xcode resolves that XCFramework before any pre-build script runs, for every scheme
of DispatchMobile.xcodeproj (the Mac's project has no such package), so `scripts/setup.sh --mobile` calls this, as do
`test/run.sh --platform ios` and test/ios-release.py.

Offline-aware like the Mac's setup: with DISPATCH_SETUP_OFFLINE=1 nothing is downloaded; a missing toolchain then
fails with the command to run online once. The toolchain is the only download."""
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
FRAMEWORK = ROOT / 'build/mobile-ssh/DispatchHelper.xcframework'
HEADERS = ROOT / 'helper/protocol/swift/Sources/CDispatchHelper'


def current(framework=FRAMEWORK, headers=HEADERS):
    """Whether every slice of the XCFramework carries the checked-in C header and module map. A pull that changes
    them must rebuild it here: the package compiles against it before the app's pre-build script would."""
    slices = [path for path in framework.glob('*/Headers') if path.is_dir()]
    return bool(slices) and all((folder / file.name).is_file() and (folder / file.name).read_bytes() == file.read_bytes()
                                for folder in slices for file in headers.iterdir())


def has(platform, framework=FRAMEWORK):
    """Whether the XCFramework has `platform`'s library (none named: any). It holds what was built last, and Xcode checks
    it before the build phase that would make it: a phone's build after a simulator's failed on it."""
    name = {'iphoneos': 'ios-arm64', 'iphonesimulator': 'ios-arm64-simulator'}.get(platform)
    return name is None or (framework / name).is_dir()


def ensure(offline=None, quiet=False):
    """Prepares what is missing; quick when everything is there."""
    if offline is None:
        offline = os.environ.get('DISPATCH_SETUP_OFFLINE') == '1'
    run = lambda arguments: subprocess.run([sys.executable, *map(str, arguments)], cwd=ROOT, check=True,
                                           stdout=subprocess.DEVNULL if quiet else None)
    # Returns at once when the pinned toolchain (with aarch64-apple-ios and -ios-sim) is ready; links a matching
    # rustup toolchain without the network; downloads only online.
    run([ROOT / 'scripts/setup-ssh-rust.py', *(['--offline'] if offline else [])])
    platform = os.environ.get('DISPATCH_MOBILE_PLATFORM')
    if current() and has(platform):
        return
    arguments = [ROOT / 'scripts/build-mobile-ssh.py']
    if platform:
        arguments += ['--platform', platform]
    if os.environ.get('CONFIGURATION') == 'Debug' or os.environ.get('DISPATCH_HELPER_PROFILE') == 'local':
        arguments += ['--profile', 'local']
    run(arguments)


if __name__ == '__main__':
    ensure(offline='--offline' in sys.argv or None)
