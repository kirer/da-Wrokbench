#!/usr/bin/env bash
# 钉钉 / GitLab 集成回归。启动一个临时服务端和本地 mock，不需要真实企业凭据。
# 依赖：cargo build 产物、node、curl、jq。
set -euo pipefail
cd "$(dirname "$0")/.."

BIN="${BIN:-./target/debug/dsh-workbench-server}"
PORT="${PORT:-3212}"
MOCK_PORT="${MOCK_PORT:-4399}"
BASE="http://127.0.0.1:$PORT"
MOCK="http://127.0.0.1:$MOCK_PORT"
TMP_DIR="$(mktemp -d)"
SERVER_PID=""
MOCK_PID=""
BODY_FILE="$TMP_DIR/body.json"
pass=0
fail=0

cleanup() {
  [ -n "$SERVER_PID" ] && kill "$SERVER_PID" 2>/dev/null || true
  [ -n "$MOCK_PID" ] && kill "$MOCK_PID" 2>/dev/null || true
  # 回收子进程，避免 shell 在退出时打印 Terminated 干扰测试结论。
  [ -n "$SERVER_PID" ] && wait "$SERVER_PID" 2>/dev/null || true
  [ -n "$MOCK_PID" ] && wait "$MOCK_PID" 2>/dev/null || true
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

ok() { pass=$((pass + 1)); printf '  ✓ %s\n' "$1"; }
bad() { fail=$((fail + 1)); printf '  ✗ %s\n' "$1" >&2; }
check() {
  local name="$1" condition="$2"
  if [ "$condition" = "$3" ]; then ok "$name"; else bad "$name（期望 $3，实际 $condition）"; fi
}

status() { curl -s -o "$BODY_FILE" -w '%{http_code}' "$@"; }
expect() {
  local expected="$1"; shift
  local actual
  actual="$(status "$@")"
  if [ "$actual" = "$expected" ]; then ok "HTTP $expected"; else bad "期望 HTTP $expected，实际 $actual：$(cat "$BODY_FILE")"; fi
}
login() {
  if [ "${TEST_AUTH_PROVIDER:-mock}" = "dingtalk" ]; then
    node -e '
      const crypto = require("node:crypto")
      const user = process.argv[1]
      const now = Math.floor(Date.now() / 1000)
      const encode = value => Buffer.from(JSON.stringify(value)).toString("base64url")
      const input = `${encode({alg:"HS256",typ:"JWT"})}.${encode({sub:user,name:user,provider:"dingtalk",iat:now,exp:now+600,jti:crypto.randomUUID()})}`
      process.stdout.write(`${input}.${crypto.createHmac("sha256", process.env.WORKBENCH_AUTH_SECRET).update(input).digest("base64url")}`)
    ' "$1"
    return
  fi
  curl -sf -X POST "$BASE/auth/mock" -H 'content-type: application/json' \
    -d "{\"userId\":\"$1\"}" | jq -r .token
}
auth() { printf 'authorization: Bearer %s' "$1"; }

wait_http() {
  local url=$1 tries=60
  for _ in $(seq 1 "$tries"); do
    if curl -fsS --max-time 2 "$url" >/dev/null 2>&1; then return 0; fi
    sleep 0.2
  done
  return 1
}

wait_for_request() {
  local path="$1" tries=25
  for _ in $(seq 1 "$tries"); do
    local count
    count="$(curl -s "$MOCK/__requests" | jq --arg p "$path" '[.[] | select(.path==$p)] | length')"
    if [ "${count:-0}" -ge 1 ]; then return 0; fi
    sleep 0.2
  done
  return 1
}

echo "== 启动测试桩与临时服务端 =="
MOCK_PORT="$MOCK_PORT" node tests/mock-integrations.mjs >"$TMP_DIR/mock.log" 2>&1 &
MOCK_PID=$!
APP_ENV=development PORT="$PORT" DATABASE_PATH="$TMP_DIR/workbench.db" \
  WORKBENCH_AUTH_PROVIDER=mock \
  DINGTALK_CLIENT_ID=test-client DINGTALK_CLIENT_SECRET=test-secret \
  DINGTALK_AGENT_ID=123 DINGTALK_WORK_NOTIFY=1 DINGTALK_API_BASE="$MOCK" DINGTALK_OAUTH_BASE="$MOCK" \
  WORKBENCH_PUBLISH_GATE=1 \
  GITLAB_BASE_URL="$MOCK" GITLAB_TOKEN=test-gitlab-token \
  GITLAB_WEBHOOK_SECRET=test-hook-secret \
  "$BIN" >"$TMP_DIR/server.log" 2>&1 &
SERVER_PID=$!
wait_http "$MOCK/__requests" && ok "mock 已启动"
wait_http "$BASE/health" && ok "临时服务端已启动" || { cat "$TMP_DIR/server.log"; exit 1; }

TA="$(login admin)"
TL="$(login lisi)"
TD="$(login zhaoliu)"
TS="$(login sunba)"
TW="$(login wangwu)"
TQ="$(login qianqi)"
check "测试账号已登录" "$([ -n "$TA" ] && echo yes)" "yes"

echo "== 钉钉组织同步 =="
expect 200 -X POST "$BASE/admin/dingtalk/sync" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"disableMissing":false}'
check "同步创建 3 个成员" "$(jq -r .created "$BODY_FILE")" "3"
check "同步 2 个部门" "$(jq -r .departments "$BODY_FILE")" "2"
SYNCED="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r '.users[] | select(.name=="钉钉负责人") | .id')"
check "钉钉成员落库" "$([ -n "$SYNCED" ] && echo yes)" "yes"
expect 200 -X POST "$BASE/admin/users/$SYNCED" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"roles":["lead"]}'
check "同步成员可分配负责人角色" "$(jq -r '.user.roles[0]' "$BODY_FILE")" "lead"
# 同步进来的开发 / 设计默认就是认领角色，发布时会收到"可认领"提醒。

