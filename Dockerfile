# The environment for ZapFast's Linux checks (formatting, clippy, tests,
# rustdoc), so any machine with Docker can run them through Takt. It holds
# only the tools: the checkout is mounted at run time, never copied in.
# Debian 12 is what Linux releases build on (release.yml), and the packages
# are the ones CI installs (ci.yml). Keep the Rust version in step with
# rust-toolchain.toml.
FROM rust:1.100.0-slim-bookworm

# cmake builds libopus; clang and libclang run bindgen for ALSA and PipeWire;
# openh264 compiles its C++ with the host compiler; perl is for OpenSSL's
# vendored build; git for cargo's git dependencies (the egui and winit forks);
# DejaVu Sans covers Hebrew and Arabic for the right-to-left layout tests.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        ca-certificates git build-essential pkg-config cmake perl \
        clang libclang-dev \
        libxkbcommon-dev libwayland-dev libgl1-mesa-dev \
        libasound2-dev libpipewire-0.3-dev \
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/*

RUN rustup component add rustfmt clippy

# Fetch git dependencies with git itself: cargo's built-in fetcher failed
# intermittently to clone the pinned egui and winit fork revisions.
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
