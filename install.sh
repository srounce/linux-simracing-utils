#!/usr/bin/env bash
# Downloads lsu, lsu-tui and lsu-gui into ~/.local/bin and runs `lsu install`
# with the arguments given:
#   curl -fsSL https://raw.githubusercontent.com/srounce/linux-simracing-utils/master/install.sh | bash
set -euo pipefail

repo="${LSU_REPO:-srounce/linux-simracing-utils}"
base="${LSU_RELEASE_URL:-https://github.com/${repo}/releases/latest/download}"
bindir="${HOME}/.local/bin"

if [[ "$(uname -m)" != "x86_64" ]]; then
  echo "lsu only runs on x86_64." >&2
  exit 1
fi

# The newest release can be one of something else, such as the bundled tools.
if [[ -z "${LSU_RELEASE_URL:-}" ]]; then
  latest="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${repo}/releases/latest")"
  if [[ "${latest##*/}" != v[0-9]* ]]; then
    echo "No lsu release has been published in ${repo} yet." >&2
    exit 1
  fi
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

listed() {
  grep -q " [ *]$1-x86_64-linux\$" "${tmp}/SHA256SUMS"
}

echo "Downloading lsu..."
curl -fsSL -o "${tmp}/SHA256SUMS" "${base}/SHA256SUMS"
programs=(lsu lsu-tui)
# Releases from before lsu-gui was published do not list it.
! listed lsu-gui || programs+=(lsu-gui)
for program in "${programs[@]}"; do
  curl -fsSL -o "${tmp}/${program}-x86_64-linux" "${base}/${program}-x86_64-linux"
  # A file the list does not name would pass the check below unverified.
  listed "$program" || {
    echo "The release has no checksum for ${program}." >&2
    exit 1
  }
done
(cd "$tmp" && sha256sum --check --quiet SHA256SUMS)

for program in "${programs[@]}"; do
  install -Dm755 "${tmp}/${program}-x86_64-linux" "${bindir}/${program}"
  # Unlike the other two, lsu-gui needs glibc 2.35 and system libraries.
  if [[ "$program" == lsu-gui ]] && ! reason="$("${bindir}/lsu-gui" --version 2>&1 > /dev/null)"; then
    rm -f "${bindir}/lsu-gui"
    reason="${reason%%$'\n'*}"
    echo "lsu-gui cannot start on this system and was not installed: ${reason#"${bindir}/lsu-gui: "}" >&2
    continue
  fi
  echo "Installed ${bindir}/${program}."
done

case ":${PATH}:" in
  *":${bindir}:"*) ;;
  *) echo "${bindir} is not on your PATH. Add it to run lsu by name." >&2 ;;
esac

# Piped from curl, stdin is the script, so questions are read from the terminal.
if [[ ! -t 0 ]] && (: < /dev/tty) 2> /dev/null; then
  exec "${bindir}/lsu" install "$@" < /dev/tty
fi
exec "${bindir}/lsu" install "$@"
