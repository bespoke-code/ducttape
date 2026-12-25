# Image of the app sandbox: the Rust toolchain, a virtual X11 screen with a
# window manager, software Vulkan, and tools to click, type and take pictures.
FROM rust:1.100-slim-trixie

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        pkg-config libxkbcommon-dev libwayland-dev libx11-dev libfontconfig1-dev \
        libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2 libx11-xcb1 \
        mesa-vulkan-drivers libgl1-mesa-dri libegl1 fonts-dejavu-core \
        xvfb openbox xdotool wmctrl xclip imagemagick procps \
    && rm -rf /var/lib/apt/lists/*

# /work is a volume: the only place that keeps files while the sandbox runs.
ENV HOME=/work/home CARGO_HOME=/work/cargo CARGO_TARGET_DIR=/work/target \
    CARGO_BUILD_JOBS=3 DISPLAY=:1
COPY screen.sh /usr/local/bin/screen.sh
CMD ["screen.sh"]
