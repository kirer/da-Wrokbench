//! Postgres persistence（规范化表版；NoTls 属离线无法安装 tokio-postgres-rustls 的外部受限项，见 reviews/剩余限制说明.md 第 1 项）。
//!
//! 从「整份状态塞一行 JSONB + FOR UPDATE 锁全库」改为按实体拆表：users / platforms /
//! projects / iterations / requirements / skills / events / notifications / artifact_contents…
//! 读路径直接查表；写路径仍在事务里「读全量→执行领域动作→按差异落库」，但只真正写变化
//! 的行（requirements 用内容哈希跳过未变的），并用事务级 advisory lock 串行化写入，
//! 不再对整库行加锁。事件/通知走独立自增表，和 SQLite 后端语义一致。

use crate::db::{self, Snapshot};
use crate::domain::ApiError;
use crate::models::*;
use axum::http::StatusCode;
use deadpool_postgres::{GenericClient, Manager, ManagerConfig, RecyclingMethod, Runtime};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_postgres::NoTls;

pub use deadpool_postgres::Pool;

fn internal(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, message)
}

fn parse_rows<T: DeserializeOwned>(rows: &[tokio_postgres::Row]) -> Result<Vec<T>, ApiError> {
    let mut out = Vec::new();
    for row in rows {
        let value: Value = row.get(0);
        out.push(
            serde_json::from_value(value)
                .map_err(|error| internal(format!("解析行数据失败：{error}")))?,
        );
    }
    Ok(out)
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS platform_groups (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS platforms (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS projects (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS iterations (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS requirements (
    id TEXT PRIMARY KEY,
    iteration_id TEXT NOT NULL,
    code TEXT NOT NULL,
    status TEXT NOT NULL,
    data JSONB NOT NULL,
    updated_at TEXT NOT NULL,
    hash TEXT
);
CREATE INDEX IF NOT EXISTS idx_pg_requirements_iteration ON requirements(iteration_id);
CREATE TABLE IF NOT EXISTS skills (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS events (
    id BIGSERIAL PRIMARY KEY,
    at TEXT NOT NULL,
    actor_id TEXT,
    type TEXT NOT NULL,
    requirement_id TEXT,
    iteration_id TEXT,
    payload JSONB NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pg_events_requirement ON events(requirement_id);
CREATE TABLE IF NOT EXISTS notifications (
    id BIGSERIAL PRIMARY KEY,
    user_id TEXT NOT NULL,
    at TEXT NOT NULL,
    type TEXT NOT NULL,
    requirement_id TEXT,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    read BOOLEAN NOT NULL DEFAULT false
);
CREATE INDEX IF NOT EXISTS idx_pg_notifications_user ON notifications(user_id, read);
CREATE TABLE IF NOT EXISTS artifact_contents (id TEXT PRIMARY KEY, data JSONB NOT NULL);
CREATE TABLE IF NOT EXISTS webhook_deliveries (delivery TEXT PRIMARY KEY, seen_at TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS revoked_tokens (jti TEXT PRIMARY KEY, expires_at BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS workbench_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#;

fn pool_manager_config() -> ManagerConfig {
    // 真实防死锁依赖 tokio_postgres::Transaction Drop 自动发出的 ROLLBACK（会释放 pg_advisory_xact_lock）；
    // 回池回收策略在 deadpool Clean 的 DISCARD_SQL 前额外加 ROLLBACK（避免使用 DISCARD ALL
    // 导致隐式事务块报错 "cannot run inside a transaction block" 或清空 prepared statements）。
    ManagerConfig {
        recycling_method: RecyclingMethod::Custom(
            "ROLLBACK; CLOSE ALL; SET SESSION AUTHORIZATION DEFAULT; RESET ALL; UNLISTEN *; SELECT pg_advisory_unlock_all(); DISCARD TEMP; DISCARD SEQUENCES;"
                .to_string(),
        ),
    }
}

pub fn open(database_url: &str) -> Result<Pool, String> {
    let config = database_url
        .parse()
        .map_err(|error| format!("Postgres 连接串无效：{error}"))?;
    let manager = Manager::from_config(config, NoTls, pool_manager_config());
    Pool::builder(manager)
        .max_size(16)
        .runtime(Runtime::Tokio1)
        .build()
        .map_err(|error| format!("创建 Postgres 连接池失败：{error}"))
}

pub async fn init(pool: &Pool) -> Result<(), String> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| format!("获取 Postgres 连接失败：{error}"))?;
    client
        .batch_execute(SCHEMA)
        .await
        .map_err(|error| format!("初始化 Postgres 表失败：{error}"))?;
    // 为实体表补齐 hash 列（老库与新建库都兼容），用于内容增量写。
    for table in [
        "users",
        "platform_groups",
        "platforms",
        "projects",
        "iterations",
        "skills",
    ] {
        client
            .batch_execute(&format!(
                "ALTER TABLE {table} ADD COLUMN IF NOT EXISTS hash TEXT"
            ))
            .await
            .map_err(|error| format!("为表 {table} 补 hash 列失败：{error}"))?;
    }
    // 补齐需求编号唯一索引（兼容老库：若历史数据存在重复编号仅告警不阻断启动）。
    if let Err(error) = client
        .batch_execute("CREATE UNIQUE INDEX IF NOT EXISTS ux_requirements_code ON requirements(code)")
        .await
    {
        tracing::warn!("创建 requirements(code) 唯一索引失败（可能存在历史重复编号）：{error}");
    }
    migrate_legacy(&mut client)
        .await
        .map_err(|error| error.message)?;
    ensure_seeded(&mut client)
        .await
        .map_err(|error| error.message)?;
    Ok(())
}

async fn users_empty(client: &impl GenericClient) -> Result<bool, ApiError> {
    let row = client
        .query_one("SELECT COUNT(*) FROM users", &[])
        .await
        .map_err(|error| internal(format!("读取用户数失败：{error}")))?;
    let count: i64 = row.get(0);
    Ok(count == 0)
}

/// 把旧的单行 JSONB（workbench_state）导入规范化表，导入后不再使用旧表。
async fn migrate_legacy(client: &mut deadpool_postgres::Client) -> Result<(), ApiError> {
    if !users_empty(client).await? {
        return Ok(());
    }
    let exists = client
        .query_opt("SELECT to_regclass('public.workbench_state')::text", &[])
        .await
        .map_err(|error| internal(format!("检查旧表失败：{error}")))?;
    let table: Option<String> = exists.and_then(|row| row.get(0));
    if table.is_none() {
        return Ok(());
    }
    let row = client
        .query_opt("SELECT data FROM workbench_state WHERE id = 1", &[])
        .await
        .map_err(|error| internal(format!("读取旧状态失败：{error}")))?;
    let Some(row) = row else { return Ok(()) };
    let data: Value = row.get(0);
    let mut snapshot: Snapshot = serde_json::from_value(data)
        .map_err(|error| internal(format!("解析旧状态失败：{error}")))?;
    snapshot.ensure_projects();
    snapshot.revision = 0;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启迁移事务失败：{error}")))?;
    let (deletes, _) = persist(&tx, &mut snapshot).await?;
    for event in snapshot.events.drain(..) {
        tx.execute(
            "INSERT INTO events(at,actor_id,type,requirement_id,iteration_id,payload) VALUES($1,$2,$3,$4,$5,$6)",
            &[&event.at, &event.actor_id, &event.kind, &event.requirement_id, &event.iteration_id, &event.payload],
        )
        .await
        .map_err(write_err)?;
    }
    for notification in snapshot.notifications.drain(..) {
        tx.execute(
            "INSERT INTO notifications(user_id,at,type,requirement_id,title,body,read) VALUES($1,$2,$3,$4,$5,$6,$7)",
            &[&notification.user_id, &notification.at, &notification.kind, &notification.requirement_id, &notification.title, &notification.body, &notification.read],
        )
        .await
        .map_err(write_err)?;
    }
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交迁移事务失败：{error}")))?;
    if !deletes.is_empty() {
        let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(deletes)).await;
    }
    tracing::info!("已把旧的单行 JSONB 状态迁移到规范化表");
    Ok(())
}

async fn ensure_seeded(client: &mut deadpool_postgres::Client) -> Result<(), ApiError> {
    if !users_empty(client).await? {
        return Ok(());
    }
    if !db::demo_seed_enabled() {
        tracing::warn!(
            "空数据库且未启用演示数据；生产环境请先导入管理员账号（仅演示可设置 WORKBENCH_SEED_DEMO=1）"
        );
        return Ok(());
    }
    let mut snapshot = db::seed_snapshot();
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启初始化事务失败：{error}")))?;
    let (deletes, _) = persist(&tx, &mut snapshot).await?;
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交初始化事务失败：{error}")))?;
    if !deletes.is_empty() {
        let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(deletes)).await;
    }
    Ok(())
}

pub async fn ping(pool: &Pool) -> Result<(), ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    client
        .query_one("SELECT 1", &[])
        .await
        .map_err(|error| internal(format!("Postgres 健康检查失败：{error}")))?;
    Ok(())
}

async fn load_with_client(client: &impl GenericClient) -> Result<(i64, Snapshot), ApiError> {
    let mut snapshot = Snapshot {
        users: parse_rows(
            &client
                .query("SELECT data FROM users", &[])
                .await
                .map_err(read_err)?,
        )?,
        groups: parse_rows(
            &client
                .query("SELECT data FROM platform_groups", &[])
                .await
                .map_err(read_err)?,
        )?,
        platforms: parse_rows(
            &client
                .query("SELECT data FROM platforms", &[])
                .await
                .map_err(read_err)?,
        )?,
        projects: parse_rows(
            &client
                .query("SELECT data FROM projects", &[])
                .await
                .map_err(read_err)?,
        )?,
        iterations: parse_rows(
            &client
                .query("SELECT data FROM iterations", &[])
                .await
                .map_err(read_err)?,
        )?,
        requirements: parse_rows(
            &client
                .query("SELECT data FROM requirements", &[])
                .await
                .map_err(read_err)?,
        )?,
        skills: parse_rows(
            &client
                .query("SELECT data FROM skills", &[])
                .await
                .map_err(read_err)?,
        )?,
        ..Default::default()
    };
    snapshot.ensure_projects();
    let revision: i64 = client
        .query_opt(
            "SELECT value FROM workbench_meta WHERE key = 'revision'",
            &[],
        )
        .await
        .map_err(read_err)?
        .and_then(|row| row.get::<_, String>(0).parse::<i64>().ok())
        .unwrap_or(0);
    snapshot.revision = revision;
    Ok((revision, snapshot))
}

fn read_err(error: tokio_postgres::Error) -> ApiError {
    internal(format!("读取 Postgres 状态失败：{error}"))
}

/// 按内容哈希对 (id,data,hash) 表做增量 upsert：未变化的行整体跳过。
async fn save_hashed_pg<T: serde::Serialize>(
    client: &impl GenericClient,
    table: &str,
    items: &[T],
) -> Result<(), ApiError> {
    if items.is_empty() {
        return Ok(());
    }
    let mut existing: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for row in client
        .query(&format!("SELECT id, hash FROM {table}"), &[])
        .await
        .map_err(read_err)?
    {
        let id: String = row.get(0);
        let hash: Option<String> = row.get(1);
        if let Some(hash) = hash {
            existing.insert(id, hash);
        }
    }
    let sql = format!(
        "INSERT INTO {table}(id,data,hash) VALUES($1,$2,$3) ON CONFLICT(id) DO UPDATE SET data=excluded.data, hash=excluded.hash"
    );
    for item in items {
        let data = serde_json::to_value(item).unwrap_or(Value::Null);
        let id = data
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let text = serde_json::to_string(item).unwrap_or_default();
        let hash = db::hash_str(&text);
        if existing
            .get(&id)
            .map(|stored| stored == &hash)
            .unwrap_or(false)
        {
            continue;
        }
        client
            .execute(&sql, &[&id, &data, &hash])
            .await
            .map_err(write_err)?;
    }
    Ok(())
}

pub async fn list_users(pool: &Pool) -> Result<Vec<User>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    parse_rows(
        &client
            .query("SELECT data FROM users", &[])
            .await
            .map_err(read_err)?,
    )
}

pub async fn is_revoked(pool: &Pool, jti: &str, now: i64) -> Result<bool, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_opt(
            "SELECT 1 FROM revoked_tokens WHERE jti = $1 AND expires_at > $2",
            &[&jti, &now],
        )
        .await
        .map_err(|error| internal(format!("查询吊销表失败：{error}")))?;
    Ok(row.is_some())
}

pub async fn find_user(pool: &Pool, id: &str) -> Result<Option<User>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_opt("SELECT data FROM users WHERE id = $1", &[&id])
        .await
        .map_err(read_err)?;
    match row {
        Some(row) => {
            let value: Value = row.get(0);
            let user: User = serde_json::from_value(value)
                .map_err(|error| internal(format!("解析用户数据失败：{error}")))?;
            Ok(Some(user))
        }
        None => Ok(None),
    }
}

pub async fn artifact_content(pool: &Pool, id: &str) -> Result<Option<String>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_opt("SELECT data FROM artifact_contents WHERE id = $1", &[&id])
        .await
        .map_err(read_err)?;
    drop(client);
    let Some(row) = row else {
        return Ok(None);
    };
    let data: Value = row.get(0);
    if let Some(name) = data.get("blob").and_then(Value::as_str) {
        let dir = db::blob_dir().ok_or_else(|| {
            internal("附件正文存储在外部对象目录，但未配置 WORKBENCH_BLOB_DIR")
        })?;
        let safe_name = db::blob_safe_name(name);
        let content = tokio::fs::read_to_string(dir.join(safe_name))
            .await
            .map_err(|error| internal(format!("读取附件对象文件失败：{error}")))?;
        return Ok(Some(content));
    }
    let parsed: ArtifactContent = serde_json::from_value(data)
        .map_err(|error| internal(format!("解析附件正文失败：{error}")))?;
    Ok(Some(parsed.content))
}

