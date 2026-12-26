#!/bin/sh
# Main process of a sandbox: the virtual screen and its window manager.
id -un >/dev/null 2>&1 || echo "tester:x:$(id -u):$(id -g)::$HOME:/bin/sh" >>/etc/passwd
mkdir -p "$HOME"
mkdir -p -m 700 "$XDG_RUNTIME_DIR"
rm -f /tmp/.X1-lock "$XDG_RUNTIME_DIR/bus"
Xvfb :1 -screen 0 1600x1000x24 >/tmp/screen.log 2>&1 &
until xdotool getdisplaygeometry >/dev/null 2>&1; do sleep 0.1; done
# The portal starts by itself when the app asks for a file dialog.
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" >/tmp/dbus.log 2>&1 &
openbox >/tmp/openbox.log 2>&1 &
wait
