#!/usr/bin/env bash

export WINEDEBUG=-all
export WINEPREFIX="@WINEPREFIX@"
export PATH="@BINDIR@:$PATH"

WINEHUB_PIDFILE="@WINEPREFIX@/winehub.pid"

cleanup_stale_pids() {
  if [ -f "$WINEHUB_PIDFILE" ] && ! kill -0 "$(cat $WINEHUB_PIDFILE)" 2>/dev/null; then
    rm -f "$WINEHUB_PIDFILE"
  fi
}

cleanup_stale_pids

# The app is backgrounded only so the winehub manager can start alongside it;
# the wrapper still waits so stdout/stderr and the exit status behave as if wine
# were run directly.
if [ ! -f "$WINEHUB_PIDFILE" ] || ! kill -0 "$(cat $WINEHUB_PIDFILE)" 2>/dev/null; then
  "@BINDIR@/wine" "$@" &
  wine_pid=$!
  "@BINDIR@/lsu-winehub-manager" &
  wait "$wine_pid"
else
  exec "@BINDIR@/wine" "$@"
fi
