#!/usr/bin/env bash
# D-13, D-14: all four feature builds decode identically, bit for bit (see
# tests/noalloc_identity.rs): alloc on/off × huffman-lut on/off.
#
#   crates/sori-mp3-dec/tests/noalloc-identity.sh [FIXTURE_DIR]
#
# FIXTURE_DIR: directory of .mp3 files (the T-02 and T-08 sets: make-cut-fixtures.sh,
# make-huffman-fixtures.sh). Optional — without it only the hand-built streams and the ISO
# vectors (refs/mp3_vectors, fetch-vectors.sh) are compared.
# The first build (alloc, trees — the reference) writes the fixture digests; the other
# three compare against them.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../../.."
tmp="$(mktemp -u)"
trap 'rm -f "$tmp"' EXIT
export SORI_D13_DIGESTS="$tmp"
[[ $# -ge 1 ]] && export SORI_FIXTURE_DIR="$1"
for features in "alloc" "alloc,huffman-lut" "" "huffman-lut"; do
  echo "== features: ${features:-(none)}"
  cargo test --release -p sori-mp3-dec --no-default-features --features "$features" \
    --test noalloc_identity -- --nocapture
done
