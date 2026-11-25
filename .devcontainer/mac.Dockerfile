# macOS additions to the devcontainer, used only by scripts/mac-dev.sh.
#
# Not a standalone Dockerfile: mac-dev.sh appends it to Dockerfile, so the
# Mac image is the shared image plus these layers, and the Windows host's
# container stays as it is.
#
# - LLVM 23 from apt.llvm.org, next to Debian's LLVM 19. The macOS 27 SDK's
#   library stubs list an arm64e.x1 architecture that ld64.lld only reads
#   from LLVM 23.1.3 on. LLVM 19 stays the default clang and lld, which
#   cargo-xwin uses for Windows; LLVM 23 is only reached by its versioned
#   names (clang-23, ld64.lld-23).
# - Rust's aarch64-apple-darwin target.
# - rcodesign, to sign macOS binaries with a stable identity, and later to
#   notarise them.

USER root

ARG LLVM_MAJOR=23
# apt.llvm.org keeps only its newest build of each major version, so an exact
# pin would break; the build checks the version instead.
ARG LLVM_MIN_VERSION=23.1.3
# The key apt.llvm.org signs its packages with (Debian LLVM packages).
ARG LLVM_KEY_FINGERPRINT=6084F3CF814B57C1CF12EFD515CF4D18AF4F7421
ARG APPLE_CODESIGN_VERSION=0.29.0

RUN set -eux; \
    curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key -o /tmp/llvm.asc; \
    fingerprint="$(gpg --show-keys --with-colons /tmp/llvm.asc | awk -F: '/^fpr/ { print $10; exit }')"; \
    test "$fingerprint" = "$LLVM_KEY_FINGERPRINT"; \
    gpg --dearmor -o /usr/share/keyrings/llvm.gpg /tmp/llvm.asc; \
    rm /tmp/llvm.asc; \
    . /etc/os-release; \
    echo "deb [signed-by=/usr/share/keyrings/llvm.gpg] https://apt.llvm.org/$VERSION_CODENAME/ llvm-toolchain-$VERSION_CODENAME-$LLVM_MAJOR main" \
        > /etc/apt/sources.list.d/llvm.list; \
    apt-get update; \
    apt-get install -y --no-install-recommends "clang-$LLVM_MAJOR" "lld-$LLVM_MAJOR"; \
    rm -rf /var/lib/apt/lists/*; \
    version="$("ld64.lld-$LLVM_MAJOR" --version | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' | head -n 1)"; \
    test "$(printf '%s\n' "$LLVM_MIN_VERSION" "$version" | sort -V | head -n 1)" = "$LLVM_MIN_VERSION"

USER vscode

RUN rustup target add --toolchain "${RUST_TOOLCHAIN}" aarch64-apple-darwin \
    && cargo install --locked apple-codesign --version "${APPLE_CODESIGN_VERSION}"
