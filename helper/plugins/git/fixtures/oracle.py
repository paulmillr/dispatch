"""Run Dispatch's original Swift git parsers to regenerate the typed-value cases.

Use --dry-run first. WORK holds compiler output and copied Swift sources, never /tmp.
"""
import argparse
import hashlib
import shutil
import subprocess
import textwrap
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("checkout", type=Path)
parser.add_argument("work", type=Path)
parser.add_argument("--dry-run", action="store_true")
args = parser.parse_args()
fixture = Path(__file__).resolve().parent
checkout = args.checkout.resolve()
work = args.work.resolve()
sources = ["Dispatch/Files/GitModels.swift", "Dispatch/Files/GitParsers.swift", "DispatchTests/GitParsersTests.swift", "DispatchTests/GitQueriesTests.swift"]
print(f"Copy parser sources from {checkout} to {work}; compile Swift oracle; write {fixture / 'oracle.cases'} and oracle.provenance")
if args.dry_run:
    raise SystemExit()
work.mkdir(parents=True, exist_ok=True)
shutil.copyfile(checkout / sources[0], work / "Models.swift")
parsers = (checkout / sources[1]).read_text()
start = parsers.index("/// The Files list's git marks")
end = parsers.index("extension GitParsers {", start)
(work / "Parsers.swift").write_text(parsers[:start] + parsers[end:])
tests = (checkout / sources[2]).read_text()
start = tests.index("    enum Recorded {")
end = tests.index("\n    func testPorcelain", start)
(work / "Recorded.swift").write_text(textwrap.dedent(tests[start:end]))
wire = fixture.parents[1] / "swift/Sources/DispatchWire"
command = ["swiftc", "-j", "2", "-parse-as-library", "-module-cache-path", str(work / "modules"), "-o", str(work / "oracle"), str(wire / "Wire.swift"), str(wire / "Ranges.swift"), str(wire / "Api.swift"), str(work / "Models.swift"), str(work / "Parsers.swift"), str(work / "Recorded.swift"), str(fixture / "oracle.swift")]
subprocess.run(command, check=True)
with (fixture / "oracle.cases").open("wb") as output:
    subprocess.run([str(work / "oracle")], check=True, stdout=output)
(fixture / "oracle.provenance").write_text("Original Swift rules and test data; no parser reimplementation in the generator.\n" + "".join(f"{name}\t{hashlib.sha256((checkout / name).read_bytes()).hexdigest()}\n" for name in sources))
