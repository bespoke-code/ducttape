#!/bin/sh
# Main process of a sandbox: the virtual screen and its window manager.
mkdir -p "$HOME"
rm -f /tmp/.X1-lock
Xvfb :1 -screen 0 1600x1000x24 >/tmp/screen.log 2>&1 &
until xdotool getdisplaygeometry >/dev/null 2>&1; do sleep 0.1; done
openbox >/tmp/openbox.log 2>&1 &
wait