pub async fn load(pool: &Pool) -> Result<(i64, Snapshot), ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    // 种子初始化只在 pg::init 启动时做一次，读路径不再每次查用户数。
    load_with_client(&client).await
}

/// 按差异把快照写进规范化表：只 upsert 变化行、删除消失行，附件正文按增量队列单行读写。
/// 返回 `(待删除旧 Blob 路径, 本次新写孤儿 Blob 路径)`。
async fn persist(
    client: &impl GenericClient,
    snapshot: &mut Snapshot,
) -> Result<(Vec<std::path::PathBuf>, Vec<std::path::PathBuf>), ApiError> {
    let mut post_commit_deletes = Vec::new();
    let mut created_blobs = Vec::new();
    let blob_dir = db::blob_dir();
    snapshot.revision += 1;
    // 实体表按内容哈希增量写：未变化的行跳过，避免每次改动整表重写。
    save_hashed_pg(client, "users", &snapshot.users).await?;
    save_hashed_pg(client, "platform_groups", &snapshot.groups).await?;
    save_hashed_pg(client, "platforms", &snapshot.platforms).await?;
    save_hashed_pg(client, "projects", &snapshot.projects).await?;
    save_hashed_pg(client, "iterations", &snapshot.iterations).await?;
    save_hashed_pg(client, "skills", &snapshot.skills).await?;

    // 删除已不在快照里的需求（连同其通知与附件）。
    let kept: Vec<String> = snapshot
        .requirements
        .iter()
        .map(|item| item.id.clone())
        .collect();
    let removed_rows = client
        .query(
            "SELECT data FROM requirements WHERE NOT (id = ANY($1))",
            &[&kept],
        )
        .await
        .map_err(read_err)?;
    for row in removed_rows {
        let value: Value = row.get(0);
        if let Ok(req) = serde_json::from_value::<Requirement>(value) {
            for artifact in &req.artifacts {
                client
                    .execute("DELETE FROM artifact_contents WHERE id = $1", &[&artifact.id])
                    .await
                    .map_err(write_err)?;
                if let Some(dir) = &blob_dir {
                    post_commit_deletes.push(dir.join(db::blob_safe_name(&artifact.id)));
                }
            }
        }
    }
    client
        .execute(
            "DELETE FROM notifications WHERE requirement_id IS NOT NULL AND NOT (requirement_id = ANY($1))",
            &[&kept],
        )
        .await
        .map_err(write_err)?;
    client
        .execute(
            "DELETE FROM requirements WHERE NOT (id = ANY($1))",
            &[&kept],
        )
        .await
        .map_err(write_err)?;

    // requirements：用内容哈希跳过未变行。
    let existing: std::collections::HashMap<String, String> = {
        let mut map = std::collections::HashMap::new();
        for row in client
            .query("SELECT id, hash FROM requirements", &[])
            .await
            .map_err(read_err)?
        {
            let id: String = row.get(0);
            let hash: Option<String> = row.get(1);
            if let Some(hash) = hash {
                map.insert(id, hash);
            }
        }
        map
    };
    for item in &snapshot.requirements {
        let data = serde_json::to_value(item).unwrap_or(Value::Null);
        let text = serde_json::to_string(item).unwrap_or_default();
        let hash = db::hash_str(&text);
        if existing
            .get(&item.id)
            .map(|stored| stored == &hash)
            .unwrap_or(false)
        {
            continue;
        }
        client
            .execute(
                "INSERT INTO requirements(id,iteration_id,code,status,data,updated_at,hash)
                 VALUES($1,$2,$3,$4,$5,$6,$7)
                 ON CONFLICT(id) DO UPDATE SET iteration_id=excluded.iteration_id, code=excluded.code, status=excluded.status, data=excluded.data, updated_at=excluded.updated_at, hash=excluded.hash",
                &[&item.id, &item.iteration_id, &item.code, &item.status, &data, &item.updated_at, &hash],
            )
            .await
            .map_err(write_err)?;
    }

    // 附件正文：仅按本次事务增量队列单行读写；外置 Blob 原子落盘并传播错误，删除延后到 COMMIT 后。
    for deleted_id in snapshot.pending_artifact_deletes.drain(..) {
        client
            .execute("DELETE FROM artifact_contents WHERE id = $1", &[&deleted_id])
            .await
            .map_err(write_err)?;
        if let Some(dir) = &blob_dir {
            post_commit_deletes.push(dir.join(db::blob_safe_name(&deleted_id)));
        }
    }
    for item in snapshot.pending_artifact_writes.drain(..) {
        let data = match &blob_dir {
            Some(dir) => {
                let name = db::blob_safe_name(&item.id);
                let dir_clone = dir.clone();
                let name_clone = name.clone();
                let bytes = item.content.into_bytes();
                tokio::task::spawn_blocking(move || {
                    db::write_blob_atomic(&dir_clone, &name_clone, &bytes)
                })
                .await
                .map_err(|error| internal(format!("写对象文件线程失败：{error}")))?
                .map_err(|error| internal(format!("写对象文件失败：{error}")))?;
                created_blobs.push(dir.join(&name));
                serde_json::json!({ "blob": name })
            }
            None => serde_json::to_value(&item).unwrap_or(Value::Null),
        };
        client
            .execute(
                "INSERT INTO artifact_contents(id,data) VALUES($1,$2) ON CONFLICT(id) DO UPDATE SET data=excluded.data",
                &[&item.id, &data],
            )
            .await
            .map_err(write_err)?;
    }

    for (user_id, requirement_id) in snapshot.pending_read_notifications.drain(..) {
        client
            .execute(
                "UPDATE notifications SET read = true WHERE user_id = $1 AND requirement_id = $2 AND read = false",
                &[&user_id, &requirement_id],
            )
            .await
            .map_err(write_err)?;
    }

    // 追加事件 / 通知。
    for event in snapshot.pending_events.drain(..) {
        client
            .execute(
                "INSERT INTO events(at,actor_id,type,requirement_id,iteration_id,payload) VALUES($1,$2,$3,$4,$5,$6)",
                &[&crate::now_iso(), &event.actor_id, &event.kind, &event.requirement_id, &event.iteration_id, &event.payload],
            )
            .await
            .map_err(write_err)?;
    }
    for notification in snapshot.pending_notifications.drain(..) {
        client
            .execute(
                "INSERT INTO notifications(user_id,at,type,requirement_id,title,body,read) VALUES($1,$2,$3,$4,$5,$6,false)",
                &[&notification.user_id, &crate::now_iso(), &notification.kind, &notification.requirement_id, &notification.title, &notification.body],
            )
            .await
            .map_err(write_err)?;
    }

    client
        .execute(
            "INSERT INTO workbench_meta(key,value) VALUES('revision',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            &[&snapshot.revision.to_string()],
        )
        .await
        .map_err(write_err)?;
    prune_append_only_tables_pg(client).await?;
    Ok((post_commit_deletes, created_blobs))
}

