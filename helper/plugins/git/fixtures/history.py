"""Writes history-<moment>.runs: a history that grows, read the way the helper runs git, at three moments.

Usage: python3 fixtures/history.py WORK   (WORK: a new directory for the repository, removed by hand afterwards)

The repository is made by real git with fixed names and dates, so the same git writes the same bytes: 205 commits on
main (a), three more on top (b), then a branch from the 100th commit, two commits dated among main's, merged (c). At
each moment: every page of HEAD's history and of the commits whose message holds "fix", with their counts (rev-list's,
and the log the crate counts), and HEAD's whole log (what the pages together must be). At (c) also the merge and a
commit with one of their files. The runs are the crate's `runs` (lib.test.rs checks they still are); the helper's git
invocation is files/src/git.rs.
"""

import os
import pathlib
import subprocess
import sys

FORMAT = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%D%x1f%s%x1f%b%x00"
PAGE = 200
# The helper's options before every subcommand (helper/plugins/files/src/git.rs, GLOBAL), and after some.
GLOBAL = ["--no-pager"] + [arg for value in [
    "core.quotepath=false", "color.ui=never", "color.diff=never", "core.fsmonitor=false", "diff.external=",
    "diff.noprefix=false", "diff.mnemonicPrefix=false", "diff.srcPrefix=a/", "diff.dstPrefix=b/", "diff.relative=false",
    "diff.submodule=short", "diff.autoRefreshIndex=false", "log.showSignature=false", "log.decorate=short",
    "format.pretty=medium", "gpg.program=/nonexistent", "gpg.openpgp.program=/nonexistent",
    "gpg.x509.program=/nonexistent", "gpg.ssh.program=/nonexistent", "protocol.allow=never"] for arg in ["-c", value]]
DIFFS = ["--no-ext-diff", "--no-textconv"]
SUBMODULES = ["--ignore-submodules=dirty"]
ENV = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
       "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C", "TZ": "UTC"}


def make(repo, *args, date=0):
    stamp = f"{1760000000 + 60 * date} +0000"
    who = {"GIT_AUTHOR_NAME": "Ivan", "GIT_AUTHOR_EMAIL": "ivan@example.com", "GIT_AUTHOR_DATE": stamp,
           "GIT_COMMITTER_NAME": "Ivan", "GIT_COMMITTER_EMAIL": "ivan@example.com", "GIT_COMMITTER_DATE": stamp}
    subprocess.run(["git", "-C", str(repo), *args], env=ENV | {"HOME": str(repo)} | who, check=True, capture_output=True)


def commit(repo, name, line, date, message):
    with open(repo / name, "a") as file:
        file.write(f"{line}\n")
    make(repo, "add", name)
    make(repo, "commit", "-q", "-m", message, date=date)


def run(repo, args):
    """What the helper answers: stdout when git succeeded, else stderr, with git's exit status."""
    extra = (DIFFS if args[0] in ("diff", "log", "show") else []) + (SUBMODULES if args[0] in ("status", "diff") else [])
    done = subprocess.run(["git", "-C", str(repo), *GLOBAL, args[0], *extra, *args[1:]], env=ENV | {"HOME": str(repo)},
                          capture_output=True)
    return done.returncode, (done.stdout if done.returncode == 0 else done.stderr)


def history(filter):
    return filter + ["HEAD"]


def pages(repo, filter, runs):
    count = run(repo, ["rev-list", "--count", *history(filter)])
    runs.append((["rev-list", "--count", *history(filter)], count))
    # What the crate runs for a count (the helper's git runner has no rev-list); rev-list's answer is the oracle.
    counting = ["log", "--format=%x00", *history(filter)]
    runs.append((counting, run(repo, counting)))
    total = int(count[1])
    for start in range(0, total, PAGE):
        end = min(total, start + PAGE)
        span = ["-n", str(end - start), f"--skip={total - end}"]
        for options in ([FORMAT, "--date=unix"], ["--pretty=raw"]):
            args = ["log", *span, *options, *history(filter)]
            runs.append((args, run(repo, args)))


def moment(repo, name, extra=()):
    runs = []
    for filter in ([], ["--grep=fix", "--regexp-ignore-case", "--fixed-strings"]):
        pages(repo, filter, runs)
    for args in [["log", FORMAT, "--date=unix", "HEAD"], *extra]:
        runs.append((args, run(repo, args)))
    out = bytearray()
    for args, (status, output) in runs:
        assert not any("\n" in arg for arg in args)
        out += f"run {status} 0 {len(args)} {len(output)}\n".encode() + "".join(a + "\n" for a in args).encode() + output + b"\n"
    (pathlib.Path(__file__).parent / f"history-{name}.runs").write_bytes(bytes(out))


def head(repo, revision="HEAD"):
    return subprocess.run(["git", "-C", str(repo), "rev-parse", revision], env=ENV, check=True, capture_output=True,
                          text=True).stdout.strip()


def main(work):
    repo = pathlib.Path(work) / "repo"
    repo.mkdir(parents=True)
    make(repo, "init", "-q", "-b", "main")
    for i in range(1, 206):
        commit(repo, "notes.txt", i, 2 * i, f"Fix note {i}" if i % 10 == 0 else f"Note {i}")
    moment(repo, "a")
    for i in range(206, 209):
        commit(repo, "notes.txt", i, 2 * i, f"Note {i}")
    moment(repo, "b")
    make(repo, "checkout", "-q", "-b", "side", head(repo, "HEAD~108"))
    for i in (1, 2):
        commit(repo, "side.txt", i, 2 * (150 + i) + 1, f"Side {i}")
    make(repo, "checkout", "-q", "main")
    make(repo, "merge", "-q", "--no-ff", "-m", "Merge side", "side", date=500)
    merge, parent, note = head(repo), head(repo, "HEAD^1"), head(repo, "HEAD~5")
    moment(repo, "c", [
        ["show", "--numstat", "-z", FORMAT, merge], ["diff", "--name-status", "-z", parent, merge],
        ["diff", "-U3", parent, merge, "--", "side.txt"], ["diff", "--stat", parent, merge, "--", "side.txt"],
        ["show", "--numstat", "-z", FORMAT, note], ["show", "--name-status", "-z", FORMAT, note],
        ["show", "--format=", "-U2000000", note, "--", "notes.txt"],
    ])


if __name__ == "__main__":
    main(*sys.argv[1:])
