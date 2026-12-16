#!/usr/bin/env bash
# Runs one command in an X desktop: an X server on :9 (3840x1080,
# Composite), a D-Bus session, a window manager and a desktop manager.
# Never enables systemd.
#
# From the repository root:
#   bash tools/lab/run.sh cargo test --locked --test x11 -- --test-threads=1
#
# Variants (environment):
#   LAB_WM=xfwm4|openbox|none          window manager (default xfwm4)
#   LAB_DESKTOP=xfdesktop|none|fake-argb
#                                      desktop manager (default xfdesktop);
#                                      fake-argb starts none: the tests that
#                                      need it create a transparent 32-bit
#                                      desktop window themselves
#   LAB_COMPOSITOR=on|off              compositing (default on for
#                                      fake-argb, else off); xfwm4's own, or
#                                      picom under another window manager
#   LAB_SHOT=/path/file.png            tests save a root screenshot there
#
# Builds go to $HOME/target/as-wallpaper-linux, never the repository's own
# target folder. Two monitors: the X server frees a monitor defined with
# `xrandr --setmonitor` when the defining client disconnects, so the test
# process defines L and R itself (tests/x11.rs) and holds them while it runs.
set -u

export PATH="$HOME/.cargo/bin:$HOME/.bun/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/target/as-wallpaper-linux}"
export DISPLAY=:9 GDK_BACKEND=x11
unset WAYLAND_DISPLAY
export LAB_WM="${LAB_WM:-xfwm4}"
export LAB_DESKTOP="${LAB_DESKTOP:-xfdesktop}"
if [ "$LAB_DESKTOP" = fake-argb ]; then
  export LAB_COMPOSITOR="${LAB_COMPOSITOR:-on}"
else
  export LAB_COMPOSITOR="${LAB_COMPOSITOR:-off}"
fi
export AS_WALLPAPER_LAB=1
export LAB_LOGS="${LAB_LOGS:-$HOME/lab-logs/as-wallpaper}"
mkdir -p "$LAB_LOGS"

cd "$(dirname "$0")/../.." || exit 2

# Ends only what this script started: the session's process group (the
# window manager, the desktop manager and everything the command started in
# it; the session bus's helpers exit with the bus), then the X server, each
# by PID.
cleanup() {
  if [ -n "${SESSION:-}" ]; then
    kill -TERM -- "-$SESSION" 2>/dev/null
    sleep 0.5
    kill -KILL -- "-$SESSION" 2>/dev/null
  fi
  if [ -n "${XVFB:-}" ]; then
    kill "$XVFB" 2>/dev/null
    wait "$XVFB" 2>/dev/null
  fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# A server an earlier run of this script left on :9: its PID is in the lock
# file, and it is ended only when that process is this user's X server of
# the kind this script starts.
if [ -f /tmp/.X9-lock ]; then
  stale="$(tr -dc '0-9' </tmp/.X9-lock)"
  if [ -n "$stale" ] && [ "$(ps -o user= -o comm= -p "$stale" 2>/dev/null | tr -s ' ')" = "$(id -un) Xvfb" ]; then
    kill "$stale" && sleep 0.5
  fi
  [ -n "$stale" ] && kill -0 "$stale" 2>/dev/null || rm -f /tmp/.X9-lock
fi

Xvfb :9 -screen 0 3840x1080x24 +extension Composite -nolisten tcp >"$LAB_LOGS/xvfb.log" 2>&1 &
XVFB=$!
sleep 1
for _ in $(seq 20); do
  timeout 2 xdpyinfo >/dev/null 2>&1 && break
  sleep 0.2
done
if ! timeout 2 xdpyinfo >/dev/null 2>&1; then
  echo "lab: the X server did not start; see $LAB_LOGS/xvfb.log" >&2
  exit 2
fi

# The session bus logs to stderr: keep it in a file, and hand the command
# the real stderr on fd 3.
exec 3>&2
# Job control gives the session its own process group, numbered by its PID,
# so cleanup can end the group and nothing else.
set -m
dbus-run-session -- bash tools/lab/session.sh "$@" 2>"$LAB_LOGS/session.log" </dev/null &
SESSION=$!
set +m
wait "$SESSION"
