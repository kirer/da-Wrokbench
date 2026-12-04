#!/bin/sh
set -eu

PROFILE_DIR="$DSH_HOME/profiles/web"
MARKER="$DSH_HOME/.dsh-workbench-plugin.sha256"

mkdir -p "$PROFILE_DIR"
# 已有数据卷继续保留会话；只有镜像里的插件内容变化时才重装。
content_hash=$(find /opt/dsh-workbench -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -d ' ' -f 1)
if [ ! -f "$MARKER" ] || [ "$(cat "$MARKER")" != "$content_hash" ]; then
  dsh plugin --profile web remove dsh-workbench >/dev/null 2>&1 || true
  dsh plugin --profile web add "file:/opt/dsh-workbench"
  printf '%s\n' "$content_hash" > "$MARKER"
fi

# Web GUI 拒绝通配绑定，使用容器网卡地址；宿主机通过 localhost:8090 访问，
# 该 authority 必须同时进入信任列表，浏览器才能通过认证并建立 WebSocket。
cd /data/workbench
HOST=$(hostname -i | awk '{print $1}')
exec dsh --profile web --no-open --host "$HOST" --port 8080 \
  --public-url "http://127.0.0.1:${DSH_WEB_PORT:-8090}" \
  --trusted-host "localhost:${DSH_WEB_PORT:-8090}" --trusted-host "127.0.0.1:${DSH_WEB_PORT:-8090}"
