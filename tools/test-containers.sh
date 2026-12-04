#!/usr/bin/env bash
# 容器测试冒烟：启动 Kiri/Docker 测试栈，验证后端、DSH 网页端、插件与多人目录隔离。
# 用法：bash tools/test-containers.sh
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$ROOT"

BACKEND_PORT=${WORKBENCH_PORT:-3310}
WEB_PORT=${DSH_WEB_PORT:-8090}
BACKEND="http://127.0.0.1:${BACKEND_PORT}"
WEB="http://127.0.0.1:${WEB_PORT}"
USERS=(zhangsan lisi wangwu zhaoliu sunba qianqi zhoujiu admin)
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

wait_http() {
  local url=$1 seconds=${2:-120}
  for ((i=0; i<seconds; i++)); do
    if curl -fsS --max-time 2 "$url" >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  echo "等待超时：$url" >&2
  return 1
}

echo '== 启动容器 =='
docker compose up -d --build
wait_http "$BACKEND/health" 120
curl -fsS "$BACKEND/health" > "$TMP/health.json"
node -e 'const h=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));if(h.ok!==true)process.exit(1)' "$TMP/health.json"
echo '  ✓ Rust 后端健康'

echo '== DSH 网页端认证与插件 =='
# DSH 根路径必须带进程 token；token 只在容器日志里，不写入仓库。
for ((i=0; i<180; i++)); do
  if docker compose logs --no-color dsh-web 2>/dev/null | grep -q 'dsh web:'; then break; fi
  sleep 1
done
URL=$(docker compose logs --no-color dsh-web 2>/dev/null | sed -n 's/.*\(http[^[:space:]]*\)/\1/p' | tail -1)
if [[ -z "$URL" ]]; then
  docker compose logs --tail 80 dsh-web >&2
  echo '未找到 DSH 启动 URL' >&2
  exit 1
fi
# 与日志公告端口保持一致；统一用 127.0.0.1 访问，并跟随 token 交换 cookie 的 303 跳转。
URL=${URL//localhost:${WEB_PORT}/127.0.0.1:${WEB_PORT}}
URL=${URL//127.0.0.1:8080/127.0.0.1:${WEB_PORT}}
curl -fsS --max-time 10 -c "$TMP/cookies" -L "$URL" -o "$TMP/web.html"
grep -q '__DSH_BOOT__' "$TMP/web.html"
curl -fsS --max-time 10 -b "$TMP/cookies" "$WEB/dsh-workbench/api/health" > "$TMP/bff-health.json"
node -e 'const h=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));if(h.ok!==true||h.plugin!=="dsh-workbench")process.exit(1)' "$TMP/bff-health.json"
node -e 'const h=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"));if(h.remotePreview!==true)throw new Error("容器画布未启用同源远端预览")' "$TMP/bff-health.json"
echo '  ✓ DSH 网页端与工作台插件可用，画布使用同源预览'
# 容器请求会被 BFF 视为远端，但公开的 Mock 登录名单不能随本机目录一起被隐藏。
curl -fsS --max-time 10 -b "$TMP/cookies" "$WEB/dsh-workbench/api/auth/config" > "$TMP/auth-config.json"
node -e '
  const fs=require("fs")
  const config=JSON.parse(fs.readFileSync(process.argv[1],"utf8"))
  if(config.provider!=="mock" || !Array.isArray(config.mock?.users) || config.mock.users.length!==8)
    throw new Error("Mock 登录用户列表不完整")
  if(config.defaultBaseDir!==undefined) throw new Error("认证配置泄漏了本机目录")
' "$TMP/auth-config.json"
echo '  ✓ 容器登录页可读取 8 个 Mock 用户，且不暴露本机目录'

echo '== 内置用户目录隔离 =='
for user in "${USERS[@]}"; do
  curl -fsS --max-time 10 -b "$TMP/cookies" -c "$TMP/cookies" \
    -H 'Content-Type: application/json' -H "Origin: $WEB" \
    -d "{\"userId\":\"$user\"}" "$WEB/dsh-workbench/api/auth/mock" > "$TMP/login.json"
  curl -fsS --max-time 10 -b "$TMP/cookies" "$WEB/dsh-workbench/api/state" > "$TMP/state.json"
  node -e '
    const fs=require("fs")
    const state=JSON.parse(fs.readFileSync(process.argv[1],"utf8"))
    const user=process.argv[2]
    if(state.baseDir!==`/data/workbench/${user}`) throw new Error(`${user}: ${state.baseDir}`)
  ' "$TMP/state.json" "$user"
  MSYS_NO_PATHCONV=1 docker compose exec -T dsh-web test -d "/data/workbench/$user"
  echo "  ✓ $user -> /data/workbench/$user"
done

echo '== 数据卷边界 =='
docker inspect dsh-workbench-web --format '{{json .Mounts}}' > "$TMP/mounts.json"
node -e '
  const mounts=JSON.parse(require("fs").readFileSync(process.argv[1],"utf8"))
  if(mounts.some(m=>m.Type!=="volume" && !(m.Type==="tmpfs" && m.Destination==="/tmp"))) throw new Error("DSH 网页端存在宿主机目录挂载")
' "$TMP/mounts.json"
echo '  ✓ DSH 数据仅保存在容器命名卷'
echo '容器冒烟测试通过。网页端访问地址请运行：docker compose logs dsh-web'
