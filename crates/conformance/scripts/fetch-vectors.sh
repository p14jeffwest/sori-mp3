#!/usr/bin/env bash
# Fetch the ISO / reference MP3 test vectors (task T-09, DECISIONS D-0043).
#
#   crates/conformance/scripts/fetch-vectors.sh [OUT_DIR]
#
# Source: https://github.com/lieff/minimp3 `vectors/` at the pinned commit below (sparse,
# blob-filtered fetch — no other file of that repository is downloaded). The files are put
# in OUT_DIR (default <repo>/refs/mp3_vectors, ignored by git: `/refs/`) and checked against
# crates/conformance/fixtures/vectors.sha256 (committed). Nothing here is committed and no
# code of that repository is used — the vectors are input data only (D-0007).
#
# Exit status: 0 = all files present and hashes match; 1 = hash mismatch / missing file;
# 2 = tool missing or fetch failed.
set -euo pipefail

COMMIT=ea99364f61c14656440e8d77e9c233ccf3124633
URL=https://github.com/lieff/minimp3.git

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
out="${1:-$root/refs/mp3_vectors}"
sums="$here/../fixtures/vectors.sha256"

command -v git >/dev/null || { echo "fetch-vectors: git not found" >&2; exit 2; }
command -v sha256sum >/dev/null || { echo "fetch-vectors: sha256sum not found" >&2; exit 2; }

check() { (cd "$out" && sha256sum --quiet -c "$sums"); }

if [[ -d "$out" ]] && check 2>/dev/null; then
  echo "fetch-vectors: $out up to date ($(wc -l <"$sums") files)"
  exit 0
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
git -C "$tmp" init -q mm
git -C "$tmp/mm" remote add origin "$URL"
git -C "$tmp/mm" config core.sparseCheckout true
echo "vectors/" >"$tmp/mm/.git/info/sparse-checkout"
git -C "$tmp/mm" fetch -q --depth 1 --filter=blob:none origin "$COMMIT" \
  || { echo "fetch-vectors: fetch of $COMMIT failed" >&2; exit 2; }
git -C "$tmp/mm" checkout -q FETCH_HEAD

rm -rf "$out"
mkdir -p "$(dirname "$out")"
cp -r "$tmp/mm/vectors" "$out"

if check; then
  echo "fetch-vectors: $(wc -l <"$sums") files in $out, sha256 ok (minimp3 @ ${COMMIT:0:12})"
else
  echo "fetch-vectors: sha256 mismatch against $sums" >&2
  exit 1
fi
