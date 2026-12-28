#!/usr/bin/env bash
#
# Example plugin for linux-simracing-utils. It installs nothing real: it
# writes a marker file under var/, so it is safe to try out.
#
# To write your own, copy this directory to <install dir>/plugins/local/<id>/,
# set id in plugin.toml to the same <id>, and fill in the plugin_* functions.
# lsu lists it in its menu on the next run, marked (local), and never
# overwrites it. A local plugin with the id of a published one replaces it.
#
# Contract (API 2)
# ----------------
# A plugin is a directory holding plugin.toml and the program it names as
# exec, in any language. lsu runs that program as `<exec> <verb>`:
#
#   status   Reports `installed` (empty when not installed) and `available`
#            (empty when unknown). Must be quick and must not start Wine: it
#            runs for every downloaded plugin before anything is installed,
#            possibly before Wine itself is.
#   install  Installs, updates or repairs the program. Report the version
#            that ended up installed.
#   fixup    Optional. Runs on every lsu run for every downloaded plugin,
#            installed or not, after the desktop launchers have been patched.
#            For repairs that cannot wait for an update. Must do nothing when
#            the program is not installed.
#   remove   Optional. Uninstalls the program.
#
# Exit status:
#   0  done
#   1  failed
#   2  skipped / nothing to do   (with result status=skipped)
#   3  verb not supported        (with result status=unsupported)
#   4  requirement not met       (with result status=unmet)
#
# Protocol: the plugin writes one JSON object per line to the file descriptor
# numbered in LSU_EVENT_FD, and reads the reply to each prompt as one line
# from the one in LSU_REPLY_FD. Its stdout and stderr are shown as plain log
# output and its stdin is closed, so questions must go through a prompt.
#
#   {"type":"result","key":"version","value":"1.0.0"}
#       keys: installed, available (status), version (install),
#             status and message (how the verb ended, see exit status)
#   {"type":"message","level":"info|success|warn|error","text":"..."}
#   {"type":"progress","text":"...","current":1,"total":3}
#   {"type":"prompt","id":1,"kind":"confirm","text":"...","default":false}
#   {"type":"prompt","id":2,"kind":"input","text":"...","default":"..."}
#   {"type":"prompt","id":3,"kind":"choice","text":"...","options":["a","b"],"default":0}
#       reply: {"id":1,"value":true}, with a string for input and the index
#       picked for choice. An unattended run answers with the default.
#
# Environment:
#   LSU_TARGET_DIR  the install directory
#   LSU_BINDIR      its bin/, first on PATH, so `wine` is the bundled one
#   LSU_VARDIR      its var/, for anything the plugin needs to keep
#   LSU_LOGDIR      its log/, write logs here as <id>_*.log
#   WINEPREFIX      the shared prefix
#   LSU_PLUGIN_ID, LSU_PLUGIN_NAME, LSU_PLUGIN_DIR   from the manifest
#   UNATTENDED, DEBUG  as passed to lsu
#
# A bash plugin gets all of the above from lib/lsu-common.sh, which also lets
# it run standalone, on the terminal, as `bash example.sh status`:
#   lsu_result KEY VALUE                         report a result
#   lsu_info / lsu_success / lsu_warn / lsu_error TEXT
#   lsu_progress TEXT [CURRENT TOTAL]
#   confirm "question" Y|N                       ask yes/no
#   lsu_input "question" [DEFAULT]               ask for a line of text, fails
#                                                when nobody can answer
#   lsu_choose "question" DEFAULT_INDEX OPTION...   ask for one of several
#   lsu_skip / lsu_fail / lsu_unmet "why"        end the verb, see exit status
#   lsu_should_install NAME INSTALLED AVAILABLE  go ahead with an install?
#   github_latest_tag owner/repo                 newest full release
#   github_newest_tag owner/repo                 newest release incl. pre
#   gitlab_latest_tag project-id                 newest tag
#   lsu_require_dotnet48                         .Net Framework 4.8
#   lsu_require_dotnet_runtime VERB FRAMEWORK VERSION LABEL   winetricks .Net
#   lsu_require_dotnet_bundle CHANNEL BUNDLE FRAMEWORK LABEL  Microsoft .Net
#   lsu_require_winetricks VERB [MARKER [LABEL]]  any winetricks verb
#   lsu_require_vcrun2022                        Visual C++ 2015-2022, x86+x64
#   lsu_launcher_roots / is_lsu_launcher FILE    find this prefix's launchers
#   lsu_update_launchers                         write and patch launchers now
# A command that fails unchecked ends the verb as a failure, so do not
# `return 1` or `exit 2` to signal the statuses above yourself.
#
# Wine does not write launchers in this prefix itself, as it would point them
# at whatever "wine" is first on PATH. After the plugins have run, lsu writes
# them for the shortcuts the installers saved and points every one at the
# bundled Wine through the launch wrapper, so plugins need not do that.

# Finds the shared library under lsu or standalone. Keep as is.
for LSU_LIB in "${LSU_LIB:-}" "$(dirname -- "${BASH_SOURCE[0]}")"/{../..,../../..}/lib/lsu-common.sh; do
  [[ -f "$LSU_LIB" ]] && break
done
# shellcheck source=../../lib/lsu-common.sh
source "$LSU_LIB" || { echo "lib/lsu-common.sh not found, run lsu install first." >&2; exit 1; }

lsu_plugin_init

EXAMPLE_VERSION="1.0.0"
EXAMPLE_MARKER="${LSU_VARDIR}/example/version"

example_installed_version() {
  cat "$EXAMPLE_MARKER" 2> /dev/null || true
}

plugin_status() {
  lsu_result installed "$(example_installed_version)"
  lsu_result available "$EXAMPLE_VERSION"
}

plugin_install() {
  local installed
  installed="$(example_installed_version)"

  lsu_should_install "$LSU_PLUGIN_NAME" "$installed" "$EXAMPLE_VERSION" \
    || lsu_skip "Skipping ${LSU_PLUGIN_NAME}."

  # A real plugin would ask for what its program needs here, e.g.
  #   lsu_require_dotnet48
  # then download its installer into "$LSU_TMP", run it with
  #   wine "${LSU_TMP}/setup.exe" /S >> "${LSU_LOGDIR}/example_install.log" 2>&1
  # and check the program actually landed in "$WINEPREFIX/drive_c".

  lsu_progress "Installing ${LSU_PLUGIN_NAME} ${EXAMPLE_VERSION}" 1 1
  mkdir -p "$(dirname "$EXAMPLE_MARKER")"
  echo "$EXAMPLE_VERSION" > "$EXAMPLE_MARKER"

  lsu_result version "$EXAMPLE_VERSION"
  lsu_success "${LSU_PLUGIN_NAME} ${EXAMPLE_VERSION} successfully installed."
}

plugin_fixup() {
  [[ -n "$(example_installed_version)" ]] || return 0
  # Nothing to repair for the example.
}

plugin_remove() {
  [[ -n "$(example_installed_version)" ]] || lsu_skip "${LSU_PLUGIN_NAME} is not installed."
  rm -rf "$(dirname "$EXAMPLE_MARKER")"
  lsu_success "${LSU_PLUGIN_NAME} removed."
}

lsu_plugin_dispatch "$@"
