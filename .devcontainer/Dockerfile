# Hootkey development tools. Builds and tests Linux code natively, and builds
# Windows binaries by cross-compiling to x86_64-pc-windows-msvc with cargo-xwin.
# The Windows binaries are run on the Windows host, not in this container.
FROM mcr.microsoft.com/devcontainers/rust:2.1.5-1-trixie

ARG RUST_TOOLCHAIN=1.99.1
ARG CARGO_XWIN_VERSION=0.23.1
ARG CARGO_DENY_VERSION=0.20.2

# cargo-xwin compiles C with clang-cl and links with lld-link; llvm provides
# llvm-rc and llvm-lib for Windows resources and import libraries.
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends clang lld llvm \
    && rm -rf /var/lib/apt/lists/*

USER vscode

RUN rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal \
        --component rustfmt,clippy,rust-src,llvm-tools \
        --target x86_64-pc-windows-msvc \
    && rustup default "${RUST_TOOLCHAIN}" \
    && cargo install --locked cargo-xwin --version "${CARGO_XWIN_VERSION}" \
    && cargo install --locked cargo-deny --version "${CARGO_DENY_VERSION}"
