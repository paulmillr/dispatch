#!/usr/bin/env python3
"""Build the pinned Rust helper offline for all supported platforms, and install the helper's
three binaries into the app.

Xcode runs the build in its own target, in parallel with the terminal frameworks, and the
app target only installs the finished binaries (--install-only)."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
import fcntl
import gzip
import hashlib
import json
import re
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import helper_lock

ROOT = Path(os.environ.get("SRCROOT", Path(__file__).resolve().parent.parent))
NAMES = ("darwin-arm64", "linux-aarch64", "linux-x86_64")
ARTIFACTS = (*NAMES, "version")
# Bundled gzipped in the Mac app (Dispatch/SSH/SSHHelperArchive.swift): only uploaded, and a host with gzip expands
# them itself. darwin-arm64 is also the app's own helper, kept as is. The iPhone app gzips all three (GzipMember):
# App Store Connect refuses a Mach-O file that is not a bundle's executable.
COMPRESSED = ("linux-aarch64", "linux-x86_64")
# Remote helpers bundled for SSH hosts: protocol marker the app checks (helper: its generated wire schema
# version).
HELPERS = {
    "helper": {"protocol": None, "codec": None},
}
# What a helper build reads besides the crate itself, Cargo's caches and the pinned toolchain.
INPUTS = ("Vendor/Zstd", "scripts/build-ssh-helper.py", "scripts/setup-ssh-rust.py")
# The apps' shared version (scripts/release.sh keeps every MARKETING_VERSION in step), stamped into the helper: on a
# host, the stable hook command never moves from a newer version's build to an older one's (helper/bin/src/
# executable.rs), whichever app, Mac or iPhone, and whichever device set the host up.
VERSION_FILES = ("project.yml", "project-mobile.yml")


def release():
    versions = set()
    for name in VERSION_FILES:
        # The Mac test VM synchronizes only the Mac project spec (test/vm.py SOURCES).
        if not (ROOT / name).exists():
            continue
        versions |= set(re.findall(r'(?m)^\s*MARKETING_VERSION:\s*"([0-9]+(?:\.[0-9]+){0,3})"\s*$',
                                   (ROOT / name).read_text()))
    if len(versions) != 1:
        raise SystemExit(f"{', '.join(VERSION_FILES)}: expected one MARKETING_VERSION for every app, "
                         f"found {sorted(versions) or 'none'}")
    return versions.pop()
# The generated Swift API: the messages build rewrites it when the definitions change it (helper/protocol/messages
# build.rs), so it may differ after a build.
REGISTRY = "helper/protocol/swift/Sources/DispatchWire/Api.swift"
REGISTRY_PREFIX = "helper/protocol/swift/Sources/DispatchWire/Api+"
# The last corpus replay that passed (verify): the helper and corpus it passed on.
REPLAY_STAMP = "replay-verified.json"


def run(*arguments, **kwargs):
    return subprocess.run(arguments, check=True, **kwargs)


def digest_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tree(*tops, skip=()):
    """Every file under `tops` (relative to ROOT), sorted by relative path; `skip`: relative directories left out."""
    paths = []
    for top in tops:
        top = ROOT / top
        if top.is_file() or top.is_symlink():
            paths.append(top)
            continue
        for directory, names, files in os.walk(top):
            names[:] = [name for name in names if name not in ("__pycache__", ".git")
                        and str((Path(directory) / name).relative_to(ROOT)) not in skip]
            paths += [Path(directory) / name for name in files if name not in (".DS_Store", ".git")]
    return sorted((str(path.relative_to(ROOT)), path) for path in paths)


def sources(helper, codec, content=True):
    """The build's inputs by content (or stat metadata when `content=False`): a VM given the same sources computes
    the same content digests, so it reuses a helper the host built (test/vm.py syncs it) instead of building and
    replaying the corpus again. Local unchanged rebuilds hit the fast stat stamp (~10 ms instead of hashing ~25 MB)."""
    inputs = (helper, *INPUTS) + ((str(codec.relative_to(ROOT)),) if codec else ())
    result = {}
    for name, path in tree(*inputs, skip=(helper + "/target",)):
        if path.is_symlink():
            result[name] = "link:" + os.readlink(path)
        elif content:
            result[name] = digest_file(path)
        else:
            st = path.stat()
            result[name] = f"{st.st_size} {st.st_mtime_ns} {st.st_ctime_ns} {st.st_ino}"
    return result


def inputs_key(parameters, files):
    return hashlib.sha256(json.dumps([parameters, files], sort_keys=True).encode()).hexdigest() + "\n"


def corpus_state(corpus, migrations, version, content):
    """The corpus replay's inputs: the helper's version, the corpus and its migrations. `content` hashes every file
    (~1 s for the whole corpus); otherwise path, size, mtime, ctime and inode stand for it (ctime: a tool that
    restores mtimes still changes it)."""
    digest = hashlib.sha256(version.encode())
    for name, path in tree(corpus.relative_to(ROOT), migrations.relative_to(ROOT)):
        if content:
            value = digest_file(path)
        else:
            status = path.stat()
            value = f"{status.st_size} {status.st_mtime_ns} {status.st_ctime_ns} {status.st_ino}"
        digest.update(f"{name}\0{value}\n".encode())
    return digest.hexdigest()


def replace_if_changed(source, destination, compress=False):
    """Publish complete files and preserve unchanged output timestamps. `compress`: gzip it on the way (level 9, no
    name or time, so the same helper always gives the same bytes)."""
    content = gzip.compress(source.read_bytes(), compresslevel=9, mtime=0) if compress else None
    if destination.is_file() and (content if compress else source.read_bytes()) == destination.read_bytes():
        if source.stat().st_mode & 0o777 == destination.stat().st_mode & 0o777:
            return
    with tempfile.NamedTemporaryFile(dir=destination.parent, prefix=".helper-", delete=False) as stream:
        temporary = Path(stream.name)
    try:
        if compress:
            temporary.write_bytes(content)
        else:
            shutil.copyfile(source, temporary)
        temporary.chmod(source.stat().st_mode & 0o777)
        temporary.replace(destination)
    finally:
        temporary.unlink(missing_ok=True)


def write_if_changed(destination, text):
    if destination.is_file() and destination.read_text() == text:
        return
    with tempfile.NamedTemporaryFile(mode="w", dir=destination.parent, prefix=".helper-", delete=False) as stream:
        temporary = Path(stream.name)
        stream.write(text)
    try:
        temporary.chmod(0o644)
        temporary.replace(destination)
    finally:
        temporary.unlink(missing_ok=True)


def codec(messages, committed):
    """The app compiles the helper's generated binary body codec (HelperBinary.swift); return its schema
    version. A different generated codec replaces the app's copy and stops the build, so an app never
    ships a codec that does not match the helper it bundles. The codec comes from the build script
    output directories Cargo reports for this build (`messages`: its JSON lines), never from a
    search of the cache, where older builds leave stale codecs."""
    outputs = (Path(message["out_dir"]) / "HelperBinary.swift" for message in map(json.loads, messages.splitlines())
               if message.get("reason") == "build-script-executed")
    texts = {path.read_text() for path in outputs if path.is_file()}
    if len(texts) != 1:
        sys.exit(f"expected one generated HelperBinary.swift in this helper build, found {len(texts)}")
    text = texts.pop()
    if not committed.is_file() or committed.read_text() != text:
        committed.write_text(text)
        sys.exit(f"{committed} updated from the helper build: rebuild and commit it")
    return re.search(r"static let version: UInt64 = (\d+)", text).group(1) + "\n"


def build(profile, target_dir, helper="helper", dry_run=False, capture=None, host_only=None):
    settings = HELPERS[helper]
    capture = default_capture() if capture is None else capture
    host_only = default_host_only(profile) if host_only is None else (host_only and profile != "release")
    # Debug test runs: recorded cases replay through the replay crate's peer (DISPATCH_REPLAY_PEER); `capture replace`
    # (test/scrub.py) replays native captures in the worker beside the helper.
    tools = ("replay-peer", "replay-worker", "replay-parent-worker") if capture else ()
    built_names = ("darwin-arm64",) if host_only else NAMES
    artifacts = (*built_names, "version") + tools
    toolchain = ROOT / "build/rust"
    target_dir = target_dir.resolve()
    # Share one Cargo target directory across capture/non-capture builds: Cargo keys feature sets by unit hash,
    # so switching Debug/Release reuses shared dependencies (zstd, messages, term, mux, ssp, ...).
    cache = target_dir
    if not dry_run:
        cache.mkdir(parents=True, exist_ok=True)
    app_version = release()
    env = dict(os.environ, PATH=str(toolchain / "bin") + os.pathsep + os.environ.get("PATH", ""),
               CARGO_HOME=str(ROOT / "build/cargo"), CARGO_TARGET_DIR=str(cache), DISPATCH_HELPER_RELEASE=app_version,
               MACOSX_DEPLOYMENT_TARGET="14.0",
               DYLD_FALLBACK_LIBRARY_PATH=str(toolchain / "lib") +
               (os.pathsep + os.environ["DYLD_FALLBACK_LIBRARY_PATH"] if os.environ.get("DYLD_FALLBACK_LIBRARY_PATH") else ""))
    crate = ROOT / helper
    binary = "dispatch-" + helper
    protocol = settings["protocol"]
    cargo = str(toolchain / "bin/cargo")
    # Global rustflags override target-specific flags. Preserve caller flags
    # for macOS while keeping the existing static Linux linker configuration.
    encoded_flags = env.pop("CARGO_ENCODED_RUSTFLAGS", None)
    rustflags = env.pop("RUSTFLAGS", None)
    if encoded_flags is not None:
        mac_flags = encoded_flags.split("\x1f") if encoded_flags else []
    else:
        mac_flags = rustflags.split() if rustflags is not None else None
    darwin = ["aarch64-apple-darwin"]
    linux_arches = () if host_only else ("aarch64", "x86_64")
    output = target_dir / "bin"
    variant = target_dir / "variants" / (profile + ("-capture" if capture else "") + ("-symbols" if symbols() else "") + ("-host-only" if host_only else ""))
    stamp = variant / "inputs"
    stat_stamp = variant / "inputs-stat"
    with nullcontext() if dry_run else (target_dir / ".build.lock").open("a") as lock:
        if lock is not None:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                print("Waiting for another SSH helper build: " + str(target_dir), flush=True)
                fcntl.flock(lock, fcntl.LOCK_EX)
        rustc_bin = toolchain / "bin/rustc"
        if not dry_run and rustc_bin.is_file() and stat_stamp.is_file() and all((variant / name).is_file() for name in artifacts):
            st = rustc_bin.stat()
            rustc_stat = [str(rustc_bin.resolve()), st.st_size, st.st_mtime_ns, st.st_ctime_ns, st.st_ino]
            stat_params = [helper, profile, capture, symbols(), host_only, darwin, mac_flags, rustc_stat, app_version]
            if stat_stamp.read_text() == inputs_key(stat_params, sources(helper, settings.get("codec"), content=False)):
                print("Reusing the " + variant.name + " helper build: its inputs are unchanged", flush=True)
                if host_only:
                    for name in NAMES:
                        if name not in built_names:
                            (output / name).unlink(missing_ok=True)
                publish(variant, output, artifacts)
                return
        # No package from a registry: one in a lock file fails here by name, not by being found in a crate cache.
        helper_lock.check(ROOT)
        # Validate every required target without installing or fetching anything.
        if not dry_run:
            run("python3", str(ROOT / "scripts/setup-ssh-rust.py"), "--offline")
        rustc = subprocess.check_output([str(rustc_bin), "-vV"], env=env, text=True)
        host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
        st = rustc_bin.stat()
        rustc_stat = [str(rustc_bin.resolve()), st.st_size, st.st_mtime_ns, st.st_ctime_ns, st.st_ino]
        stat_params = [helper, profile, capture, symbols(), host_only, darwin, mac_flags, rustc_stat, app_version]
        # Apple silicon only: the app and every macOS SSH host it sets up (an Intel Mac falls back to plain SSH).
        print(("Planning " if dry_run else "Building ") + helper +
              " (" + profile + (", capture" if capture else ", without capture") +
              (", host-only" if host_only else "") +
              f", {len(darwin) + len(linux_arches)} target{'s' if len(darwin) + len(linux_arches) != 1 else ''} in parallel)", flush=True)
        linker = toolchain / "lib/rustlib" / host / "bin/rust-lld"
        linux_flags = ["-C", "linker=" + str(linker), "-C", "linker-flavor=ld.lld", "-C", "target-feature=+crt-static"]
        # One Cargo scheduler shares host dependencies and the CPU job budget
        # across all targets. Separate Cargo processes would lock this cache.
        command = [cargo, "build", "--offline", "--frozen", "--profile", profile, "--message-format=json-render-diagnostics"]
        if capture:
            command += ["--features", "dispatch-" + helper + "/capture"]
        if symbols():
            command += ["--config", "profile." + profile + ".strip=false"]
        for target in darwin:
            command += ["--target", target]
            if mac_flags is not None:
                command += ["--config", "target." + target + ".rustflags=" + json.dumps(mac_flags)]
        for arch in linux_arches:
            target = arch + "-unknown-linux-musl"
            command += ["--target", target, "--config", "target." + target + ".rustflags=" + json.dumps(linux_flags)]
        if dry_run:
            print(json.dumps(dict(command=command, cwd=str(crate),
                                  setup=["python3", str(ROOT / "scripts/setup-ssh-rust.py"), "--offline"],
                                  outputs=[str(output / name) for name in built_names]), indent=2))
            return
        # Each variant keeps its last build, published to bin/ from there: switching between Debug and Release, or
        # building unchanged sources (a Swift edit, a VM given the host's build), runs no Cargo.
        parameters = [helper, profile, capture, symbols(), host_only, darwin, mac_flags, rustc, app_version]
        before = sources(helper, settings.get("codec"))
        if (stamp.is_file() and stamp.read_text() == inputs_key(parameters, before)
                and all((variant / name).is_file() for name in artifacts)):
            print("Reusing the " + variant.name + " helper build: its inputs are unchanged", flush=True)
            write_if_changed(stat_stamp, inputs_key(stat_params, sources(helper, settings.get("codec"), content=False)))
            if host_only:
                for name in NAMES:
                    if name not in built_names:
                        (output / name).unlink(missing_ok=True)
            publish(variant, output, artifacts)
            return
        stamp.unlink(missing_ok=True)
        stat_stamp.unlink(missing_ok=True)
        messages = run(*command, cwd=crate, env=env, stdout=subprocess.PIPE, text=True).stdout
        if settings.get("codec"):
            protocol = codec(messages, settings["codec"])
        if capture:
            # Cargo features unify within one invocation: build the linked app's graph separately, then keep its
            # worker beside the native worker so capture replay can select the recorded build.
            run(cargo, "build", "--offline", "--frozen", "--profile", profile, "--target", host, "-p", "dispatch-protocol-replay",
                "--no-default-features", "--bin", "replay-worker", "--features", "parent", cwd=crate, env=env)
            variant.mkdir(parents=True, exist_ok=True)
            replace_if_changed(cache / host / profile / "replay-worker", variant / "replay-parent-worker")
            # The worker's helper graph is the packaged helper's (its default features).
            run(cargo, "build", "--offline", "--frozen", "--profile", profile, "--target", host, "-p", "dispatch-protocol-replay",
                "-p", "dispatch-helper", "--no-default-features", "--bin", "replay-peer", "--bin", "replay-worker",
                "--features", "dispatch-protocol-replay/local,dispatch-helper/default", cwd=crate, env=env)
        variant.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="package-", dir=target_dir) as directory:
            stage = Path(directory)
            native = stage / "darwin-arm64"
            shutil.copyfile(cache / darwin[0] / profile / binary, native)
            run("codesign", "--force", "--sign", "-", "--identifier", "yachts.dispatch." + helper, str(native))
            for arch in linux_arches:
                shutil.copyfile(cache / (arch + "-unknown-linux-musl") / profile / binary, stage / ("linux-" + arch))
            for name in built_names:
                (stage / name).chmod(0o755)
                replace_if_changed(stage / name, variant / name)
            version = hashlib.sha256(b"".join(hashlib.sha256((variant / name).read_bytes()).digest() for name in built_names)).hexdigest()
            write_if_changed(variant / "version", version + "\n")
        for name in tools:
            if name != "replay-parent-worker":
                replace_if_changed(cache / host / profile / name, variant / name)
        if host_only:
            # Never leave stale Linux helpers in bin/ after a host-only build.
            for name in NAMES:
                if name not in built_names:
                    (output / name).unlink(missing_ok=True)
        publish(variant, output, artifacts)
        # Sources edited during the build may not be in it; only the generated API's own rewrite is.
        after = sources(helper, settings.get("codec"))
        changed = sorted(name for name in before.keys() | after.keys() if before.get(name) != after.get(name))
        if all(name == REGISTRY or name.startswith(REGISTRY_PREFIX) for name in changed):
            write_if_changed(stamp, inputs_key(parameters, after))
            write_if_changed(stat_stamp, inputs_key(stat_params, sources(helper, settings.get("codec"), content=False)))
        else:
            print("Helper inputs changed during the build (" + ", ".join(changed[:3]) + "): the next build runs Cargo again", flush=True)


def publish(variant, output, artifacts):
    output.mkdir(parents=True, exist_ok=True)
    for name in artifacts:
        replace_if_changed(variant / name, output / name)


def install(target_dir, helper="helper"):
    """Copy built binaries into the portable-test cache and the app's resources."""
    output = target_dir.resolve() / "bin"
    if not all((output / name).is_file() for name in ARTIFACTS):
        raise SystemExit(f"{helper} is not built: {output}. Run scripts/build-ssh-helper.sh first.")
    # Retain portable-test cache names; Cargo owns its incremental output.
    compatibility = ROOT / "build" / helper
    destination = Path(os.environ.get("TARGET_BUILD_DIR", ROOT / "build")) / os.environ.get(
        "UNLOCALIZED_RESOURCES_FOLDER_PATH", "ssh-helper-resources") / helper
    # The iPhone app runs no helper itself: all three are gzipped resources it expands to upload to hosts.
    phone = os.environ.get("PLATFORM_NAME", "").startswith("iphone")
    compressed = NAMES if phone else COMPRESSED
    for directory in (compatibility, destination):
        directory.mkdir(parents=True, exist_ok=True)
        compress_jobs = []
        for name in ARTIFACTS:
            # The Mac app's darwin-arm64 links to the one signed dispatch-helper (scripts/bundle-helper.sh).
            if directory == destination and name == "darwin-arm64" and not phone:
                continue
            if directory == destination and name in compressed:
                compress_jobs.append((output / name, directory / (name + ".gz"), directory / name))
                continue
            replace_if_changed(output / name, directory / name)
        if compress_jobs:
            with ThreadPoolExecutor(max_workers=len(compress_jobs)) as pool:
                futures = [pool.submit(replace_if_changed, src, dst, True) for src, dst, _ in compress_jobs]
                for future, (_, _, stale) in zip(futures, compress_jobs):
                    future.result()
                    stale.unlink(missing_ok=True)
    # ssh.open's payloads are named by platform: a macOS host takes darwin-universal (this Mac's signed helper).
    alias = destination / ("darwin-universal" + (".gz" if phone else ""))
    staging = alias.with_name(alias.name + ".next")
    staging.unlink(missing_ok=True)
    staging.symlink_to("darwin-arm64.gz" if phone else "../dispatch-helper")
    staging.replace(alias)
    for name in ("replay-peer", "replay-worker", "replay-parent-worker") if default_capture() and not phone else ():
        if (output / name).is_file():
            replace_if_changed(output / name, destination.parent / name)