echo "== 创建需求并触发钉钉工作通知 =="
expect 201 -X POST "$BASE/requirements" -H "$(auth "$TL")" \
  -H 'content-type: application/json' -d '{"title":"集成测试需求"}'
RID="$(jq -r .requirement.id "$BODY_FILE")"
expect 200 -X POST "$BASE/requirements/$RID/sessions" -H "$(auth "$TL")" \
  -H 'content-type: application/json' -d '{"type":"requirement","label":"集成测试"}'
SID="$(jq -r .session.id "$BODY_FILE")"
expect 200 -X POST "$BASE/requirements/$RID/bind" -H "$(auth "$TL")" \
  -H 'content-type: application/json' -d "{\"sessionRecordId\":\"$SID\"}"
expect 200 -X POST "$BASE/requirements/$RID/submit" -H "$(auth "$TL")" \
  -H 'content-type: application/json' -d '{"summary":"集成测试提交"}'
check "提交即发布" "$(jq -r .requirement.status "$BODY_FILE")" "published"
check "发布后纳入本期" "$(jq -r .requirement.inScope "$BODY_FILE")" "true"
check "发布时不预设开发任务" "$(jq -r '.requirement.devTasks | length' "$BODY_FILE")" "0"
wait_for_request "/topapi/message/corpconversation/asyncsend_v2" || true
# 发布后通知能认领的人：同步进来的钉钉设计 / 开发各一条，负责人不在认领角色里。
NOTICE_USERS="$(curl -s "$MOCK/__requests" | jq -r '[.[] | select(.path=="/topapi/message/corpconversation/asyncsend_v2") | .body.userid_list] | sort | join(",")')"
check "钉钉工作通知发给设计与开发" "$NOTICE_USERS" "mock-design-1,mock-dev-1"
NOTICE_TITLE="$(curl -s "$MOCK/__requests" | jq -r '[.[] | select(.path=="/topapi/message/corpconversation/asyncsend_v2")][0].body.msg.markdown.title')"
check "通知文案提示可认领" "$NOTICE_TITLE" "$(jq -r .requirement.code "$BODY_FILE") 已发布，可认领"

echo "== 各端自己认领 =="
expect 200 -X POST "$BASE/requirements/$RID/design-claim" -H "$(auth "$TW")" \
  -H 'content-type: application/json' -d '{"estimateDays":2}'
check "设计认领" "$(jq -r .requirement.designerId "$BODY_FILE")" "wangwu"
check "设计工期写入" "$(jq -r .requirement.designEstimateDays "$BODY_FILE")" "2"
expect 200 -X POST "$BASE/requirements/$RID/design-deliver" -H "$(auth "$TW")" \
  -H 'content-type: application/json' -d '{"summary":"集成测试设计交付"}'
