# Image of the app sandbox: the Rust toolchain, a virtual X11 screen with a
# window manager, software Vulkan, and tools to click, type and take pictures.
FROM rust:1.100-slim-trixie

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        pkg-config libxkbcommon-dev libwayland-dev libx11-dev libfontconfig1-dev \
        libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2 libx11-xcb1 \
        mesa-vulkan-drivers libgl1-mesa-dri libegl1 fonts-dejavu-core \
        xvfb openbox xdotool wmctrl xclip imagemagick procps \
        dbus xdg-desktop-portal xdg-desktop-portal-gtk \
    && rm -rf /var/lib/apt/lists/*

# /work is a volume: the only place that keeps files while the sandbox runs.
ENV HOME=/work/home CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/work/target \
    CARGO_BUILD_JOBS=3 DISPLAY=:1 \
    XDG_CURRENT_DESKTOP=GNOME XDG_RUNTIME_DIR=/work/run \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/work/run/bus
RUN mkdir -p /usr/share/xdg-desktop-portal && printf "[preferred]\ndefault=gtk\n" >/usr/share/xdg-desktop-portal/portals.conf
# screen.sh adds the user of the sandbox; the session bus needs a name for it.
RUN chmod 666 /etc/passwd
COPY screen.sh /usr/local/bin/screen.sh
CMD ["screen.sh"]