def verify(target_dir):
    """The helper just built replays every helper capture in replays/ (the corpus) or the build fails:
    a capture either replays on the latest helper or is dropped (`capture prune`), never silently."""
    corpus = ROOT / "replays"
    if not any(corpus.rglob("*.rpl.zst")):
        # The corpus is its own repository; a checkout without it builds, unchecked.
        print("warning: no replay corpus in " + str(corpus) + "; the helper is not checked against it", flush=True)
        return
    output = target_dir / ("replay-results-" + str(os.getpid()))
    helper = target_dir / "bin/darwin-arm64"
    # Migrations are N/A for the moved helper (ruling19696; spec "Phase 2").
    migrations = ROOT / "test/replay-migrations"
    # The same helper on the same corpus replays alike: a build that changed neither (a Swift edit) skips the replay.
    # A VM gets the host's stamp with its helper (test/vm.py) and matches it by content.
    stamp = target_dir / REPLAY_STAMP
    version = (target_dir / "bin/version").read_text()
    try:
        passed = json.loads(stamp.read_text())
    except (OSError, ValueError):
        passed = {}
    state = corpus_state(corpus, migrations, version, content=False)
    if passed.get("state") != state and passed.get("content"):
        if passed["content"] == corpus_state(corpus, migrations, version, content=True):
            passed["state"] = state
            write_if_changed(stamp, json.dumps(passed) + "\n")
    if passed.get("state") == state:
        print("Corpus replay skipped: neither the helper nor replays/ changed since it passed (" + passed.get("summary", "") + ")", flush=True)
        return
    stamp.unlink(missing_ok=True)
    state = corpus_state(corpus, migrations, version, content=False)
    files = corpus_files(corpus)
    # The same helper and migrations as the last pass: only the tests whose recordings are new or changed (a capture
    # replays on its own; a deleted one needs nothing). A changed helper, or a large change, replays everything.
    changed = None
    if (passed.get("version") == version and passed.get("migrations") == migrations_state(migrations)
            and isinstance(passed.get("files"), dict)):
        changed = sorted({str(Path(name).parent) for name, value in files.items() if passed["files"].get(name) != value})
        if len(changed) > SUBSET_LIMIT:
            changed = None
    if changed == []:
        print("Corpus replay skipped: only deletions in replays/ since it passed on this helper", flush=True)
        write_stamp(stamp, state, passed.get("summary", ""), corpus, migrations, version, files)
        return
    if changed is not None:
        replay_subset(target_dir, helper, corpus, changed, output)
        if corpus_state(corpus, migrations, version, content=False) == state:
            write_stamp(stamp, state, passed.get("summary", ""), corpus, migrations, version, files)
        return
    # The per-capture timeout catches a hung replay, not a slow one: the large herdr session
    # (HerdrTests/testLargeSession…) replays in 20-23 s of CPU here. 60 s is also the tool's default (REPLAY_TIMEOUT),
    # so prune, store and replace judge captures the same way.
    result = subprocess.run([str(helper), "capture", "replay", str(corpus), "--completion", "required", "--timeout", "60",
                             "--output", str(output)], stdout=subprocess.PIPE, text=True)
    lines = result.stdout.splitlines()
    for line in lines[:-1]:
        if not line.startswith("pass\t"):
            print("error: corpus capture does not replay on this helper: " + line, flush=True)
    print(lines[-1] if lines else "corpus replay printed nothing", flush=True)
    # A migration may retire every helper recording at once (the corpus holds app journals only until they are
    # recorded again): nothing replayed is unchecked, as without a corpus, not a helper that fails it.
    if result.returncode != 0 and len(lines) == 1 and lines[0].startswith("0 passed; 0 failed; 0 timed out; 0 skipped;"):
        print("warning: the replay corpus holds no helper captures; the helper is not checked against it", flush=True)
        shutil.rmtree(output, ignore_errors=True)
        return
    if result.returncode != 0:
        raise SystemExit("The helper does not replay the corpus (results: " + str(output) + "); fix it, or drop what no longer applies: " + str(helper) + " capture prune " + str(corpus))
    shutil.rmtree(output)
    # A corpus edited during the replay passed only in part.
    if corpus_state(corpus, migrations, version, content=False) == state:
        summary = lines[-1].split("; report:")[0] if lines else ""
        write_stamp(stamp, state, summary, corpus, migrations, version, files)


