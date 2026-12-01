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

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e AS ffmpeg
ARG TARGETARCH
ARG FFMPEG_TAG=autobuild-2026-10-31-12-59
ARG FFMPEG_BUILD=n8.1.3-27-g8dca1586f4
RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates curl xz-utils \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /ffmpeg
RUN case "$TARGETARCH" in \
      amd64) asset=linux64; sum=a64f3171e6ad1f7d358d28890a907ee478c331d1177ec696a93418f79ac3f1f3 ;; \
      arm64) asset=linuxarm64; sum=2ea30086a637e3f0ad0f49a1b38db34121422b85e93cc82df2e01d9ee5200809 ;; \
      *) echo "no ffmpeg build for $TARGETARCH" >&2; exit 1 ;; \
    esac \
    && curl -fsSL -o ffmpeg.tar.xz "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/${FFMPEG_TAG}/ffmpeg-${FFMPEG_BUILD}-${asset}-lgpl-8.1.tar.xz" \
    && echo "${sum}  ffmpeg.tar.xz" | sha256sum -c - \
    && tar -xJf ffmpeg.tar.xz --strip-components=2 --wildcards '*/bin/ffmpeg' \
    && rm ffmpeg.tar.xz

FROM debian:bookworm-slim@sha256:e67eeead736ff7bbe258ef088bff683635c561b1fcfefad0806c1df4ab49ce0e
RUN apt-get update \
    && apt-get upgrade -y --no-install-recommends \
    && apt-get install --no-install-recommends -y ca-certificates tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin fastwa \
    && mkdir /data /scratch \
    && chown 10001:10001 /data /scratch
COPY --from=ffmpeg /ffmpeg/ffmpeg /usr/local/bin/ffmpeg
COPY --from=builder /src/target/release/fastwa /src/target/release/fastwa-mcp /usr/local/bin/
COPY LICENSE THIRD_PARTY.md /usr/share/doc/fastwa/
USER 10001:10001
ENV FASTWA_DATA_DIR=/data
ENV MALLOC_ARENA_MAX=2
VOLUME /data
EXPOSE 3000 9090
HEALTHCHECK --start-period=15m --interval=30s CMD ["fastwa","healthcheck"]
ENTRYPOINT ["/usr/bin/tini", "--", "fastwa"]
