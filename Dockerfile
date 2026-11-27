FROM lukemathwalker/cargo-chef:latest-rust-1.99.1-slim-bookworm@sha256:2cde8098deabf8414105f7420444a35e44a615ba04e07d3a1fec195ad88d3a1c AS chef
ENV RUSTUP_TOOLCHAIN=1.99.1
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /src/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json -p fastwa-server -p fastwa-mcp
COPY . .
RUN cargo build --release --locked -p fastwa-server -p fastwa-mcp \
    && strip target/release/fastwa target/release/fastwa-mcp

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install --no-install-recommends -y ca-certificates tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin fastwa \
    && mkdir /data \
    && chown 10001:10001 /data
COPY --from=builder /src/target/release/fastwa /src/target/release/fastwa-mcp /usr/local/bin/
USER 10001:10001
ENV FASTWA_DATA_DIR=/data
VOLUME /data
EXPOSE 3000
ENTRYPOINT ["/usr/bin/tini", "--", "fastwa"]