async fn prune_append_only_tables_pg(client: &impl GenericClient) -> Result<(), ApiError> {
    let overflow_row = client
        .query_one(
            "SELECT COUNT(*) FROM (
                 SELECT user_id FROM notifications WHERE read = true
                 GROUP BY user_id HAVING COUNT(*) > 500
             ) AS overflow",
            &[],
        )
        .await
        .map_err(read_err)?;
    let overflow: i64 = overflow_row.get(0);
    if overflow > 0 {
        client
            .execute(
                "DELETE FROM notifications WHERE read = true AND id IN (
                     SELECT id FROM (
                         SELECT id, ROW_NUMBER() OVER (
                             PARTITION BY user_id ORDER BY id DESC
                         ) AS position
                         FROM notifications WHERE read = true
                     ) AS ranked WHERE position > 500
                 )",
                &[],
            )
            .await
            .map_err(write_err)?;
    }
    client
        .execute(
            "DELETE FROM events WHERE id <= (SELECT COALESCE(MAX(id), 0) FROM events) - 20000",
            &[],
        )
        .await
        .map_err(write_err)?;
    client
        .execute(
            "DELETE FROM webhook_deliveries WHERE ctid IN (
                 SELECT ctid FROM webhook_deliveries
                 ORDER BY seen_at DESC
                 OFFSET 20000
             )",
            &[],
        )
        .await
        .map_err(write_err)?;
    Ok(())
}

