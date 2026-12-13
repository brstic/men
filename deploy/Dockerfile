# MEN Hub — one memory for all your machines.
#   docker build -f deploy/Dockerfile -t men-hub .
#   docker run -d -p 7777:7777 -v men-data:/data men-hub
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY tests ./tests
RUN cargo build --release --locked && strip target/release/men

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates git tini && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /data --shell /usr/sbin/nologin men && mkdir -p /data && chown men /data
COPY --from=build /src/target/release/men /usr/local/bin/men
USER men
ENV MEN_HOME=/data
VOLUME /data
EXPOSE 7777
HEALTHCHECK --interval=30s --timeout=5s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/7777 || exit 1"]
ENTRYPOINT ["/usr/bin/tini", "--", "men"]
CMD ["server", "--bind", "0.0.0.0:7777"]
