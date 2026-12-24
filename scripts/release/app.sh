#!/bin/bash
# Dispatch's part of the release build: scripts/release/build.sh runs it in a fresh tree (docs/releasing.md, Two
# builders). For RELEASE_VARIANT (pilot, the only one), with CFBundleVersion RELEASE_BUILD_NUMBER, it leaves
# Dispatch.app and Dispatch.app.dSYM, the Mac app, in RELEASE_PRODUCTS. The iPhone app is not built here: adhoc.json
# (docs/releasing.md, iPhone).
# Another app has its own release/app.sh; the rest of the release scripts are the same.
set -euo pipefail
cd "$(dirname "$0")/../.."
# setup.sh asks once before its downloads, all pinned and SHA-256-checked (scripts/build.lock.json); after it, build.sh
# finds nothing missing and asks nothing. The Mac app's project needs no iPhone SSH engine (setup.sh --mobile).
# A line naming what runs next, as scripts/release/build.sh writes them (builder.sh shows them).
phase() { echo "phase: $(date +%s) $*"; }
phase "tools: Rust"
echo y | bash scripts/setup.sh
[[ "$RELEASE_VARIANT" == pilot ]] || { echo "error: no variant $RELEASE_VARIANT (scripts/release/app.json)" >&2; exit 1; }
phase "Xcode build"
./build.sh --release --build-number "$RELEASE_BUILD_NUMBER" < /dev/null
python3 -I scripts/release/contents.py build/Build/Products/Release/Dispatch.app
mv build/Build/Products/Release/Dispatch.app build/Build/Products/Release/Dispatch.app.dSYM "$RELEASE_PRODUCTS/"
