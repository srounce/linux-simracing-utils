#!/usr/bin/env bash

export WINEPREFIX="@WINEPREFIX@"
export PATH="@BINDIR@:$PATH"

WINEHUB_PIDFILE="@WINEPREFIX@/winehub.pid"

export WINECARTE_WINE2LINUX_EXE="@TARGET_DIR@/bin/wine2linux.exe"
"@TARGET_DIR@/bin/winehub" > "@LOGDIR@/winehub.log" 2>&1 &
echo $! > "$WINEHUB_PIDFILE"

sleep 2
"@BINDIR@/wineserver" -w

kill "$(cat $WINEHUB_PIDFILE)" 2>/dev/null
rm -f "$WINEHUB_PIDFILE"

# Launchers for any shortcuts the session's programs saved, updates included.
"@BINDIR@/lsu-update-launchers" >> "@LOGDIR@/launchers.log" 2>&1
