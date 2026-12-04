ARG DOCKER_REGISTRY_PREFIX=""
FROM ${DOCKER_REGISTRY_PREFIX}node:24-bookworm-slim

ARG DSH_VERSION=0.2.2-rc.5
ARG APT_MIRROR=mirrors.aliyun.com

RUN sed -i "s|http://deb.debian.org/debian|http://${APT_MIRROR}/debian|g; s|http://security.debian.org/debian-security|http://${APT_MIRROR}/debian-security|g" /etc/apt/sources.list.d/debian.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl git python3 \
    && rm -rf /var/lib/apt/lists/* \
    && npm install --global --registry=https://registry.npmmirror.com "@deepseek-ai/dsh@${DSH_VERSION}" pnpm@11.28.5

WORKDIR /opt/dsh-workbench
COPY plugin/package.json ./
COPY plugin/index.js ./
COPY plugin/client.js ./
COPY plugin/client.canvas.js ./
COPY plugin/cordis.patch.yml ./
COPY plugin/lib ./lib
COPY plugin/vendor ./vendor
COPY docker/dsh-web/entrypoint.sh /usr/local/bin/dsh-workbench-entrypoint
RUN chmod +x /usr/local/bin/dsh-workbench-entrypoint \
    && mkdir -p /data/dsh-home /data/workbench /data/home \
    && chown -R node:node /data

USER node
ENV HOME=/data/home
ENV DSH_HOME=/data/dsh-home
ENV DSH_WORKBENCH_BASE=/data/workbench
ENV DSH_WORKBENCH_PER_USER_DIRS=1
ENV WORKBENCH_SERVER_URL=http://workbench-server:3210
ENV WORKBENCH_ALLOW_REMOTE_BFF=1
ENV WORKBENCH_REMOTE_PREVIEW=1
EXPOSE 8080
VOLUME ["/data"]

HEALTHCHECK --interval=15s --timeout=5s --start-period=90s --retries=8 \
  CMD node -e "fetch('http://127.0.0.1:8080/').then(r=>process.exit(r.status<500?0:1)).catch(()=>process.exit(1))"

ENTRYPOINT ["dsh-workbench-entrypoint"]
