#!/usr/bin/env bash
# Compile the Windows and macOS code from Linux, as far as that goes without their C
# toolchains (no mingw gcc, no clang for Apple targets).
#
#   hack/cross-check.sh
#
# Needs the targets: rustup target add x86_64-pc-windows-gnu x86_64-apple-darwin
# and zig (https://ziglang.org/download/, or name the program in ZIG), the one C and C++
# compiler here that brings the headers of both targets along. It compiles what the build
# scripts of the crates below compile and nothing else: the C++ library (simdutf) of
# muxus-term's terminal engine, rio-vt, with `zig c++`, and the bundled SQLite and zstd of
# muxus-store, which muxus-import's tests write stores with, with `zig cc`.
#
# 1. `cargo clippy --all-targets -D warnings` for both targets on every crate whose C and
#    C++ zig compiles (the list below). The others build more: muxus-ssh (aws-lc), muxus-rdp
#    (aws-lc, libz), muxus-mgmt (aws-lc), muxus-ui (gpui's shaders on Windows, tree-sitter on
#    macOS), and through them muxus-session, muxus-term-view and muxus-app.
# 2. hack/cross-check: the platform modules of those crates (OS credential store, history
#    disk space, single instance, local host stats, connection diagnostics, installer
#    hand-off) compiled on their own, the same way.
#
# Nothing here runs the code; it only proves it compiles and passes clippy.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(dirname "$here")"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target-cross}"

crates=(
  muxus-core muxus-os muxus-serial muxus-local muxus-telnet muxus-term muxus-import
  muxus-vnc muxus-webview
)
packages=()
for crate in "${crates[@]}"; do
  packages+=(-p "$crate")
done

# zig as the C and C++ compiler and the archiver of both targets (see above).
zig="${ZIG:-zig}"
if ! command -v "$zig" >/dev/null 2>&1; then
  {
    echo "hack/cross-check.sh: zig is not installed."
    echo "  muxus-term's terminal engine (rio-vt) builds the C++ library simdutf, and"
    echo "  muxus-import's tests the bundled SQLite and zstd; this check compiles them for"
    echo "  Windows and macOS with \`zig c++\` and \`zig cc\`. Install zig from"
    echo "  https://ziglang.org/download/ or name the program in ZIG."
  } >&2
  exit 1
fi
zig="$(command -v "$zig")"
tools="$CARGO_TARGET_DIR/zig-tools"
mkdir -p "$tools"
printf '#!/usr/bin/env bash\nexec "%s" ar "$@"\n' "$zig" > "$tools/ar"
chmod +x "$tools/ar"
for pair in x86_64-pc-windows-gnu:x86_64-windows-gnu x86_64-apple-darwin:x86_64-macos; do
  rust_target="${pair%%:*}"; zig_target="${pair##*:}"
  # The cc crate passes clang's --target with the Rust name of the target; zig has its own.
  for driver in cc c++; do
    cat > "$tools/$driver-$rust_target" <<EOF
#!/usr/bin/env bash
args=()
for arg in "\$@"; do
  case "\$arg" in
    --target=*) ;;
    *) args+=("\$arg") ;;
  esac
done
exec "$zig" $driver -target $zig_target "\${args[@]}"
EOF
    chmod +x "$tools/$driver-$rust_target"
  done
  name="${rust_target//-/_}"
  export "CC_$name=$tools/cc-$rust_target" "CXX_$name=$tools/c++-$rust_target" "AR_$name=$tools/ar"
  # An older zig refuses simdutf's AVX-512 code as the library sets it up (0.15.2 with clang
  # 20 does, 0.17.1 with clang 22 compiles it); with such a zig that part of the library is
  # left out, which changes nothing in Rust.
  cat > "$tools/probe.cpp" <<'EOF'
#include <immintrin.h>
__attribute__((target("avx512f,avx512bw"))) __m512i probe(void) { return _mm512_set1_epi16(1); }
EOF
  if ! (cd "$tools" && "$tools/c++-$rust_target" -c probe.cpp -o probe.o) 2>/dev/null; then
    echo "== $rust_target: $("$zig" version) cannot compile simdutf's AVX-512 code; checking without it"
    export "CXXFLAGS_$name=-DSIMDUTF_IMPLEMENTATION_ICELAKE=0"
  fi
done

# The harness resolves to the app's versions; its copy of the lock goes again afterwards.
cp "$root/Cargo.lock" "$here/cross-check/Cargo.lock"
trap 'rm -f "$here/cross-check/Cargo.lock"' EXIT

for target in x86_64-pc-windows-gnu x86_64-apple-darwin; do
  echo "== $target: ${crates[*]}"
  (cd "$root" && cargo clippy "${packages[@]}" --all-targets --target "$target" -- -D warnings)
  echo "== $target: hack/cross-check"
  (cd "$here/cross-check" && cargo clippy --all-targets --target "$target" -- -D warnings)
done
