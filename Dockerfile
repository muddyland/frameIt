# FrameIT: the Rust server with the Vue UI embedded, plus the Pi agent for
# every supported architecture, all cross-compiled on the build host with
# cargo-zigbuild. No emulation: every build stage runs on $BUILDPLATFORM.
#
# No `# syntax=` line: BuildKit's built-in frontend (Docker 23+) already has
# RUN --mount, and pulling docker/dockerfile adds one more image to trust.
#
#   docker buildx build --platform linux/amd64,linux/arm64 \
#     --build-arg GIT_SHA=$(git rev-parse --short HEAD) \
#     --build-arg AGENT_GIT_SHA=$(git log -1 --format=%h -- crates/frameit-agent crates/frameit-proto) .
#
# Every package source is a build arg (CARGO_SPARSE_MIRROR, NPM_CONFIG_REGISTRY,
# PIP_INDEX_URL). Unset, the public registries apply, so the public mirror of
# this repository builds as it is.
#
# What takes long has a layer of its own, before anything that changes with
# every commit: packages, tools, compiled dependencies. A builder that keeps its
# layers, or gets them from a registry as in ci/cached_build.sh, reuses those.

# Keep RUST_IMAGE in step with rust-toolchain.toml and ci/rust.yml.
ARG RUST_IMAGE=rust:1.100.1-slim-trixie
ARG NODE_IMAGE=node:24-alpine
# Python is in the runtime image only for yt-dlp; no FrameIT code is Python.
# CI's USE_DHI swaps both for the Docker Hardened Images pair
# dhi/python:3.14-debian13-dev / dhi/python:3.14-debian13. Same libc on both
# sides: ffmpeg's glibc libraries are copied from one to the other.
ARG PYTHON_BUILDER_IMAGE=python:3.14-slim
ARG PYTHON_RUNTIME_IMAGE=python:3.14-slim

# ── web: the admin and kiosk builds ─────────────────────────────────────────
FROM --platform=$BUILDPLATFORM ${NODE_IMAGE} AS web
ARG NPM_CONFIG_REGISTRY
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
# An empty NPM_CONFIG_REGISTRY would be read as "no registry"; unset it so npm
# falls back to its default.
RUN if [ -z "${NPM_CONFIG_REGISTRY:-}" ]; then unset NPM_CONFIG_REGISTRY; fi; \
    npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ── zigbuild: the cross linker ──────────────────────────────────────────────
# Zig is the cross linker and C compiler for every target (ring and friends
# compile C), so no per-target GCC toolchains are needed. Hash-pinned.
#
# In a stage of its own, because only pip needs Python. The rust stage copies the
# files, and a copy is reused for as long as they are the same: a new Python image
# doesn't cost the compiled dependencies. Hence --no-compile: a .pyc holds the time
# of the install.
FROM --platform=$BUILDPLATFORM ${PYTHON_BUILDER_IMAGE} AS zigbuild
ARG PIP_INDEX_URL
COPY ci/zigbuild-requirements.txt /tmp/zigbuild-requirements.txt
RUN pip install --no-cache-dir --no-compile --require-hashes --target /opt/zigbuild \
      -r /tmp/zigbuild-requirements.txt

# ── rust: server for amd64 and arm64, agent for amd64, arm64 and armv7 ──────
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS rust
# Optional sparse crates.io mirror ("sparse+https://.../"). Empty means crates.io.
ARG CARGO_SPARSE_MIRROR=""
COPY --from=zigbuild /opt/zigbuild /opt/zigbuild
ENV PATH=/opt/zigbuild/bin:/opt/zigbuild/ziglang:$PATH
RUN cargo-zigbuild --version && zig version
RUN rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl armv7-unknown-linux-musleabihf
# cargo has no environment variable for source replacement, so the mirror
# (when there is one) is written to its config file, as ci/rust.yml does.
RUN if [ -n "$CARGO_SPARSE_MIRROR" ]; then \
      printf '[source.crates-io]\nreplace-with = "mirror"\n[source.mirror]\nregistry = "%s"\n' \
        "$CARGO_SPARSE_MIRROR" > "$CARGO_HOME/config.toml"; \
    fi