# More changed test directories than this: the whole corpus replays (it takes about 80 s), as before.
SUBSET_LIMIT = 300


def corpus_files(corpus):
    """Each corpus file (relative to the corpus) by its stat values, which a write always changes (ctime included)."""
    result = {}
    for name, path in tree(corpus.relative_to(ROOT)):
        status = path.stat()
        result[str(Path(name).relative_to(corpus.relative_to(ROOT)))] = \
            f"{status.st_size} {status.st_mtime_ns} {status.st_ctime_ns} {status.st_ino}"
    return result


def migrations_state(migrations):
    digest = hashlib.sha256()
    for name, path in tree(migrations.relative_to(ROOT)):
        digest.update(f"{name}\0{digest_file(path)}\n".encode())
    return digest.hexdigest()


def write_stamp(stamp, state, summary, corpus, migrations, version, files):
    write_if_changed(stamp, json.dumps(dict(state=state, summary=summary,
                                            content=corpus_state(corpus, migrations, version, content=True),
                                            version=version, migrations=migrations_state(migrations),
                                            files=files)) + "\n")


def replay_subset(target_dir, helper, corpus, directories, output):
    """`directories` of the corpus (tests' recordings), copied into a scratch corpus and replayed there, failing the
    build as the full replay does."""
    subset = target_dir / ("replay-subset-" + str(os.getpid()))
    shutil.rmtree(subset, ignore_errors=True)
    try:
        for directory in directories:
            source = corpus / directory
            if not source.is_dir():
                continue
            for path in source.iterdir():
                if path.is_file():
                    target = subset / directory / path.name
                    target.parent.mkdir(parents=True, exist_ok=True)
                    # A copy, not a hard link: a new link changes the recording's ctime, which the stamp keys on.
                    shutil.copyfile(path, target)
        result = subprocess.run([str(helper), "capture", "replay", str(subset), "--completion", "required",
                                 "--timeout", "60", "--output", str(output)], stdout=subprocess.PIPE, text=True)
        lines = result.stdout.splitlines()
        for line in lines[:-1]:
            if not line.startswith("pass\t"):
                print("error: corpus capture does not replay on this helper: " + line, flush=True)
        last = lines[-1] if lines else "corpus replay printed nothing"
        print(f"Corpus replay of the {len(directories)} changed test(s) only, on the helper the rest passed on: " + last,
              flush=True)
        # A subset of app journals only (no helper capture among them) replays nothing, which is no failure.
        nothing = len(lines) == 1 and lines[0].startswith("0 passed; 0 failed; 0 timed out; 0 skipped;")
        if result.returncode != 0 and not nothing:
            raise SystemExit("The helper does not replay the corpus (results: " + str(output) + "); fix it, or drop what no longer applies: " + str(helper) + " capture prune " + str(corpus))
        shutil.rmtree(output, ignore_errors=True)
    finally:
        shutil.rmtree(subset, ignore_errors=True)


