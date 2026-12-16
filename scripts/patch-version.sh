#!/usr/bin/env bash
# Replace the `0.0.0` dev placeholder with a release version: the workspace
# version and every `lineark-*` dependency's `version = "0.0.0"`, whatever else
# the dependency line holds (features, optional, …). Fails if any placeholder
# survives, so a manifest edit can't silently break a release (see v7.0.0).
# Used by release.yml; ci.yml dry-runs it on every PR.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="${1:-}"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]]; then
  echo "usage: $0 <semver>, got '$VERSION'" >&2
  exit 2
fi

manifests=(Cargo.toml crates/*/Cargo.toml)
# `-i.bak` then delete: the same command works with GNU sed (Linux) and BSD sed (macOS).
sed -i.bak -E "s/^version = \"0\.0\.0\"/version = \"${VERSION}\"/" Cargo.toml
for f in crates/*/Cargo.toml; do
  sed -i.bak -E "s/^(lineark-[a-z-]+ = \{[^}]*version = )\"0\.0\.0\"/\1\"${VERSION}\"/" "$f"
done
for f in "${manifests[@]}"; do rm -f "$f.bak"; done

if grep -n '"0\.0\.0"' "${manifests[@]}"; then
  echo "error: the 0.0.0 placeholder above survived the version patch" >&2
  exit 1
fi
echo "patched to ${VERSION}: ${manifests[*]}"
