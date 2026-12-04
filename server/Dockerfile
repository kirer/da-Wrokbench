ARG DOCKER_REGISTRY_PREFIX=""
FROM ${DOCKER_REGISTRY_PREFIX}rust:1-slim-bookworm AS build

ARG APT_MIRROR=mirrors.aliyun.com
RUN sed -i "s|http://deb.debian.org/debian|http://${APT_MIRROR}/debian|g; s|http://security.debian.org/debian-security|http://${APT_MIRROR}/debian-security|g" /etc/apt/sources.list.d/debian.sources
ARG CARGO_REGISTRY_MIRROR=rsproxy.cn
RUN printf '[source.crates-io]\nreplace-with = "rsproxy-sparse"\n\n[source.rsproxy-sparse]\nregistry = "sparse+https://%s/index/"\n' "${CARGO_REGISTRY_MIRROR}" > /usr/local/cargo/config.toml

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
# 预编译依赖层：Cargo.toml / Cargo.lock 不变时命中 Docker 缓存。
RUN mkdir -p src \
    && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

# 测试目标：共享上面的编译缓存，Rust 单测完全在容器内运行。
FROM build AS test
WORKDIR /app
CMD ["cargo", "test", "--locked"]

FROM ${DOCKER_REGISTRY_PREFIX}debian:bookworm-slim AS runtime

ARG APT_MIRROR=mirrors.aliyun.com
RUN sed -i "s|http://deb.debian.org/debian|http://${APT_MIRROR}/debian|g; s|http://security.debian.org/debian-security|http://${APT_MIRROR}/debian-security|g" /etc/apt/sources.list.d/debian.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --user-group --home-dir /data workbench \
    && mkdir -p /data \
    && chown workbench:workbench /data

COPY --from=build /app/target/release/dsh-workbench-server /usr/local/bin/dsh-workbench-server

USER workbench
WORKDIR /data
ENV DATABASE_PATH=/data/workbench.db
ENV PORT=3210
EXPOSE 3210
VOLUME ["/data"]
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
  CMD curl -fsS "http://127.0.0.1:${PORT}/health" || exit 1

ENTRYPOINT ["dsh-workbench-server"]
