#!/usr/bin/env bash
# Generate the Gopang-case fixtures of task D-10b (48 kHz mono low-bitrate VBR sine, LAME V9
# and V6) with ffmpeg + libmp3lame. Nothing is committed: tests/cut_carrier.rs generates the
# same two files in a temp dir by itself; this script is for checking by hand, e.g.
#
#   crates/sori-mp3-dec/scripts/make-carrier-fixtures.sh /tmp/carrier
#   SORI_FIXTURE_DIR=/tmp/carrier cargo test -p sori-mp3-dec --test cut_carrier -- --nocapture
#
# Almost every frame of these files is 96 bytes with main_data_begin 448..511, so the
# reservoir always reaches ~6 frames back and no cut start is exact without a carrier frame
# (DECISIONS D-0080, D-0087).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
out="${1:-$root/target/carrier-fixtures}"
mkdir -p "$out"
command -v ffmpeg >/dev/null || { echo "make-carrier-fixtures: ffmpeg not found" >&2; exit 2; }

src="aevalsrc=exprs='0.5*sin(2*PI*(220+110*sin(2*PI*0.5*t))*t)':sample_rate=48000:duration=8"
for q in 9 6; do
  ffmpeg -hide_banner -loglevel error -y -f lavfi -i "$src" -ac 1 -c:a libmp3lame -q:a "$q" \
    "$out/gopang-48k-mono-v$q.mp3"
  echo "$out/gopang-48k-mono-v$q.mp3"
done