fn write_err(error: tokio_postgres::Error) -> ApiError {
    internal(format!("写入 Postgres 状态失败：{error}"))
}

pub async fn mutate<T, F>(
    pool: &Pool,
    action: F,
) -> Result<(T, Vec<crate::dingtalk::WorkNotice>), ApiError>
where
    T: Send,
    F: FnOnce(&mut Snapshot) -> Result<T, ApiError> + Send,
{
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    // 事务级 advisory lock：串行化写入，Transaction 提交或 Drop 自动 ROLLBACK 释放。
    tx.execute("SELECT pg_advisory_xact_lock(7071)", &[])
        .await
        .map_err(|error| internal(format!("获取写锁失败：{error}")))?;
    let (_, mut snapshot) = load_with_client(&tx).await?;
    let result = action(&mut snapshot)?;
    let notices = std::mem::take(&mut snapshot.pending_work_notices);
    let (post_commit_deletes, created_blobs) = persist(&tx, &mut snapshot).await?;
    if let Err(error) = tx.commit().await {
        if !created_blobs.is_empty() {
            let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(created_blobs)).await;
        }
        return Err(internal(format!("提交事务失败：{error}")));
    }
    if !post_commit_deletes.is_empty() {
        let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(post_commit_deletes)).await;
    }
    Ok((result, notices))
}

