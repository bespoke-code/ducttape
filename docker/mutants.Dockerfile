# Image for `just mutants`: the toolchain, cargo-mutants and the libraries
# the workspace links on Linux. The run itself mounts the source read-only.
FROM rust:1.100-slim-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        pkg-config libxkbcommon-dev libwayland-dev libx11-dev libfontconfig1-dev \
    && rm -rf /var/lib/apt/lists/*

RUN cargo install --locked cargo-mutants@27.1.0 \
    && rm -rf /usr/local/cargo/registry

# The run uses the host user's id, so cargo's home must be writable by anyone;
# the crate registry comes from a volume at run time.
ENV CARGO_HOME=/cargo
RUN mkdir -p /cargo && chmod 777 /cargo && cp /usr/local/cargo/bin/* /usr/local/bin/
