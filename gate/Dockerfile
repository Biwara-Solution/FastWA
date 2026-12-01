FROM rust:1.99.1-slim-bookworm
RUN apt-get update \
    && apt-get install --no-install-recommends -y build-essential pkg-config ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add rustfmt clippy \
    && cargo install cargo-deny --version 0.20.2 --locked
WORKDIR /w
