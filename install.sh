#!/usr/bin/env bash
# Downloads lsu into ~/.local/bin and runs `lsu install` with the arguments
# given:
#   curl -fsSL https://raw.githubusercontent.com/srounce/linux-simracing-utils/master/install.sh | bash
set -euo pipefail

repo="${LSU_REPO:-srounce/linux-simracing-utils}"
base="${LSU_RELEASE_URL:-https://github.com/${repo}/releases/latest/download}"
asset="lsu-x86_64-linux"
bindir="${HOME}/.local/bin"

if [[ "$(uname -m)" != "x86_64" ]]; then
  echo "lsu only runs on x86_64." >&2
  exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

echo "Downloading lsu..."
curl -fsSL -o "${tmp}/${asset}" "${base}/${asset}"
curl -fsSL -o "${tmp}/SHA256SUMS" "${base}/SHA256SUMS"
(cd "$tmp" && sha256sum --check --ignore-missing --quiet SHA256SUMS)

install -Dm755 "${tmp}/${asset}" "${bindir}/lsu"
echo "Installed ${bindir}/lsu"

case ":${PATH}:" in
  *":${bindir}:"*) ;;
  *) echo "${bindir} is not on your PATH. Add it to run lsu by name." >&2 ;;
esac

# Piped from curl, stdin is the script, so questions are read from the terminal.
if [[ ! -t 0 ]] && (: < /dev/tty) 2> /dev/null; then
  exec "${bindir}/lsu" install "$@" < /dev/tty
fi
exec "${bindir}/lsu" install "$@"
