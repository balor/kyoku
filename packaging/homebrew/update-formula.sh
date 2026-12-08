#!/usr/bin/env bash
# Update Formula/kyoku.rb for a published GitHub release.
#
#   ./update-formula.sh 0.2.1
#
# Downloads the three release tarballs (aarch64 macOS, x86_64 macOS,
# x86_64 Linux) from GitHub Releases, computes their SHA-256s, and rewrites
# the version / URLs / hashes in Formula/kyoku.rb next to this script.
#
# Prereq: the tag `v<version>` must already be pushed and the release
# workflow finished (assets attached). Then commit + push the tap repo.
set -euo pipefail

RAW_VERSION="${1:?usage: update-formula.sh <version>  (e.g. 0.2.1)}"
VERSION="${RAW_VERSION#v}"
FORMULA="$(cd "$(dirname "$0")" && pwd)/Formula/kyoku.rb"
REPO="balor/kyoku"
BASE="https://github.com/${REPO}/releases/download/v${VERSION}"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

fetch_sha() {
    local target="$1"
    local asset="kyoku-${VERSION}-${target}.tar.gz"
    echo "==> ${asset}" >&2
    curl -fSL --retry 3 -o "${TMP}/${asset}" "${BASE}/${asset}"
    local sha
    sha="$(shasum -a 256 "${TMP}/${asset}" | cut -d' ' -f1)"
    echo "    sha256: ${sha}" >&2
    printf '%s' "$sha"
}

SHA_ARM="$(fetch_sha "aarch64-apple-darwin")"
SHA_INTEL="$(fetch_sha "x86_64-apple-darwin")"
SHA_LINUX="$(fetch_sha "x86_64-unknown-linux-gnu")"

# Rewrite version + URLs (single pass), then the sha256 line that follows
# each URL line keyed on the target triple.
sed -i.bak -E \
    -e "s/^  version \".*\"/  version \"${VERSION}\"/" \
    -e "s|/download/v[0-9]+\.[0-9]+\.[0-9]+/kyoku-[0-9]+\.[0-9]+\.[0-9]+-|/download/v${VERSION}/kyoku-${VERSION}-|g" \
    "$FORMULA"

awk \
    -v arm="${SHA_ARM}" \
    -v intel="${SHA_INTEL}" \
    -v linux="${SHA_LINUX}" '
    /aarch64-apple-darwin\.tar\.gz/     { print; getline; sub(/sha256 ".*"/, "sha256 \"" arm   "\""); print; next }
    /x86_64-apple-darwin\.tar\.gz/      { print; getline; sub(/sha256 ".*"/, "sha256 \"" intel "\""); print; next }
    /x86_64-unknown-linux-gnu\.tar\.gz/ { print; getline; sub(/sha256 ".*"/, "sha256 \"" linux "\""); print; next }
    { print }
' "$FORMULA" > "$FORMULA.new" && mv "$FORMULA.new" "$FORMULA"

rm -f "$FORMULA.bak"
echo "==> Updated $FORMULA to v${VERSION}"
echo "    Verify with: brew install ./Formula/kyoku.rb  (or: brew style ./Formula/kyoku.rb)"