pub async fn read_state_bundle(
    pool: &Pool,
    user_id: &str,
) -> Result<(Snapshot, Vec<Notification>, i64, i64), ApiError> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()
        .await
        .map_err(|error| internal(format!("开启只读事务失败：{error}")))?;
    let (_, snapshot) = load_with_client(&tx).await?;
    let rows = tx
        .query(
            "SELECT id,user_id,at,type,requirement_id,title,body,read FROM notifications WHERE user_id=$1 ORDER BY id DESC LIMIT 500",
            &[&user_id],
        )
        .await
        .map_err(read_err)?;
    let notifications = rows
        .iter()
        .map(|row| Notification {
            id: row.get(0),
            user_id: row.get(1),
            at: row.get(2),
            kind: row.get(3),
            requirement_id: row.get(4),
            title: row.get(5),
            body: row.get(6),
            read: row.get(7),
        })
        .collect();
    let wm_row = tx
        .query_one(
            "SELECT COUNT(*) FILTER (WHERE read = false), COALESCE(MAX(id), 0) FROM notifications WHERE user_id = $1",
            &[&user_id],
        )
        .await
        .map_err(read_err)?;
    let unread: i64 = wm_row.get(0);
    let latest: i64 = wm_row.get(1);
    tx.commit()
        .await
        .map_err(|error| internal(format!("结束只读事务失败：{error}")))?;
    Ok((snapshot, notifications, unread, latest))
}

pub async fn select_project_row(
    pool: &Pool,
    user_id: &str,
    project_id: &str,
) -> Result<(Project, i64), ApiError> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    let proj_row = tx
        .query_opt("SELECT data FROM projects WHERE id = $1", &[&project_id])
        .await
        .map_err(read_err)?
        .ok_or_else(|| ApiError::not_found("项目不存在"))?;
    let project: Project = serde_json::from_value(proj_row.get(0))
        .map_err(|error| internal(format!("解析项目失败：{error}")))?;
    if project.archived {
        return Err(ApiError::conflict("项目已归档，无法设为当前项目"));
    }
    let user_row = tx
        .query_opt("SELECT data FROM users WHERE id = $1 FOR UPDATE", &[&user_id])
        .await
        .map_err(read_err)?
        .ok_or_else(|| ApiError::not_found("用户不存在"))?;
    let mut user: User = serde_json::from_value(user_row.get(0))
        .map_err(|error| internal(format!("解析用户失败：{error}")))?;
    let iterations: Vec<Iteration> = parse_rows(
        &tx.query("SELECT data FROM iterations", &[])
            .await
            .map_err(read_err)?,
    )?;
    let same_project = user
        .current_iteration_id
        .as_deref()
        .and_then(|id| iterations.iter().find(|item| item.id == id))
        .filter(|iteration| {
            !iteration.archived && iteration.project_id.as_deref() == Some(project.id.as_str())
        })
        .is_some();
    user.current_project_id = Some(project.id.clone());
    if !same_project {
        user.current_iteration_id = iterations
            .iter()
            .filter(|iteration| {
                !iteration.archived && iteration.project_id.as_deref() == Some(project.id.as_str())
            })
            .max_by(|left, right| left.code.cmp(&right.code))
            .map(|iteration| iteration.id.clone());
    }
    let data = serde_json::to_value(&user).unwrap_or(Value::Null);
    let hash = db::hash_str(&serde_json::to_string(&user).unwrap_or_default());
    tx.execute(
        "UPDATE users SET data = $1, hash = $2 WHERE id = $3",
        &[&data, &hash, &user.id],
    )
    .await
    .map_err(write_err)?;
    let rev_row = tx
        .query_one(
            "INSERT INTO workbench_meta(key, value) VALUES('revision', '1')
             ON CONFLICT(key) DO UPDATE SET value = ((workbench_meta.value::BIGINT) + 1)::TEXT
             RETURNING value",
            &[],
        )
        .await
        .map_err(write_err)?;
    let next_rev: i64 = rev_row.get::<_, String>(0).parse().unwrap_or(1);
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交事务失败：{error}")))?;
    Ok((project, next_rev))
}