check "设计已交付" "$(jq -r .requirement.designStatus "$BODY_FILE")" "delivered"
expect 200 -X POST "$BASE/requirements/$RID/dev-claim" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","estimateDays":3}'
check "认领后该端才进入范围" "$(jq -r '.requirement.platformIds | index("trade-server") != null' "$BODY_FILE")" "true"
check "开发认领记到平台任务" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .assigneeId' "$BODY_FILE")" "zhaoliu"
expect 200 -X POST "$BASE/requirements/$RID/test-claim" -H "$(auth "$TQ")" \
  -H 'content-type: application/json' -d '{"estimateDays":2}'
check "开发未完成也能先认领测试" "$(jq -r .requirement.testerId "$BODY_FILE")" "qianqi"

echo "== GitLab 分支 / MR / 流水线 =="
expect 200 -X POST "$BASE/platforms/trade-server" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"name":"交易服务端","shortName":"交易","groupId":"server","gitlabProjectId":"123"}'
expect 200 -X POST "$BASE/requirements/$RID/dev-start" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server"}'
BRANCH="$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .branch' "$BODY_FILE")"
check "开始开发返回分支（响应已刷新）" "$BRANCH" "feature/$(jq -r .requirement.code "$BODY_FILE" | tr 'A-Z' 'a-z')-trade-server"

echo "== 开发工作区、自测与交付门禁 =="
# shell 直接访问团队服务端，没有 BFF 的本机 Git 检查；这里使用需求目录下的相对路径。
expect 403 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TQ")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","workspacePath":"repos/qa-should-not-write"}'
check "非开发负责人不能写入工作区" "$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="trade-server") | .workspacePath')" "null"
expect 400 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","workspacePath":"../escape"}'
expect 200 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","workspacePath":"repos/trade-server"}'
check "工作区只保存相对路径" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .workspacePath' "$BODY_FILE")" "repos/trade-server"
check "工作区记录初始化时间" "$(jq -r '[.requirement.devTasks[] | select(.platformId=="trade-server") | .workspaceInitializedAt | select(. != null and . != "")] | length' "$BODY_FILE")" "1"

expect 200 -X POST "$BASE/requirements/$RID/dev-self-tests" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","tests":[{"command":"cargo test","status":"passed","output":"12 passed","at":"2026-12-04T00:00:00Z"},{"command":"cargo clippy","status":"skipped","output":"not run"}]}'
check "自测结果写入开发任务" "$(jq -r '[.requirement.devTasks[] | select(.platformId=="trade-server") | .selfTests[]] | length' "$BODY_FILE")" "2"
check "自测状态和输出落库" "$(jq -r '[.requirement.devTasks[] | select(.platformId=="trade-server") | .selfTests[] | select(.command=="cargo test" and .status=="passed" and .output=="12 passed" and (.id | length > 0) and (.at | length > 0))] | length' "$BODY_FILE")" "1"
expect 200 -X POST "$BASE/requirements/$RID/dev-self-tests" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","tests":[{"command":"cargo test","status":"passed","output":"12 passed (latest)"}]}'
check "同命令自测覆盖且不重复" "$(jq -r '[.requirement.devTasks[] | select(.platformId=="trade-server") | .selfTests[] | select(.command=="cargo test")] | length' "$BODY_FILE")" "1"
check "同命令自测保留最新输出" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .selfTests[] | select(.command=="cargo test") | .output' "$BODY_FILE")" "12 passed (latest)"
expect 400 -X POST "$BASE/requirements/$RID/dev-self-tests" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","tests":[{"command":"cargo test","status":"running","output":"invalid"}]}'
SELF_TEST_STATE="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="trade-server") | .selfTests[] | select(.command=="cargo test") | .output')"
check "非法自测状态不覆盖已有结果" "$SELF_TEST_STATE" "12 passed (latest)"

expect 200 -X POST "$BASE/requirements/$RID/dev-blocker" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","reason":"等待测试环境"}'
check "开发阻塞原因落库" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .blockedReason' "$BODY_FILE")" "等待测试环境"

# 没有工作区时必须拒绝 finish，不能留下已完成任务。
expect 200 -X POST "$BASE/requirements/$RID/dev-start" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server"}'
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","handoffSummary":"内联自测不能绕过工作区门禁","selfTests":[{"command":"cargo test","status":"passed","output":"ok"}]}'
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server"}'
check "缺失工作区不改变开发状态" "$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="user-server") | .status')" "in_progress"

expect 200 -X POST "$BASE/requirements/$RID/dev-blocker" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","reason":"  "}'
check "空白阻塞原因清除阻塞" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .blockedReason' "$BODY_FILE")" "null"

expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","handoffSummary":"   ","selfTests":[{"command":"cargo test","status":"passed","output":"ok"}]}'
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","selfTests":[{"command":"cargo test","status":"failed","output":"latest run failed"}]}'
GATE_STATE="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="trade-server") | [.status, (.selfTests[] | select(.command=="cargo test") | .output)] | @tsv')"
check "失败的门禁不改变开发状态或自测结果" "$GATE_STATE" $'in_progress\t12 passed (latest)'

# 已有工作区，但 finish 同时缺自测和摘要也必须拒绝。
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server"}'

# 成功的 finish 可以内联提交同命令的最新自测，覆盖已保存的旧结果。
expect 200 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"trade-server","handoffSummary":"交易服务端已实现并通过自测，请验证下单与退款流程。","selfTests":[{"command":"cargo test","status":"passed","output":"12 passed"}]}'
check "finish 保存提测摘要和时间" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | [(.handoffSummary | contains("下单与退款流程")), (.handoffAt | type == "string" and length > 0)] | all' "$BODY_FILE")" "true"
check "finish 内联自测覆盖旧结果" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | [.selfTests[] | select(.command=="cargo test")] | [(length == 1), .[0].output, .[0].status] | @tsv' "$BODY_FILE")" $'true\t12 passed\tpassed'
check "finish 后阻塞已清除" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .blockedReason' "$BODY_FILE")" "null"
check "finish 后任务完成" "$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .status' "$BODY_FILE")" "done"
MR_URL="$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .mrUrl' "$BODY_FILE")"
case "$MR_URL" in
  http://gitlab.mock/*) ok "dev-finish 返回 mock MR 地址" ;;
  *) bad "dev-finish MR 地址不正确：$MR_URL" ;;
esac
PIPE_STATUS="$(jq -r '.requirement.devTasks[] | select(.platformId=="trade-server") | .pipelineStatus' "$BODY_FILE")"
check "dev-finish 查询流水线" "$PIPE_STATUS" "success"
BRANCH_CALLS="$(curl -s "$MOCK/__requests" | jq '[.[] | select(.path=="/api/v4/projects/123/repository/branches")] | length')"
check "GitLab 创建分支已调用" "$BRANCH_CALLS" "1"
MR_CALLS="$(curl -s "$MOCK/__requests" | jq '[.[] | select(.path=="/api/v4/projects/123/merge_requests")] | length')"
check "GitLab 创建 MR 已调用" "$MR_CALLS" "1"

# 已有工作区但零自测时，即使 finish 内联空数组也必须拒绝。
# 商品端无内置专职开发，由管理员补位验证。
expect 200 -X POST "$BASE/requirements/$RID/dev-start" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"platformId":"goods-server"}'
expect 200 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"platformId":"goods-server","workspacePath":"repos/goods-server"}'
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"platformId":"goods-server","handoffSummary":"已有工作区但还没有自测","selfTests":[]}'
ZERO_TEST_STATE="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="goods-server") | .status')"
check "零自测门禁不改变开发状态" "$ZERO_TEST_STATE" "in_progress"

# 已有自测时，兼容旧 note 作为交付摘要；旧客户端不必立刻改用 handoffSummary。
expect 400 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","workspacePath":"repos/user-server","branch":"bad..branch"}'
expect 200 -X POST "$BASE/requirements/$RID/dev-workspace" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","workspacePath":"repos/user-server","branch":"feature/legacy-note"}'
expect 400 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","handoffSummary":"legacy note 兼容仍要求自测"}'
expect 200 -X POST "$BASE/requirements/$RID/dev-self-tests" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","tests":[{"command":"cargo test -p user-server","status":"passed","output":"ok"}]}'
expect 200 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TD")" \
  -H 'content-type: application/json' -d '{"platformId":"user-server","note":"旧版开发说明作为交付摘要"}'
check "legacy note 回退写入 handoffSummary" "$(jq -r '.requirement.devTasks[] | select(.platformId=="user-server") | .handoffSummary' "$BODY_FILE")" "旧版开发说明作为交付摘要"
check "legacy finish 保留自定义分支" "$(jq -r '.requirement.devTasks[] | select(.platformId=="user-server") | .branch' "$BODY_FILE")" "feature/legacy-note"
expect 200 -X POST "$BASE/requirements/$RID/dev-finish" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"platformId":"goods-server","handoffSummary":"商品服务端自测通过，请验证商品查询流程。","selfTests":[{"command":"cargo test -p goods-server","status":"passed","output":"ok"}]}'
check "全部平台完成后进入待测试" "$(jq -r .requirement.status "$BODY_FILE")" "dev_done"
expect 200 -X POST "$BASE/webhooks/gitlab" -H 'content-type: application/json' \
  -H 'x-gitlab-token: test-hook-secret' \
  -H 'x-gitlab-event-uuid: hook-uuid-1' \
  -d "{\"object_kind\":\"pipeline\",\"project\":{\"id\":123,\"path_with_namespace\":\"trade/trade-server\"},\"object_attributes\":{\"ref\":\"$BRANCH\",\"status\":\"failed\",\"url\":\"http://gitlab.mock/pipelines/99\"}}"
check "Webhook 命中开发任务" "$(jq -r .updated "$BODY_FILE")" "true"
WEBHOOK_STATUS="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="trade-server") | .pipelineStatus')"
check "Webhook 回写流水线状态" "$WEBHOOK_STATUS" "failed"
expect 200 -X POST "$BASE/webhooks/gitlab" -H 'content-type: application/json' \
  -H 'x-gitlab-token: test-hook-secret' \
  -H 'x-gitlab-event-uuid: hook-uuid-1' \
  -d "{\"object_kind\":\"pipeline\",\"project\":{\"id\":123,\"path_with_namespace\":\"trade/trade-server\"},\"object_attributes\":{\"ref\":\"$BRANCH\",\"status\":\"success\",\"url\":\"http://gitlab.mock/pipelines/100\"}}"
check "Webhook 重复 UUID 早退" "$(jq -r .duplicated "$BODY_FILE")" "true"
WEBHOOK_STATUS_AFTER="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r --arg rid "$RID" '.requirements[] | select(.id==$rid) | .devTasks[] | select(.platformId=="trade-server") | .pipelineStatus')"
check "Webhook 重复投递不覆盖流水线状态" "$WEBHOOK_STATUS_AFTER" "failed"
expect 401 -X POST "$BASE/webhooks/gitlab" -H 'content-type: application/json' \
  -H 'x-gitlab-token: wrong-secret' -d '{"object_kind":"pipeline","object_attributes":{"ref":"x","status":"failed"}}'

echo "== 钉钉 OAuth 换票与 JWT 吊销 =="
# 通知正文来自最后一个完成任务；等待后台通知落库，避免列表读在写入前完成。
for _ in $(seq 1 50); do
  TESTER_NOTICE="$(curl -s "$BASE/notifications" -H "$(auth "$TQ")" | jq -r --arg rid "$RID" '[.notifications[] | select(.requirementId==$rid and .type=="test_requested" and (.body | contains("商品查询流程")) and (.body | contains("通过 1，失败 0，跳过 0")))] | length')"
  [ "$TESTER_NOTICE" = "1" ] && break
  sleep 0.1
done
check "提测成功通知测试角色并附交付摘要与自测统计" "$TESTER_NOTICE" "1"
QA_NOTICE="$(curl -s "$BASE/notifications" -H "$(auth "$TQ")" | jq -r --arg rid "$RID" '[.notifications[] | select(.requirementId==$rid and .type=="test_requested" and (.body | contains("商品查询流程")))] | length')"
check "已认领测试时通知不重复" "$QA_NOTICE" "$TESTER_NOTICE"

# OAuth 端点只在 dingtalk provider 下开放；重启临时服务端后只覆盖这一段。
kill "$SERVER_PID" 2>/dev/null || true
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""
# OAuth 使用独立数据库，避免重启后需要跨进程保留已吊销令牌或 WAL 快照。
APP_ENV=development PORT="$PORT" DATABASE_PATH="$TMP_DIR/workbench-oauth.db" \
  WORKBENCH_AUTH_PROVIDER=dingtalk \
  WORKBENCH_AUTH_SECRET=integration-test-secret-0123456789abcdef \
  WORKBENCH_INTERNAL_TOKEN=integration-test-internal-token \
  DINGTALK_CLIENT_ID=test-client DINGTALK_CLIENT_SECRET=test-secret \
  DINGTALK_AGENT_ID=123 DINGTALK_API_BASE="$MOCK" DINGTALK_OAUTH_BASE="$MOCK" \
  WORKBENCH_PUBLISH_GATE=1 \
  GITLAB_BASE_URL="$MOCK" GITLAB_TOKEN=test-gitlab-token \
  GITLAB_WEBHOOK_SECRET=test-hook-secret \
  "$BIN" >"$TMP_DIR/server-oauth.log" 2>&1 &
SERVER_PID=$!
wait_http "$BASE/health" || { cat "$TMP_DIR/server-oauth.log"; exit 1; }
export WORKBENCH_AUTH_SECRET=integration-test-secret-0123456789abcdef
TEST_AUTH_PROVIDER=dingtalk
TA="$(login admin)"
TL="$(login lisi)"
TQ="$(login qianqi)"
expect 200 -X POST "$BASE/admin/dingtalk/sync" -H "$(auth "$TA")" \
  -H 'content-type: application/json' -d '{"disableMissing":false}'
SYNCED="$(curl -s "$BASE/state" -H "$(auth "$TA")" | jq -r '.users[] | select(.name=="钉钉负责人") | .id')"
expect 200 -X POST "$BASE/auth/dingtalk/exchange" -H 'content-type: application/json' \
  -d "{\"code\":\"oauth-ok-code\",\"redirectUri\":\"http://127.0.0.1:$PORT/callback\"}"
OAUTH_TOKEN="$(jq -r .token "$BODY_FILE")"
check "钉钉 OAuth 换票返回 JWT" "$([ -n "$OAUTH_TOKEN" ] && [ "$OAUTH_TOKEN" != "null" ] && echo yes)" "yes"
expect 200 "$BASE/state" -H "$(auth "$OAUTH_TOKEN")"
expect 200 -X POST "$BASE/auth/logout" -H "$(auth "$OAUTH_TOKEN")" -H 'content-type: application/json' -d '{}'
expect 401 "$BASE/state" -H "$(auth "$OAUTH_TOKEN")"
# 发布门禁回到 mock 测试账号。
kill "$SERVER_PID" 2>/dev/null || true
wait "$SERVER_PID" 2>/dev/null || true
SERVER_PID=""
APP_ENV=development PORT="$PORT" DATABASE_PATH="$TMP_DIR/workbench.db" \
  DINGTALK_CLIENT_ID=test-client DINGTALK_CLIENT_SECRET=test-secret \
  DINGTALK_AGENT_ID=123 DINGTALK_WORK_NOTIFY=1 DINGTALK_API_BASE="$MOCK" DINGTALK_OAUTH_BASE="$MOCK" \
  WORKBENCH_PUBLISH_GATE=1 \
  GITLAB_BASE_URL="$MOCK" GITLAB_TOKEN=test-gitlab-token \
  GITLAB_WEBHOOK_SECRET=test-hook-secret \
  "$BIN" >"$TMP_DIR/server-gate.log" 2>&1 &
SERVER_PID=$!
wait_http "$BASE/health" || { cat "$TMP_DIR/server-gate.log"; exit 1; }
TEST_AUTH_PROVIDER=mock
TA="$(login admin)"
TL="$(login lisi)"
TQ="$(login qianqi)"

echo "== 发布门禁（WORKBENCH_PUBLISH_GATE=1） =="
expect 200 -X POST "$BASE/requirements/$RID/test-start" -H "$(auth "$TQ")" -H 'content-type: application/json' -d '{}'
expect 200 -X POST "$BASE/requirements/$RID/test-pass" -H "$(auth "$TQ")" -H 'content-type: application/json' -d '{"note":"ok"}'
expect 409 -X POST "$BASE/requirements/$RID/freeze" -H "$(auth "$TA")" -H 'content-type: application/json' -d '{}'
expect 200 -X POST "$BASE/requirements/$RID/document" -H "$(auth "$TL")" \
  -H 'content-type: application/json' -d '{"acceptanceCriteria":"1. 集成验收通过"}'
expect 200 -X POST "$BASE/requirements/$RID/freeze" -H "$(auth "$TA")" -H 'content-type: application/json' -d '{}'

echo
if [ "$fail" -gt 0 ]; then
  echo "集成测试失败：$pass 项通过，$fail 项失败"
  exit 1
fi
echo "集成测试全部通过（$pass 项）"
