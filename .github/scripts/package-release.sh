#!/usr/bin/env bash
# Puts a release's assets and their SHA256SUMS in a folder:
#   package-release.sh <folder with the static lsu and lsu-tui> <lsu-gui> <dist>
# release.yml publishes the folder and ci.yml installs from it.
set -euo pipefail

static="$1"
gui="$2"
dist="$3"

mkdir -p "$dist"
# A downloaded workflow artifact has lost its executable bit.
install -m755 "${static}/lsu" "${dist}/lsu-x86_64-linux"
install -m755 "${static}/lsu-tui" "${dist}/lsu-tui-x86_64-linux"
install -m755 "$gui" "${dist}/lsu-gui-x86_64-linux"

cd "$dist"
sha256sum lsu-x86_64-linux lsu-tui-x86_64-linux lsu-gui-x86_64-linux > SHA256SUMS