WORKDIR /src
# The dependencies, compiled before any of our code is there: only what says which
# crates are needed, with empty sources. A new crate in the workspace needs a line
# here; without it, --locked stops the build.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/frameit-agent/Cargo.toml ./crates/frameit-agent/
COPY crates/frameit-proto/Cargo.toml ./crates/frameit-proto/
COPY crates/frameit-server/Cargo.toml ./crates/frameit-server/
# For both builds, this one and the real one. They need the same targets, packages
# and profile, or the real one compiles the dependencies again. armv7 is
# agent-only in both, for the reason in the real build below.
ENV CROSS_TARGETS="x86_64-unknown-linux-musl:amd64 aarch64-unknown-linux-musl:arm64 armv7-unknown-linux-musleabihf:arm"
# No cache mounts: what is in one doesn't get into the layer, so a new builder
# would have to compile it all again.
#
# The empty crates go again, with what cargo built from them: it compares file
# times, and a checkout can be older than this layer.
RUN set -eu; \
    for c in agent proto server; do mkdir "crates/frameit-$c/src"; touch "crates/frameit-$c/src/lib.rs"; done; \
    for c in agent server; do echo 'fn main() {}' > "crates/frameit-$c/src/main.rs"; done; \
    for t in $CROSS_TARGETS; do \
      triple=${t%%:*}; arch=${t##*:}; \
      if [ "$arch" = "arm" ]; then \
        cargo zigbuild --release --locked --target "$triple" -p frameit-agent; \
      else \
        cargo zigbuild --release --locked --target "$triple" -p frameit-agent -p frameit-server; \
      fi; \
      cargo clean --release --locked --target "${t%%:*}" -p frameit-agent -p frameit-proto -p frameit-server; \
    done; \
    rm -r crates
COPY crates ./crates
# Before the server build: rust-embed bakes web/dist into the binary.
COPY --from=web /src/web/dist ./web/dist

# Short shas, injected at compile time. GIT_SHA versions the server;
# AGENT_GIT_SHA is the last commit touching the agent or the protocol crate,
# so a server-only change doesn't flag every agent as outdated.
ARG GIT_SHA=""
ARG AGENT_GIT_SHA=""
# No TARGETARCH in this stage: it builds every architecture anyway, so a
# two-platform image runs it once and both get the same agent files.
# The target directory goes, because this layer is a new one with every commit and
# only /out is read from it.
ENV FRAMEIT_GIT_SHA=${GIT_SHA} \
    FRAMEIT_AGENT_GIT_SHA=${AGENT_GIT_SHA}
RUN set -eu; \
    mkdir -p /out/agent /out/server /out/empty; \
    for t in $CROSS_TARGETS; do \
      triple=${t%%:*}; arch=${t##*:}; \
      if [ "$arch" = "arm" ]; then \
        # armv7 runs the agent only: the image itself is amd64 and arm64, \
        # and the deno and media stages refuse any other architecture. \
        cargo zigbuild --release --locked --target "$triple" -p frameit-agent; \
      else \
        cargo zigbuild --release --locked --target "$triple" -p frameit-agent -p frameit-server; \
        cp "target/$triple/release/frameit-server" "/out/server/frameit-server-linux-$arch"; \
      fi; \
      cp "target/$triple/release/frameit-agent" "/out/agent/frameit-agent-linux-$arch"; \
    done; \
    agent_version=$(cargo pkgid -p frameit-agent | sed 's/.*[#@]//'); \
    echo "${agent_version}+${AGENT_GIT_SHA:-unknown}" > /out/agent/VERSION; \
    cd /out/agent && sha256sum frameit-agent-linux-* > SHA256SUMS; \
    cat VERSION SHA256SUMS; ls -l /out/agent /out/server; \
    rm -r /src/target

# ── deno: the JavaScript runtime yt-dlp needs for YouTube ───────────────────
# From npm, so it comes through the same registry as the web dependencies. The
# checksums are of the npm tarballs (their `dist.integrity`, in hex): npm pack
# only compares the download with what the registry itself says it should be.
# A new DENO_VERSION needs both.
FROM --platform=$BUILDPLATFORM ${NODE_IMAGE} AS deno
ARG NPM_CONFIG_REGISTRY
ARG DENO_VERSION=2.9.9
ARG DENO_SHA512_AMD64=e271eefa8d3b9ffa687f55bac7581d657919dabfb93f55ce68d5b10d2e61cd4a69476081039a4b6f2f2a9bb77c7bff97b09af0349c0946120d89ae8e15e2875e
ARG DENO_SHA512_ARM64=0e29a400df50da0a2ef49ee793f2eb0432239b2a3300c696665e39c1c4af861b4a0b03b972e6309bf6b9ca03cbce3dd6da30161b4eca5b4725355ff4f42f9454
ARG TARGETARCH
WORKDIR /deno
RUN set -eu; \
    if [ -z "${NPM_CONFIG_REGISTRY:-}" ]; then unset NPM_CONFIG_REGISTRY; fi; \
    case "$TARGETARCH" in \
      amd64) pkg=linux-x64-glibc; sum=$DENO_SHA512_AMD64;; \
      arm64) pkg=linux-arm64-glibc; sum=$DENO_SHA512_ARM64;; \
      *) echo "no deno build for $TARGETARCH"; exit 1;; \
    esac; \
    npm pack --silent "@deno/$pkg@${DENO_VERSION}"; \
    echo "$sum  deno-$pkg-${DENO_VERSION}.tgz" | sha512sum -c -; \
    tar -xzf "deno-$pkg-${DENO_VERSION}.tgz" package/deno; \
    chmod 0755 package/deno

