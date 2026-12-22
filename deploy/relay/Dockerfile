# Build from the workspace root:
#   docker build -f deploy/relay/Dockerfile -t alfred-relay .
#   docker run -d -p 8443:8443 -v alfred-relay:/data \
#     -e ALFRED_RELAY_PUBLIC_URL=https://relay.example.com alfred-relay
# Base images are pinned by digest (tag@sha256:…, the multi-arch index); Dependabot updates them.
# Same compiler as rust-toolchain.toml (bump both together).
FROM rust:1.99-slim-bookworm@sha256:f2c004e3d2d8b547e8cf7ffbc29205385f4e71d23e53e4e383065db5e9f822cd AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p alfred-relay --features tls \
 && cp target/release/alfred-relay /alfred-relay \
 && mkdir /data-empty

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build /alfred-relay /usr/local/bin/alfred-relay
COPY --from=build --chown=65532:65532 /data-empty /data
ENV ALFRED_RELAY_LISTEN=0.0.0.0:8443 \
    ALFRED_RELAY_DATA_DIR=/data \
    RUST_LOG=alfred_relay=info
VOLUME ["/data"]
EXPOSE 8443
USER nonroot
ENTRYPOINT ["/usr/local/bin/alfred-relay"]