pub async fn select_iteration_row(
    pool: &Pool,
    user_id: &str,
    reference: &str,
) -> Result<(Iteration, i64), ApiError> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    let iterations: Vec<Iteration> = parse_rows(
        &tx.query("SELECT data FROM iterations", &[])
            .await
            .map_err(read_err)?,
    )?;
    let iteration = iterations
        .iter()
        .find(|item| item.id == reference || item.code.eq_ignore_ascii_case(reference))
        .cloned()
        .ok_or_else(|| ApiError::not_found("迭代不存在"))?;
    if iteration.archived {
        return Err(ApiError::conflict("迭代已归档，无法设为当前迭代"));
    }
    let user_row = tx
        .query_opt("SELECT data FROM users WHERE id = $1 FOR UPDATE", &[&user_id])
        .await
        .map_err(read_err)?
        .ok_or_else(|| ApiError::not_found("用户不存在"))?;
    let mut user: User = serde_json::from_value(user_row.get(0))
        .map_err(|error| internal(format!("解析用户失败：{error}")))?;
    user.current_iteration_id = Some(iteration.id.clone());
    if iteration.project_id.is_some() {
        user.current_project_id = iteration.project_id.clone();
    }
    let data = serde_json::to_value(&user).unwrap_or(Value::Null);
    let hash = db::hash_str(&serde_json::to_string(&user).unwrap_or_default());
    tx.execute(
        "UPDATE users SET data = $1, hash = $2 WHERE id = $3",
        &[&data, &hash, &user.id],
    )
    .await
    .map_err(write_err)?;
    let rev_row = tx
        .query_one(
            "INSERT INTO workbench_meta(key, value) VALUES('revision', '1')
             ON CONFLICT(key) DO UPDATE SET value = ((workbench_meta.value::BIGINT) + 1)::TEXT
             RETURNING value",
            &[],
        )
        .await
        .map_err(write_err)?;
    let next_rev: i64 = rev_row.get::<_, String>(0).parse().unwrap_or(1);
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交事务失败：{error}")))?;
    Ok((iteration, next_rev))
}

pub async fn record_skill_use_row(
    pool: &Pool,
    actor: &User,
    skill_id: &str,
) -> Result<u64, ApiError> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    let row = tx
        .query_opt("SELECT data FROM skills WHERE id = $1 FOR UPDATE", &[&skill_id])
        .await
        .map_err(read_err)?
        .ok_or_else(|| ApiError::not_found("技能不存在"))?;
    let mut skill: Skill = serde_json::from_value(row.get(0))
        .map_err(|error| internal(format!("解析技能失败：{error}")))?;
    if !crate::domain::skill_visible_to(&skill, actor) {
        return Err(ApiError::not_found("技能不存在"));
    }
    skill.usage_count = skill.usage_count.saturating_add(1);
    let data = serde_json::to_value(&skill).unwrap_or(Value::Null);
    let hash = db::hash_str(&serde_json::to_string(&skill).unwrap_or_default());
    tx.execute(
        "UPDATE skills SET data = $1, hash = $2 WHERE id = $3",
        &[&data, &hash, &skill.id],
    )
    .await
    .map_err(write_err)?;
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交事务失败：{error}")))?;
    Ok(skill.usage_count)
}

