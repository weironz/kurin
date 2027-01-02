# syntax=docker/dockerfile:1
#
# kurin — CLI + embedded pure-Rust Dioxus WASM UI in one image.
#
#   docker build -t willdockerhub/kurin:0.6.1 .
#   docker run --rm willdockerhub/kurin:0.6.1 --help
#   docker run --rm -p 127.0.0.1:7080:7080 -v kurin-data:/data \
#     willdockerhub/kurin:0.6.1 serve --listen 0.0.0.0:7080 --allow-insecure-http
#
# The Dioxus WASM SPA is built in the pure-Rust `build` stage and embedded into
# the binary by rust-embed (`--features ui`), so the runtime image is a single
# executable.

FROM rust:1-bookworm AS build
WORKDIR /src
RUN apt-get update \
 && apt-get install -y --no-install-recommends binaryen ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && rustup target add wasm32-unknown-unknown
COPY Cargo.lock ./
RUN WBG_VER="$(awk '/^name = "wasm-bindgen"$/{getline; gsub(/version = "|"/, ""); print; exit}' Cargo.lock)" \
 && test -n "$WBG_VER" \
 && cargo install --locked wasm-bindgen-cli --version "$WBG_VER"
COPY Cargo.toml ./
COPY crates ./crates
COPY kurin ./kurin
COPY addons ./addons
COPY scripts/build-ui.sh ./scripts/build-ui.sh
RUN ./scripts/build-ui.sh \
 && cargo build --release -p kurin --features ui

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/kurin /usr/local/bin/kurin

# `serve` keeps its token (and later its database) under XDG_DATA_HOME.
ENV HOME=/root \
    XDG_DATA_HOME=/data
VOLUME ["/data"]
EXPOSE 7080
ENTRYPOINT ["kurin"]
CMD ["--help"]
