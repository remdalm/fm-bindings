#!/bin/sh
# The checks fm-bindings can run on Linux, as in the sandbox: formatting,
# clippy and rustdoc for the Apple targets, and the unit tests. DOCS_RS=1
# makes build.rs skip the Swift bridge, so nothing here compiles Swift, links
# for an Apple target or talks to the model. On the Mac, `cargo test` covers
# that (see sandbox/README.md).
#
#   sandbox/check.sh                  every check
#   sandbox/check.sh test [ARGS...]   the unit tests alone; ARGS go to cargo test
set -eu

cd -- "$(dirname -- "$0")/.."
# A shell that skipped ~/.bashrc (sbx exec without a login shell) has no Cargo
# on its PATH yet.
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
  . "$HOME/.cargo/env"
fi
export DOCS_RS=1
export RUSTDOCFLAGS="${RUSTDOCFLAGS:--D warnings}"
target_dir=${CARGO_TARGET_DIR:-target}

run() {
  printf '\n==> %s\n' "$*"
  "$@"
}

# The unit tests link against the bridge's C functions, the tests that never
# reach them included. On Linux they link against stubs generated from
# src/ffi.rs instead, which abort with the function's name: a test that does
# reach the bridge belongs behind #[cfg(target_vendor = "apple")]. The stubs
# change the link line, so this build has a target directory of its own.
unit_tests() {
  stubs="$target_dir/linux-bridge-stubs"
  mkdir -p "$stubs"
  {
    printf '%s\n' '#include <stdio.h>' '#include <stdlib.h>' \
      'static void fm_bridge_stub(const char *name) {' \
      '  fprintf(stderr, "%s: the Swift bridge is not linked on Linux; gate the test that reached it on target_vendor = \"apple\"\n", name);' \
      '  abort();' '}'
    sed -n 's/.*[[:space:]]fn \(fm_[A-Za-z0-9_]*\)(.*/\1/p' src/ffi.rs | sort -u |
      while IFS= read -r sym; do printf 'void %s(void) { fm_bridge_stub("%s"); }\n' "$sym" "$sym"; done
  } >"$stubs/stubs.c"
  cc -c -o "$stubs/stubs.o" "$stubs/stubs.c"
  run env CARGO_TARGET_DIR="$stubs/target" RUSTFLAGS="-C link-arg=$stubs/stubs.o" \
    cargo test --locked --lib "$@"
}

case ${1:-all} in
  test)
    shift
    unit_tests "$@"
    exit
    ;;
  all) ;;
  *)
    echo "usage: sandbox/check.sh [test [cargo test arguments...]]" >&2
    exit 2
    ;;
esac

run cargo fmt --all -- --check
# Checked, not linked, so the Apple targets need only their standard library.
for target in aarch64-apple-darwin aarch64-apple-ios; do
  run cargo clippy --locked --target "$target" --all-targets --all-features -- -D warnings
done
# The targets docs.rs builds (Cargo.toml, package.metadata.docs.rs).
for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-apple-ios; do
  run cargo doc --locked --no-deps --target "$target"
done
# The unit tests on the Linux host. The integration tests, the doctests and
# the examples need the bridge and the model, so they run on the Mac only.
unit_tests

printf '\nAll Linux checks passed. The Swift bridge, the integration tests, the doctests and the examples still need a Mac.\n'