pub async fn update_requirement_document_row(
    pool: &Pool,
    actor: &User,
    reference: &str,
    input: crate::domain::DocumentInput,
) -> Result<(Requirement, Vec<crate::dingtalk::WorkNotice>), ApiError> {
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    let mut target: Option<(Requirement, Option<String>)> = None;
    if let Some(row) = tx
        .query_opt("SELECT data, hash FROM requirements WHERE id = $1 FOR UPDATE", &[&reference])
        .await
        .map_err(read_err)?
    {
        let req: Requirement = serde_json::from_value(row.get(0))
            .map_err(|error| internal(format!("解析需求失败：{error}")))?;
        target = Some((req, row.get(1)));
    } else if let Some(row) = tx
        .query_opt(
            "SELECT data, hash FROM requirements WHERE LOWER(code) = LOWER($1) FOR UPDATE",
            &[&reference],
        )
        .await
        .map_err(read_err)?
    {
        let req: Requirement = serde_json::from_value(row.get(0))
            .map_err(|error| internal(format!("解析需求失败：{error}")))?;
        target = Some((req, row.get(1)));
    } else {
        for row in tx
            .query("SELECT data, hash FROM requirements", &[])
            .await
            .map_err(read_err)?
        {
            if let Ok(req) = serde_json::from_value::<Requirement>(row.get(0)) {
                if req.id == reference || req.code == reference {
                    target = Some((req, row.get(1)));
                    break;
                }
            }
        }
    }
    let (mut req, old_hash) = target.ok_or_else(|| ApiError::not_found("需求不存在"))?;
    let (event, notifications) = crate::domain::apply_document_update(&mut req, actor, input)?;
    let data = serde_json::to_value(&req).unwrap_or(Value::Null);
    let new_hash = db::hash_str(&serde_json::to_string(&req).unwrap_or_default());
    let affected = match old_hash {
        Some(prev) => tx
            .execute(
                "UPDATE requirements SET data = $1, updated_at = $2, hash = $3 WHERE id = $4 AND (hash IS NULL OR hash = $5)",
                &[&data, &req.updated_at, &new_hash, &req.id, &prev],
            )
            .await
            .map_err(write_err)?,
        None => tx
            .execute(
                "UPDATE requirements SET data = $1, updated_at = $2, hash = $3 WHERE id = $4 AND hash IS NULL",
                &[&data, &req.updated_at, &new_hash, &req.id],
            )
            .await
            .map_err(write_err)?,
    };
    if affected == 0 {
        return Err(ApiError::conflict("需求已被并发修改，请重试"));
    }
    let now = crate::now_iso();
    tx.execute(
        "INSERT INTO events(at,actor_id,type,requirement_id,iteration_id,payload) VALUES($1,$2,$3,$4,$5,$6)",
        &[&now, &event.actor_id, &event.kind, &event.requirement_id, &event.iteration_id, &event.payload],
    )
    .await
    .map_err(write_err)?;
    for notification in notifications {
        tx.execute(
            "INSERT INTO notifications(user_id,at,type,requirement_id,title,body,read) VALUES($1,$2,$3,$4,$5,$6,false)",
            &[&notification.user_id, &now, &notification.kind, &notification.requirement_id, &notification.title, &notification.body],
        )
        .await
        .map_err(write_err)?;
    }
    tx.execute(
        "INSERT INTO workbench_meta(key, value) VALUES('revision', '1')
         ON CONFLICT(key) DO UPDATE SET value = ((workbench_meta.value::BIGINT) + 1)::TEXT",
        &[],
    )
    .await
    .map_err(write_err)?;
    tx.commit()
        .await
        .map_err(|error| internal(format!("提交事务失败：{error}")))?;
    Ok((req, Vec::new()))
}

pub async fn mutate_webhook_delivery_row<F>(
    pool: &Pool,
    delivery: &str,
    action: F,
) -> Result<Option<(Value, Vec<crate::dingtalk::WorkNotice>)>, ApiError>
where
    F: FnOnce(&mut Snapshot) -> Result<Value, ApiError> + Send,
{
    let mut client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let tx = client
        .transaction()
        .await
        .map_err(|error| internal(format!("开启事务失败：{error}")))?;
    tx.batch_execute("SET LOCAL lock_timeout = '10s'; SET LOCAL statement_timeout = '20s';")
        .await
        .map_err(|error| internal(format!("设置事务超时失败：{error}")))?;
    tx.execute("SELECT pg_advisory_xact_lock(7071)", &[])
        .await
        .map_err(|error| internal(format!("获取写锁失败：{error}")))?;
    if !delivery.is_empty() {
        let inserted = tx
            .execute(
                "INSERT INTO webhook_deliveries(delivery, seen_at) VALUES($1, $2) ON CONFLICT (delivery) DO NOTHING",
                &[&delivery, &crate::now_iso()],
            )
            .await
            .map_err(write_err)?;
        if inserted == 0 {
            tx.commit()
                .await
                .map_err(|error| internal(format!("提交事务失败：{error}")))?;
            return Ok(None);
        }
    }
    let (_, mut snapshot) = load_with_client(&tx).await?;
    let value = action(&mut snapshot)?;
    let notices = std::mem::take(&mut snapshot.pending_work_notices);
    let (post_commit_deletes, created_blobs) = persist(&tx, &mut snapshot).await?;
    if let Err(error) = tx.commit().await {
        if !created_blobs.is_empty() {
            let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(created_blobs)).await;
        }
        return Err(internal(format!("提交事务失败：{error}")));
    }
    if !post_commit_deletes.is_empty() {
        let _ = tokio::task::spawn_blocking(move || db::cleanup_blob_files(post_commit_deletes)).await;
    }
    Ok(Some((value, notices)))
}

pub async fn notifications_for(
    pool: &Pool,
    user_id: &str,
    limit: usize,
) -> Result<Vec<Notification>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let rows = client
        .query(
            "SELECT id,user_id,at,type,requirement_id,title,body,read FROM notifications WHERE user_id=$1 ORDER BY id DESC LIMIT $2",
            &[&user_id, &(limit as i64)],
        )
        .await
        .map_err(read_err)?;
    Ok(rows
        .iter()
        .map(|row| Notification {
            id: row.get(0),
            user_id: row.get(1),
            at: row.get(2),
            kind: row.get(3),
            requirement_id: row.get(4),
            title: row.get(5),
            body: row.get(6),
            read: row.get(7),
        })
        .collect())
}

pub async fn unread_notifications(pool: &Pool, user_id: &str) -> Result<i64, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_one(
            "SELECT COUNT(*) FROM notifications WHERE user_id=$1 AND read=false",
            &[&user_id],
        )
        .await
        .map_err(read_err)?;
    Ok(row.get(0))
}

