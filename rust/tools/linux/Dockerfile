# Linux golden container (master plan 5.7 and 7.3 item 7, tests.md 3.6).
#
# One image holds both halves of a Linux golden run: Playwright's pinned Chromium (and the Node
# that drives rust/tools/reference-shots) captures the React references, and the pinned Rust
# toolchain renders the same stories with Rune in the same image, so fonts, font rasterisation
# and Chromium layout are shared. Mesa's lavapipe supplies the software Vulkan device the offscreen
# renderer needs when no GPU is present.
#
# Build from the repository root:
#   docker build --tag aiden-rust-linux --file rust/tools/linux/Dockerfile rust/tools/linux
# Run it through rust/tools/linux/run.sh (the recipe's entrypoint):
#   docker run --rm --volume "$PWD:/work" --volume aiden-rust-target:/target aiden-rust-linux goldens
# The Playwright version must match package.json's @playwright/test (the capture tool never
# downloads browsers; this image is where its Chromium comes from).
FROM mcr.microsoft.com/playwright:v1.62.1-noble

ENV DEBIAN_FRONTEND=noninteractive

# Rust build prerequisites for the workspace (the same set rust/README.md documents) and lavapipe.
# The pinned test font is not an image package: run.sh installs the Liberation faces checked in
# at rust/parity/fonts/liberation as the container's only Liberation fonts (fontconfig is how
# Chromium finds them), and Rune registers the same files.
RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        git \
        pkg-config \
        libxkbcommon-dev \
        libwayland-dev \
        libdbus-1-dev \
        libfontconfig1-dev \
        fontconfig \
        mesa-vulkan-drivers \
        vulkan-tools \
    && rm -rf /var/lib/apt/lists/*

# The workspace pins Rust 1.99.1 in rust/rust-toolchain.toml; install the same toolchain and let
# rustup's override file select it inside /work/rust.
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo
ENV PATH=/usr/local/cargo/bin:$PATH
RUN curl --proto '=https' --tlsv1.2 --silent --show-error https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain 1.99.1 --component clippy --component rustfmt \
    && rustup toolchain list

# A warm cargo registry/git cache is worth keeping in the image layer: the Rune git dependency is
# large and pinned, so it does not change between runs of this file.
RUN mkdir -p /work

WORKDIR /work/rust
ENTRYPOINT ["bash", "/work/rust/tools/linux/run.sh"]
CMD ["all"]
