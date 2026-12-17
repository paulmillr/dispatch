#!/bin/bash
set -euo pipefail
destination="$TARGET_BUILD_DIR/$UNLOCALIZED_RESOURCES_FOLDER_PATH/dispatch-helper"
# Always the helper this build produced, never one named by the environment: Dispatch's own
# terminals export DISPATCH_HELPER_EXECUTABLE (the running app's helper), and a build started
# there would otherwise bundle and sign that binary.
source="$SRCROOT/build/helper-rust/bin/darwin-arm64"
# The macOS SSH upload reads helper/darwin-arm64: a link to this one signed copy, not a second one.
alias="$(dirname "$destination")/helper/darwin-arm64"
if [[ "${1:-}" == --dry-run ]]; then
  printf 'Bundle and sign %s -> %s (atomic replacement), link %s\n' "$source" "$destination" "$alias"
  exit 0
fi
[[ $# == 0 ]] || { echo 'Usage: bundle-helper.sh [--dry-run]' >&2; exit 1; }
identity="${EXPANDED_CODE_SIGN_IDENTITY:--}"
stamp="${DERIVED_FILE_DIR:+${DERIVED_FILE_DIR}/bundle-helper.stamp}"
# Skip copying and re-signing when the bundled binary and symlink already match the built helper and identity.
if [[ -n "$stamp" && -f "$stamp" && -x "$destination" && "$(readlink "$alias" 2>/dev/null || true)" == "../dispatch-helper" ]]; then
  current="$(python3 -c 'import os, sys; s = os.stat(sys.argv[1]); d = os.stat(sys.argv[2]); print(s.st_size, s.st_mtime_ns, s.st_ino, d.st_size, d.st_mtime_ns, d.st_ino, sys.argv[3])' "$source" "$destination" "$identity" 2>/dev/null || true)"
  if [[ -n "$current" && "$(cat "$stamp" 2>/dev/null || true)" == "$current" ]]; then
    exit 0
  fi
fi
mkdir -p "$(dirname "$alias")"
staging="${destination}.next"
link="${alias}.next"
trap 'rm -f "$staging" "$link"' EXIT
cp "$source" "$staging"
chmod 700 "$staging"
codesign --force --sign "$identity" --identifier yachts.dispatch.helper "$staging"
mv -f "$staging" "$destination"
ln -sfn ../dispatch-helper "$link"
mv -fh "$link" "$alias"
if [[ -n "$stamp" ]]; then
  mkdir -p "$(dirname "$stamp")"
  python3 -c 'import os, sys; s = os.stat(sys.argv[1]); d = os.stat(sys.argv[2]); print(s.st_size, s.st_mtime_ns, s.st_ino, d.st_size, d.st_mtime_ns, d.st_ino, sys.argv[3])' "$source" "$destination" "$identity" > "$stamp"
fi
