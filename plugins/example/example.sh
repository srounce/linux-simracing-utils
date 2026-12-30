#!/usr/bin/env bash
#
# Example plugin for linux-simracing-utils. It installs nothing real: it
# writes a marker file under var/, so it is safe to try out.
#
# To write your own, copy this directory anywhere, set id in plugin.toml and
# fill in the plugin_* functions. Then add it to an install:
#
#   lsu plugin add --link file:///path/to/your/plugin
#
# With --link lsu runs the folder in place, so edits take effect at once.
# Without it the folder is copied, and `lsu plugin update <id>` copies it
# again. A plugin can also be added from a git URL or an archive.
#
#   lsu plugin list             what is published and what is installed
#   lsu plugin update [<id>]    fetch again and rerun the install step
#   lsu plugin remove <id>      run the remove step, then delete the plugin
#   lsu do <id> [<action>]      run status, fixup or one of its own actions
#
# Contract (API 2)
# ----------------
# A plugin is a directory holding plugin.toml and the program it names as
# exec, in any language. lsu runs that program as `<exec> <verb>`:
#
#   status   Reports `installed` (empty when not installed) and `available`
#            (empty when unknown). Must be quick and must not start Wine: it
#            runs for every installed plugin before anything is updated,
#            possibly before Wine itself is.
#   install  Optional. Installs, updates or repairs the program. Report the
#            version that ended up installed. Run by `lsu plugin add` and
#            `lsu plugin update <id>`. `lsu install` and a bare
#            `lsu plugin update` run it only when status reports an
#            installed version that differs from the available one.
#   fixup    Optional. Runs for every installed plugin after any plugin was
#            added or updated, once the desktop launchers have been patched.
#            For repairs that cannot wait for an update. Must do nothing when
#            the program is not installed.
#   remove   Optional. Uninstalls the program: its files, registry entries
#            and launchers. Run by `lsu plugin remove`, which afterwards
#            deletes the plugin itself.
#   <action> Optional. Anything declared under [actions.<action>] in
#            plugin.toml, run by `lsu do <id> <action> [ARGS...]`. In a bash
#            plugin it is the function plugin_<action>, with - as _.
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
#       When the user cancels at a prompt there is no reply: lsu sends the
#       plugin SIGTERM and closes the reply channel, and the run ends.
#
# Environment:
#   LSU_TARGET_DIR  the install directory
#   LSU_BINDIR      its bin/, first on PATH, so `wine` and `winetricks` are
#                   the bundled ones
#   LSU_VARDIR      its var/, for anything the plugin needs to keep
#   LSU_LOGDIR      its log/, write logs here as <id>_*.log
#   WINEPREFIX      the shared prefix
#   LSU_PLUGIN_ID, LSU_PLUGIN_NAME, LSU_PLUGIN_DIR   from the manifest
#   LSU_PLUGIN_IDENTITY  which installed plugin this is: <id>@<origin>#<ref>
#   UNATTENDED, DEBUG  as passed to lsu
#
# Dependencies: `lsu helper dep <id>` prints the folder of the plugin that
# `depends` in plugin.toml names with that id, in the version named there.
# Two plugins can depend on different versions of one library and each gets
# its own. lsu knows who is asking from LSU_PLUGIN_IDENTITY. A library that
# has dependencies of its own passes `--from <a path inside itself>`, since
# it runs inside the plugin that loaded it. lsu_dep does that for bash:
#   source "$(lsu_dep some-lib)/lib.sh"
#
# A bash plugin gets all of the above from the lsu-bash library, which
# plugin.toml names in `depends`. It also lets an installed plugin run by
# hand, on the terminal, as `bash example.sh status`:
#   lsu_result KEY VALUE                         report a result
#   lsu_info / lsu_success / lsu_warn / lsu_error TEXT
#   lsu_progress TEXT [CURRENT TOTAL]
#   confirm "question" Y|N                       ask yes/no
#   lsu_input "question" [DEFAULT]               ask for a line of text, fails
#                                                when nobody can answer
#   lsu_choose "question" DEFAULT_INDEX OPTION...   ask for one of several
#   lsu_skip / lsu_fail / lsu_unmet / lsu_unsupported "why"
#                                                end the verb, see exit status
#   lsu_should_install NAME INSTALLED AVAILABLE  go ahead with an install?
#   github_latest_tag owner/repo                 newest full release
#   github_newest_tag owner/repo                 newest release incl. pre
#   gitlab_latest_tag project-id                 newest tag
#   lsu_require_dotnet48                         .Net Framework 4.8
#   lsu_require_dotnet_runtime VERB FRAMEWORK VERSION LABEL   winetricks .Net
#   lsu_require_dotnet_bundle CHANNEL BUNDLE FRAMEWORK LABEL  Microsoft .Net
#   lsu_require_winetricks VERB [MARKER [LABEL]]  any winetricks verb
#   lsu_launcher_roots / is_lsu_launcher FILE    find this prefix's launchers
#   lsu_update_launchers                         write and patch launchers now
#   lsu_remove_launchers 'Programs\Name\'...     delete the program's launchers
#   lsu_dep ID                                   folder of a dependency
# A command that fails unchecked ends the verb as a failure, so do not
# `return 1` or `exit 2` to signal the statuses above yourself.
#
# Wine does not write launchers in this prefix itself, as it would point them
# at whatever "wine" is first on PATH. After the plugins have run, lsu writes
# them for the shortcuts the installers saved and points every one at the
# bundled Wine through `lsu run`, so plugins need not do that.

# The copy of the library this plugin's plugin.toml names. --from tells lsu
# which plugin is asking when the script is run by hand.
source "$(lsu helper dep lsu-bash --from "${BASH_SOURCE[0]}")/lsu-common.sh" || exit 1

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

# Succeeds when there is nothing to uninstall: lsu keeps a plugin whose
# remove step fails or is skipped.
plugin_remove() {
  rm -rf "$(dirname "$EXAMPLE_MARKER")"
  lsu_success "${LSU_PLUGIN_NAME} removed."
}

plugin_hello() {
  lsu_info "Hello ${*:-there}, from ${LSU_PLUGIN_NAME}."
}

lsu_plugin_dispatch "$@"
