#!/usr/bin/env bash
# D-13 / D-14: section sizes of the heap-free decoder linked for thumbv7em-none-eabihf.
#
#   crates/sori-mp3-dec/scripts/thumb-probe/measure.sh [cargo args, e.g. --no-default-features]
#
# Needs the target (`rustup target add thumbv7em-none-eabihf`). Where that download is
# blocked, set SORI_RUST_SRC to a checkout of the matching rust-lang/rust `library/`
# directory and the script builds `core` itself (-Zbuild-std).
# Output: .text / .rodata / .data / .bss in bytes. Tables that are `static`/`const` data
# must show up in .rodata (flash), not in .data or .bss (RAM).
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"
target=thumbv7em-none-eabihf
args=(build --release --target "$target" "$@")
if [[ -n "${SORI_RUST_SRC:-}" ]]; then
  export RUSTC_BOOTSTRAP=1 __CARGO_TESTS_ONLY_SRC_ROOT="$SORI_RUST_SRC"
  args+=(-Zbuild-std=core)
fi
RUSTFLAGS="-C link-arg=-e -C link-arg=probe_main -C link-arg=--gc-sections" cargo "${args[@]}" >&2
elf="${CARGO_TARGET_DIR:-target}/$target/release/thumb-probe"
python3 - "$elf" <<'PY'
import struct, sys
f = open(sys.argv[1], 'rb').read()
shoff, = struct.unpack_from('<I', f, 0x20)
shentsize, shnum, shstrndx = struct.unpack_from('<HHH', f, 0x2E)
secs = [struct.unpack_from('<IIIIIIIIII', f, shoff + i * shentsize) for i in range(shnum)]
strtab = secs[shstrndx]
def name(off):
    s = f[strtab[4] + off:]
    return s[:s.index(b'\0')].decode()
sizes = {}
for s in secs:
    n = name(s[0])
    for want in ('.text', '.rodata', '.data', '.bss'):
        if n == want or n.startswith(want + '.'):
            sizes[want] = sizes.get(want, 0) + s[5]
print('\t'.join(f"{k} {sizes.get(k, 0)}" for k in ('.text', '.rodata', '.data', '.bss')))
PY
