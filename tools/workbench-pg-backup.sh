#!/usr/bin/env bash
# 备份 Postgres 版工作台数据库（custom 格式 + 完整性校验 + 原子落盘）。
# 用法：bash tools/workbench-pg-backup.sh [备份目录]
# 环境变量：DATABASE_URL（必填）、WORKBENCH_PG_BACKUP_DIR（备份目录）、KEEP（保留份数，默认 14）
set -euo pipefail

DEST_DIR="${1:-${WORKBENCH_PG_BACKUP_DIR:-$HOME/.dsh/backups/workbench-pg}}"
KEEP="${KEEP:-14}"

echo_die() { echo "$*" >&2; exit 1; }

[ -n "${DATABASE_URL:-}" ] || echo_die "缺少 DATABASE_URL 环境变量"
command -v pg_dump >/dev/null 2>&1 || echo_die "需要 pg_dump 命令行"
command -v pg_restore >/dev/null 2>&1 || echo_die "需要 pg_restore 命令行"
case "$KEEP" in
  ''|*[!0-9]*) echo_die "KEEP 必须是正整数：$KEEP" ;;
esac
[ "$KEEP" -ge 1 ] || echo_die "KEEP 至少为 1"

mkdir -p "$DEST_DIR"
STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="$DEST_DIR/workbench-$STAMP.dump"
PARTIAL="$OUT.partial"

umask 077
rm -f "$PARTIAL"
trap 'rm -f "$PARTIAL"' EXIT

pg_dump --format=custom --file="$PARTIAL" "$DATABASE_URL"
pg_restore --list "$PARTIAL" >/dev/null
chmod 600 "$PARTIAL"
mv -f "$PARTIAL" "$OUT"

BACKUP_LIST="$(find "$DEST_DIR" -maxdepth 1 -type f -name 'workbench-*.dump' | sort)"
COUNT="$(printf '%s\n' "$BACKUP_LIST" | grep -c . || true)"
if [ "$COUNT" -gt "$KEEP" ]; then
  REMOVE_COUNT=$((COUNT - KEEP))
  printf '%s\n' "$BACKUP_LIST" | head -n "$REMOVE_COUNT" | while IFS= read -r old; do
    [ -n "$old" ] && rm -f "$old"
  done
fi

echo "已备份：$OUT（权限 600，保留最近 $KEEP 份）"
