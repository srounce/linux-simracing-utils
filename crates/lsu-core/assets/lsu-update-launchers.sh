#!/usr/bin/env bash
# Writes launchers for the shortcuts programs in the prefix saved since the
# last run, pointed at the bundled Wine. Run when a wrapped session ends, and
# safe to run by hand; install.sh does the same on every run.

set -uo pipefail

export WINEPREFIX="@WINEPREFIX@"
export WINEDEBUG=-all
export PATH="@BINDIR@:$PATH"

LSU_TARGET_DIR="@TARGET_DIR@"
LSU_BINDIR="@BINDIR@"
LSU_VARDIR="@VARDIR@"
LSU_LOGDIR="@LOGDIR@"

source "@TARGET_DIR@/lib/lsu-common.sh"

date
lsu_update_launchers --new
