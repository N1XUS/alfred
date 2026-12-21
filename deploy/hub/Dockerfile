# Multi-arch image: docker buildx build --platform linux/arm/v7,linux/arm64,linux/amd64 -f deploy/hub/Dockerfile .
# Base images are pinned by digest (tag@sha256:…, the multi-arch index); Dependabot updates them.
FROM node:24-alpine@sha256:deb5d6677935319519001805859a80efb24b45a7e9e291f574809f3b938eba6f AS ui
WORKDIR /src/ui
COPY ui/package*.json ./
RUN npm ci --ignore-scripts
COPY ui/ ./
RUN npm run build

# Speech helper for voice commands: needs glibc, the hub itself is a static musl binary.
# Same compiler as rust-toolchain.toml (bump all three together).
FROM rust:1.97-slim-bookworm@sha256:2775a09d208ff0d7c1f50490c45b62db929e87ba1dcbc3f2132ac71a704bcdd3 AS voice
WORKDIR /src
COPY . .
RUN cargo build -p alfred-voice --release \
  && mkdir /helper \
  && cp target/release/alfred-voice /helper/alfred-voice \
  && cp target/release/libalfred_atomic.so /helper/libatomic.so.1

FROM rust:1.97-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
COPY --from=ui /src/ui/dist ui/dist
COPY --from=voice /helper /helper
RUN ALFRED_VOICE_HELPER_DIR=/helper cargo build -p alfred --release

# Debian, not Alpine: the speech engine is a glibc library.
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
# python3: runtime for Python plugins (command = ["python3", "main.py"]; the bundled examples and the
# embedded Python SDK). Drop it if you only run Rust / Node plugins.
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates tzdata python3 libstdc++6 \
  && rm -rf /var/lib/apt/lists/* \
  && useradd --uid 1000 --create-home --home-dir /data --shell /bin/sh alfred
COPY --from=build /src/target/release/alfred /usr/local/bin/alfred
USER alfred
ENV ALFRED_CONFIG=/data
# Real house: start empty (no demo devices / demo floor plan). Set ALFRED_DEMO=1 to try the demo.
ENV ALFRED_DEMO=0
VOLUME /data
EXPOSE 8123 8443
ENTRYPOINT ["/usr/local/bin/alfred"]
CMD ["run"]