pub async fn mark_notifications_read(
    pool: &Pool,
    user_id: &str,
    ids: Option<&[i64]>,
) -> Result<(), ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    match ids {
        Some(list) => {
            client
                .execute(
                    "UPDATE notifications SET read=true WHERE user_id=$1 AND id = ANY($2)",
                    &[&user_id, &list.to_vec()],
                )
                .await
                .map_err(write_err)?;
        }
        None => {
            client
                .execute(
                    "UPDATE notifications SET read=true WHERE user_id=$1",
                    &[&user_id],
                )
                .await
                .map_err(write_err)?;
        }
    }
    Ok(())
}

pub async fn events_since(pool: &Pool, since: i64, limit: usize) -> Result<Vec<Event>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let rows = client
        .query(
            "SELECT id,at,actor_id,type,requirement_id,iteration_id,payload FROM events WHERE id > $1 ORDER BY id LIMIT $2",
            &[&since, &(limit as i64)],
        )
        .await
        .map_err(read_err)?;
    Ok(rows
        .iter()
        .map(|row| Event {
            id: row.get(0),
            at: row.get(1),
            actor_id: row.get(2),
            kind: row.get(3),
            requirement_id: row.get(4),
            iteration_id: row.get(5),
            payload: row.get(6),
        })
        .collect())
}

pub async fn load_revoked(pool: &Pool) -> Result<Vec<(String, i64)>, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let rows = client
        .query("SELECT jti, expires_at FROM revoked_tokens", &[])
        .await
        .map_err(|error| internal(format!("读取吊销表失败：{error}")))?;
    Ok(rows
        .iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, i64>(1)))
        .collect())
}

pub async fn insert_revoked(pool: &Pool, jti: &str, expires_at: i64) -> Result<(), ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    client
        .execute(
            "INSERT INTO revoked_tokens(jti, expires_at) VALUES($1, $2) ON CONFLICT (jti) DO UPDATE SET expires_at = excluded.expires_at",
            &[&jti, &expires_at],
        )
        .await
        .map_err(|error| internal(format!("写入吊销表失败：{error}")))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    client
        .execute("DELETE FROM revoked_tokens WHERE expires_at <= $1", &[&now])
        .await
        .map_err(|error| internal(format!("清理吊销表失败：{error}")))?;
    Ok(())
}

pub async fn revision(pool: &Pool) -> Result<i64, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_opt(
            "SELECT value FROM workbench_meta WHERE key = 'revision'",
            &[],
        )
        .await
        .map_err(|error| internal(format!("读取修订号失败：{error}")))?;
    Ok(row
        .and_then(|row| row.get::<_, String>(0).parse::<i64>().ok())
        .unwrap_or(0))
}

pub async fn notification_watermark(pool: &Pool, user_id: &str) -> Result<(i64, i64), ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_one(
            "SELECT COUNT(*) FILTER (WHERE read = false), COALESCE(MAX(id), 0) FROM notifications WHERE user_id = $1",
            &[&user_id],
        )
        .await
        .map_err(|error| internal(format!("读取通知水位失败：{error}")))?;
    Ok((row.get::<_, i64>(0), row.get::<_, i64>(1)))
}

pub async fn latest_event_id(pool: &Pool) -> Result<i64, ApiError> {
    let client = pool
        .get()
        .await
        .map_err(|error| internal(format!("获取 Postgres 连接失败：{error}")))?;
    let row = client
        .query_one("SELECT COALESCE(MAX(id), 0) FROM events", &[])
        .await
        .map_err(|error| internal(format!("读取事件水位失败：{error}")))?;
    Ok(row.get::<_, i64>(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_recycling_method_cleans_connection_state() {
        let cfg = pool_manager_config();
        assert!(matches!(
            cfg.recycling_method,
            RecyclingMethod::Custom(ref sql)
                if sql.starts_with("ROLLBACK") && !sql.contains("DISCARD ALL")
        ));
    }

    #[tokio::test]
    #[ignore = "需要 TEST_DATABASE_URL 指向真实 Postgres 实例（CI server-postgres 任务会运行）"]
    async fn cancelled_mutate_future_does_not_deadlock_next_write() {
        let url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL must be set");
        let pool = open(&url).unwrap();
        init(&pool).await.unwrap();

        // 用另一连接锁住 workbench_meta，保证 mutate 在拿到 pg_advisory_xact_lock(7071)
        // 并发送信号后卡在 persist()，此时再 abort 才能真实验证断连/超时不死锁全局写锁。
        let mut blocker = pool.get().await.unwrap();
        let tx_block = blocker.transaction().await.unwrap();
        tx_block
            .batch_execute("LOCK TABLE workbench_meta IN EXCLUSIVE MODE")
            .await
            .unwrap();

        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
        let pool_clone = pool.clone();
        let task = tokio::spawn(async move {
            let mut tx_opt = Some(locked_tx);
            let _ = mutate(&pool_clone, |snap| {
                snap.revision += 0;
                if let Some(sender) = tx_opt.take() {
                    let _ = sender.send(());
                }
                Ok(())
            })
            .await;
        });

        tokio::time::timeout(std::time::Duration::from_secs(5), locked_rx)
            .await
            .expect("mutate never acquired advisory lock 7071")
            .unwrap();
        // 给 persist() 一点时间进入等待 workbench_meta 锁状态，再中止 Future
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        task.abort();
        let _ = task.await;
        tx_block.rollback().await.unwrap();
        drop(blocker);

        // 下一次写入必须正常获得锁并完成，不会永久死锁。
        let res = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            mutate(&pool, |snap| Ok(snap.revision)),
        )
        .await
        .expect("mutate timed out (deadlocked)");
        assert!(res.is_ok());
    }
}
