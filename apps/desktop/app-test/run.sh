#!/usr/bin/env bash
# Runs run.mjs, or the script named by SCRIPT, on a screen that does not exist, with a window
# manager and a session of its own.
# Needs xvfb, dbus-x11, openbox, xdotool, python3-gi with GTK 3, and webkit2gtk-driver.
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
home=$(mktemp -d)
export HOME=$home XDG_RUNTIME_DIR=$home/run
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY
# Without it, windows stay empty on such a screen.
export WEBKIT_DISABLE_DMABUF_RENDERER=1 LANG=${LANG:-C.UTF-8}
# Not as the first process of a container, where it would wait forever.
xvfb-run -a -s "-screen 0 ${SCREEN:-1280x800}x24 -nolisten tcp" dbus-run-session -- bash -c '
  openbox >/dev/null 2>&1 &
  exec node "$@"' app-test "$here/${SCRIPT:-run.mjs}" "$@"
