#!/usr/bin/env bash
# Inside the D-Bus session of tools/lab/run.sh: starts the window manager
# and the desktop manager the variant asks for, then runs the command and
# returns its exit status. run.sh stops everything afterwards.
set -u

wait_for() { # seconds, command...
  local tries=$(($1 * 10)); shift
  for _ in $(seq "$tries"); do
    "$@" >/dev/null 2>&1 && return 0
    sleep 0.1
  done
  return 1
}

wm_running() { xprop -root _NET_SUPPORTING_WM_CHECK | grep -q 'window id'; }
desktop_mapped() {
  for w in $(xdotool search --class xfdesktop 2>/dev/null); do
    xprop -id "$w" _NET_WM_WINDOW_TYPE 2>/dev/null | grep -q DESKTOP \
      && xwininfo -id "$w" | grep -q IsViewable && return 0
  done
  return 1
}

compositing=false
[ "$LAB_COMPOSITOR" = on ] && compositing=true

case "$LAB_WM" in
  xfwm4)
    xfconf-query -c xfwm4 -p /general/use_compositing -n -t bool -s "$compositing"
    xfwm4 --compositor="$LAB_COMPOSITOR" --vblank=off >"$LAB_LOGS/xfwm4.log" 2>&1 &
    ;;
  openbox)
    openbox >"$LAB_LOGS/openbox.log" 2>&1 &
    if $compositing; then
      picom --backend xrender >"$LAB_LOGS/picom.log" 2>&1 &
    fi
    ;;
  none) ;;
  *) echo "lab: unknown LAB_WM=$LAB_WM" >&3; exit 2 ;;
esac
if [ "$LAB_WM" != none ] && ! wait_for 10 wm_running; then
  echo "lab: $LAB_WM did not start" >&3
  exit 2
fi

case "$LAB_DESKTOP" in
  xfdesktop)
    xfdesktop >"$LAB_LOGS/xfdesktop.log" 2>&1 &
    if ! wait_for 15 desktop_mapped; then
      echo "lab: xfdesktop did not map its window" >&3
      exit 2
    fi
    ;;
  none | fake-argb) ;;
  *) echo "lab: unknown LAB_DESKTOP=$LAB_DESKTOP" >&3; exit 2 ;;
esac

echo "lab: DISPLAY=$DISPLAY wm=$LAB_WM desktop=$LAB_DESKTOP compositor=$LAB_COMPOSITOR" >&3
"$@" 2>&3