# ── pydeps: yt-dlp ──────────────────────────────────────────────────────────
# Pure Python, so one install serves every architecture. A compiled module would
# be the build host's: that stops the build.
FROM --platform=$BUILDPLATFORM ${PYTHON_BUILDER_IMAGE} AS pydeps
ARG PIP_INDEX_URL
ENV PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1 \
    PIP_ROOT_USER_ACTION=ignore
COPY ci/ytdlp-requirements.txt /tmp/ytdlp-requirements.txt
# A plain directory on PYTHONPATH works on either base, unlike site-packages.
RUN set -eu; \
    pip install --target /opt/pydeps -r /tmp/ytdlp-requirements.txt; \
    if find /opt/pydeps -name '*.so' | grep .; then \
      echo "compiled modules in /opt/pydeps"; exit 1; \
    fi

# ── media: ffmpeg, deno and the yt-dlp command for trailer downloads ────────
# Only read from: the media stage looks up what the runtime image ships. This
# one is the target platform's; nothing in it is run.
FROM ${PYTHON_RUNTIME_IMAGE} AS runtime-base

FROM --platform=$BUILDPLATFORM ${PYTHON_BUILDER_IMAGE} AS media
ARG BUILDARCH
ARG TARGETARCH
# ffmpeg merges YouTube's separate video and audio streams, which is the only
# way to 720p. Installed here, then copied with
# every shared library the runtime image lacks, each at its original path.
#
# init-system-helpers goes in first: x11-common (pulled in through SDL2) calls
# update-rc.d from its postinst, and the DHI -dev image doesn't ship it.
#
# For another architecture the packages can't be installed, because their
# maintainer scripts would need emulation. They are downloaded and unpacked into
# /debs/root instead. apt resolves them against an empty package database, as
# for a new system of that architecture: `apt-cache depends --recurse` would
# also list every alternative, and packages that conflict (libsdl2 and
# libsdl2-compat, jackd1 and jackd2) then overwrite each other's libraries.
#
# Another PACKAGES_OF installs them anew, with the security updates since: CI
# passes the week.
ARG PACKAGES_OF=""
RUN set -eu; \
    echo "packages of ${PACKAGES_OF:-today}"; \
    if [ "$TARGETARCH" = "$BUILDARCH" ]; then \
      apt-get update; \
      apt-get install -y --no-install-recommends init-system-helpers; \
      apt-get install -y --no-install-recommends ffmpeg; \
    else \
      dpkg --add-architecture "$TARGETARCH"; \
      apt-get update; \
      apt-get install -y --no-install-recommends binutils; \
      mkdir -p /debs/archives/partial /debs/root; \
      chown _apt /debs/archives/partial; \
      : > /debs/status; \
      apt-get install -y --no-install-recommends --download-only \
        -o APT::Architecture="$TARGETARCH" -o Dir::State::status=/debs/status \
        -o Dir::Cache::archives=/debs/archives ffmpeg; \
      for deb in /debs/archives/*.deb; do dpkg-deb -x "$deb" /debs/root; done; \
      rm -rf /debs/archives; \
    fi; \
    rm -rf /var/lib/apt/lists/*
COPY ci/cross_libs.py /tmp/cross_libs.py
RUN --mount=type=bind,from=runtime-base,source=/,target=/runtime \
    set -eu; \
    mkdir -p /skel/usr/bin /skel/usr/local/bin; \
    if [ "$TARGETARCH" = "$BUILDARCH" ]; then \
      if ldd /usr/bin/ffmpeg /usr/bin/ffprobe | grep 'not found'; then exit 1; fi; \
      cp /usr/bin/ffmpeg /usr/bin/ffprobe /skel/usr/bin/; \
      ldd /usr/bin/ffmpeg /usr/bin/ffprobe \
      | awk '$2 == "=>" && $3 ~ /^\// {print $3}' | sort -u \
      | while read -r lib; do \
          dir=$(realpath "$(dirname "$lib")"); name=$(basename "$lib"); \
          if [ -e "/runtime$dir/$name" ]; then continue; fi; \
          mkdir -p "/skel$dir"; \
          cp -L "$lib" "/skel$dir/$name"; \
        done; \
    else \
      case "$TARGETARCH" in \
        amd64) triplet=x86_64-linux-gnu;; \
        arm64) triplet=aarch64-linux-gnu;; \
        *) echo "the media stage doesn't support $TARGETARCH"; exit 1;; \
      esac; \
      python3 /tmp/cross_libs.py /debs/root /runtime /skel "$triplet" \
        /usr/bin/ffmpeg /usr/bin/ffprobe; \
    fi; \
    # The yt-dlp command. Its first line names the runtime image's own Python:
    # slim and DHI keep it in different places, and DHI has no `env` to find it.
    python=""; \
    for p in /usr/local/bin/python3 /usr/bin/python3; do \
      if [ -z "$python" ] && [ -e "/runtime$p" ]; then python=$p; fi; \
    done; \
    test -n "$python" || { echo "no python3 in the runtime image"; exit 1; }; \
    printf '#!%s\nimport sys\n\nfrom yt_dlp import main\n\nsys.exit(main())\n' "$python" \
      > /skel/usr/local/bin/yt-dlp; \
    chmod 0755 /skel/usr/local/bin/yt-dlp
COPY --from=deno /deno/package/deno /skel/usr/local/bin/deno

# ── runtime ─────────────────────────────────────────────────────────────────
# No RUN steps: the hardened runtime has no shell, and another architecture's
# can't run on the build host. Everything here is a COPY or metadata, so the
# stage builds the same way on either base and for either platform.
FROM ${PYTHON_RUNTIME_IMAGE}
ARG TARGETARCH

WORKDIR /frameit
# uid 10001 has no home and the root filesystem may be read-only; deno puts its
# cache under $HOME. A hardened deployment mounts /tmp as a tmpfs.
#
# PYTHONPATH is for yt-dlp; the server hands it on. The three paths are the
# server's defaults, spelled out so the image shows what it runs.
ENV HOME=/tmp \
    PYTHONPATH=/opt/pydeps \
    YTDLP_BIN=/usr/local/bin/yt-dlp \
    DENO_BIN=/usr/local/bin/deno \
    FFMPEG_BIN=/usr/bin/ffmpeg

# Root-owned like everything below: the process can't rewrite what it runs.
# The rarely changing layers first.
COPY --from=media /skel/ /
COPY --from=pydeps /opt/pydeps /opt/pydeps

# Root-owned, so the process can't rewrite its own code or the agent binaries
# it hands to the frames.
COPY --from=rust /out/server/frameit-server-linux-${TARGETARCH} /app/frameit-server
COPY --from=rust /out/agent/ /app/agent-bin/

# Same uid and volumes as v1's image, so an upgrade keeps its data.
COPY --from=rust --chown=10001:10001 /out/empty /frameit/config
COPY --from=rust --chown=10001:10001 /out/empty /frameit/images
COPY --from=rust --chown=10001:10001 /out/empty /frameit/videos
VOLUME ["/frameit/config", "/frameit/images", "/frameit/videos"]

USER 10001:10001
EXPOSE 5000

# Exec form, and the binary checks itself: there's no shell or curl.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/app/frameit-server", "healthcheck"]

# Setting ENTRYPOINT clears the base image's CMD (python3), which would
# otherwise be passed through as an argument.
ENTRYPOINT ["/app/frameit-server"]
CMD ["serve"]
