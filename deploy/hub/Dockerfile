# Multi-arch image: docker buildx build --platform linux/arm/v7,linux/arm64,linux/amd64 -f deploy/hub/Dockerfile .
FROM node:24-alpine AS ui
WORKDIR /src/ui
COPY ui/package*.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

# Same compiler as rust-toolchain.toml (bump both together).
FROM rust:1.97-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
COPY --from=ui /src/ui/dist ui/dist
RUN cargo build -p alfred --release

FROM alpine:3
# python3: runtime for Python plugins (command = ["python3", "main.py"]; the bundled examples and the
# embedded Python SDK). Drop it if you only run Rust / Node plugins.
RUN apk add --no-cache ca-certificates tzdata python3 && adduser -D -h /data alfred
COPY --from=build /src/target/release/alfred /usr/local/bin/alfred
USER alfred
ENV ALFRED_CONFIG=/data
# Real house: start empty (no demo devices / demo floor plan). Set ALFRED_DEMO=1 to try the demo.
ENV ALFRED_DEMO=0
VOLUME /data
EXPOSE 8123 8443
ENTRYPOINT ["/usr/local/bin/alfred"]
CMD ["run"]
