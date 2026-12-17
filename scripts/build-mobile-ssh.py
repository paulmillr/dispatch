#!/usr/bin/env python3
"""Build the iPhone app's one Rust library offline into build/mobile-ssh/DispatchHelper.xcframework: the
helper linked into the app with the SSH engine (helper/linked; helper/ssh, whose SSH is the app's Swift engine), as static
libraries for iOS devices, the Apple Silicon simulator and macOS, with the engine's checked-in header (its result
codes) and module map. Xcode's pre-build script passes --platform: only the destination's slice
is rebuilt and packaged; other target caches stay intact.

Crates come from helper/linked/Cargo.lock, fetched once into build/cargo with --fetch (network);
every build is --offline --frozen, as the helper's is."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from setup_mobile import current

ROOT = Path(os.environ.get("SRCROOT", Path(__file__).resolve().parent.parent))
CRATE = ROOT / "helper/linked"
HEADERS = ROOT / "helper/protocol/swift/Sources/CDispatchHelper"
OUTPUT = ROOT / "build/mobile-ssh"
FRAMEWORK = OUTPUT / "DispatchHelper.xcframework"
STAMP = OUTPUT / "inputs.json"
LIBRARY = "libdispatch_helper.a"
INPUTS = ("helper", "Vendor/Zstd", "scripts/build-mobile-ssh.py", "scripts/setup-ssh-rust.py")
# (Rust target, SDK, deployment variable, minimum OS): the package's platforms (macOS 14, iOS 26).
TARGETS = (
    ("aarch64-apple-ios", "iphoneos", "IPHONEOS_DEPLOYMENT_TARGET", "26.0"),
    ("aarch64-apple-ios-sim", "iphonesimulator", "IPHONEOS_DEPLOYMENT_TARGET", "26.0"),
    ("aarch64-apple-darwin", "macosx", "MACOSX_DEPLOYMENT_TARGET", "14.0"),
)


def environment():
    """A minimal environment, the same in Xcode and in a shell: Xcode's build settings (SDKROOT, ARCHS,
    deployment targets) would point ring's C compiler at the app's SDK, and any difference rebuilds it."""
    toolchain = ROOT / "build/rust"
    env = {key: os.environ[key] for key in ("HOME", "USER", "TMPDIR", "LANG", "DEVELOPER_DIR") if key in os.environ}
    env.update(PATH=str(toolchain / "bin") + os.pathsep + "/usr/bin:/bin:/usr/sbin:/sbin",
               CARGO_HOME=str(ROOT / "build/cargo"), CARGO_TARGET_DIR=str(OUTPUT / "target"))
    return env


def sdk(name):
    return subprocess.run(["xcrun", "--sdk", name, "--show-sdk-path"], check=True, capture_output=True, text=True,
                          env=environment()).stdout.strip()


def run(arguments, env=None):
    print("+ " + " ".join(map(str, arguments)), flush=True)
    subprocess.run([str(a) for a in arguments], check=True, env=env, cwd=CRATE)


def digest(path):
    result = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1048576), b""):
            result.update(block)
    return result.digest()


def input_state(content):
    """Digest of all Rust/C/script inputs for helper/linked. `content=False` hashes stat metadata (~10 ms);
    `content=True` hashes file bytes so restored mtimes still match."""
    result = hashlib.sha256()
    paths = []
    for top in INPUTS:
        root = ROOT / top
        if root.is_file() or root.is_symlink():
            paths.append(root)
            continue
        for directory, names, files in os.walk(root):
            names[:] = sorted(name for name in names if name not in ("__pycache__", ".git")
                              and str((Path(directory) / name).relative_to(ROOT)) != "helper/target")
            for name in sorted(files):
                if name not in (".DS_Store", ".git"):
                    paths.append(Path(directory) / name)
    for path in sorted(paths):
        rel = str(path.relative_to(ROOT))
        if path.is_symlink():
            value = "link:" + os.readlink(path)
        elif content:
            value = digest(path).hex()
        else:
            st = path.stat()
            value = f"{st.st_size} {st.st_mtime_ns} {st.st_ctime_ns} {st.st_ino}"
        result.update(f"{rel}\0{value}\n".encode())
    return result.hexdigest()


def rustc_version(env):
    rustc = ROOT / "build/rust/bin/rustc"
    if not rustc.is_file():
        return None
    return subprocess.run([str(rustc), "-vV"], capture_output=True, text=True, env=env).stdout.strip()


def fetch():
    """The one networked step: download the locked crates into build/cargo."""
    run(["cargo", "fetch", "--locked"], environment())


def build(profile, platform=None):
    env = environment()
    # A test build (every build but Release and archives, as the helper) records the case the app
    # names and replays a recorded one (the linked crate's `capture`: the app's capture and replay); a shipped one never.
    capture = os.environ.get("CONFIGURATION") != "Release" and os.environ.get("ACTION") != "install"
    libraries = [OUTPUT / "target" / target / profile / LIBRARY
                 for target, name, *_ in TARGETS if platform in (None, name)]
    version = rustc_version(env)
    params = [profile, platform, capture, version]
    stamp_info = {}
    if version is not None and STAMP.is_file() and (FRAMEWORK / "Info.plist").is_file() and current(FRAMEWORK, HEADERS):
        try:
            stamp_info = json.loads(STAMP.read_text())
        except (OSError, ValueError):
            stamp_info = {}
        packaged = list(FRAMEWORK.glob("*/" + LIBRARY))
        if (stamp_info.get("params") == params and len(packaged) == len(libraries)
                and all(lib.is_file() for lib in libraries)):
            stat_key = input_state(content=False)
            if stamp_info.get("stat") == stat_key:
                return
            if stamp_info.get("content") == input_state(content=True):
                stamp_info["stat"] = stat_key
                STAMP.write_text(json.dumps(stamp_info) + "\n")
                return
    subprocess.run(["python3", str(ROOT / "scripts/setup-ssh-rust.py"), "--offline"], check=True)
    version = rustc_version(env)
    params = [profile, platform, capture, version]
    before_stat = input_state(content=False)
    STAMP.unlink(missing_ok=True)
    for target, name, variable, minimum in TARGETS:
        if platform in (None, name):
            # One cargo run per target: the deployment target differs between iOS and macOS.
            run(["cargo", "build", "--offline", "--frozen", "--profile", profile, "--target", target, "--lib", *(["--features", "capture"] if capture else [])],
                dict(env, SDKROOT=sdk(name), **{variable: minimum}))
    # Only libraries built above belong to this framework; other cached slices may be from old sources.
    newest = max(path.stat().st_mtime for path in libraries + list(HEADERS.iterdir()))
    stamp = FRAMEWORK / "Info.plist"
    # By content too: a checkout's times need not say that the header changed.
    packaged = list(FRAMEWORK.glob("*/" + LIBRARY))
    if not (stamp.is_file() and stamp.stat().st_mtime >= newest and current(FRAMEWORK, HEADERS)
            and sorted(map(digest, packaged)) == sorted(map(digest, libraries))):
        OUTPUT.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".xcframework-", dir=OUTPUT) as directory:
            staged = Path(directory) / FRAMEWORK.name
            arguments = ["xcodebuild", "-create-xcframework"]
            for library in libraries:
                arguments += ["-library", str(library), "-headers", str(HEADERS)]
            run(arguments + ["-output", str(staged)], env)
            if FRAMEWORK.exists():
                shutil.rmtree(FRAMEWORK)
            staged.rename(FRAMEWORK)
    if input_state(content=False) == before_stat:
        OUTPUT.mkdir(parents=True, exist_ok=True)
        STAMP.write_text(json.dumps({"params": params, "stat": before_stat,
                                     "content": input_state(content=True)}) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fetch", action="store_true", help="Download the locked crates into build/cargo, then build")
    parser.add_argument("--profile", choices=("release", "dev", "local"), default="release")
    parser.add_argument("--platform", choices=[name for _, name, *_ in TARGETS],
                        help="Rebuild only this SDK's slice (Xcode's $PLATFORM_NAME); default: all three")
    args = parser.parse_args()
    try:
        if args.fetch:
            fetch()
        build(args.profile, args.platform)
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode)
