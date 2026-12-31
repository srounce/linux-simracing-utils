#!/usr/bin/env bash
# Writes po/lsu.pot, the template of every msgid in the four crates.
# With --check it writes nothing and fails when the file is out of date.
set -euo pipefail

cd "$(dirname "$0")/.."

# The flake builds xtr, which takes about a minute the first time.
if command -v xtr >/dev/null; then
  xtr=(xtr)
elif command -v nix >/dev/null; then
  xtr=(nix run .#xtr --)
else
  echo "Neither xtr nor nix was found. Install nix, or xtr with \`cargo install xtr\`." >&2
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Locations carry no line numbers, so the file changes only when a msgid does.
"${xtr[@]}" --keywords tr --omit-header --add-location file --output "$work/messages" \
  crates/lsu-core/src/lib.rs \
  crates/lsu/src/main.rs \
  crates/lsu-tui/src/main.rs \
  crates/lsu-gui/src/main.rs

{
  cat <<'EOF'
# Messages of linux-simracing-utils (lsu).
# This file is distributed under the same license as linux-simracing-utils.
# Translators: po/README.md says how to start and how to try a language.
#
msgid ""
msgstr ""
"Project-Id-Version: linux-simracing-utils\n"
"Report-Msgid-Bugs-To: https://github.com/srounce/linux-simracing-utils/issues\n"
"Language: \n"
"MIME-Version: 1.0\n"
"Content-Type: text/plain; charset=UTF-8\n"
"Content-Transfer-Encoding: 8bit\n"
"Plural-Forms: nplurals=INTEGER; plural=EXPRESSION;\n"
EOF
  # A file is named once, however many of its lines use the msgid.
  awk '
    /^#: / {
      split("", seen)
      line = "#:"
      for (i = 2; i <= NF; i++) if (!seen[$i]++) line = line " " $i
      print line
      next
    }
    { print }
  ' "$work/messages"
} >"$work/lsu.pot"

if [ "${1:-}" = --check ]; then
  if ! diff -u po/lsu.pot "$work/lsu.pot" >&2; then
    echo "po/lsu.pot is out of date. Run scripts/update-pot.sh and commit the result." >&2
    exit 1
  fi
else
  mkdir -p po
  cp "$work/lsu.pot" po/lsu.pot
fi