def default_capture():
    # The capture feature is a test instrument (DISPATCH_CAPTURE writes all helper IO to disk unredacted;
    # DISPATCH_REPLAY runs a trace; `dispatch-helper capture` is the tool for captures). Debug builds and
    # direct runs keep it for the test runners; Xcode Release builds and archives leave it out.
    return os.environ.get("CONFIGURATION") != "Release" and os.environ.get("ACTION") != "install"


def symbols():
    # DISPATCH_HELPER_SYMBOLS=1 keeps the helper's symbol table (its profile's strip off), so a sample or spindump of a
    # hung test names the helper's functions. Off by default: every profile ships stripped, as before.
    return os.environ.get("DISPATCH_HELPER_SYMBOLS") == "1"


def default_host_only(profile):
    # Opt-in fast local iteration (skips Linux cross-targets); never active for Release or Xcode archives.
    return (profile != "release" and os.environ.get("CONFIGURATION") != "Release"
            and os.environ.get("ACTION") != "install" and os.environ.get("DISPATCH_HELPER_HOST_ONLY") == "1")


def default_profile():
    # The fully optimized helper (fat LTO, no incremental builds) takes ~35s to rebuild after any edit,
    # so it is reserved for archives and explicit requests (`./build.sh --release`); other builds use `local`.
    requested = os.environ.get("DISPATCH_HELPER_PROFILE")
    if requested:
        return requested
    return "release" if os.environ.get("ACTION") == "install" else "local"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--build-only", action="store_true", help="Build artifacts without copying them into app resources")
    mode.add_argument("--install-only", action="store_true", help="Install already built artifacts without running Cargo")
    parser.add_argument("--profile", choices=("local", "release"), default=default_profile(),
                        help="Default: release for Xcode archives or DISPATCH_HELPER_PROFILE=release, local otherwise")
    parser.add_argument("--target-dir", type=Path, default=ROOT / "build/helper-rust",
                        help="Cargo output directory; override for isolated cold-build measurements")
    parser.add_argument("--host-only", action="store_true", default=None,
                        help="Build only the host target for local iteration (ignored for release)")
    parser.add_argument("--dry-run", action="store_true", help="Print build commands and outputs without writing files")
    args = parser.parse_args()
    if args.profile not in ("local", "release"):
        parser.error("DISPATCH_HELPER_PROFILE must be local or release")
    if args.install_only and args.dry_run:
        parser.error("--install-only cannot be combined with --dry-run")
    if not args.install_only:
        build(args.profile, args.target_dir, dry_run=args.dry_run, host_only=args.host_only)
    # Debug builds (the capture feature) check the helper against the corpus right after building it.
    if args.build_only and default_capture() and not args.dry_run:
        verify(args.target_dir.resolve())
    # Dry runs never touch the app's helper resources.
    if not (args.build_only or args.dry_run):
        install(args.target_dir)
