# The image of `mise run linux` (scripts/linux.sh): the workspace tests on
# Linux, the system of CI, from a Mac. scripts/linux.sh builds it when its
# tag (a hash of this file) is missing; edit this file and the next run
# builds a new one.
#
# The toolchain is the one mise.toml pins (Rust 1.98). The base image is
# the builder image of the generated Dockerfile
# (`RUST_IMAGE` in crates/brocanth-cli/src/modules/docker.rs), by tag and
# index digest: bump both places together, by the rule written there.
FROM rust:1.98.1-slim-bookworm@sha256:ff521445a372125ed4f76e1453a1f8098f2d05332d1601d30db1c1f62757e730

# The tools the tests start, as an ubuntu-latest runner has them: git (the
# CLI's build script and `upgrade`), openssl (a storage test), node (the
# gtag and prefetch scripts), procps (`kill`), and C tools for aws-lc-sys
# and ring. apt checks each package against the Debian keys.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git openssl nodejs procps cmake pkg-config \
 && rm -rf /var/lib/apt/lists/*

# rustfmt: module tests pipe generated code through it. rustup checks each
# component against the hash in the release manifest.
RUN rustup component add rustfmt clippy

# cargo-nextest, the version mise.toml pins. The hashes are the release's
# own `.sha256` files (the same as mise.lock). Bump the version and both
# hashes together.
ARG NEXTEST_VERSION=0.9.152
ARG NEXTEST_SHA256_ARM64=ca1f81a5b86533eb45ab97e0064aa88e925e53aab9a698ca6331a7cad1f85f07
ARG NEXTEST_SHA256_AMD64=d039b43c3e0958441b6ad0a39c8884d018b3d2e8fb9928f209074b1100b5e17a
RUN set -eu; \
    case "$(dpkg --print-architecture)" in \
      arm64) triple=aarch64-unknown-linux-gnu; sum=$NEXTEST_SHA256_ARM64 ;; \
      amd64) triple=x86_64-unknown-linux-gnu; sum=$NEXTEST_SHA256_AMD64 ;; \
      *) echo "no cargo-nextest pin for $(dpkg --print-architecture)" >&2; exit 1 ;; \
    esac; \
    file=/tmp/cargo-nextest.tar.gz; \
    curl -fsSL -o "$file" \
      "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$NEXTEST_VERSION/cargo-nextest-$NEXTEST_VERSION-$triple.tar.gz"; \
    echo "$sum  $file" | sha256sum -c -; \
    tar -xzf "$file" -C /usr/local/bin cargo-nextest; \
    rm "$file"

# The tests run as a user, as on a runner: as root, a test that expects
# "permission denied" passes for the wrong reason. A new named volume
# takes the owner of the directory it covers, so this directory gives the
# user the cargo home volume. (scripts/linux.sh gives it the target
# volume, which covers a path the image does not have.)
RUN useradd --create-home --uid 1000 builder \
 && mkdir -p /home/builder/.cargo \
 && chown builder:builder /home/builder/.cargo \
 && git config --system safe.directory '*'
USER builder
ENV CARGO_HOME=/home/builder/.cargo \
    PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin
