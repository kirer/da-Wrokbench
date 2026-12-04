#!/usr/bin/env bash
# DSH 会话状态备份 / 恢复。
#
# 用法：
#   tools/dsh-session-backup.sh backup [标签]
#   tools/dsh-session-backup.sh list
#   tools/dsh-session-backup.sh restore <备份文件> [--yes]
#
# 环境变量：
#   DSH_HOME         DSH 数据目录，默认 ~/.dsh
#   BACKUP_DIR       备份目录，默认 ~/.dsh-session-backups
#   KEEP             保留最近几份备份，默认 10
#
# restore 会先自动退出 DeepSeek Harness（⌘Q 同效），
# 再自动做一份 pre-restore 备份；项目目录本身不会被删除。
set -euo pipefail
# 备份包含会话正文和本机路径，只允许当前用户读写。
umask 077

DSH_HOME=${DSH_HOME:-"$HOME/.dsh"}
DSH_HOME=${DSH_HOME%/}
BACKUP_DIR=${BACKUP_DIR:-"$HOME/.dsh-session-backups"}
KEEP=${KEEP:-10}
APP_BIN='/Applications/DeepSeek Harness.app/Contents/MacOS/DeepSeek Harness'
RESTORE_TMP=''
trap 'if [[ -n "$RESTORE_TMP" ]]; then rm -rf "$RESTORE_TMP"; fi' EXIT

STATE_ITEMS=(
  storages/workspace.json
  storages/session_projcache
  storages/session_projcache_archive_manager_v2
  sessions
  cache/dsh-workbench-poc/local.json
)

usage() {
  sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'
}

app_running() {
  pgrep -f "$APP_BIN" >/dev/null 2>&1
}

quit_app() {
  if ! app_running; then return 0; fi
  echo "DeepSeek Harness 正在运行，正在退出应用…"
  osascript -e 'quit app "DeepSeek Harness"' >/dev/null 2>&1 || true
  local i
  for i in $(seq 1 40); do
    app_running || return 0
    sleep 0.5
  done
  pkill -TERM -f "$APP_BIN" 2>/dev/null || true
  sleep 2
  if app_running; then
    echo "无法退出 DeepSeek Harness，请手动 ⌘Q 后重试。" >&2
    exit 1
  fi
  return 0
}

require_app_closed() {
  # 只在操作真实 ~/.dsh 时处理；临时 DSH_HOME 用于演练/测试。
  if [[ "$DSH_HOME" != "$HOME/.dsh" ]]; then return 0; fi
  quit_app
}

prune_backups() {
  local pruned
  pruned=$(ls -1t "$BACKUP_DIR"/dsh-sessions-*.tar.gz 2>/dev/null | tail -n +$((KEEP + 1)) || true)
  if [[ -n "$pruned" ]]; then
    echo "$pruned" | while IFS= read -r file; do
      [[ -n "$file" ]] || continue
      rm -f "$file" "$file.manifest.txt"
    done
  fi
}

cmd_backup() {
  local label
  label=$(printf '%s' "${1:-manual}" | tr -c 'A-Za-z0-9._-' '_' | cut -c1-40)
  [[ -n "$label" ]] || label=manual
  local stamp name tmp manifest
  stamp=$(date +%Y%m%d-%H%M%S)
  name="dsh-sessions-$stamp-$label.tar.gz"
  tmp="$BACKUP_DIR/.$name.partial"
  manifest="$BACKUP_DIR/$name.manifest.txt"
  mkdir -p "$BACKUP_DIR"
  chmod 700 "$BACKUP_DIR"
  local items=()
  local item
  for item in "${STATE_ITEMS[@]}"; do
    [[ -e "$DSH_HOME/$item" ]] && items+=("$item")
  done
  if (( ${#items[@]} == 0 )); then
    echo "没有可备份的 DSH 状态：$DSH_HOME" >&2
    return 1
  fi
  rm -f "$tmp"
  if ! tar -czf "$tmp" -C "$DSH_HOME" "${items[@]}"; then
    rm -f "$tmp"
    echo "备份打包失败，未写入正式备份：$DSH_HOME" >&2
    return 1
  fi
  if ! tar -tzf "$tmp" >/dev/null 2>&1; then
    rm -f "$tmp"
    echo "备份校验失败，未写入正式备份：$DSH_HOME" >&2
    return 1
  fi
  chmod 600 "$tmp"
  {
    echo "created=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "dsh_home=$DSH_HOME"
    echo "items=${items[*]}"
  } > "$manifest"
  chmod 600 "$manifest"
  mv -f "$tmp" "$BACKUP_DIR/$name"
  echo "已备份到 $BACKUP_DIR/$name"
  prune_backups
}

cmd_list() {
  mkdir -p "$BACKUP_DIR"
  local files
  files=$(ls -1t "$BACKUP_DIR"/dsh-sessions-*.tar.gz 2>/dev/null || true)
  if [[ -z "$files" ]]; then
    echo "还没有备份：$BACKUP_DIR"
    return 0
  fi
  while IFS= read -r file; do
    [[ -z "$file" ]] && continue
    # GNU date 用 -d，BSD/macOS date 用 -r。
    local modified
    modified=$(date -d "@$(stat -c %Y "$file")" '+%Y-%m-%d %H:%M:%S' 2>/dev/null) ||
      modified=$(date -r "$(stat -f %m "$file")" '+%Y-%m-%d %H:%M:%S')
    printf '%s  %8s  %s\n' "$modified" "$(du -h "$file" | cut -f1)" "$file"
  done <<< "$files"
}

cmd_restore() {
  local archive=${1:-}
  local yes=${2:-}
  if [[ -z "$archive" || ! -f "$archive" ]]; then
    echo "用法：$0 restore <备份文件> [--yes]" >&2
    exit 1
  fi
  require_app_closed
  tar -tzf "$archive" >/dev/null
  if ! tar -tvzf "$archive" | awk 'BEGIN { bad = 0 } /^[[:space:]]*$/ { next } !/^[-d]/ || / -> / || / link to / { bad = 1 } END { exit bad }'; then
    echo "备份包含符号链接、硬链接或特殊文件，拒绝恢复：$archive" >&2
    exit 1
  fi
  if ! tar -tzf "$archive" | awk 'BEGIN { bad = 0 } /^[[:space:]]*$/ { bad = 1 } /^[/\\]/ || /^[A-Za-z]:/ || /^(\\\\|\/\/)/ || /(^|[/\\])\.\.([/\\]|$)/ { bad = 1 } END { exit bad }'; then
    echo "备份包含越界或绝对路径，拒绝恢复：$archive" >&2
    exit 1
  fi
  if ! tar -tzf "$archive" | sed 's|^\./||' | grep -qx 'storages/workspace.json'; then
    echo "不是有效的 DSH 会话备份（缺少 storages/workspace.json）：$archive" >&2
    exit 1
  fi
  if [[ "$yes" != "--yes" ]]; then
    local answer
    read -r -p "将用 $archive 覆盖 $DSH_HOME 的会话状态（先自动备份当前状态），继续？[y/N] " answer
    [[ "$answer" == [yY]* ]] || { echo "已取消"; exit 1; }
  fi
  local has_state=0
  local state_item
  for state_item in "${STATE_ITEMS[@]}"; do
    if [[ -e "$DSH_HOME/$state_item" ]]; then
      has_state=1
      break
    fi
  done
  if [[ "$has_state" -eq 1 ]]; then
    if ! cmd_backup pre-restore; then
      echo "恢复前的当前状态备份失败，已中止恢复（不会破坏现有会话）。" >&2
      exit 1
    fi
  else
    echo "跳过 pre-restore 备份：$DSH_HOME 当前没有可备份的会话状态"
  fi
  mkdir -p "$DSH_HOME"
  RESTORE_TMP=$(mktemp -d "$DSH_HOME/.dsh-restore-tmp.XXXXXX")
  local restore_old
  restore_old=$(mktemp -d "$DSH_HOME/.dsh-restore-old.XXXXXX")
  local moved_old=()
  local moved_new=()

  rollback_restore() {
    local item rollback_failed=0
    for item in "${moved_new[@]+"${moved_new[@]}"}"; do
      rm -rf "${DSH_HOME:?}/$item" || rollback_failed=1
    done
    for item in "${moved_old[@]+"${moved_old[@]}"}"; do
      if [[ -e "$restore_old/$item" ]]; then
        mkdir -p "$(dirname "$DSH_HOME/$item")" || rollback_failed=1
        mv "$restore_old/$item" "$DSH_HOME/$item" || rollback_failed=1
      fi
    done
    if [[ "$rollback_failed" -eq 0 ]]; then
      rm -rf "$restore_old"
    else
      echo "恢复失败且回滚未完全完成，旧会话数据仍保留在：$restore_old" >&2
    fi
  }

  if ! tar -xzf "$archive" -C "$RESTORE_TMP"; then
    rm -rf "$restore_old"
    echo "解包失败：$archive" >&2
    exit 1
  fi

  local item
  for item in "${STATE_ITEMS[@]}"; do
    if [[ -e "$DSH_HOME/$item" ]]; then
      if ! mkdir -p "$(dirname "$restore_old/$item")" || ! mv "$DSH_HOME/$item" "$restore_old/$item"; then
        rollback_restore
        exit 1
      fi
      moved_old+=("$item")
    fi
  done

  for item in "${STATE_ITEMS[@]}"; do
    if [[ -e "$RESTORE_TMP/$item" ]]; then
      if ! mkdir -p "$(dirname "$DSH_HOME/$item")" || ! mv "$RESTORE_TMP/$item" "$DSH_HOME/$item"; then
        rollback_restore
        exit 1
      fi
      moved_new+=("$item")
    fi
  done

  # 兼容旧版清理脚本写出的 null 默认工作区，避免 DSH 注册表校验失败。
  if ! python3 -I - "$DSH_HOME/storages/workspace.json" <<'PYEOF'
import json
import os
import sys

path = sys.argv[1]
if os.path.exists(path):
    with open(path, encoding='utf-8') as handle:
        registry = json.load(handle)
    global_state = registry.get('global') or {}
    workspaces = (registry.get('tables') or {}).get('workspaces') or {}
    changed = False
    if 'defaultWorkspaceId' in global_state and global_state['defaultWorkspaceId'] is None:
        global_state.pop('defaultWorkspaceId')
        changed = True
    default_id = global_state.get('defaultWorkspaceId', None)
    if default_id is not None and default_id not in workspaces:
        order = global_state.get('workspaceIds') or []
        if order:
            global_state['defaultWorkspaceId'] = order[0]
        else:
            global_state.pop('defaultWorkspaceId', None)
        changed = True
    if changed:
        tmp = path + '.tmp'
        with open(tmp, 'w', encoding='utf-8') as handle:
            json.dump(registry, handle, ensure_ascii=False, indent=2)
        os.replace(tmp, path)
        print('已修正 workspace.json 的 defaultWorkspaceId 字段')
PYEOF
  then
    rollback_restore
    exit 1
  fi
  rm -rf "$restore_old"
  echo "已从 $archive 恢复 $DSH_HOME"
}

case "${1:-}" in
  backup) shift; cmd_backup "${1:-manual}" ;;
  list) cmd_list ;;
  restore) shift; cmd_restore "${1:-}" "${2:-}" ;;
  -h|--help|help|'') usage ;;
  *) echo "未知命令：$1" >&2; usage; exit 1 ;;
esac
