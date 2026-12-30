#!/usr/bin/env bash
# Builds the release lsu-gui on Ubuntu 22.04 without Nix and checks that it
# runs on that glibc and newer. ci.yml and release.yml both run this.
set -euo pipefail

toolchain=1.100.1
max_glibc=2.35
bin=target/release/lsu-gui

cd "$(dirname "$0")/../.."

sudo=()
[[ "$(id -u)" == 0 ]] || sudo=(sudo)
"${sudo[@]}" apt-get update -q
"${sudo[@]}" apt-get install -qy --no-install-recommends \
  build-essential pkg-config libfontconfig1-dev

rustup toolchain install "$toolchain" --profile minimal --component clippy
export RUSTUP_TOOLCHAIN="$toolchain"
# Later steps of the job use the same toolchain.
[[ -z "${GITHUB_ENV:-}" ]] || echo "RUSTUP_TOOLCHAIN=${toolchain}" >> "$GITHUB_ENV"

cargo build --release --locked -p lsu-gui

fail() {
  echo "::error::$1" >&2
  exit 1
}

glibc="$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n1)"
echo "Highest glibc symbol version: ${glibc}"
[[ "$(printf '%s\n' "$max_glibc" "$glibc" | sort -V | tail -n1)" == "$max_glibc" ]] ||
  fail "lsu-gui needs glibc ${glibc}, newer than ${max_glibc}"

# The bare prefix is in lsu's own messages. A hash after it is a real path.
! grep -qaE '/nix/store/[0-9a-z]{32}-' "$bin" || fail "lsu-gui contains /nix/store paths"

objdump -p "$bin" | grep NEEDED
ldd "$bin"
! ldd "$bin" | grep -q 'not found' || fail "lsu-gui needs a library the runner lacks"

"$bin" --version
