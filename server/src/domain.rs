use crate::db::Snapshot;
use crate::models::*;
use crate::schedule;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // 5xx 可能包含数据库/上游细节，只写日志，不回传客户端。
        if self.status.is_server_error() {
            tracing::error!("internal error: {}", self.message);
            return (
                self.status,
                Json(json!({ "error": "服务端内部错误，请稍后重试" })),
            )
                .into_response();
        }
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(error: rusqlite::Error) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("数据库错误：{error}"),
        )
    }
}

pub fn require_plan(actor: &User, what: &str) -> Result<(), ApiError> {
    if !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 没有{}权限（需要负责人/管理员身份）",
            actor.name, what
        )));
    }
    Ok(())
}

fn user_name(snap: &Snapshot, id: &str) -> String {
    snap.user(id)
        .map(|user| user.name.clone())
        .unwrap_or_else(|| id.to_string())
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        STATUS_DRAFT => "草稿",
        STATUS_CREATING => "创建中",
        STATUS_CREATE_FAILED => "创建失败",
        STATUS_BACKLOG => "已暂缓",
        STATUS_PUBLISHED => "已发布",
        STATUS_IN_PROGRESS => "开发中",
        STATUS_DEV_DONE => "待测试",
        STATUS_TESTING => "测试中",
        STATUS_TEST_FAILED => "测试不通过",
        STATUS_TEST_PASSED => "测试通过",
        STATUS_FROZEN => "已冻结",
        STATUS_RELEASED => "已上线",
        STATUS_DONE => "已完成",
        STATUS_CANCELLED => "已取消",
        _ => "未知状态",
    }
}

fn validate_date(value: Option<&str>, label: &str) -> Result<String, ApiError> {
    let text = value.unwrap_or_default().trim();
    if text.is_empty() {
        return Ok(String::new());
    }
    if chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_err() {
        return Err(ApiError::bad(format!("{label}格式应为 YYYY-MM-DD")));
    }
    Ok(text.to_string())
}

fn validate_short_text(value: &str, label: &str, max_chars: usize) -> Result<String, ApiError> {
    let text = value.trim().to_string();
    if text.chars().count() > max_chars {
        return Err(ApiError::bad(format!("{label}长度不能超过 {max_chars}")));
    }
    if text.chars().any(char::is_control) {
        return Err(ApiError::bad(format!("{label}不能包含控制字符")));
    }
    Ok(text)
}

fn validate_long_text(value: &str, label: &str, max_chars: usize) -> Result<String, ApiError> {
    let text = value.trim().to_string();
    if text.chars().count() > max_chars {
        return Err(ApiError::bad(format!("{label}长度不能超过 {max_chars}")));
    }
    if text
        .chars()
        .any(|ch| ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t')
    {
        return Err(ApiError::bad(format!("{label}不能包含控制字符")));
    }
    Ok(text)
}

fn active_platforms(snap: &Snapshot) -> Vec<&Platform> {
    let active_groups: HashSet<&str> = snap
        .groups
        .iter()
        .filter(|group| group.active)
        .map(|group| group.id.as_str())
        .collect();
    snap.platforms
        .iter()
        .filter(|platform| platform.active && active_groups.contains(platform.group_id.as_str()))
        .collect()
}

#[cfg(test)]
pub fn default_platform_ids(snap: &Snapshot, actor: &User) -> Vec<String> {
    let active = active_platforms(snap);
    let active_ids: HashSet<&str> = active.iter().map(|platform| platform.id.as_str()).collect();
    let scoped: Vec<String> = actor
        .active_platform_ids
        .iter()
        .filter(|id| active_ids.contains(id.as_str()))
        .cloned()
        .collect();
    if !scoped.is_empty() {
        return scoped;
    }
    let owned: Vec<String> = actor
        .platforms
        .iter()
        .filter(|id| active_ids.contains(id.as_str()))
        .cloned()
        .collect();
    if !owned.is_empty() {
        return owned;
    }
    // 没有任何偏好时取每个活跃平台组里排第一的平台（组按顺序，最多两个），
    // 不写死演示环境的平台 id，也不依赖平台在库里的存储顺序。
    let mut best: Vec<(&PlatformGroup, &Platform)> = Vec::new();
    for platform in active {
        let Some(group) = snap
            .groups
            .iter()
            .find(|group| group.id == platform.group_id)
        else {
            continue;
        };
        match best.iter_mut().find(|(known, _)| known.id == group.id) {
            Some((_, current)) if current.order <= platform.order => {}
            Some((_, current)) => *current = platform,
            None => best.push((group, platform)),
        }
    }
    best.sort_by_key(|(group, _)| group.order);
    best.into_iter()
        .take(2)
        .map(|(_, platform)| platform.id.clone())
        .collect()
}

// 通知里展示平台时用中文简称（如「交易服务端」），不要把内部 id（trade-server）塞给用户。
fn platform_display_name(snap: &Snapshot, platform_id: &str) -> String {
    snap.platforms
        .iter()
        .find(|platform| platform.id == platform_id)
        .map(|platform| platform.short_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| platform_id.to_string())
}

fn next_code(snap: &Snapshot, iteration: &Iteration) -> String {
    let prefix = format!("{}-", iteration.short_code);
    let mut max = 0u32;
    for requirement in &snap.requirements {
        if requirement.iteration_id != iteration.id {
            continue;
        }
        if let Some(rest) = requirement.code.strip_prefix(&prefix) {
            if let Ok(value) = rest.parse::<u32>() {
                max = max.max(value);
            }
        }
    }
    format!("{}{:03}", prefix, max + 1)
}

fn unique_short_code(snap: &Snapshot, code: &str) -> String {
    let derived = code
        .split('-')
        .next_back()
        .unwrap_or(code)
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>()
        .to_uppercase();
    let derived = if derived.is_empty() {
        "S".to_string()
    } else {
        derived
    };
    let mut short = derived.clone();
    let mut index = 2;
    while snap
        .iterations
        .iter()
        .any(|iteration| iteration.short_code == short)
    {
        short = format!("{derived}{index}");
        index += 1;
    }
    short
}

fn next_order<T, F>(items: &[T], value: F) -> i64
where
    F: Fn(&T) -> i64,
{
    items.iter().map(value).max().unwrap_or(0) + 1
}

fn make_entity_id<'a>(existing: impl Iterator<Item = &'a str>, prefix: &str, name: &str) -> String {
    let existing: HashSet<&str> = existing.collect();
    let ascii = name
        .to_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect::<String>();
    let ascii = ascii.trim_matches('-');
    let base = if ascii.is_empty() {
        format!("{prefix}-{}", &uuid::Uuid::new_v4().to_string()[..8])
    } else {
        format!("{prefix}-{}", &ascii[..ascii.len().min(24)])
    };
    let mut id = base.clone();
    let mut index = 2;
    while existing.contains(id.as_str()) {
        id = format!("{base}-{index}");
        index += 1;
    }
    id
}

fn req_index(snap: &Snapshot, reference: &str, actor: &User) -> Result<usize, ApiError> {
    let index = snap
        .requirement_index(reference)
        .ok_or_else(|| ApiError::not_found(format!("找不到需求「{reference}」")))?;
    // 未提交的草稿只有创建人和负责人能操作：其他角色连“存在”都不该知道，
    // 所以对不可见的草稿统一返回 404，和列表、需求页的可见性保持一致。
    // 负责人要能接管创建失败、补文档，所以这里比列表可见性多放行 can_plan。
    let requirement = &snap.requirements[index];
    if requirement_visible_to(requirement, actor) || actor.can_plan() {
        Ok(index)
    } else {
        Err(ApiError::not_found(format!("找不到需求「{reference}」")))
    }
}

fn planner_ids(snap: &Snapshot) -> Vec<String> {
    snap.users
        .iter()
        .filter(|user| user.active && user.can_plan())
        .map(|user| user.id.clone())
        .collect()
}

// 测试说明可以留空；通知正文不能以句号开头。
fn test_note_text(note: &str) -> &str {
    if note.is_empty() {
        "测试不通过，请查看测试记录"
    } else {
        note
    }
}

fn qa_ids(snap: &Snapshot) -> Vec<String> {
    snap.users
        .iter()
        .filter(|user| user.active && user.has_role(ROLE_QA))
        .map(|user| user.id.clone())
        .collect()
}

fn dev_assignee_ids(requirement: &Requirement) -> Vec<String> {
    requirement
        .dev_tasks
        .iter()
        .filter_map(|task| task.assignee_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}

fn ensure_status(
    requirement: &Requirement,
    allowed: &[&str],
    action: &str,
) -> Result<(), ApiError> {
    if !allowed.contains(&requirement.status.as_str()) {
        return Err(ApiError::conflict(format!(
            "需求当前是「{}」，不能{action}",
            status_label(&requirement.status)
        )));
    }
    Ok(())
}

fn check_not_creating(requirement: &Requirement, action: &str) -> Result<(), ApiError> {
    if requirement.status == STATUS_CREATING {
        return Err(ApiError::conflict(format!(
            "需求还在创建中，稍后再{action}"
        )));
    }
    if requirement.status == STATUS_CREATE_FAILED {
        return Err(ApiError::conflict(format!(
            "需求文件夹/会话创建失败，先重试创建再{action}"
        )));
    }
    // 冻结/发布是终态：文档、附件、设计交付和认领都不能再把需求改回进行中。
    if matches!(
        requirement.status.as_str(),
        STATUS_FROZEN | STATUS_RELEASED | STATUS_DONE | STATUS_CANCELLED
    ) {
        return Err(ApiError::conflict(format!(
            "需求当前是「{}」，不能{action}",
            status_label(&requirement.status)
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
    pub name: Option<String>,
    pub description: Option<String>,
}

pub fn create_project(
    snap: &mut Snapshot,
    actor: &User,
    input: ProjectInput,
) -> Result<Project, ApiError> {
    require_plan(actor, "创建项目的")?;
    let name = validate_short_text(input.name.as_deref().unwrap_or_default(), "项目名称", 40)?;
    if name.is_empty() {
        return Err(ApiError::bad("项目名称不能为空"));
    }
    let description = validate_long_text(
        input.description.as_deref().unwrap_or_default(),
        "项目简介",
        500,
    )?;
    if snap
        .projects
        .iter()
        .any(|project| !project.archived && project.name.eq_ignore_ascii_case(&name))
    {
        return Err(ApiError::conflict(format!("项目「{name}」已存在")));
    }
    let project = Project {
        id: format!("project-{}", uuid::Uuid::new_v4()),
        name,
        description,
        owner_id: Some(actor.id.clone()),
        archived: false,
        created_at: crate::now_iso(),
    };
    snap.projects.push(project.clone());
    if let Some(user) = snap.users.iter_mut().find(|user| user.id == actor.id) {
        user.current_project_id = Some(project.id.clone());
        user.current_iteration_id = None;
    }
    snap.push_event(
        Some(&actor.id),
        "project.created",
        None,
        Some(&project.id),
        json!({"name": project.name}),
    );
    Ok(project)
}

pub fn update_project(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: ProjectInput,
) -> Result<Project, ApiError> {
    require_plan(actor, "编辑项目的")?;
    let index = snap
        .projects
        .iter()
        .position(|project| project.id == id)
        .ok_or_else(|| ApiError::not_found("项目不存在"))?;
    if let Some(raw_name) = input.name {
        let name = validate_short_text(&raw_name, "项目名称", 40)?;
        if name.is_empty() {
            return Err(ApiError::bad("项目名称不能为空"));
        }
        if snap.projects.iter().any(|project| {
            project.id != id && !project.archived && project.name.eq_ignore_ascii_case(&name)
        }) {
            return Err(ApiError::conflict(format!("项目「{name}」已存在")));
        }
        snap.projects[index].name = name;
    }
    if let Some(description) = input.description {
        snap.projects[index].description = validate_long_text(&description, "项目简介", 500)?;
    }
    let project = snap.projects[index].clone();
    snap.push_event(
        Some(&actor.id),
        "project.updated",
        None,
        Some(&project.id),
        json!({"name": project.name}),
    );
    Ok(project)
}

// ---------------------------------------------------------------------------
// Iterations
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationInput {
    pub code: Option<String>,
    pub name: Option<String>,
    pub phase: Option<String>,
    pub status: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
}

pub fn create_iteration(
    snap: &mut Snapshot,
    actor: &User,
    input: IterationInput,
) -> Result<Iteration, ApiError> {
    require_plan(actor, "创建迭代的")?;
    let code = input.code.unwrap_or_default().trim().to_string();
    if code.is_empty() {
        return Err(ApiError::bad("迭代编码不能为空，例如 2026-S12"));
    }
    if code.chars().count() > 40 || code == "." || code == ".." {
        return Err(ApiError::bad("迭代编码长度不能超过 40，且不能是 . 或 .."));
    }
    if !code
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-')
    {
        return Err(ApiError::bad(
            "迭代编码只能包含字母、数字、点、下划线和短横线",
        ));
    }
    if snap
        .iterations
        .iter()
        .any(|iteration| iteration.code.eq_ignore_ascii_case(&code))
    {
        return Err(ApiError::conflict(format!("迭代编码「{code}」已存在")));
    }
    let start_date = validate_date(input.start_date.as_deref(), "开始日期")?;
    let end_date = validate_date(input.end_date.as_deref(), "结束日期")?;
    if !start_date.is_empty() && !end_date.is_empty() && start_date > end_date {
        return Err(ApiError::bad("开始日期不能晚于结束日期"));
    }
    // 迭代挂在项目下：默认落在当前项目，也允许显式指定（用于把迭代建到别的项目里）。
    let project = match input.project_id.as_deref() {
        Some(id) if !id.trim().is_empty() => snap
            .project(id)
            .filter(|project| !project.archived)
            .cloned()
            .ok_or_else(|| ApiError::not_found("项目不存在或已归档"))?,
        _ => snap
            .active_project(actor)
            .cloned()
            .ok_or_else(|| ApiError::conflict("还没有项目，请先创建项目"))?,
    };
    let name = match input.name {
        Some(raw) => {
            let trimmed = validate_short_text(&raw, "迭代名称", 80)?;
            if trimmed.is_empty() {
                code.clone()
            } else {
                trimmed
            }
        }
        None => code.clone(),
    };
    let phase = match input.phase {
        Some(raw) => {
            let trimmed = validate_short_text(&raw, "迭代阶段", 80)?;
            if trimmed.is_empty() {
                "需求 / 设计 / 开发 / 测试".to_string()
            } else {
                trimmed
            }
        }
        None => "需求 / 设计 / 开发 / 测试".to_string(),
    };
    let iteration = Iteration {
        id: format!("iteration-{}", uuid::Uuid::new_v4()),
        project_id: Some(project.id.clone()),
        code: code.clone(),
        short_code: unique_short_code(snap, &code),
        name,
        phase,
        status: "planning".to_string(),
        start_date,
        end_date,
        owner_id: Some(actor.id.clone()),
        archived: false,
        closed_at: None,
        created_at: crate::now_iso(),
    };
    snap.iterations.push(iteration.clone());
    if let Some(user) = snap.users.iter_mut().find(|user| user.id == actor.id) {
        user.current_iteration_id = Some(iteration.id.clone());
        user.current_project_id = Some(project.id.clone());
    }
    snap.push_event(
        Some(&actor.id),
        "iteration.created",
        None,
        Some(&iteration.id),
        json!({"code": iteration.code, "name": iteration.name, "projectId": project.id}),
    );
    Ok(iteration)
}

pub fn update_iteration(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: IterationInput,
) -> Result<Iteration, ApiError> {
    require_plan(actor, "编辑迭代的")?;
    let index = snap
        .iterations
        .iter()
        .position(|iteration| iteration.id == id)
        .ok_or_else(|| ApiError::not_found("迭代不存在"))?;
    if let Some(name) = input.name {
        let name = validate_short_text(&name, "迭代名称", 80)?;
        if !name.is_empty() {
            snap.iterations[index].name = name;
        }
    }
    if let Some(phase) = input.phase {
        let phase = validate_short_text(&phase, "迭代阶段", 80)?;
        if !phase.is_empty() {
            snap.iterations[index].phase = phase;
        }
    }
    if let Some(status) = input.status {
        if !["planning", "in_progress", "done"].contains(&status.as_str()) {
            return Err(ApiError::bad(
                "迭代状态只能是 planning / in_progress / done",
            ));
        }
        if status == "done" {
            if snap.iterations[index].closed_at.is_none() {
                snap.iterations[index].closed_at = Some(crate::now_iso());
            }
        } else {
            snap.iterations[index].closed_at = None;
        }
        snap.iterations[index].status = status;
    }
    if input.start_date.is_some() {
        snap.iterations[index].start_date = validate_date(input.start_date.as_deref(), "开始日期")?;
    }
    if input.end_date.is_some() {
        snap.iterations[index].end_date = validate_date(input.end_date.as_deref(), "结束日期")?;
    }
    let iteration = snap.iterations[index].clone();
    if !iteration.start_date.is_empty()
        && !iteration.end_date.is_empty()
        && iteration.start_date > iteration.end_date
    {
        return Err(ApiError::bad("开始日期不能晚于结束日期"));
    }
    // 迭代日期变了，所有人的计划窗口都要重算。
    recompute_iteration_schedule(snap, &iteration.id);
    snap.push_event(
        Some(&actor.id),
        "iteration.updated",
        None,
        Some(&iteration.id),
        json!({"code": iteration.code, "status": iteration.status}),
    );
    Ok(iteration)
}

pub fn archive_iteration(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    archived: bool,
) -> Result<Iteration, ApiError> {
    require_plan(actor, "归档迭代的")?;
    let index = snap
        .iterations
        .iter()
        .position(|iteration| iteration.id == id)
        .ok_or_else(|| ApiError::not_found("迭代不存在"))?;
    let active_count = snap.iterations.iter().filter(|item| !item.archived).count();
    if archived && active_count <= 1 {
        return Err(ApiError::conflict("至少要保留一个未归档迭代"));
    }
    if archived {
        let busy = snap.requirements.iter().any(|requirement| {
            requirement.iteration_id == id
                && matches!(
                    requirement.status.as_str(),
                    STATUS_CREATING
                        | STATUS_CREATE_FAILED
                        | STATUS_PUBLISHED
                        | STATUS_IN_PROGRESS
                        | STATUS_DEV_DONE
                        | STATUS_TESTING
                        | STATUS_TEST_FAILED
                        | STATUS_TEST_PASSED
                )
        });
        if busy {
            return Err(ApiError::conflict(
                "迭代里还有已发布/开发中/测试中或创建中的需求，先移出或处理完再归档",
            ));
        }
    }
    snap.iterations[index].archived = archived;
    let iteration = snap.iterations[index].clone();
    if archived {
        for user in &mut snap.users {
            if user.current_iteration_id.as_deref() == Some(&iteration.id) {
                user.current_iteration_id = None;
            }
        }
    }
    snap.push_event(
        Some(&actor.id),
        if archived {
            "iteration.archived"
        } else {
            "iteration.restored"
        },
        None,
        Some(&iteration.id),
        json!({"code": iteration.code}),
    );
    Ok(iteration)
}

pub fn move_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    iteration_reference: &str,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "移动需求的")?;
    let index = req_index(snap, reference, actor)?;
    // 不能只看当前 status：/req-scope out 会把开发中/测试中的需求改回 backlog，
    // 再看 status 就会被当成“未开始”而允许移动。历史痕迹才是准确边界。
    let started = snap.requirements[index]
        .dev_tasks
        .iter()
        .any(|task| task.started_at.is_some() || task.finished_at.is_some())
        || !snap.requirements[index].test_runs.is_empty();
    if started
        || !matches!(
            snap.requirements[index].status.as_str(),
            STATUS_BACKLOG | STATUS_DRAFT | STATUS_PUBLISHED
        )
    {
        return Err(ApiError::conflict("开发开始后的需求不能跨迭代移动"));
    }
    let target = snap
        .iterations
        .iter()
        .find(|iteration| {
            !iteration.archived
                && (iteration.id == iteration_reference
                    || iteration.code.eq_ignore_ascii_case(iteration_reference))
        })
        .cloned()
        .ok_or_else(|| ApiError::not_found(format!("找不到迭代「{iteration_reference}」")))?;
    if target.id == snap.requirements[index].iteration_id {
        return Err(ApiError::conflict("需求已经在这个迭代里"));
    }
    let new_code = next_code(snap, &target);
    let old_code = snap.requirements[index].code.clone();
    let old_iteration = snap.requirements[index].iteration_id.clone();
    let owner = snap.requirements[index].owner_id.clone();
    let title = snap.requirements[index].title.clone();
    let requirement_id = snap.requirements[index].id.clone();
    {
        let requirement = &mut snap.requirements[index];
        requirement.iteration_id = target.id.clone();
        requirement.code = new_code.clone();
        requirement.updated_at = crate::now_iso();
    }
    // 需求换了迭代，原迭代和新迭代的时间线都要重算。
    recompute_iteration_schedule(snap, &old_iteration);
    recompute_iteration_schedule(snap, &target.id);
    snap.notify(
        &owner,
        "requirement.moved",
        Some(&requirement_id),
        &format!("{new_code} 需求已移动到 {}", target.code),
        &format!(
            "{old_code}「{title}」已移动到迭代 {}，编号改为 {new_code}。",
            target.code
        ),
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.moved",
        Some(&requirement_id),
        Some(&target.id),
        json!({"from": old_iteration, "to": target.id, "fromCode": old_code, "toCode": new_code}),
    );
    Ok(snap.requirements[index].clone())
}

// ---------------------------------------------------------------------------
// Requirements
// ---------------------------------------------------------------------------

/// 未提交 v1 的需求是产品自己的草稿：创建中、创建失败、草稿都还没发布，
/// 只有创建人能看到；发布后，其他角色才在列表和需求页里看到它。
pub fn requirement_visible_to(requirement: &Requirement, actor: &User) -> bool {
    requirement.owner_id == actor.id
        || !matches!(
            requirement.status.as_str(),
            STATUS_CREATING | STATUS_CREATE_FAILED | STATUS_DRAFT
        )
}

pub fn create_requirement(
    snap: &mut Snapshot,
    actor: &User,
    title: &str,
) -> Result<(Requirement, Iteration), ApiError> {
    if !actor.can_create_requirement() {
        return Err(ApiError::forbidden(format!(
            "{} 没有创建需求的权限（需要产品/管理员身份）",
            actor.name
        )));
    }
    let title = title.trim();
    if title.is_empty() {
        return Err(ApiError::bad("需求名称不能为空"));
    }
    if title.chars().count() > 200 {
        return Err(ApiError::bad("需求名称不能超过 200 字"));
    }
    if title.chars().any(char::is_control) {
        return Err(ApiError::bad("需求名称不能包含控制字符"));
    }
    let iteration = snap
        .active_iteration(actor)
        .filter(|iteration| !iteration.archived)
        .cloned()
        .ok_or_else(|| ApiError::conflict("没有可用的迭代，请先创建迭代"))?;
    let code = next_code(snap, &iteration);
    let at = crate::now_iso();
    let requirement = Requirement {
        id: format!("req-{}", uuid::Uuid::new_v4()),
        code,
        title: title.to_string(),
        iteration_id: iteration.id.clone(),
        status: STATUS_CREATING.to_string(),
        design_status: DESIGN_UNCLAIMED.to_string(),
        // 发布前不预设涉及端：谁认领哪个端，哪个端才进入需求范围。
        platform_ids: Vec::new(),
        owner_id: actor.id.clone(),
        designer_id: None,
        tester_id: None,
        in_scope: false,
        versions: Vec::new(),
        design_versions: Vec::new(),
        scope_changes: Vec::new(),
        sessions: Vec::new(),
        primary_session_id: None,
        planned_start_date: None,
        planned_end_date: None,
        published_at: None,
        design_claimed_at: None,
        design_estimate_days: None,
        design_planned_start_date: None,
        design_planned_end_date: None,
        test_claimed_at: None,
        test_estimate_days: None,
        test_planned_start_date: None,
        test_planned_end_date: None,
        design_delivered_at: None,
        design_updated_at: None,
        dev_tasks: Vec::new(),
        test_runs: Vec::new(),
        release: None,
        document: RequirementDocument::default(),
        artifacts: Vec::new(),
        prototype_versions: Vec::new(),
        create_error: None,
        created_at: at.clone(),
        updated_at: at,
    };
    snap.requirements.push(requirement.clone());
    snap.push_event(
        Some(&actor.id),
        "requirement.created",
        Some(&requirement.id),
        Some(&iteration.id),
        json!({"code": requirement.code, "title": requirement.title}),
    );
    Ok((requirement, iteration))
}

pub fn delete_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].owner_id != actor.id {
        return Err(ApiError::forbidden("只有需求的创建人可以删除这条需求"));
    }
    let requirement = snap.requirements[index].clone();
    // 发布后其他角色已经在上面投入了设计、开发和测试，删除会抹掉他们的工作；
    // 这种需求只能移出本期范围（backlog），历史要留着。
    let has_downstream_work = requirement.designer_id.is_some()
        || requirement.tester_id.is_some()
        || !requirement.design_versions.is_empty()
        || requirement
            .dev_tasks
            .iter()
            .any(|task| task.assignee_id.is_some());
    if !matches!(
        requirement.status.as_str(),
        STATUS_CREATING | STATUS_CREATE_FAILED | STATUS_DRAFT | STATUS_PUBLISHED
    ) || has_downstream_work
    {
        return Err(ApiError::conflict(
            "需求已发布或已有设计、开发、测试记录，不能删除；如不再要做，请把它移出本期范围",
        ));
    }
    // 附件正文和通知不在需求行里，删需求时一起清掉；会话记录随需求行一起消失。
    let artifact_ids: HashSet<String> = requirement
        .artifacts
        .iter()
        .map(|artifact| artifact.id.clone())
        .collect();
    snap.pending_artifact_writes
        .retain(|content| !artifact_ids.contains(&content.id));
    snap.pending_artifact_deletes.extend(artifact_ids);
    snap.notifications.retain(|notification| {
        notification.requirement_id.as_deref() != Some(requirement.id.as_str())
    });
    snap.pending_notifications.retain(|notification| {
        notification.requirement_id.as_deref() != Some(requirement.id.as_str())
    });
    snap.requirements.remove(index);
    recompute_iteration_schedule(snap, &requirement.iteration_id);
    snap.push_event(
        Some(&actor.id),
        "requirement.deleted",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"code": requirement.code, "title": requirement.title}),
    );
    Ok(requirement)
}

pub fn bind_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    session_record_id: Option<&str>,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    let owner = snap.requirements[index].owner_id.clone();
    if owner != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 没有绑定这个需求的权限",
            actor.name
        )));
    }
    let status = snap.requirements[index].status.as_str();
    if !matches!(
        status,
        STATUS_CREATING | STATUS_CREATE_FAILED | STATUS_DRAFT
    ) {
        return Err(ApiError::conflict(
            "只有创建中、创建失败或草稿状态的需求可以绑定会话",
        ));
    }
    let record_id = session_record_id.ok_or_else(|| ApiError::bad("缺少会话记录 id"))?;
    let record = snap.requirements[index]
        .session_record(record_id)
        .ok_or_else(|| ApiError::not_found("会话记录不存在"))?;
    if record.archived {
        return Err(ApiError::conflict("已归档的会话不能绑定为需求主会话"));
    }
    if record.kind != "requirement" {
        return Err(ApiError::bad("只有需求会话可以绑定为需求主会话"));
    }
    snap.requirements[index].primary_session_id = Some(record_id.to_string());
    snap.requirements[index].status = STATUS_DRAFT.to_string();
    snap.requirements[index].create_error = None;
    snap.requirements[index].updated_at = crate::now_iso();
    Ok(snap.requirements[index].clone())
}

pub fn mark_create_failed(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    message: &str,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    let owner = snap.requirements[index].owner_id.clone();
    if owner != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 没有更新这个需求的权限",
            actor.name
        )));
    }
    let status = snap.requirements[index].status.as_str();
    if !matches!(status, STATUS_CREATING | STATUS_CREATE_FAILED) {
        return Err(ApiError::conflict(
            "只有创建中或创建失败的需求可以记录创建失败",
        ));
    }
    let message = message.trim();
    if message.chars().count() > 2000 {
        return Err(ApiError::bad("创建失败原因不能超过 2000 字"));
    }
    snap.requirements[index].status = STATUS_CREATE_FAILED.to_string();
    snap.requirements[index].create_error = Some(if message.is_empty() {
        "创建失败".to_string()
    } else {
        message.to_string()
    });
    snap.requirements[index].updated_at = crate::now_iso();
    Ok(snap.requirements[index].clone())
}

pub fn record_session(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    kind: &str,
    label: &str,
) -> Result<(Requirement, SessionRecord), ApiError> {
    let index = req_index(snap, reference, actor)?;
    let kind = match kind {
        "design" | "review" | "dev" | "test" | "requirement" => kind,
        "" => "requirement",
        other => return Err(ApiError::bad(format!("不支持的会话类型：{other}"))),
    };
    let allowed = match kind {
        "design" => actor.can_design(),
        "dev" => actor.can_dev(),
        "test" => actor.can_test(),
        _ => actor.can_product(),
    };
    if !allowed {
        return Err(ApiError::forbidden(format!(
            "{} 没有创建{}会话的权限",
            actor.name,
            session_type_label(kind)
        )));
    }
    // 创建中的需求需要先落一条需求会话记录才能绑定；创建失败后重试同理。
    // 其他类型的会话必须等需求创建完成。
    if matches!(
        snap.requirements[index].status.as_str(),
        STATUS_CREATING | STATUS_CREATE_FAILED
    ) && kind != "requirement"
    {
        return Err(ApiError::conflict(
            "需求还在创建中或创建失败，先完成创建再创建其他会话",
        ));
    }
    let label = validate_short_text(label, "会话标题", 80)?;
    let record = SessionRecord {
        id: format!("session-{}", uuid::Uuid::new_v4()),
        kind: kind.to_string(),
        label: if label.is_empty() {
            session_type_label(kind).to_string()
        } else {
            label
        },
        created_by: Some(actor.id.clone()),
        created_at: crate::now_iso(),
        archived: false,
    };
    snap.requirements[index].sessions.push(record.clone());
    if snap.requirements[index].primary_session_id.is_none() {
        snap.requirements[index].primary_session_id = Some(record.id.clone());
    }
    snap.requirements[index].updated_at = crate::now_iso();
    Ok((snap.requirements[index].clone(), record))
}

pub fn archive_session(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    record_id: &str,
    archived: bool,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    let position = snap.requirements[index]
        .sessions
        .iter()
        .position(|session| session.id == record_id)
        .ok_or_else(|| ApiError::not_found("会话记录不存在"))?;
    let created_by = snap.requirements[index].sessions[position]
        .created_by
        .clone();
    if created_by.as_deref() != Some(actor.id.as_str()) && !actor.can_plan() {
        return Err(ApiError::forbidden(
            "只有会话创建人或负责人可以归档/恢复会话",
        ));
    }
    snap.requirements[index].sessions[position].archived = archived;
    if archived && snap.requirements[index].primary_session_id.as_deref() == Some(record_id) {
        snap.requirements[index].primary_session_id = snap.requirements[index]
            .sessions
            .iter()
            .find(|session| !session.archived && session.kind == "requirement")
            .or_else(|| {
                snap.requirements[index]
                    .sessions
                    .iter()
                    .find(|session| !session.archived)
            })
            .map(|session| session.id.clone());
    }
    if !archived && snap.requirements[index].primary_session_id.is_none() {
        snap.requirements[index].primary_session_id = Some(record_id.to_string());
    }
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        if archived {
            "requirement.session_archived"
        } else {
            "requirement.session_restored"
        },
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"sessionRecordId": record_id}),
    );
    Ok(requirement)
}

pub fn session_type_label(kind: &str) -> &'static str {
    match kind {
        "design" => "设计",
        "review" => "评审",
        "dev" => "开发",
        "test" => "测试",
        _ => "需求",
    }
}

// ---------------------------------------------------------------------------
// 认领工期与自动排期
// ---------------------------------------------------------------------------

/// 认领或之后调整工期时的入参：预计人天与结束日期二选一或都给（人天优先）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkPlanInput {
    /// work-plan 端点用：design | dev | test；认领端点可省略。
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub platform_id: Option<String>,
    #[serde(default)]
    pub estimate_days: Option<f64>,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub clear_estimate: bool,
}

fn validate_estimate_days(days: f64) -> Result<f64, ApiError> {
    if !days.is_finite() || days <= 0.0 || days > 365.0 {
        return Err(ApiError::bad("预计工期必须是 0 到 365 之间的人天"));
    }
    Ok(days)
}

fn day_text(day: chrono::NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn claims_of_requirement(requirement: &Requirement) -> Vec<schedule::PlanClaim> {
    let mut claims = Vec::new();
    if requirement.status == STATUS_CANCELLED || !requirement.in_scope {
        return claims;
    }
    if let Some(user_id) = &requirement.designer_id {
        claims.push(schedule::PlanClaim {
            key: format!("{}|design", requirement.id),
            user_id: user_id.clone(),
            estimate_days: requirement.design_estimate_days,
            claimed_at: requirement.design_claimed_at.clone(),
            sort_key: format!("{}-1-design", requirement.code),
        });
    }
    for task in &requirement.dev_tasks {
        let Some(user_id) = &task.assignee_id else {
            continue;
        };
        claims.push(schedule::PlanClaim {
            key: format!("{}|dev|{}", requirement.id, task.platform_id),
            user_id: user_id.clone(),
            estimate_days: task.estimate_days,
            claimed_at: task.claimed_at.clone().or_else(|| task.started_at.clone()),
            sort_key: format!("{}-2-dev-{}", requirement.code, task.platform_id),
        });
    }
    if let Some(user_id) = &requirement.tester_id {
        claims.push(schedule::PlanClaim {
            key: format!("{}|test", requirement.id),
            user_id: user_id.clone(),
            estimate_days: requirement.test_estimate_days,
            claimed_at: requirement.test_claimed_at.clone(),
            sort_key: format!("{}-3-test", requirement.code),
        });
    }
    claims
}

fn iteration_claims(
    snap: &Snapshot,
    iteration_id: &str,
    exclude_key: Option<&str>,
) -> Vec<schedule::PlanClaim> {
    snap.requirements
        .iter()
        .filter(|requirement| requirement.iteration_id == iteration_id)
        .flat_map(claims_of_requirement)
        .filter(|claim| Some(claim.key.as_str()) != exclude_key)
        .collect()
}

/// 按结束日期反推工期：优先用该认领已有的计划开始日，否则按该人已有任务
/// 推算下一个可用开工日（和自动排期同一套规则）。
fn estimate_from_end_date(
    snap: &Snapshot,
    requirement: &Requirement,
    key: &str,
    user_id: &str,
    existing_start: Option<&str>,
    end_text: &str,
) -> Result<f64, ApiError> {
    let end = schedule::parse_day(end_text)
        .ok_or_else(|| ApiError::bad("结束日期格式应为 YYYY-MM-DD"))?;
    let iteration_start = snap
        .iterations
        .iter()
        .find(|iteration| iteration.id == requirement.iteration_id)
        .and_then(|iteration| schedule::parse_day(&iteration.start_date));
    let start = existing_start
        .and_then(schedule::parse_day)
        .or_else(|| {
            let claims = iteration_claims(snap, &requirement.iteration_id, Some(key));
            schedule::next_free_date(iteration_start, &claims, user_id)
        })
        .ok_or_else(|| ApiError::bad("迭代还没有开始日期，无法按结束日期反推工期"))?;
    let days = (end - start).num_days() + 1;
    if days <= 0 {
        return Err(ApiError::bad("结束日期不能早于开工日期"));
    }
    validate_estimate_days(days as f64)
}

/// 认领/改工期时统一解析：clear > estimateDays > endDate > 保留原值。
fn resolve_estimate(
    snap: &Snapshot,
    requirement: &Requirement,
    key: &str,
    user_id: &str,
    current: Option<f64>,
    existing_start: Option<&str>,
    plan: &WorkPlanInput,
) -> Result<Option<f64>, ApiError> {
    if plan.clear_estimate {
        return Ok(None);
    }
    if let Some(days) = plan.estimate_days {
        return Ok(Some(validate_estimate_days(days)?));
    }
    let end_text = plan.end_date.as_deref().map(str::trim).unwrap_or("");
    if end_text.is_empty() {
        return Ok(current);
    }
    let days = estimate_from_end_date(snap, requirement, key, user_id, existing_start, end_text)?;
    Ok(Some(days))
}

fn claim_recompute(snap: &mut Snapshot, requirement_index: usize) {
    let iteration_id = snap.requirements[requirement_index].iteration_id.clone();
    recompute_iteration_schedule(snap, &iteration_id);
}

/// 重算整个迭代的计划窗口并写回需求/开发任务。
pub fn recompute_iteration_schedule(snap: &mut Snapshot, iteration_id: &str) {
    let Some(iteration) = snap
        .iterations
        .iter()
        .find(|iteration| iteration.id == iteration_id)
    else {
        return;
    };
    let start = schedule::parse_day(&iteration.start_date);
    let claims = iteration_claims(snap, iteration_id, None);
    let plan = schedule::plan_iteration(start, &claims);
    for requirement in snap
        .requirements
        .iter_mut()
        .filter(|requirement| requirement.iteration_id == iteration_id)
    {
        let mut starts: Vec<String> = Vec::new();
        let mut ends: Vec<String> = Vec::new();

        let design = plan
            .get(&format!("{}|design", requirement.id))
            .copied()
            .unwrap_or_default();
        requirement.design_planned_start_date = design.start.map(day_text);
        requirement.design_planned_end_date = design.end.map(day_text);
        if let (Some(start), Some(end)) = (
            requirement.design_planned_start_date.clone(),
            requirement.design_planned_end_date.clone(),
        ) {
            starts.push(start);
            ends.push(end);
        }

        for task in &mut requirement.dev_tasks {
            let window = plan
                .get(&format!("{}|dev|{}", requirement.id, task.platform_id))
                .copied()
                .unwrap_or_default();
            task.planned_start_date = window.start.map(day_text);
            task.planned_end_date = window.end.map(day_text);
            if let (Some(start), Some(end)) = (
                task.planned_start_date.clone(),
                task.planned_end_date.clone(),
            ) {
                starts.push(start);
                ends.push(end);
            }
        }

        let test = plan
            .get(&format!("{}|test", requirement.id))
            .copied()
            .unwrap_or_default();
        requirement.test_planned_start_date = test.start.map(day_text);
        requirement.test_planned_end_date = test.end.map(day_text);
        if let (Some(start), Some(end)) = (
            requirement.test_planned_start_date.clone(),
            requirement.test_planned_end_date.clone(),
        ) {
            starts.push(start);
            ends.push(end);
        }

        requirement.planned_start_date = starts.into_iter().min();
        requirement.planned_end_date = ends.into_iter().max();
    }
}

pub fn submit_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    summary: Option<&str>,
    prototype_files: Vec<PrototypeVersionFile>,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    check_not_creating(&snap.requirements[index], "提交")?;
    if !actor.can_product() {
        return Err(ApiError::forbidden(format!(
            "{} 没有提交需求的权限（需要产品/负责人/管理员身份）",
            actor.name
        )));
    }
    if snap.requirements[index].owner_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden(
            "只有需求负责人或负责人/管理员可以提交这个需求",
        ));
    }
    // 已发布后也能再提交：相当于在这版需求上做变更，直接生成下一个版本
    // （v2、v3…），已有认领和排期保持不变。
    if !matches!(
        snap.requirements[index].status.as_str(),
        STATUS_DRAFT | STATUS_BACKLOG | STATUS_PUBLISHED
    ) {
        return Err(ApiError::conflict(
            "当前状态不能提交：草稿、已暂缓或已发布的需求可以再次提交（会生成新版本）",
        ));
    }
    let version = snap.requirements[index].versions.len() as u32 + 1;
    // 原型版本只能引用这条需求自己的原型附件：附件 ID 是客户端传的，不能
    // 直接信；顺手挡住重名，免得版本里出现两屏同名文件。
    let mut prototype: Vec<PrototypeVersionFile> = Vec::new();
    for file in prototype_files {
        let name = file.name.trim().to_string();
        if name.is_empty() {
            return Err(ApiError::bad("原型文件名不能为空"));
        }
        let known = snap.requirements[index]
            .artifacts
            .iter()
            .any(|artifact| artifact.id == file.artifact_id && artifact.kind == "prototype");
        if !known {
            return Err(ApiError::bad(format!(
                "原型「{name}」不在这条需求的原型附件里"
            )));
        }
        if prototype.iter().any(|item| item.name == name) {
            return Err(ApiError::bad(format!("原型文件名重复：{name}")));
        }
        prototype.push(PrototypeVersionFile {
            name,
            artifact_id: file.artifact_id,
        });
    }
    let text = summary
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("v{version} 提交"));
    let document_snapshot = snap.requirements[index].document.clone();
    snap.requirements[index].versions.push(Version {
        version,
        summary: text,
        at: crate::now_iso(),
        by: actor.id.clone(),
        document: Some(document_snapshot),
    });
    if !prototype.is_empty() {
        snap.requirements[index]
            .prototype_versions
            .push(PrototypeVersion {
                version,
                files: prototype,
                created_at: crate::now_iso(),
                created_by: actor.id.clone(),
            });
    }
    let at = crate::now_iso();
    snap.requirements[index].status = STATUS_PUBLISHED.to_string();
    snap.requirements[index].in_scope = true;
    if snap.requirements[index].published_at.is_none() {
        snap.requirements[index].published_at = Some(at.clone());
    }
    snap.requirements[index].updated_at = at;
    let iteration_id = snap.requirements[index].iteration_id.clone();
    recompute_iteration_schedule(snap, &iteration_id);
    let requirement = snap.requirements[index].clone();
    // 发布后不再由产品指派：通知设计和各端开发、测试"可以认领了"。
    let claimers: Vec<String> = snap
        .users
        .iter()
        .filter(|user| {
            user.active
                && user.id != actor.id
                && (user.has_role(ROLE_DESIGN) || user.has_role(ROLE_DEV) || user.has_role(ROLE_QA))
        })
        .map(|user| user.id.clone())
        .collect();
    for claimer in claimers {
        snap.notify(
            &claimer,
            "requirement.published",
            Some(&requirement.id),
            &format!("{} 已发布，可认领", requirement.code),
            &format!(
                "v{version}：{}。设计、各端开发、测试可以自己认领并填工期。",
                requirement.title
            ),
        );
    }
    snap.push_event(
        Some(&actor.id),
        "requirement.published",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({
            "code": requirement.code,
            "version": version,
            "prototypeCount": requirement
                .prototype_versions
                .last()
                .map(|item| item.files.len())
                .unwrap_or(0),
        }),
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeInput {
    pub in_scope: bool,
    #[serde(default)]
    pub reason: String,
}

pub fn set_scope(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: ScopeInput,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "调整需求范围的")?;
    let index = req_index(snap, reference, actor)?;
    ensure_status(
        &snap.requirements[index],
        &[
            STATUS_PUBLISHED,
            STATUS_IN_PROGRESS,
            STATUS_DEV_DONE,
            STATUS_TESTING,
            STATUS_TEST_FAILED,
            STATUS_TEST_PASSED,
            STATUS_BACKLOG,
        ],
        "调整范围",
    )?;
    if snap.requirements[index].in_scope == input.in_scope {
        return Err(ApiError::conflict(if input.in_scope {
            "需求已经在当前范围内"
        } else {
            "需求已经在范围外"
        }));
    }
    let reason = input.reason.trim();
    if !input.in_scope && reason.is_empty() {
        return Err(ApiError::bad("移出本期范围必须填写原因"));
    }
    if reason.chars().count() > 500 {
        return Err(ApiError::bad("范围变更原因不能超过 500 字"));
    }
    if reason.chars().any(char::is_control) {
        return Err(ApiError::bad("范围变更原因不能包含控制字符"));
    }
    let at = crate::now_iso();
    snap.requirements[index].in_scope = input.in_scope;
    snap.requirements[index].scope_changes.push(ScopeChange {
        at: at.clone(),
        by: actor.id.clone(),
        in_scope: input.in_scope,
        reason: reason.to_string(),
    });
    snap.requirements[index].status = if input.in_scope {
        let tasks = &snap.requirements[index].dev_tasks;
        let all_dev_done = !tasks.is_empty() && tasks.iter().all(|task| task.finished_at.is_some());
        let any_dev_started = tasks
            .iter()
            .any(|task| task.started_at.is_some() || task.finished_at.is_some());
        if all_dev_done {
            STATUS_DEV_DONE.to_string()
        } else if any_dev_started {
            STATUS_IN_PROGRESS.to_string()
        } else {
            STATUS_PUBLISHED.to_string()
        }
    } else {
        STATUS_BACKLOG.to_string()
    };
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "requirement.scope_changed",
        Some(&requirement.id),
        &format!(
            "{} {}本期范围",
            requirement.code,
            if input.in_scope { "纳入" } else { "移出" }
        ),
        &if reason.is_empty() {
            format!("当前状态：{}。", status_label(&requirement.status))
        } else {
            format!(
                "{}。当前状态：{}。",
                reason,
                status_label(&requirement.status)
            )
        },
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.scope_changed",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"inScope": input.in_scope, "reason": input.reason}),
    );
    Ok(requirement)
}

// ---------------------------------------------------------------------------
// Design
// ---------------------------------------------------------------------------

pub fn claim_design(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    plan: &WorkPlanInput,
) -> Result<Requirement, ApiError> {
    if !actor.can_design() {
        return Err(ApiError::forbidden(format!(
            "{} 没有认领设计的权限（需要设计/负责人/管理员身份）",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    check_claimable(&snap.requirements[index], "认领设计")?;
    match snap.requirements[index].design_status.as_str() {
        DESIGN_NONE => return Err(ApiError::conflict("该需求标记为无需设计")),
        DESIGN_DELIVERED => return Err(ApiError::conflict("该需求设计已交付")),
        DESIGN_DESIGNING => {
            if let Some(holder) = &snap.requirements[index].designer_id {
                if holder != &actor.id {
                    return Err(ApiError::conflict(format!(
                        "设计已由 {} 认领",
                        user_name(snap, holder)
                    )));
                }
            }
        }
        _ => {}
    }
    let key = format!("{}|design", snap.requirements[index].id);
    let existing_start = snap.requirements[index].design_planned_start_date.clone();
    let estimate = resolve_estimate(
        snap,
        &snap.requirements[index],
        &key,
        &actor.id,
        snap.requirements[index].design_estimate_days,
        existing_start.as_deref(),
        plan,
    )?;
    let at = crate::now_iso();
    if snap.requirements[index].status == STATUS_BACKLOG {
        snap.requirements[index].status = STATUS_PUBLISHED.to_string();
        snap.requirements[index].in_scope = true;
    }
    snap.requirements[index].designer_id = Some(actor.id.clone());
    snap.requirements[index].design_status = DESIGN_DESIGNING.to_string();
    if snap.requirements[index].design_claimed_at.is_none() {
        snap.requirements[index].design_claimed_at = Some(at.clone());
    }
    snap.requirements[index].design_estimate_days = estimate;
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    snap.mark_requirement_notifications_read(&actor.id, &requirement.id);
    snap.push_event(
        Some(&actor.id),
        "design.claimed",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"designer": actor.id, "estimateDays": estimate}),
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverDesignInput {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub artifact_ids: Vec<String>,
}

pub fn deliver_design(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DeliverDesignInput,
) -> Result<Requirement, ApiError> {
    if !actor.can_design() {
        return Err(ApiError::forbidden(format!(
            "{} 没有交付设计的权限（需要设计/负责人/管理员身份）",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    check_not_creating(&snap.requirements[index], "交付设计")?;
    if snap.requirements[index].design_status == DESIGN_NONE {
        return Err(ApiError::conflict("该需求标记为无需设计"));
    }
    if ![DESIGN_DESIGNING, DESIGN_DELIVERED, DESIGN_CHANGES]
        .contains(&snap.requirements[index].design_status.as_str())
    {
        return Err(ApiError::conflict("请先认领设计，再交付"));
    }
    if let Some(holder) = &snap.requirements[index].designer_id {
        if holder != &actor.id && !actor.can_plan() {
            return Err(ApiError::conflict(format!(
                "设计由 {} 认领，不能由 {} 交付",
                user_name(snap, holder),
                actor.name
            )));
        }
    }
    let version = snap.requirements[index].design_versions.len() as u32 + 1;
    let raw_summary = validate_long_text(&input.summary, "设计交付说明", 500)?;
    let summary = if raw_summary.is_empty() {
        format!("d{version} 设计交付")
    } else {
        raw_summary
    };
    let at = crate::now_iso();
    let dev_started = snap.requirements[index].dev_started();
    let valid_ids: HashSet<String> = snap.requirements[index]
        .artifacts
        .iter()
        .map(|artifact| artifact.id.clone())
        .collect();
    let artifact_ids: Vec<String> = input
        .artifact_ids
        .into_iter()
        .filter(|id| valid_ids.contains(id))
        .take(200)
        .collect();
    // 文件列表非空但一个附件都没挂上：多半是上传路径写错。这种“空版本”不能落库，
    // 否则其他人打开版本记录什么都看不到，还以为是设计交付了。
    if !input.files.is_empty() && artifact_ids.is_empty() {
        return Err(ApiError::conflict(
            "设计文件没有附上（附件为空），请检查文件路径后重新交付",
        ));
    }
    for artifact in &mut snap.requirements[index].artifacts {
        // 首次交付时给附件打版本；后续交付再引用同一文件不改写它的归属版本。
        if artifact.design_version.is_none() && artifact_ids.iter().any(|id| id == &artifact.id) {
            artifact.design_version = Some(format!("d{version}"));
        }
    }
    snap.requirements[index]
        .design_versions
        .push(DesignVersion {
            version,
            summary,
            at: at.clone(),
            by: actor.id.clone(),
            files: input.files.into_iter().take(100).collect(),
            artifact_ids,
        });
    snap.requirements[index].design_status = DESIGN_DELIVERED.to_string();
    // 「设计晚于开发更新」只在开发已经开工时成立：开发没开始时改几版设计
    // 都不存在返工，卡片不该挂返工提示。
    if dev_started {
        snap.requirements[index].design_updated_at = Some(at.clone());
    }
    snap.requirements[index].design_delivered_at = Some(at.clone());
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    if dev_started {
        for assignee in dev_assignee_ids(&requirement) {
            snap.notify(
                &assignee,
                "design_updated",
                Some(&requirement.id),
                &format!("{} 设计已更新", requirement.code),
                &format!(
                    "开发已开始后交付了 d{}，请同步查看最新设计。",
                    requirement.design_versions.len()
                ),
            );
        }
        snap.notify(
            &requirement.owner_id,
            "design_updated",
            Some(&requirement.id),
            &format!("{} 设计已更新", requirement.code),
            "开发开始后设计有新版本，研发侧需要同步。",
        );
    }
    snap.push_event(
        Some(&actor.id),
        "design.delivered",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({
            "version": requirement.design_versions.len(),
            "late": dev_started
        }),
    );
    Ok(requirement)
}

/// 删除尚未交付的设计：清空设计附件、释放认领，并把设计会话归档。
/// 已交付的版本不能删，否则开发正在依据的稿子会凭空消失。
pub fn reset_design(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    check_not_creating(&snap.requirements[index], "删除设计")?;
    if snap.requirements[index].design_status == DESIGN_NONE {
        return Err(ApiError::conflict("该需求标记为无需设计"));
    }
    if snap.requirements[index].design_status == DESIGN_DELIVERED
        || !snap.requirements[index].design_versions.is_empty()
    {
        return Err(ApiError::conflict(
            "设计已交付，不能删除；需要返工时请重新交付一版",
        ));
    }
    let is_holder = snap.requirements[index].designer_id.as_deref() == Some(actor.id.as_str());
    if !is_holder && !actor.can_plan() {
        return Err(ApiError::forbidden("只有设计负责人或负责人可以删除设计"));
    }
    let design_artifact_ids: HashSet<String> = snap.requirements[index]
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == "design")
        .map(|artifact| artifact.id.clone())
        .collect();
    snap.requirements[index]
        .artifacts
        .retain(|artifact| artifact.kind != "design");
    snap.pending_artifact_writes
        .retain(|item| !design_artifact_ids.contains(&item.id));
    snap.pending_artifact_deletes
        .extend(design_artifact_ids.iter().cloned());
    snap.requirements[index].design_versions.clear();
    snap.requirements[index].designer_id = None;
    snap.requirements[index].design_status = DESIGN_UNCLAIMED.to_string();
    snap.requirements[index].design_claimed_at = None;
    snap.requirements[index].design_estimate_days = None;
    snap.requirements[index].design_planned_start_date = None;
    snap.requirements[index].design_planned_end_date = None;
    snap.requirements[index].design_delivered_at = None;
    snap.requirements[index].design_updated_at = None;
    snap.requirements[index].updated_at = crate::now_iso();
    claim_recompute(snap, index);
    // 会话记录归档而不是删除：旧对话仍留在 DSH 历史里，需求页不再挂着它。
    for session in &mut snap.requirements[index].sessions {
        if session.kind == "design" {
            session.archived = true;
        }
    }
    let primary_archived = snap.requirements[index]
        .primary_session_id
        .as_deref()
        .is_some_and(|id| {
            snap.requirements[index]
                .sessions
                .iter()
                .any(|session| session.id == id && session.archived)
        });
    if primary_archived {
        snap.requirements[index].primary_session_id = snap.requirements[index]
            .sessions
            .iter()
            .find(|session| !session.archived && session.kind == "requirement")
            .or_else(|| {
                snap.requirements[index]
                    .sessions
                    .iter()
                    .find(|session| !session.archived)
            })
            .map(|session| session.id.clone());
    }
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        "design.reset",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"artifacts": design_artifact_ids.len()}),
    );
    Ok(requirement)
}

// ---------------------------------------------------------------------------
// Development / testing / release
// ---------------------------------------------------------------------------

fn check_dev_status(requirement: &Requirement, action: &str) -> Result<(), ApiError> {
    ensure_status(
        requirement,
        &[
            STATUS_PUBLISHED,
            STATUS_BACKLOG,
            STATUS_IN_PROGRESS,
            STATUS_DEV_DONE,
            STATUS_TESTING,
            STATUS_TEST_FAILED,
            STATUS_TEST_PASSED,
        ],
        action,
    )
}

/// 认领的统一前置条件：白名单只放行已发布/进行中/待测/测试阶段；
/// 草稿、创建中、backlog（未纳入本期范围）与终态均拒绝认领。
fn check_claimable(requirement: &Requirement, action: &str) -> Result<(), ApiError> {
    if !matches!(
        requirement.status.as_str(),
        STATUS_PUBLISHED
            | STATUS_IN_PROGRESS
            | STATUS_DEV_DONE
            | STATUS_TESTING
            | STATUS_TEST_FAILED
            | STATUS_TEST_PASSED
    ) {
        return Err(ApiError::conflict(format!(
            "需求当前是「{}」，不能{action}",
            status_label(&requirement.status)
        )));
    }
    Ok(())
}

fn check_platform(requirement: &Requirement, platform_id: &str) -> Result<(), ApiError> {
    if !requirement.platform_ids.iter().any(|id| id == platform_id) {
        return Err(ApiError::bad("这个平台不在需求范围内"));
    }
    Ok(())
}

pub fn dev_claim(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    platform_id: &str,
    plan: &WorkPlanInput,
) -> Result<Requirement, ApiError> {
    if !actor.can_dev() {
        return Err(ApiError::forbidden(format!(
            "{} 没有认领开发的权限（需要开发/负责人/管理员身份）",
            actor.name
        )));
    }
    if !actor.can_plan() && !actor.platforms.is_empty() && !actor.owns_platform(platform_id) {
        return Err(ApiError::forbidden(format!(
            "{} 不负责这个平台",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    check_claimable(&snap.requirements[index], "认领开发")?;
    if !snap
        .platforms
        .iter()
        .any(|platform| platform.id == platform_id && platform.active)
    {
        return Err(ApiError::bad("平台不存在或已归档"));
    }
    // 认领哪个端，哪个端才进入需求范围。
    if !snap.requirements[index]
        .platform_ids
        .iter()
        .any(|id| id == platform_id)
    {
        snap.requirements[index]
            .platform_ids
            .push(platform_id.to_string());
    }
    snap.requirements[index].ensure_dev_tasks();
    let holder = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.assignee_id.clone());
    if let Some(assignee) = holder {
        if assignee != actor.id && !actor.can_plan() {
            return Err(ApiError::forbidden(format!(
                "这个平台已指派给 {}",
                user_name(snap, &assignee)
            )));
        }
    }
    if snap.requirements[index]
        .dev_tasks
        .iter()
        .any(|task| task.platform_id == platform_id && task.status == DEV_DONE)
    {
        return Err(ApiError::conflict("开发任务已完成，请先重开再认领"));
    }
    let current_estimate = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.estimate_days);
    let existing_start = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.planned_start_date.clone());
    let key = format!("{}|dev|{}", snap.requirements[index].id, platform_id);
    let estimate = resolve_estimate(
        snap,
        &snap.requirements[index],
        &key,
        &actor.id,
        current_estimate,
        existing_start.as_deref(),
        plan,
    )?;
    let at = crate::now_iso();
    if snap.requirements[index].status == STATUS_BACKLOG {
        snap.requirements[index].status = STATUS_PUBLISHED.to_string();
        snap.requirements[index].in_scope = true;
    }
    if let Some(task) = snap.requirements[index].dev_task_mut(platform_id) {
        task.assignee_id = Some(actor.id.clone());
        if task.claimed_at.is_none() {
            task.claimed_at = Some(at.clone());
        }
        task.estimate_days = estimate;
        if task.status == DEV_UNASSIGNED {
            task.status = DEV_ASSIGNED.to_string();
        }
    }
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    snap.mark_requirement_notifications_read(&actor.id, &requirement.id);
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_claimed",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({
            "platformId": platform_id,
            "assigneeId": actor.id,
            "estimateDays": estimate,
        }),
    );
    Ok(requirement)
}

pub fn dev_start(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    platform_id: &str,
) -> Result<Requirement, ApiError> {
    if !actor.can_dev() {
        return Err(ApiError::forbidden(format!(
            "{} 没有开始开发的权限（需要开发/负责人/管理员身份）",
            actor.name
        )));
    }
    if !actor.can_plan() && !actor.owns_platform(platform_id) {
        return Err(ApiError::forbidden(format!(
            "{} 没有 {} 平台的开发权限",
            actor.name,
            platform_display_name(snap, platform_id)
        )));
    }
    let index = req_index(snap, reference, actor)?;
    check_claimable(&snap.requirements[index], "开始开发")?;
    if !snap
        .platforms
        .iter()
        .any(|platform| platform.id == platform_id && platform.active)
    {
        return Err(ApiError::bad("平台不存在或已归档"));
    }
    if !snap.requirements[index]
        .platform_ids
        .iter()
        .any(|id| id == platform_id)
    {
        snap.requirements[index]
            .platform_ids
            .push(platform_id.to_string());
    }
    snap.requirements[index].ensure_dev_tasks();
    if let Some(task) = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
    {
        if task.finished_at.is_some() || task.status == DEV_DONE {
            return Err(ApiError::conflict("这个平台任务已经完成开发，不能再次开始"));
        }
        if task.started_at.is_some() || task.status == DEV_IN_PROGRESS {
            return Err(ApiError::conflict("这个平台任务已经开始开发"));
        }
    }
    let assignee = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.assignee_id.clone());
    let allowed =
        actor.can_plan() || assignee.is_none() || assignee.as_deref() == Some(actor.id.as_str());
    if !allowed {
        return Err(ApiError::forbidden(format!(
            "{} 不是这个平台任务的负责人",
            actor.name
        )));
    }
    let at = crate::now_iso();
    let first_start = snap.requirements[index].status != STATUS_IN_PROGRESS;
    if let Some(task) = snap.requirements[index].dev_task_mut(platform_id) {
        if task.assignee_id.is_none() {
            task.assignee_id = Some(actor.id.clone());
        }
        if task.claimed_at.is_none() {
            task.claimed_at = Some(at.clone());
        }
        task.status = DEV_IN_PROGRESS.to_string();
        if task.started_at.is_none() {
            task.started_at = Some(at.clone());
        }
        task.finished_at = None;
        task.pipeline_status = Some("running".to_string());
    }
    snap.requirements[index].status = STATUS_IN_PROGRESS.to_string();
    snap.requirements[index].in_scope = true;
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    if first_start
        && requirement.design_status != DESIGN_DELIVERED
        && requirement.design_status != DESIGN_NONE
    {
        snap.notify(
            &requirement.owner_id,
            "design_pending",
            Some(&requirement.id),
            &format!("{} 开发已开始，设计未交付", requirement.code),
            "开发开始后交付的设计会标记为「设计已更新」。",
        );
        if let Some(designer) = requirement
            .designer_id
            .as_deref()
            .filter(|id| *id != requirement.owner_id.as_str())
        {
            snap.notify(
                designer,
                "design_pending",
                Some(&requirement.id),
                &format!("{} 开发已开始", requirement.code),
                "研发已经进入开发，请尽快交付设计。",
            );
        }
    }
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_started",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"platformId": platform_id}),
    );
    Ok(requirement)
}

/// 开发工作区操作的共同鉴权：需求可见、非终态、平台已认领，且操作人是该端负责人或管理员。
/// 开发入口仍沿用各自的权限校验，这里不改变已有认领/开工规则。
pub fn dev_task_for(
    snap: &mut Snapshot,
    actor: &User,
    requirement_ref: &str,
    platform_id: &str,
    action: &str,
) -> Result<usize, ApiError> {
    let index = req_index(snap, requirement_ref, actor)?;
    check_claimable(&snap.requirements[index], action)?;
    check_platform(&snap.requirements[index], platform_id)?;
    if !snap
        .platforms
        .iter()
        .any(|platform| platform.id == platform_id && platform.active)
    {
        return Err(ApiError::bad("平台不存在或已归档"));
    }
    snap.requirements[index].ensure_dev_tasks();
    let assignee = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.assignee_id.clone());
    if !actor.can_plan() && assignee.as_deref() != Some(actor.id.as_str()) {
        return Err(ApiError::forbidden(format!(
            "{} 不是这个平台任务的负责人",
            actor.name
        )));
    }
    Ok(index)
}

fn validate_workspace_path(raw: &str) -> Result<String, ApiError> {
    let path = raw.trim();
    if path.is_empty() || path.chars().count() > 240 {
        return Err(ApiError::bad("仓库路径不能为空且不能超过 240 个字符"));
    }
    if path.starts_with('/') || path.contains('\\') {
        return Err(ApiError::bad(
            "仓库路径必须是相对于需求目录的 POSIX 相对路径",
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(ApiError::bad("仓库路径不能包含控制字符"));
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() > 4 {
        return Err(ApiError::bad("仓库路径最多包含 4 级目录"));
    }
    for segment in segments {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ApiError::bad("仓库路径不能包含空目录、. 或 .."));
        }
        if segment.starts_with('.') {
            return Err(ApiError::bad("仓库路径不能包含 .git、.local 等隐藏目录"));
        }
        // 拒绝 Windows 盘符/绝对路径形态，避免宿主把 C:/... 当作本机路径。
        if segment.contains(':') {
            return Err(ApiError::bad("仓库路径不能包含盘符或冒号"));
        }
    }
    Ok(path.to_string())
}

fn validate_dev_branch(raw: &str) -> Result<String, ApiError> {
    let branch = raw.trim();
    if branch.is_empty() || branch.chars().count() > 255 {
        return Err(ApiError::bad("分支名不能为空且不能超过 255 个字符"));
    }
    if branch.starts_with('-')
        || branch.contains("..")
        || branch.contains("//")
        || branch.contains("@{")
        || branch
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
        || branch.chars().any(|ch| "~^:?*[\\".contains(ch))
    {
        return Err(ApiError::bad("分支名包含不支持的字符或格式"));
    }
    if branch.ends_with('.')
        || branch.ends_with('/')
        || branch.to_ascii_lowercase().ends_with(".lock")
        || branch == "@"
    {
        return Err(ApiError::bad("分支名格式不合法"));
    }
    Ok(branch.to_string())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevWorkspaceInput {
    pub platform_id: String,
    pub workspace_path: String,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevSelfTestInput {
    pub command: String,
    pub status: String,
    #[serde(default)]
    pub output: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevSelfTestsInput {
    pub platform_id: String,
    pub tests: Vec<DevSelfTestInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevBlockerInput {
    pub platform_id: String,
    pub reason: String,
}

pub fn dev_workspace(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DevWorkspaceInput,
) -> Result<Requirement, ApiError> {
    let index = dev_task_for(snap, actor, reference, &input.platform_id, "更新开发工作区")?;
    let workspace_path = validate_workspace_path(&input.workspace_path)?;
    let branch = input
        .branch
        .as_deref()
        .map(validate_dev_branch)
        .transpose()?;
    let at = crate::now_iso();
    let task = snap.requirements[index]
        .dev_task_mut(&input.platform_id)
        .ok_or_else(|| ApiError::bad("开发任务不存在"))?;
    task.workspace_path = Some(workspace_path.clone());
    task.workspace_initialized_at = Some(at.clone());
    if let Some(branch) = branch {
        task.branch = Some(branch.clone());
    }
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_workspace_updated",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({
            "platformId": input.platform_id,
            "workspacePath": workspace_path,
            "branch": requirement.dev_tasks.iter().find(|task| task.platform_id == input.platform_id).and_then(|task| task.branch.clone()),
        }),
    );
    Ok(requirement)
}

fn validate_self_test(raw: &DevSelfTestInput, at: &str) -> Result<DevSelfTest, ApiError> {
    let command = validate_short_text(&raw.command, "自测命令", 500)?;
    if command.is_empty() {
        return Err(ApiError::bad("自测命令不能为空"));
    }
    let output = validate_long_text(&raw.output, "自测输出", 4000)?;
    let status = raw.status.trim().to_ascii_lowercase();
    if !matches!(status.as_str(), "passed" | "failed" | "skipped") {
        return Err(ApiError::bad("自测状态必须是 passed、failed 或 skipped"));
    }
    Ok(DevSelfTest {
        id: format!("dev-test-{}", uuid::Uuid::new_v4()),
        command,
        status,
        output,
        at: at.to_string(),
    })
}

fn validate_self_tests(tests: &[DevSelfTestInput], at: &str) -> Result<Vec<DevSelfTest>, ApiError> {
    tests
        .iter()
        .map(|raw| validate_self_test(raw, at))
        .collect()
}

/// 同命令覆盖为最新结果；先完成整批校验，再修改任务，避免半批写入。
fn upsert_self_test_results(
    recorded: &mut Vec<DevSelfTest>,
    tests: &[DevSelfTestInput],
    at: &str,
) -> Result<(), ApiError> {
    let validated = validate_self_tests(tests, at)?;
    for test in validated {
        recorded.retain(|existing| existing.command != test.command);
        recorded.push(test);
    }
    Ok(())
}

pub fn dev_self_tests(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DevSelfTestsInput,
) -> Result<Requirement, ApiError> {
    let index = dev_task_for(snap, actor, reference, &input.platform_id, "更新开发自测")?;
    if input.tests.len() > 20 {
        return Err(ApiError::bad("一次最多更新 20 条自测结果"));
    }
    let at = crate::now_iso();
    let task = snap.requirements[index]
        .dev_task_mut(&input.platform_id)
        .ok_or_else(|| ApiError::bad("开发任务不存在"))?;
    upsert_self_test_results(&mut task.self_tests, &input.tests, &at)?;
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_self_tests",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"platformId": input.platform_id, "updated": input.tests.len()}),
    );
    Ok(requirement)
}

pub fn dev_blocker(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DevBlockerInput,
) -> Result<Requirement, ApiError> {
    let index = dev_task_for(snap, actor, reference, &input.platform_id, "更新开发阻塞")?;
    let reason = validate_long_text(&input.reason, "阻塞原因", 1000)?;
    let reason = if reason.is_empty() {
        None
    } else {
        Some(reason)
    };
    let at = crate::now_iso();
    snap.requirements[index]
        .dev_task_mut(&input.platform_id)
        .ok_or_else(|| ApiError::bad("开发任务不存在"))?
        .blocked_reason = reason.clone();
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        if reason.is_some() {
            "requirement.dev_blocked"
        } else {
            "requirement.dev_unblocked"
        },
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"platformId": input.platform_id, "reason": reason}),
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevFinishInput {
    pub platform_id: String,
    #[serde(default)]
    pub note: String,
    /// 实际投入人天；不传就按 started_at→finished_at 推算。
    #[serde(default)]
    pub actual_days: Option<f64>,
    /// 阻塞原因/超时说明，用于估时偏差复盘。
    #[serde(default)]
    pub blocked_reason: Option<String>,
    /// 交给测试的摘要；未传时兼容旧的 note。
    #[serde(default)]
    pub handoff_summary: Option<String>,
    #[serde(default)]
    pub self_tests: Option<Vec<DevSelfTestInput>>,
}

pub fn dev_finish(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DevFinishInput,
    mock_integration: bool,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    check_dev_status(&snap.requirements[index], "完成开发")?;
    check_platform(&snap.requirements[index], &input.platform_id)?;
    snap.requirements[index].ensure_dev_tasks();
    let assignee = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == input.platform_id)
        .and_then(|task| task.assignee_id.clone());
    if !actor.can_plan() && assignee.as_deref() != Some(actor.id.as_str()) {
        return Err(ApiError::forbidden(format!(
            "{} 不是这个平台任务的负责人",
            actor.name
        )));
    }
    if let Some(days) = input.actual_days {
        if !days.is_finite() || days <= 0.0 || days > 365.0 {
            return Err(ApiError::bad("实际投入人天必须在 0 到 365 之间"));
        }
    }
    // 兼容旧 blockedReason 字段的校验；完成交付时统一清空阻塞。
    if let Some(raw) = input.blocked_reason.as_deref() {
        validate_long_text(raw, "阻塞原因", 1000)?;
    }
    let handoff_summary = match input.handoff_summary.as_deref() {
        Some(raw) => {
            let summary = validate_long_text(raw, "交付摘要", 6000)?;
            if summary.is_empty() {
                return Err(ApiError::bad("交付摘要不能为空"));
            }
            summary
        }
        None => {
            let note = validate_long_text(&input.note, "开发说明", 2000)?;
            if note.is_empty() {
                return Err(ApiError::bad("完成交付前必须填写交付摘要或开发说明"));
            }
            note
        }
    };
    if let Some(tests) = &input.self_tests {
        if tests.len() > 20 {
            return Err(ApiError::bad("一次最多更新 20 条自测结果"));
        }
    }
    let at = crate::now_iso();
    let task = snap.requirements[index]
        .dev_task_mut(&input.platform_id)
        .ok_or_else(|| ApiError::bad("开发任务不存在"))?;
    if task.status != DEV_IN_PROGRESS {
        return Err(ApiError::conflict("这个平台任务还没有开始开发"));
    }
    let workspace_path = task
        .workspace_path
        .as_deref()
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| ApiError::bad("完成交付前必须先配置开发工作区仓库路径"))?;
    let workspace_path = validate_workspace_path(workspace_path)?;
    let mut self_tests = task.self_tests.clone();
    if let Some(tests) = &input.self_tests {
        upsert_self_test_results(&mut self_tests, tests, &at)?;
    }
    if self_tests.is_empty() {
        return Err(ApiError::bad("完成交付前至少记录一条开发自测结果"));
    }
    let note = validate_long_text(&input.note, "开发说明", 2000)?;
    let passed = self_tests
        .iter()
        .filter(|test| test.status == "passed")
        .count();
    let failed = self_tests
        .iter()
        .filter(|test| test.status == "failed")
        .count();
    let skipped = self_tests
        .iter()
        .filter(|test| test.status == "skipped")
        .count();
    let handoff_body = format!(
        "{}「{}」{} 开发交付：\n{}\n自测结果：通过 {passed}，失败 {failed}，跳过 {skipped}。",
        snap.requirements[index].code,
        snap.requirements[index].title,
        input.platform_id,
        handoff_summary
    );
    let code = snap.requirements[index].code.clone();
    let platform_id = input.platform_id.clone();
    let task_count = snap.requirements[index].dev_tasks.len();
    let task = snap.requirements[index]
        .dev_task_mut(&input.platform_id)
        .expect("checked dev task");
    // 工作区只保留经过校验的相对路径，绝不持久化宿主绝对路径。
    task.workspace_path = Some(workspace_path);
    task.self_tests = self_tests;
    task.status = DEV_DONE.to_string();
    task.finished_at = Some(at.clone());
    task.note = if input.handoff_summary.is_some() {
        handoff_summary.clone()
    } else {
        note
    };
    task.handoff_summary = handoff_summary;
    task.handoff_at = Some(at.clone());
    task.blocked_reason = None;
    // 实际耗时：优先用手填值，否则按开始到完成的时间差折算（保留 1 位小数）。
    let derived_days = task.started_at.as_deref().and_then(|started| {
        let began = chrono::DateTime::parse_from_rfc3339(started).ok()?;
        let ended = chrono::DateTime::parse_from_rfc3339(at.as_str()).ok()?;
        let secs = (ended - began).num_seconds().max(0) as f64;
        Some(((secs / 86400.0) * 10.0).round() / 10.0)
    });
    task.actual_days = input.actual_days.or(derived_days);
    // 保留 dev_start 按 GITLAB_BRANCH_TEMPLATE 写入的自定义分支；仅在为空时兜底。
    if task.branch.is_none() {
        task.branch = Some(format!("feature/{}-{}", code.to_lowercase(), platform_id));
    }
    if mock_integration {
        // 没有配置 GitLab 时才生成演示 MR/流水线；配置后必须等真实调用结果，
        // 否则一次失败的集成会留下“已成功”的假象。
        task.mr_url = Some(format!(
            "https://gitlab.example.com/member/workbench/-/merge_requests/{}",
            300 + task_count
        ));
        task.pipeline_status = Some("success".to_string());
        task.pipeline_url = Some(format!(
            "https://gitlab.example.com/member/workbench/-/pipelines/{}",
            9000 + task_count
        ));
    }
    // 已经进入测试/测试通过时，完成剩余开发不回退需求状态。
    if snap.requirements[index].all_dev_done()
        && matches!(
            snap.requirements[index].status.as_str(),
            STATUS_PUBLISHED | STATUS_IN_PROGRESS | STATUS_DEV_DONE
        )
    {
        snap.requirements[index].status = STATUS_DEV_DONE.to_string();
    }
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    if requirement.status == STATUS_DEV_DONE {
        let recipients: Vec<String> = requirement
            .tester_id
            .clone()
            .into_iter()
            .collect::<Vec<_>>();
        let recipients = if recipients.is_empty() {
            qa_ids(snap)
        } else {
            recipients
        };
        for qa in recipients {
            snap.notify(
                &qa,
                "test_requested",
                Some(&requirement.id),
                &format!("{} 待测试", requirement.code),
                &handoff_body,
            );
        }
        snap.notify(
            &requirement.owner_id,
            "dev_done",
            Some(&requirement.id),
            &format!("{} 开发完成", requirement.code),
            "所有平台开发任务已完成，进入待测试。",
        );
    }
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_finished",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"platformId": input.platform_id, "allDone": requirement.status == STATUS_DEV_DONE}),
    );
    Ok(requirement)
}

pub fn dev_reopen(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    platform_id: &str,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    ensure_status(
        &snap.requirements[index],
        &[
            STATUS_PUBLISHED,
            STATUS_IN_PROGRESS,
            STATUS_DEV_DONE,
            STATUS_TESTING,
            STATUS_TEST_FAILED,
            STATUS_TEST_PASSED,
        ],
        "重新打开开发",
    )?;
    check_platform(&snap.requirements[index], platform_id)?;
    snap.requirements[index].ensure_dev_tasks();
    let assignee = snap.requirements[index]
        .dev_tasks
        .iter()
        .find(|task| task.platform_id == platform_id)
        .and_then(|task| task.assignee_id.clone());
    if !actor.can_plan() && assignee.as_deref() != Some(actor.id.as_str()) {
        return Err(ApiError::forbidden(format!(
            "{} 不是这个平台任务的负责人",
            actor.name
        )));
    }
    let now = crate::now_iso();
    if let Some(task) = snap.requirements[index].dev_task_mut(platform_id) {
        task.status = DEV_IN_PROGRESS.to_string();
        task.finished_at = None;
        task.pipeline_status = Some("running".to_string());
        if task.started_at.is_none() {
            task.started_at = Some(now.clone());
        }
    }
    if let Some(run) = snap.requirements[index].test_runs.last_mut() {
        if run.status == "running" {
            run.status = "aborted".to_string();
            run.finished_at = Some(now.clone());
        }
    }
    snap.requirements[index].status = STATUS_IN_PROGRESS.to_string();
    snap.requirements[index].updated_at = now;
    let requirement = snap.requirements[index].clone();
    let platform_name = platform_display_name(snap, platform_id);
    // 重开会把已完成的开发拉回进行中，产品和其他平台的开发都要知道。
    let mut reopen_targets: Vec<String> = vec![requirement.owner_id.clone()];
    reopen_targets.extend(
        dev_assignee_ids(&requirement)
            .into_iter()
            .filter(|id| id != &actor.id),
    );
    for target in reopen_targets {
        if target == actor.id {
            continue;
        }
        snap.notify(
            &target,
            "requirement.dev_reopened",
            Some(&requirement.id),
            &format!("{} 重开开发", requirement.code),
            &format!("{} 把 {} 平台的开发重新打开了。", actor.name, platform_name),
        );
    }
    snap.push_event(
        Some(&actor.id),
        "requirement.dev_reopened",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"platformId": platform_id}),
    );
    Ok(requirement)
}

/// 认领测试：和设计一样是「这条需求由谁负责测试」的标记，不代替测试轮次。
pub fn claim_test(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    plan: &WorkPlanInput,
) -> Result<Requirement, ApiError> {
    if !actor.can_test() {
        return Err(ApiError::forbidden(format!(
            "{} 没有认领测试的权限（需要测试/负责人/管理员身份）",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    // 测试不要求开发完成：先认领自己的测试任务，工期同样进入自动排期。
    check_claimable(&snap.requirements[index], "认领测试")?;
    if let Some(holder) = snap.requirements[index].tester_id.clone() {
        if holder != actor.id && !actor.can_plan() {
            return Err(ApiError::conflict(format!(
                "测试已由 {} 认领",
                user_name(snap, &holder)
            )));
        }
    }
    let key = format!("{}|test", snap.requirements[index].id);
    let existing_start = snap.requirements[index].test_planned_start_date.clone();
    let estimate = resolve_estimate(
        snap,
        &snap.requirements[index],
        &key,
        &actor.id,
        snap.requirements[index].test_estimate_days,
        existing_start.as_deref(),
        plan,
    )?;
    let at = crate::now_iso();
    if snap.requirements[index].status == STATUS_BACKLOG {
        snap.requirements[index].status = STATUS_PUBLISHED.to_string();
        snap.requirements[index].in_scope = true;
    }
    if snap.requirements[index].tester_id.as_deref() != Some(actor.id.as_str())
        || snap.requirements[index].test_claimed_at.is_none()
    {
        snap.requirements[index].tester_id = Some(actor.id.clone());
        if snap.requirements[index].test_claimed_at.is_none() {
            snap.requirements[index].test_claimed_at = Some(at.clone());
        }
    }
    snap.requirements[index].test_estimate_days = estimate;
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    snap.mark_requirement_notifications_read(&actor.id, &requirement.id);
    snap.push_event(
        Some(&actor.id),
        "requirement.test_claimed",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"tester": actor.id, "estimateDays": estimate}),
    );
    Ok(requirement)
}

/// 认领之后单独调整工期：设计/某端开发/测试，本人或负责人可改。
pub fn update_work_plan(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: WorkPlanInput,
) -> Result<Requirement, ApiError> {
    let index = req_index(snap, reference, actor)?;
    check_claimable(&snap.requirements[index], "调整工期")?;
    let kind = input.kind.as_deref().map(str::trim).unwrap_or("");
    let platform_id = input
        .platform_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let (key, user_id, current, existing_start) = match kind {
        "design" => {
            let user_id = snap.requirements[index]
                .designer_id
                .clone()
                .ok_or_else(|| ApiError::bad("设计还没有认领"))?;
            (
                format!("{}|design", snap.requirements[index].id),
                user_id,
                snap.requirements[index].design_estimate_days,
                snap.requirements[index].design_planned_start_date.clone(),
            )
        }
        "dev" => {
            let platform_id = platform_id.ok_or_else(|| ApiError::bad("请指定平台"))?;
            let task = snap.requirements[index]
                .dev_tasks
                .iter()
                .find(|task| task.platform_id == platform_id)
                .ok_or_else(|| ApiError::bad("这个平台还没有认领"))?;
            let user_id = task
                .assignee_id
                .clone()
                .ok_or_else(|| ApiError::bad("这个平台还没有认领"))?;
            (
                format!("{}|dev|{}", snap.requirements[index].id, platform_id),
                user_id,
                task.estimate_days,
                task.planned_start_date.clone(),
            )
        }
        "test" => {
            let user_id = snap.requirements[index]
                .tester_id
                .clone()
                .ok_or_else(|| ApiError::bad("测试还没有认领"))?;
            (
                format!("{}|test", snap.requirements[index].id),
                user_id,
                snap.requirements[index].test_estimate_days,
                snap.requirements[index].test_planned_start_date.clone(),
            )
        }
        _ => return Err(ApiError::bad("kind 只能是 design / dev / test")),
    };
    if user_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden("只有认领人或负责人可以调整这条工期"));
    }
    if input.estimate_days.is_none() && input.end_date.is_none() && !input.clear_estimate {
        return Err(ApiError::bad(
            "请填写预计工期或结束日期；清空请传 clearEstimate",
        ));
    }
    let estimate = resolve_estimate(
        snap,
        &snap.requirements[index],
        &key,
        &user_id,
        current,
        existing_start.as_deref(),
        &input,
    )?;
    let at = crate::now_iso();
    match kind {
        "design" => snap.requirements[index].design_estimate_days = estimate,
        "dev" => {
            if let Some(platform_id) = platform_id {
                if let Some(task) = snap.requirements[index].dev_task_mut(platform_id) {
                    task.estimate_days = estimate;
                }
            }
        }
        _ => snap.requirements[index].test_estimate_days = estimate,
    }
    snap.requirements[index].updated_at = at;
    claim_recompute(snap, index);
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.work_planned",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({
            "kind": kind,
            "platformId": platform_id,
            "estimateDays": estimate,
        }),
    );
    Ok(requirement)
}

pub fn test_start(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    if !actor.can_test() {
        return Err(ApiError::forbidden(format!(
            "{} 没有开始测试的权限（需要测试/负责人/管理员身份）",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    ensure_status(
        &snap.requirements[index],
        &[STATUS_DEV_DONE, STATUS_TEST_FAILED, STATUS_TEST_PASSED],
        "开始测试",
    )?;
    if !snap.requirements[index].all_dev_done() {
        return Err(ApiError::conflict("还有平台没有完成开发"));
    }
    if let Some(holder) = snap.requirements[index].tester_id.clone() {
        if holder != actor.id && !actor.can_plan() {
            return Err(ApiError::conflict(format!(
                "测试已由 {} 认领，请等对方提交结论或由负责人改派",
                user_name(snap, &holder)
            )));
        }
    }
    let at = crate::now_iso();
    snap.requirements[index].test_runs.push(TestRun {
        id: format!("test-{}", uuid::Uuid::new_v4()),
        status: "running".to_string(),
        started_at: at.clone(),
        finished_at: None,
        by: actor.id.clone(),
        note: String::new(),
        bug_url: None,
    });
    snap.requirements[index].status = STATUS_TESTING.to_string();
    // 没指定测试负责人时，第一个开始测试的人就是这条需求的测试负责人。
    if snap.requirements[index].tester_id.is_none() {
        snap.requirements[index].tester_id = Some(actor.id.clone());
    }
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "test_started",
        Some(&requirement.id),
        &format!("{} 开始测试", requirement.code),
        &format!("{} 开始测试验证。", actor.name),
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.test_started",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({}),
    );
    Ok(requirement)
}

fn clean_http_url(raw: Option<&str>, label: &str) -> Result<Option<String>, ApiError> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if value.len() > 2000 {
        return Err(ApiError::bad(format!("{label}过长（最多 2000 字符）")));
    }
    let parsed =
        reqwest::Url::parse(value).map_err(|_| ApiError::bad(format!("{label}不是合法 URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ApiError::bad(format!("{label}只支持 http/https")));
    }
    Ok(Some(value.to_string()))
}

fn finish_test(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    passed: bool,
    note: &str,
    bug_url: Option<&str>,
) -> Result<Requirement, ApiError> {
    if !actor.can_test() {
        return Err(ApiError::forbidden(format!(
            "{} 没有提交测试结论的权限（需要测试/负责人/管理员身份）",
            actor.name
        )));
    }
    let note = note.trim();
    if note.chars().count() > 4000 {
        return Err(ApiError::bad("测试说明不能超过 4000 字"));
    }
    let bug_url = clean_http_url(bug_url, "缺陷链接")?;
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].status != STATUS_TESTING {
        return Err(ApiError::conflict("需求不在测试中"));
    }
    let is_tester = snap.requirements[index].tester_id.as_deref() == Some(actor.id.as_str());
    let at = crate::now_iso();
    if let Some(run) = snap.requirements[index].test_runs.last_mut() {
        if run.status != "running" {
            return Err(ApiError::conflict("当前没有进行中的测试轮次"));
        }
        if !actor.can_plan() && !is_tester && run.by != actor.id {
            return Err(ApiError::forbidden(
                "只有认领该需求测试或发起本轮测试的成员可以提交测试结论",
            ));
        }
        run.status = if passed { "passed" } else { "failed" }.to_string();
        run.finished_at = Some(at.clone());
        run.note = note.to_string();
        run.bug_url = bug_url.clone();
    } else {
        return Err(ApiError::conflict("当前没有测试轮次"));
    }
    snap.requirements[index].status = if passed {
        STATUS_TEST_PASSED.to_string()
    } else {
        STATUS_TEST_FAILED.to_string()
    };
    snap.requirements[index].updated_at = at;
    let requirement = snap.requirements[index].clone();
    if passed {
        snap.notify(
            &requirement.owner_id,
            "test_passed",
            Some(&requirement.id),
            &format!("{} 测试通过", requirement.code),
            "测试通过，可以进入冻结与发布。",
        );
        for planner in planner_ids(snap) {
            if planner == requirement.owner_id {
                continue;
            }
            snap.notify(
                &planner,
                "test_passed",
                Some(&requirement.id),
                &format!("{} 测试通过", requirement.code),
                "可以进入冻结与发布。",
            );
        }
    } else {
        for assignee in dev_assignee_ids(&requirement) {
            snap.notify(
                &assignee,
                "test_failed",
                Some(&requirement.id),
                &format!("{} 测试不通过", requirement.code),
                &format!("{}。请修复后重新提交测试。", test_note_text(note)),
            );
        }
        snap.notify(
            &requirement.owner_id,
            "test_failed",
            Some(&requirement.id),
            &format!("{} 测试不通过", requirement.code),
            &format!("{}。", test_note_text(note)),
        );
        // 测试不通过同样是负责人需要跟进的事，通过和不通过都要通知到。
        for planner in planner_ids(snap) {
            if planner == requirement.owner_id || planner == actor.id {
                continue;
            }
            snap.notify(
                &planner,
                "test_failed",
                Some(&requirement.id),
                &format!("{} 测试不通过", requirement.code),
                "测试不通过，请跟进修复进度。",
            );
        }
    }
    snap.push_event(
        Some(&actor.id),
        if passed {
            "requirement.test_passed"
        } else {
            "requirement.test_failed"
        },
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"note": note, "bugUrl": bug_url}),
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestResultInput {
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub bug_url: Option<String>,
}

pub fn test_pass(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: TestResultInput,
) -> Result<Requirement, ApiError> {
    finish_test(snap, actor, reference, true, &input.note, None)
}

pub fn test_fail(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: TestResultInput,
) -> Result<Requirement, ApiError> {
    finish_test(
        snap,
        actor,
        reference,
        false,
        &input.note,
        input.bug_url.as_deref(),
    )
}

pub fn freeze(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    publish_gate: bool,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "冻结需求的")?;
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].status != STATUS_TEST_PASSED {
        return Err(ApiError::conflict("只有测试通过的需求可以冻结"));
    }
    if publish_gate {
        enforce_publish_gate(&snap.requirements[index])?;
    }
    snap.requirements[index].status = STATUS_FROZEN.to_string();
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "requirement.frozen",
        Some(&requirement.id),
        &format!("{} 已冻结", requirement.code),
        "需求已冻结，可以准备发布。",
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.frozen",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({}),
    );
    Ok(requirement)
}

pub fn unfreeze(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "解冻需求的")?;
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].status != STATUS_FROZEN {
        return Err(ApiError::conflict("只有已冻结的需求可以解冻"));
    }
    snap.requirements[index].status = STATUS_TEST_PASSED.to_string();
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.unfrozen",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({}),
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseInput {
    #[serde(default)]
    pub version: String,
}

pub fn release(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: ReleaseInput,
    publish_gate: bool,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "发布需求的")?;
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].status != STATUS_FROZEN {
        return Err(ApiError::conflict("只有已冻结的需求可以发布"));
    }
    if publish_gate {
        enforce_publish_gate(&snap.requirements[index])?;
    }
    let raw_version = validate_short_text(&input.version, "发布版本号", 40)?;
    let version = if raw_version.is_empty() {
        "v1.0.0".to_string()
    } else {
        raw_version
    };
    snap.requirements[index].status = STATUS_RELEASED.to_string();
    snap.requirements[index].release = Some(ReleaseInfo {
        version: version.clone(),
        at: crate::now_iso(),
        by: actor.id.clone(),
    });
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "requirement.released",
        Some(&requirement.id),
        &format!("{} 已发布 {}", requirement.code, version),
        "发布记录已写入需求历史。",
    );
    let iteration_owner = snap
        .iteration(&requirement.iteration_id)
        .and_then(|iteration| iteration.owner_id.clone());
    if let Some(owner) = iteration_owner.filter(|id| id != &requirement.owner_id) {
        snap.notify(
            &owner,
            "requirement.released",
            Some(&requirement.id),
            &format!("{} 已发布 {}", requirement.code, version),
            "发布记录已写入需求历史。",
        );
    }
    snap.push_event(
        Some(&actor.id),
        "requirement.released",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({"version": version}),
    );
    Ok(requirement)
}

/// 发布门禁（可选，由配置开启）：冻结/发布前必须有验收标准，且设计已交付或无需设计。
pub fn enforce_publish_gate(requirement: &Requirement) -> Result<(), ApiError> {
    if requirement.document.acceptance_criteria.trim().is_empty() {
        return Err(ApiError::conflict(
            "发布前请先补充验收标准（文档里的 acceptance criteria 不能为空）",
        ));
    }
    if !matches!(
        requirement.design_status.as_str(),
        DESIGN_NONE | DESIGN_DELIVERED
    ) {
        return Err(ApiError::conflict(
            "发布前请先完成设计交付，或标记为无需设计",
        ));
    }
    Ok(())
}

/// 发布后验收完成：released -> done，形成「发布即终态」之外的验收闭环。
pub fn complete_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "标记需求完成的")?;
    let index = req_index(snap, reference, actor)?;
    if snap.requirements[index].status != STATUS_RELEASED {
        return Err(ApiError::conflict("只有已发布的需求可以标记完成"));
    }
    snap.requirements[index].status = STATUS_DONE.to_string();
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "requirement.done",
        Some(&requirement.id),
        &format!("{} 已完成验收", requirement.code),
        "需求已标记为完成，进入历史归档。",
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.done",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({}),
    );
    Ok(requirement)
}

/// 废弃需求：任何未完成/未取消的需求都可以由负责人取消，进入「已取消」并移出本期。
pub fn cancel_requirement(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
) -> Result<Requirement, ApiError> {
    require_plan(actor, "取消需求的")?;
    let index = req_index(snap, reference, actor)?;
    if matches!(
        snap.requirements[index].status.as_str(),
        STATUS_RELEASED | STATUS_DONE | STATUS_CANCELLED
    ) {
        return Err(ApiError::conflict("已发布、已完成或已取消的需求不能再取消"));
    }
    snap.requirements[index].status = STATUS_CANCELLED.to_string();
    snap.requirements[index].in_scope = false;
    snap.requirements[index].updated_at = crate::now_iso();
    let iteration_id = snap.requirements[index].iteration_id.clone();
    recompute_iteration_schedule(snap, &iteration_id);
    let requirement = snap.requirements[index].clone();
    snap.notify(
        &requirement.owner_id,
        "requirement.cancelled",
        Some(&requirement.id),
        &format!("{} 已取消", requirement.code),
        "需求已标记为取消，移出本期范围并归档。",
    );
    snap.push_event(
        Some(&actor.id),
        "requirement.cancelled",
        Some(&requirement.id),
        Some(&requirement.iteration_id),
        json!({}),
    );
    Ok(requirement)
}

/// 两个提交版本之间的差异：文档（正文/验收/摘要）与原型屏增删。
pub fn version_diff(
    snap: &Snapshot,
    reference: &str,
    actor: &User,
    from: u32,
    to: u32,
) -> Result<serde_json::Value, ApiError> {
    let index = req_index(snap, reference, actor)?;
    let requirement = &snap.requirements[index];
    let pick = |v: u32| {
        requirement
            .versions
            .iter()
            .find(|item| item.version == v)
            .cloned()
            .ok_or_else(|| ApiError::not_found(format!("版本 v{v} 不存在")))
    };
    let from_version = pick(from)?;
    let to_version = pick(to)?;
    let from_doc = from_version.document.clone().unwrap_or_default();
    let to_doc = to_version.document.clone().unwrap_or_default();
    let screens = |v: u32| -> std::collections::BTreeSet<String> {
        requirement
            .prototype_versions
            .iter()
            .find(|item| item.version == v)
            .map(|item| {
                item.files
                    .iter()
                    .map(|file| file.name.clone())
                    .collect::<std::collections::BTreeSet<String>>()
            })
            .unwrap_or_default()
    };
    let from_screens = screens(from);
    let to_screens = screens(to);
    let added: Vec<String> = to_screens.difference(&from_screens).cloned().collect();
    let removed: Vec<String> = from_screens.difference(&to_screens).cloned().collect();
    Ok(json!({
        "from": from,
        "to": to,
        "versionSummary": { "from": from_version.summary, "to": to_version.summary },
        "document": {
            "summary": { "from": from_doc.summary, "to": to_doc.summary },
            "acceptanceCriteria": { "from": from_doc.acceptance_criteria, "to": to_doc.acceptance_criteria },
            "body": { "from": from_doc.body, "to": to_doc.body }
        },
        "prototypeScreens": { "added": added, "removed": removed }
    }))
}

/// 跨项目的人员负载总览：每个在岗成员在手未完成的开发任务数、估时人天与负责的需求数。
pub fn global_overview(snap: &Snapshot) -> serde_json::Value {
    use std::collections::HashMap;
    let open_states = [DEV_ASSIGNED, DEV_IN_PROGRESS];
    let mut per_user: HashMap<&str, (i64, f64, i64)> = HashMap::new();
    let mut total_requirements = 0i64;
    for requirement in &snap.requirements {
        if matches!(
            requirement.status.as_str(),
            STATUS_CREATING | STATUS_CREATE_FAILED
        ) {
            continue;
        }
        total_requirements += 1;
        per_user
            .entry(requirement.owner_id.as_str())
            .or_insert((0, 0.0, 0))
            .2 += 1;
    }
    let mut total_open_tasks = 0i64;
    for requirement in &snap.requirements {
        for task in &requirement.dev_tasks {
            let Some(assignee) = task.assignee_id.as_deref() else {
                continue;
            };
            if open_states.contains(&task.status.as_str()) {
                let entry = per_user.entry(assignee).or_insert((0, 0.0, 0));
                entry.0 += 1;
                entry.1 += task.estimate_days.unwrap_or(0.0);
                total_open_tasks += 1;
            }
        }
    }
    let mut users: Vec<serde_json::Value> = snap
        .users
        .iter()
        .filter(|user| user.active)
        .filter_map(|user| {
            per_user.get(user.id.as_str()).map(|(tasks, days, owned)| {
                json!({
                    "id": user.id,
                    "name": user.name,
                    "roles": user.roles,
                    "openTasks": tasks,
                    "openEstimateDays": days,
                    "ownedRequirements": owned,
                })
            })
        })
        .collect();
    users.sort_by(|a, b| {
        b["openTasks"]
            .as_i64()
            .cmp(&a["openTasks"].as_i64())
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    json!({
        "users": users,
        "totals": {
            "requirements": total_requirements,
            "openTasks": total_open_tasks,
        }
    })
}

// ---------------------------------------------------------------------------
// Platform configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformGroupInput {
    pub name: Option<String>,
    pub order: Option<i64>,
    pub active: Option<bool>,
    pub supports_api_doc: Option<bool>,
}

pub fn create_platform_group(
    snap: &mut Snapshot,
    actor: &User,
    input: PlatformGroupInput,
) -> Result<PlatformGroup, ApiError> {
    require_plan(actor, "配置平台的")?;
    let name = validate_short_text(input.name.as_deref().unwrap_or_default(), "平台组名称", 60)?;
    if name.is_empty() {
        return Err(ApiError::bad("平台组名称不能为空"));
    }
    let id = make_entity_id(
        snap.groups.iter().map(|item| item.id.as_str()),
        "group",
        &name,
    );
    let group = PlatformGroup {
        id,
        name,
        order: input
            .order
            .unwrap_or_else(|| next_order(&snap.groups, |item| item.order)),
        active: input.active.unwrap_or(true),
        supports_api_doc: input.supports_api_doc.unwrap_or(false),
    };
    snap.groups.push(group.clone());
    snap.push_event(
        Some(&actor.id),
        "platform_group.created",
        None,
        None,
        json!({"id": group.id, "name": group.name}),
    );
    Ok(group)
}

pub fn update_platform_group(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: PlatformGroupInput,
) -> Result<PlatformGroup, ApiError> {
    require_plan(actor, "配置平台的")?;
    let index = snap
        .groups
        .iter()
        .position(|group| group.id == id)
        .ok_or_else(|| ApiError::not_found("平台组不存在"))?;
    if let Some(raw_name) = input.name {
        let name = validate_short_text(&raw_name, "平台组名称", 60)?;
        if name.is_empty() {
            return Err(ApiError::bad("平台组名称不能为空"));
        }
        snap.groups[index].name = name;
    }
    if let Some(order) = input.order {
        snap.groups[index].order = order;
    }
    if let Some(active) = input.active {
        snap.groups[index].active = active;
    }
    if let Some(doc) = input.supports_api_doc {
        snap.groups[index].supports_api_doc = doc;
    }
    let group = snap.groups[index].clone();
    snap.push_event(
        Some(&actor.id),
        "platform_group.updated",
        None,
        None,
        json!({"id": group.id, "name": group.name, "active": group.active}),
    );
    Ok(group)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInput {
    pub name: Option<String>,
    pub short_name: Option<String>,
    pub group_id: Option<String>,
    pub order: Option<i64>,
    pub active: Option<bool>,
    pub owner_id: Option<String>,
    pub lead_ids: Option<Vec<String>>,
    pub gitlab_project_id: Option<String>,
    pub gitlab_project_path: Option<String>,
}

// 平台负责人/接口人必须是真实存在的用户，否则通知、权限校验会指向一个不存在的账号。
fn platform_user_ids(
    snap: &Snapshot,
    ids: &[String],
    label: &str,
) -> Result<Vec<String>, ApiError> {
    let mut clean: Vec<String> = Vec::new();
    for id in ids {
        let id = id.trim();
        if id.is_empty() || clean.iter().any(|known| known == id) {
            continue;
        }
        if snap.user(id).is_none() {
            return Err(ApiError::bad(format!("{label}「{id}」不是已有用户")));
        }
        clean.push(id.to_string());
    }
    Ok(clean)
}

fn platform_owner_id(snap: &Snapshot, raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let raw = raw.map(str::trim).filter(|id| !id.is_empty());
    if let Some(id) = raw {
        platform_user_ids(snap, std::slice::from_ref(&id.to_string()), "平台负责人")?;
    }
    Ok(raw.map(str::to_string))
}

fn clean_gitlab_project_id(raw: Option<String>) -> Result<Option<String>, ApiError> {
    match raw {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if !crate::gitlab::is_valid_project_id(trimmed) {
                return Err(ApiError::bad("GitLab 项目 ID 必须为纯数字"));
            }
            Ok(Some(trimmed.to_string()))
        }
        None => Ok(None),
    }
}

fn clean_gitlab_project_path(raw: Option<String>) -> Result<Option<String>, ApiError> {
    match raw {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if !crate::gitlab::is_valid_project_path(trimmed) {
                return Err(ApiError::bad("GitLab 项目路径不能包含 ..、:// 或控制字符"));
            }
            Ok(Some(trimmed.to_string()))
        }
        None => Ok(None),
    }
}

pub fn create_platform(
    snap: &mut Snapshot,
    actor: &User,
    input: PlatformInput,
) -> Result<Platform, ApiError> {
    require_plan(actor, "配置平台的")?;
    let name = validate_short_text(input.name.as_deref().unwrap_or_default(), "平台名称", 60)?;
    if name.is_empty() {
        return Err(ApiError::bad("平台名称不能为空"));
    }
    let group_id = input
        .group_id
        .ok_or_else(|| ApiError::bad("请选择平台组"))?;
    let group = snap
        .groups
        .iter()
        .find(|group| group.id == group_id)
        .ok_or_else(|| ApiError::bad("平台组不存在"))?;
    if !group.active {
        return Err(ApiError::conflict("不能往已归档的平台组里添加平台"));
    }
    let id = make_entity_id(
        snap.platforms.iter().map(|item| item.id.as_str()),
        "platform",
        &name,
    );
    let short_name = match input.short_name {
        Some(raw) => {
            let trimmed = validate_short_text(&raw, "平台简称", 24)?;
            if trimmed.is_empty() {
                validate_short_text(&name, "平台简称", 24)?
            } else {
                trimmed
            }
        }
        None => name.chars().take(24).collect(),
    };
    let order = input.order.unwrap_or_else(|| {
        next_order(
            &snap
                .platforms
                .iter()
                .filter(|platform| platform.group_id == group_id)
                .collect::<Vec<_>>(),
            |item| item.order,
        )
    });
    let platform = Platform {
        id,
        group_id,
        name,
        short_name,
        order,
        active: input.active.unwrap_or(true),
        owner_id: platform_owner_id(snap, input.owner_id.as_deref())?,
        lead_ids: platform_user_ids(snap, &input.lead_ids.unwrap_or_default(), "平台接口人")?,
        gitlab_project_id: clean_gitlab_project_id(input.gitlab_project_id)?,
        gitlab_project_path: clean_gitlab_project_path(input.gitlab_project_path)?,
    };
    snap.platforms.push(platform.clone());
    snap.push_event(
        Some(&actor.id),
        "platform.created",
        None,
        None,
        json!({"id": platform.id, "name": platform.name, "groupId": platform.group_id}),
    );
    Ok(platform)
}

pub fn update_platform(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: PlatformInput,
) -> Result<Platform, ApiError> {
    require_plan(actor, "配置平台的")?;
    let index = snap
        .platforms
        .iter()
        .position(|platform| platform.id == id)
        .ok_or_else(|| ApiError::not_found("平台不存在"))?;
    if let Some(raw_name) = input.name {
        let name = validate_short_text(&raw_name, "平台名称", 60)?;
        if name.is_empty() {
            return Err(ApiError::bad("平台名称不能为空"));
        }
        snap.platforms[index].name = name;
    }
    if let Some(raw_short) = input.short_name {
        let short_name = validate_short_text(&raw_short, "平台简称", 24)?;
        if short_name.is_empty() {
            return Err(ApiError::bad("平台简称不能为空"));
        }
        snap.platforms[index].short_name = short_name;
    }
    if let Some(group_id) = input.group_id {
        if group_id != snap.platforms[index].group_id {
            let group = snap
                .groups
                .iter()
                .find(|group| group.id == group_id)
                .ok_or_else(|| ApiError::bad("平台组不存在"))?;
            if !group.active {
                return Err(ApiError::conflict("不能移动到已归档的平台组"));
            }
            snap.platforms[index].group_id = group_id;
        }
    }
    if let Some(order) = input.order {
        snap.platforms[index].order = order;
    }
    if let Some(active) = input.active {
        snap.platforms[index].active = active;
    }
    if input.owner_id.is_some() {
        snap.platforms[index].owner_id = platform_owner_id(snap, input.owner_id.as_deref())?;
    }
    if let Some(lead_ids) = input.lead_ids {
        snap.platforms[index].lead_ids = platform_user_ids(snap, &lead_ids, "平台接口人")?;
    }
    if input.gitlab_project_id.is_some() {
        snap.platforms[index].gitlab_project_id = clean_gitlab_project_id(input.gitlab_project_id)?;
    }
    if input.gitlab_project_path.is_some() {
        snap.platforms[index].gitlab_project_path =
            clean_gitlab_project_path(input.gitlab_project_path)?;
    }
    let platform = snap.platforms[index].clone();
    snap.push_event(
        Some(&actor.id),
        "platform.updated",
        None,
        None,
        json!({"id": platform.id, "name": platform.name, "active": platform.active}),
    );
    Ok(platform)
}

pub fn archive_platform(
    snap: &mut Snapshot,
    actor: &User,
    table: &str,
    id: &str,
    active: bool,
) -> Result<(), ApiError> {
    require_plan(actor, "归档平台的")?;
    if table == "platform-groups" {
        let group = snap
            .groups
            .iter_mut()
            .find(|group| group.id == id)
            .ok_or_else(|| ApiError::not_found("平台组不存在"))?;
        group.active = active;
        let name = group.name.clone();
        snap.push_event(
            Some(&actor.id),
            if active {
                "platform_group.restored"
            } else {
                "platform_group.archived"
            },
            None,
            None,
            json!({"id": id, "name": name}),
        );
    } else {
        let platform = snap
            .platforms
            .iter_mut()
            .find(|platform| platform.id == id)
            .ok_or_else(|| ApiError::not_found("平台不存在"))?;
        platform.active = active;
        let name = platform.name.clone();
        snap.push_event(
            Some(&actor.id),
            if active {
                "platform.restored"
            } else {
                "platform.archived"
            },
            None,
            None,
            json!({"id": id, "name": name}),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Onboarding
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnboardingInput {
    pub active_role: Option<String>,
    #[serde(default)]
    pub platform_ids: Option<Vec<String>>,
    #[serde(default)]
    pub folder_configured: Option<bool>,
}

pub fn complete_onboarding(
    snap: &mut Snapshot,
    actor: &User,
    input: OnboardingInput,
) -> Result<User, ApiError> {
    let index = snap
        .users
        .iter()
        .position(|user| user.id == actor.id)
        .ok_or_else(|| ApiError::not_found("用户不存在"))?;
    let role = input
        .active_role
        .filter(|value| !value.is_empty())
        .or_else(|| snap.users[index].active_role.clone())
        .or_else(|| snap.users[index].roles.first().cloned());
    if let Some(role) = &role {
        if !snap.users[index].has_role(role) {
            return Err(ApiError::bad(format!("当前账号没有「{role}」身份")));
        }
    }
    let active_ids: HashSet<String> = active_platforms(snap)
        .into_iter()
        .map(|platform| platform.id.clone())
        .collect();
    let mut allowed_ids: HashSet<String> = snap.users[index].platforms.iter().cloned().collect();
    for platform in active_platforms(snap) {
        if platform.owner_id.as_deref() == Some(actor.id.as_str())
            || platform.lead_ids.iter().any(|id| id == &actor.id)
        {
            allowed_ids.insert(platform.id.clone());
        }
    }
    let requested = input.platform_ids.unwrap_or_else(|| {
        snap.users[index]
            .active_platform_ids
            .iter()
            .filter(|id| allowed_ids.contains(*id))
            .cloned()
            .collect()
    });
    if requested.iter().any(|id| !active_ids.contains(id)) {
        return Err(ApiError::bad("平台不存在或已归档"));
    }
    if requested.iter().any(|id| !allowed_ids.contains(id)) {
        return Err(ApiError::forbidden("只能选择自己负责或已分配的平台"));
    }
    snap.users[index].active_role = role;
    snap.users[index].active_platform_ids = requested.into_iter().collect();
    if snap.users[index].onboarding_completed_at.is_none() {
        snap.users[index].onboarding_completed_at = Some(crate::now_iso());
    }
    if let Some(flag) = input.folder_configured {
        snap.users[index].folder_configured = flag;
    }
    Ok(snap.users[index].clone())
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInput {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub role_packs: Vec<String>,
    pub content: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub scope: String,
}

pub fn valid_role(role: &str) -> bool {
    matches!(
        role,
        ROLE_LEAD | ROLE_PRODUCT | ROLE_DESIGN | ROLE_DEV | ROLE_QA | ROLE_ADMIN
    )
}

pub fn create_skill(
    snap: &mut Snapshot,
    actor: &User,
    input: SkillInput,
) -> Result<Skill, ApiError> {
    let name = input.name.trim().to_string();
    if name.is_empty()
        || name.chars().count() > 80
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(ApiError::bad(
            "技能名称只能包含字母、数字、短横线和下划线，最多 80 字符",
        ));
    }
    if snap.skills.iter().any(|skill| skill.name == name) {
        return Err(ApiError::conflict(format!("技能「{name}」已存在")));
    }
    if input.content.trim().is_empty() {
        return Err(ApiError::bad("技能内容不能为空"));
    }
    if input.content.chars().count() > 200_000 {
        return Err(ApiError::bad("技能内容不能超过 200,000 字"));
    }
    if input.description.chars().count() > 4_000 {
        return Err(ApiError::bad("技能说明不能超过 4,000 字"));
    }
    if input.summary.chars().count() > 500 {
        return Err(ApiError::bad("版本说明不能超过 500 字"));
    }
    let scope = if input.scope == "global" && actor.can_plan() {
        "global"
    } else {
        "personal"
    };
    let role_packs: Vec<String> = input
        .role_packs
        .into_iter()
        .filter(|role| valid_role(role))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let at = crate::now_iso();
    let version = SkillVersion {
        version: 1,
        content: input.content,
        summary: if input.summary.trim().is_empty() {
            "初始版本".to_string()
        } else {
            input.summary.trim().to_string()
        },
        at: at.clone(),
        by: actor.id.clone(),
        // 团队技能也必须走审核；作者不能借“创建即 approved”给自己发权限。
        decision: None,
        comment: String::new(),
        reviewed_by: None,
        reviewed_at: None,
    };
    let skill = Skill {
        id: format!("skill-{}", uuid::Uuid::new_v4()),
        name: name.clone(),
        description: input.description.trim().to_string(),
        role_packs,
        scope: scope.to_string(),
        status: "pending_review".to_string(),
        owner_id: actor.id.clone(),
        versions: vec![version],
        usage_count: 0,
        disabled_projects: Vec::new(),
        created_at: at.clone(),
        updated_at: at,
    };
    snap.skills.push(skill.clone());
    for planner in planner_ids(snap) {
        if planner == actor.id {
            continue;
        }
        snap.notify(
            &planner,
            "skill_review_requested",
            None,
            &format!("技能 {name} 等待审核"),
            &format!(
                "{} 上传了{}技能「{name}」。",
                actor.name,
                if scope == "global" {
                    "团队"
                } else {
                    "个人"
                }
            ),
        );
    }
    snap.push_event(
        Some(&actor.id),
        "skill.created",
        None,
        None,
        json!({"name": name, "scope": scope}),
    );
    Ok(skill)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillVersionInput {
    pub content: String,
    #[serde(default)]
    pub summary: String,
}

pub fn add_skill_version(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: SkillVersionInput,
) -> Result<Skill, ApiError> {
    let index = snap
        .skills
        .iter()
        .position(|skill| skill.id == id)
        .ok_or_else(|| ApiError::not_found("技能不存在"))?;
    if snap.skills[index].owner_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden("只有技能所有者或负责人可以上传新版本"));
    }
    if snap.skills[index].status == "archived" {
        return Err(ApiError::conflict("已归档的技能不能上传新版本，请先恢复"));
    }
    if input.content.trim().is_empty() {
        return Err(ApiError::bad("技能内容不能为空"));
    }
    if input.content.chars().count() > 200_000 {
        return Err(ApiError::bad("技能内容不能超过 200,000 字"));
    }
    if input.summary.chars().count() > 500 {
        return Err(ApiError::bad("版本说明不能超过 500 字"));
    }
    // 新版本一律进入审核，避免上传者自己把未审核内容上线。
    let version = snap.skills[index].versions.len() as u32 + 1;
    let at = crate::now_iso();
    snap.skills[index].versions.push(SkillVersion {
        version,
        content: input.content,
        summary: if input.summary.trim().is_empty() {
            format!("v{version}")
        } else {
            input.summary.trim().to_string()
        },
        at: at.clone(),
        by: actor.id.clone(),
        decision: None,
        comment: String::new(),
        reviewed_by: None,
        reviewed_at: None,
    });
    snap.skills[index].status = "pending_review".to_string();
    snap.skills[index].updated_at = at;
    let skill = snap.skills[index].clone();
    for planner in planner_ids(snap) {
        // 上传者自己就是负责人时不必再提醒自己。
        if planner == actor.id {
            continue;
        }
        snap.notify(
            &planner,
            "skill_review_requested",
            None,
            &format!("技能 {} v{version} 等待审核", skill.name),
            &format!("{} 上传了新版本。", actor.name),
        );
    }
    snap.push_event(
        Some(&actor.id),
        "skill.version_created",
        None,
        None,
        json!({"name": skill.name, "version": version}),
    );
    Ok(skill)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpdateInput {
    pub description: Option<String>,
    pub role_packs: Option<Vec<String>>,
    pub status: Option<String>,
}

pub fn update_skill(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: SkillUpdateInput,
) -> Result<Skill, ApiError> {
    let index = snap
        .skills
        .iter()
        .position(|skill| skill.id == id)
        .ok_or_else(|| ApiError::not_found("技能不存在"))?;
    if snap.skills[index].owner_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden("只有技能所有者或负责人可以修改技能"));
    }
    if let Some(description) = input.description.as_deref() {
        let description = description.trim();
        if description.chars().count() > 4000 {
            return Err(ApiError::bad("技能说明不能超过 4000 字"));
        }
        snap.skills[index].description = description.to_string();
    }
    if let Some(role_packs) = input.role_packs {
        snap.skills[index].role_packs = role_packs
            .into_iter()
            .filter(|role| valid_role(role))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
    }
    if let Some(status) = input.status {
        if !["active", "archived", "pending_review"].contains(&status.as_str()) {
            return Err(ApiError::bad("技能状态不合法"));
        }
        if status == "active" {
            let approved = snap.skills[index]
                .versions
                .last()
                .map(|version| version.decision.as_deref() == Some("approved"))
                .unwrap_or(false);
            if !approved {
                return Err(ApiError::conflict("技能最新版本还没有通过审核，不能启用"));
            }
        }
        snap.skills[index].status = status;
    }
    snap.skills[index].updated_at = crate::now_iso();
    let skill = snap.skills[index].clone();
    // 启用、归档、改适用角色都要能在审计日志里追到是谁改的。
    snap.push_event(
        Some(&actor.id),
        "skill.updated",
        None,
        None,
        json!({
            "name": skill.name,
            "status": skill.status,
            "rolePacks": skill.role_packs,
            "descriptionChanged": input.description.is_some(),
        }),
    );
    Ok(skill)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillReviewInput {
    pub decision: String,
    #[serde(default)]
    pub comment: String,
}

pub fn review_skill(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: SkillReviewInput,
) -> Result<Skill, ApiError> {
    require_plan(actor, "审核技能的")?;
    let index = snap
        .skills
        .iter()
        .position(|skill| skill.id == id)
        .ok_or_else(|| ApiError::not_found("技能不存在"))?;
    if snap.skills[index].owner_id == actor.id && !actor.has_role(ROLE_ADMIN) {
        return Err(ApiError::forbidden("不能审核自己创建的技能"));
    }
    let approved = match input.decision.as_str() {
        "approve" | "approved" | "通过" => true,
        "reject" | "rejected" | "退回" => false,
        _ => return Err(ApiError::bad("decision 只能是 approve 或 reject")),
    };
    let at = crate::now_iso();
    let version = {
        let latest = snap.skills[index]
            .versions
            .last_mut()
            .ok_or_else(|| ApiError::conflict("技能还没有版本"))?;
        if latest.decision.is_some() {
            return Err(ApiError::conflict("当前版本已经审核过"));
        }
        latest.decision = Some(if approved { "approved" } else { "rejected" }.to_string());
        latest.comment = bounded_text(&input.comment, "审核意见", 4_000)?;
        latest.reviewed_by = Some(actor.id.clone());
        latest.reviewed_at = Some(at.clone());
        latest.version
    };
    snap.skills[index].status = if approved {
        "active".to_string()
    } else {
        "changes_requested".to_string()
    };
    snap.skills[index].updated_at = at.clone();
    let skill = snap.skills[index].clone();
    snap.notify(
        &skill.owner_id,
        "skill_reviewed",
        None,
        &format!(
            "技能 {} v{version} {}",
            skill.name,
            if approved { "已通过" } else { "被退回" }
        ),
        &skill.versions[skill.versions.len() - 1].comment,
    );
    snap.push_event(
        Some(&actor.id),
        "skill.reviewed",
        None,
        None,
        json!({"name": skill.name, "version": version, "approved": approved}),
    );
    Ok(skill)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillProjectsInput {
    #[serde(default)]
    pub disabled_projects: Vec<String>,
}

/// 技能对当前用户是否可见（与 /skills 列表权限一致）。
pub fn skill_visible_to(skill: &Skill, actor: &User) -> bool {
    if actor.has_role(ROLE_ADMIN) {
        return true;
    }
    if actor.can_plan() {
        return skill.scope == "global" || skill.owner_id == actor.id;
    }
    (skill.scope == "global" && skill.status == "active") || skill.owner_id == actor.id
}

/// 配置技能在哪些项目里停用（仅管理员）。
pub fn set_skill_projects(
    snap: &mut Snapshot,
    actor: &User,
    id: &str,
    input: SkillProjectsInput,
) -> Result<Skill, ApiError> {
    if !actor.has_role(ROLE_ADMIN) {
        return Err(ApiError::forbidden("只有管理员可以配置技能的启用范围"));
    }
    let index = snap
        .skills
        .iter()
        .position(|skill| skill.id == id)
        .ok_or_else(|| ApiError::not_found("技能不存在"))?;
    let mut seen = HashSet::new();
    let mut list = Vec::new();
    for project in input.disabled_projects {
        let trimmed = project.trim().to_string();
        if trimmed.is_empty() || !seen.insert(trimmed.clone()) {
            continue;
        }
        if !snap.projects.iter().any(|item| item.id == trimmed) {
            return Err(ApiError::bad(format!("项目不存在：{trimmed}")));
        }
        list.push(trimmed);
    }
    snap.skills[index].disabled_projects = list;
    snap.skills[index].updated_at = crate::now_iso();
    Ok(snap.skills[index].clone())
}

// ---------------------------------------------------------------------------
// 需求活文档与附件/设计稿
// ---------------------------------------------------------------------------
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentInput {
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub acceptance_criteria: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub expected_version: Option<u32>,
}

fn bounded_text(value: &str, label: &str, max: usize) -> Result<String, ApiError> {
    // 上限按字符数算：按字节算会让中文正文只拿到三分之一的额度。
    if value.chars().count() > max {
        return Err(ApiError::bad(format!("{label}过长（最多 {max} 字符）")));
    }
    Ok(value.trim().to_string())
}

pub fn apply_document_update(
    requirement: &mut Requirement,
    actor: &User,
    input: DocumentInput,
) -> Result<(EventDraft, Vec<NotificationDraft>), ApiError> {
    if !actor.can_product() && !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 没有编辑需求文档的权限（需要产品/负责人/管理员身份）",
            actor.name
        )));
    }
    if !actor.can_plan() && !requirement_visible_to(requirement, actor) {
        return Err(ApiError::not_found("需求不存在"));
    }
    check_not_creating(requirement, "编辑需求文档")?;
    // 有产品身份不等于能改任意需求的文档：只有这条需求的产品负责人，
    // 或负责人/管理员才能写，否则 A 产品可以把 B 产品的需求改成完全不同的内容。
    if requirement.owner_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden(
            "只有这条需求的产品负责人或负责人/管理员可以编辑需求文档",
        ));
    }
    if input.summary.is_none() && input.acceptance_criteria.is_none() && input.body.is_none() {
        return Err(ApiError::bad("没有需要保存的文档内容"));
    }
    if let Some(expected) = input.expected_version {
        if expected != requirement.document.version {
            return Err(ApiError::conflict("需求文档已被其他人更新，请刷新后再保存"));
        }
    }
    if let Some(summary) = input.summary {
        requirement.document.summary = bounded_text(&summary, "需求摘要", 4_000)?;
    }
    if let Some(criteria) = input.acceptance_criteria {
        requirement.document.acceptance_criteria = bounded_text(&criteria, "验收标准", 40_000)?;
    }
    if let Some(body) = input.body {
        requirement.document.body = bounded_text(&body, "需求正文", 200_000)?;
    }
    let at = crate::now_iso();
    requirement.document.version += 1;
    requirement.document.updated_at = Some(at.clone());
    requirement.document.updated_by = Some(actor.id.clone());
    requirement.updated_at = at;
    let mut audience: Vec<String> = dev_assignee_ids(requirement);
    if let Some(designer) = &requirement.designer_id {
        audience.push(designer.clone());
    }
    if requirement.owner_id != actor.id {
        audience.push(requirement.owner_id.clone());
    }
    audience.sort();
    audience.dedup();
    let notifications: Vec<NotificationDraft> = audience
        .into_iter()
        .filter(|user_id| user_id != &actor.id)
        .map(|user_id| NotificationDraft {
            user_id,
            kind: "requirement.document_updated".to_string(),
            requirement_id: Some(requirement.id.clone()),
            title: format!("{} 需求文档已更新", requirement.code),
            body: format!(
                "{} 更新了需求文档（文档 v{}），请查看最新摘要与验收标准。",
                actor.name, requirement.document.version
            ),
        })
        .collect();
    let event = EventDraft {
        actor_id: Some(actor.id.clone()),
        kind: "requirement.document_updated".to_string(),
        requirement_id: Some(requirement.id.clone()),
        iteration_id: Some(requirement.iteration_id.clone()),
        payload: json!({"documentVersion": requirement.document.version}),
    };
    Ok((event, notifications))
}

#[cfg(test)]
pub fn update_requirement_document(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: DocumentInput,
) -> Result<Requirement, ApiError> {
    if !actor.can_product() && !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 没有编辑需求文档的权限（需要产品/负责人/管理员身份）",
            actor.name
        )));
    }
    let index = req_index(snap, reference, actor)?;
    let (event, notifications) =
        apply_document_update(&mut snap.requirements[index], actor, input)?;
    let requirement = snap.requirements[index].clone();
    for notice in notifications {
        snap.notify(
            &notice.user_id,
            &notice.kind,
            notice.requirement_id.as_deref(),
            &notice.title,
            &notice.body,
        );
    }
    snap.push_event(
        event.actor_id.as_deref(),
        &event.kind,
        event.requirement_id.as_deref(),
        event.iteration_id.as_deref(),
        event.payload,
    );
    Ok(requirement)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactInput {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub encoding: String,
    #[serde(default)]
    pub design_version: Option<String>,
}

fn clean_artifact_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim().replace('\\', "/");
    if name.is_empty() {
        return Err(ApiError::bad("附件名称不能为空"));
    }
    if name.len() > 240 {
        return Err(ApiError::bad("附件名称过长（最多 240 字符）"));
    }
    if name.starts_with('/') || name.split('/').any(|part| part == "..") {
        return Err(ApiError::bad("附件名称不能包含路径穿越"));
    }
    if name.chars().any(|ch| ch.is_control()) {
        return Err(ApiError::bad("附件名称不能包含控制字符"));
    }
    Ok(name)
}

fn clean_content_type(raw: &str) -> String {
    let value = raw.trim().to_ascii_lowercase();
    if value.is_empty()
        || value.len() > 100
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || "/+-.;=_".contains(ch))
    {
        return "text/plain".to_string();
    }
    // 只允许被动内容类型；HTML/SVG/JS 等主动内容一律降级，避免同源 Blob 预览执行脚本。
    match value.split(';').next().unwrap_or("").trim() {
        "text/plain" | "text/markdown" | "application/json" | "image/png" | "image/jpeg"
        | "image/gif" | "image/webp" | "application/pdf" => value,
        _ => "application/octet-stream".to_string(),
    }
}

fn decoded_base64_len(content: &str) -> Result<usize, ApiError> {
    let compact: String = content
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    if compact.is_empty() || !compact.len().is_multiple_of(4) {
        return Err(ApiError::bad("base64 内容不合法（长度必须是 4 的倍数）"));
    }
    if !compact
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '/' || ch == '=')
    {
        return Err(ApiError::bad("base64 内容包含非法字符"));
    }
    let padding = compact.chars().rev().take_while(|ch| *ch == '=').count();
    if padding > 2 {
        return Err(ApiError::bad("base64 内容补位不合法"));
    }
    let unpadded = &compact[..compact.len() - padding];
    if unpadded.contains('=') {
        return Err(ApiError::bad("base64 补位只能出现在末尾"));
    }
    Ok(compact.len() / 4 * 3 - padding)
}

pub fn add_artifact(
    snap: &mut Snapshot,
    actor: &User,
    reference: &str,
    input: ArtifactInput,
) -> Result<ArtifactMeta, ApiError> {
    let index = req_index(snap, reference, actor)?;
    check_not_creating(&snap.requirements[index], "上传附件")?;
    let kind = match input.kind.trim() {
        "design" => "design",
        // 产品原型由产品本机自动同步成附件：原型和设计稿一样要对设计/
        // 开发/测试可见，不能退化成普通附件。
        "prototype" => "prototype",
        "test-report" => "test-report",
        _ => "attachment",
    };
    if kind == "design" {
        if !actor.can_design() {
            return Err(ApiError::forbidden(format!(
                "{} 没有上传设计稿的权限（需要设计/负责人/管理员身份）",
                actor.name
            )));
        }
        if snap.requirements[index].design_status == DESIGN_NONE {
            return Err(ApiError::conflict("该需求标记为无需设计"));
        }
    }
    // 原型和测试报告会被宿主写进每个人的本机需求目录（mirrorPrototypesForUser），
    // 所以必须和设计稿一样有角色门槛：否则任何登录用户都能往别人的原型目录里写文件，
    // 或者伪造一份“测试通过”的证据。
    if kind == "prototype" && snap.requirements[index].owner_id != actor.id && !actor.can_plan() {
        return Err(ApiError::forbidden(format!(
            "{} 不是这条需求的产品负责人，不能上传原型",
            actor.name
        )));
    }
    if kind == "test-report" && !actor.can_test() {
        return Err(ApiError::forbidden(format!(
            "{} 没有上传测试报告的权限（需要测试/负责人/管理员身份）",
            actor.name
        )));
    }
    let content = input.content;
    if content.is_empty() {
        return Err(ApiError::bad("附件内容为空"));
    }
    let encoding = match input.encoding.trim() {
        "" => "",
        "base64" => "base64",
        other => return Err(ApiError::bad(format!("不支持的附件编码：{other}"))),
    };
    let decoded_size = if encoding == "base64" {
        let size = decoded_base64_len(&content)?;
        if size > 3_000_000 {
            return Err(ApiError::bad("附件过大（解码后最多 3 MB）"));
        }
        size
    } else {
        if content.len() > 4_000_000 {
            return Err(ApiError::bad("附件过大（最多 4 MB 文本）"));
        }
        content.len()
    };
    // 附件正文存在快照 JSON 里；只限单文件不够，累计几百个 3 MB 附件会把每次
    // 状态读取和整份快照写放大到不可用。这里限制每条需求的附件数量和总字节数。
    let existing_bytes = snap.requirements[index]
        .artifacts
        .iter()
        .fold(0usize, |sum, item| sum.saturating_add(item.size));
    if snap.requirements[index].artifacts.len() >= 100 {
        return Err(ApiError::bad("每条需求最多保存 100 个附件"));
    }
    if existing_bytes.saturating_add(decoded_size) > 50 * 1024 * 1024 {
        return Err(ApiError::bad("每条需求的附件总量不能超过 50 MB"));
    }
    let meta = ArtifactMeta {
        id: format!("art-{}", uuid::Uuid::new_v4()),
        requirement_id: snap.requirements[index].id.clone(),
        name: clean_artifact_name(&input.name)?,
        kind: kind.to_string(),
        content_type: clean_content_type(&input.content_type),
        encoding: encoding.to_string(),
        size: decoded_size,
        created_at: crate::now_iso(),
        created_by: actor.id.clone(),
        // 上传时只是把文件放上来，归入哪一版要到交付那一刻才知道；版本号在
        // deliver_design 里按交付次数生成，所以这里不能猜一个现有的 dN，否则
        // 为 d2 上传的稿子会被标成 d1。显式指定版本的附件才在这里打标。
        design_version: if kind == "design" {
            let count = snap.requirements[index].design_versions.len();
            if let Some(version) = input.design_version.as_deref() {
                let valid = version
                    .strip_prefix('d')
                    .and_then(|value| value.parse::<u32>().ok())
                    .map(|value| value >= 1 && value as usize <= count)
                    .unwrap_or(false);
                if !valid {
                    return Err(ApiError::bad("设计版本不存在"));
                }
                Some(version.to_string())
            } else {
                None
            }
        } else {
            None
        },
    };
    snap.requirements[index].artifacts.push(meta.clone());
    snap.requirements[index].updated_at = meta.created_at.clone();
    snap.pending_artifact_writes.push(ArtifactContent {
        id: meta.id.clone(),
        content,
    });
    let requirement_id = snap.requirements[index].id.clone();
    let iteration_id = snap.requirements[index].iteration_id.clone();
    let owner_id = snap.requirements[index].owner_id.clone();
    let code = snap.requirements[index].code.clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.artifact_added",
        Some(&requirement_id),
        Some(&iteration_id),
        json!({"artifactId": meta.id, "name": meta.name, "kind": meta.kind, "size": meta.size}),
    );
    if kind == "design" && owner_id != actor.id {
        snap.notify(
            &owner_id,
            "design_artifact",
            Some(&requirement_id),
            &format!("{code} 收到新的设计稿"),
            &format!("设计稿 {} 已上传到团队服务端。", meta.name),
        );
    }
    Ok(meta)
}

/// 需求参与人：负责人、设计师、测试负责人、开发负责人、建过会话的人、跑过测试的人，
/// 以及负责人/管理员。设计稿、原型、测试报告本来就镜像到全团队本机，不做限制；
/// 普通附件（日志、截图、客户资料）只有参与人能读。
fn is_requirement_participant(requirement: &Requirement, actor: &User) -> bool {
    actor.can_plan()
        || requirement.owner_id == actor.id
        || requirement.designer_id.as_deref() == Some(actor.id.as_str())
        || requirement.tester_id.as_deref() == Some(actor.id.as_str())
        || requirement
            .dev_tasks
            .iter()
            .any(|task| task.assignee_id.as_deref() == Some(actor.id.as_str()))
        || requirement
            .sessions
            .iter()
            .any(|session| session.created_by.as_deref() == Some(actor.id.as_str()))
        || requirement.test_runs.iter().any(|run| run.by == actor.id)
}

/// 同样的可见性校验，但只返回元数据：正文由调用方按 id 单独读取，
/// 这样只读接口不必把全部附件正文加载进内存。
pub fn artifact_for(snap: &Snapshot, actor: &User, id: &str) -> Result<ArtifactMeta, ApiError> {
    let requirement = snap
        .requirements
        .iter()
        .find(|requirement| {
            requirement
                .artifacts
                .iter()
                .any(|artifact| artifact.id == id)
        })
        .ok_or_else(|| ApiError::not_found("附件不存在"))?;
    if !requirement_visible_to(requirement, actor) && !actor.can_plan() {
        return Err(ApiError::not_found("附件不存在"));
    }
    let artifact = requirement
        .artifacts
        .iter()
        .find(|artifact| artifact.id == id)
        .ok_or_else(|| ApiError::not_found("附件不存在"))?;
    let shared_kind = matches!(
        artifact.kind.as_str(),
        "design" | "prototype" | "test-report"
    );
    if !shared_kind && !is_requirement_participant(requirement, actor) {
        // 用 404 而不是 403：不确认「这个 id 存在」本身就是信息。
        return Err(ApiError::not_found("附件不存在"));
    }
    Ok(artifact.clone())
}

/// 删除附件。产品本机删掉或改了名的原型由宿主用它清掉服务端旧文件，
/// 否则其他角色还会看到已经不存在的屏，需求页的屏数也会越积越多。
pub fn delete_artifact(snap: &mut Snapshot, actor: &User, id: &str) -> Result<String, ApiError> {
    let index = snap
        .requirements
        .iter()
        .position(|requirement| {
            requirement
                .artifacts
                .iter()
                .any(|artifact| artifact.id == id)
        })
        .ok_or_else(|| ApiError::not_found("附件不存在"))?;
    check_not_creating(&snap.requirements[index], "删除附件")?;
    // 被已提交的需求版本或设计版本引用的文件是历史快照的一部分，删掉会让开发
    // 回看版本时拿到 404。要换内容请上传新文件，旧的自然不再被最新版本引用。
    let referenced = snap.requirements[index]
        .prototype_versions
        .iter()
        .any(|version| version.files.iter().any(|file| file.artifact_id == id))
        || snap.requirements[index]
            .design_versions
            .iter()
            .any(|version| {
                version
                    .artifact_ids
                    .iter()
                    .any(|artifact_id| artifact_id == id)
            });
    if referenced {
        return Err(ApiError::conflict(
            "这个文件已被提交的需求版本或设计版本引用，不能删除；请上传新文件替换",
        ));
    }
    let meta = snap.requirements[index]
        .artifacts
        .iter()
        .find(|artifact| artifact.id == id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("附件不存在"))?;
    let allowed = actor.can_plan()
        || meta.created_by == actor.id
        || snap.requirements[index].owner_id == actor.id
        || match meta.kind.as_str() {
            "design" => actor.can_design(),
            "test-report" => actor.can_test(),
            _ => false,
        };
    if !allowed {
        return Err(ApiError::forbidden(format!(
            "{} 不能删除这个附件",
            actor.name
        )));
    }
    snap.requirements[index]
        .artifacts
        .retain(|artifact| artifact.id != id);
    snap.pending_artifact_writes.retain(|item| item.id != id);
    snap.pending_artifact_deletes.push(id.to_string());
    snap.requirements[index].updated_at = crate::now_iso();
    let requirement_id = snap.requirements[index].id.clone();
    let iteration_id = snap.requirements[index].iteration_id.clone();
    snap.push_event(
        Some(&actor.id),
        "requirement.artifact_deleted",
        Some(&requirement_id),
        Some(&iteration_id),
        json!({"artifactId": meta.id, "name": meta.name, "kind": meta.kind}),
    );
    Ok(meta.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn snapshot_with(status: &str, codes: &[&str]) -> Snapshot {
        let requirements: Vec<Value> = codes
            .iter()
            .enumerate()
            .map(|(index, code)| {
                json!({
                    "id": format!("req-{index}"),
                    "code": code,
                    "title": format!("需求 {index}"),
                    "iterationId": "it-1",
                    "status": status,
                    "designStatus": "not_needed",
                    "ownerId": "u-1",
                    "createdAt": "2026-01-01T00:00:00Z",
                    "updatedAt": "2026-01-01T00:00:00Z"
                })
            })
            .collect();
        serde_json::from_value(json!({
            "users": [],
            "groups": [],
            "platforms": [],
            "iterations": [{
                "id": "it-1",
                "code": "S1",
                "shortCode": "S1",
                "name": "迭代"
            }],
            "requirements": requirements,
            "skills": []
        }))
        .expect("fixture snapshot")
    }

    #[test]
    fn terminal_requirements_reject_further_edits() {
        for status in [STATUS_FROZEN, STATUS_RELEASED, STATUS_DONE] {
            let snap = snapshot_with(status, &["S1-001"]);
            let error = check_not_creating(&snap.requirements[0], "编辑")
                .expect_err("terminal status must be rejected");
            assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        }
        let snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        assert!(check_not_creating(&snap.requirements[0], "编辑").is_ok());
    }

    #[test]
    fn complete_requirement_moves_released_to_done() {
        let mut snap = snapshot_with(STATUS_RELEASED, &["S1-001"]);
        snap.users.push(user("u-9", &["lead"]));
        let updated = complete_requirement(&mut snap, &user("u-9", &["lead"]), "S1-001")
            .expect("released 可以标记完成");
        assert_eq!(updated.status, STATUS_DONE);
        let mut draft = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        draft.users.push(user("u-9", &["lead"]));
        assert!(complete_requirement(&mut draft, &user("u-9", &["lead"]), "S1-001").is_err());
    }

    #[test]
    fn cancel_requirement_marks_cancelled() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.users.push(user("u-9", &["lead"]));
        let updated = cancel_requirement(&mut snap, &user("u-9", &["lead"]), "S1-001")
            .expect("draft 可以取消");
        assert_eq!(updated.status, STATUS_CANCELLED);
        assert!(!updated.in_scope);
        assert!(cancel_requirement(&mut snap, &user("u-9", &["lead"]), "S1-001").is_err());
    }

    #[test]
    fn next_code_uses_high_water_mark() {
        let snap = snapshot_with(STATUS_DRAFT, &["S1-001", "S1-007", "S2-100"]);
        let iteration = &snap.iterations[0];
        assert_eq!(next_code(&snap, iteration), "S1-008");
    }

    fn user(id: &str, roles: &[&str]) -> User {
        serde_json::from_value(json!({
            "id": id,
            "name": id,
            "roles": roles,
            "active": true,
        }))
        .expect("fixture user")
    }

    fn snapshot_with_artifact(kind: &str, owner_id: &str) -> Snapshot {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.requirements[0].owner_id = owner_id.to_string();
        let requirement_id = snap.requirements[0].id.clone();
        snap.requirements[0].artifacts.push(ArtifactMeta {
            id: "art-1".to_string(),
            requirement_id,
            name: "f.txt".to_string(),
            kind: kind.to_string(),
            content_type: "text/plain".to_string(),
            encoding: String::new(),
            size: 3,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            created_by: owner_id.to_string(),
            design_version: None,
        });
        snap.pending_artifact_writes.push(ArtifactContent {
            id: "art-1".to_string(),
            content: "abc".to_string(),
        });
        snap
    }

    #[test]
    fn plain_attachments_are_participant_only() {
        let snap = snapshot_with_artifact("attachment", "u-owner");
        let owner = user("u-owner", &["product"]);
        let stranger = user("u-stranger", &["dev"]);
        let lead = user("u-lead", &["lead"]);
        assert!(artifact_for(&snap, &owner, "art-1").is_ok());
        assert!(artifact_for(&snap, &lead, "art-1").is_ok());
        let error = artifact_for(&snap, &stranger, "art-1")
            .expect_err("non-participant must not read a plain attachment");
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);
    }

    #[test]
    fn shared_deliverable_kinds_stay_readable() {
        for kind in ["design", "prototype", "test-report"] {
            let mut snap = snapshot_with_artifact(kind, "u-owner");
            snap.requirements[0].status = STATUS_PUBLISHED.to_string();
            let stranger = user("u-stranger", &["dev"]);
            assert!(
                artifact_for(&snap, &stranger, "art-1").is_ok(),
                "{kind} must stay readable by everyone once published"
            );
        }
    }

    #[test]
    fn draft_deliverables_are_hidden_from_strangers() {
        for kind in ["design", "prototype", "test-report", "attachment"] {
            let snap = snapshot_with_artifact(kind, "u-owner");
            let stranger = user("u-stranger", &["dev"]);
            let owner = user("u-owner", &["product"]);
            let lead = user("u-lead", &["lead"]);
            let err = artifact_for(&snap, &stranger, "art-1")
                .expect_err("draft artifacts must not be readable by strangers");
            assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
            assert!(artifact_for(&snap, &owner, "art-1").is_ok());
            assert!(artifact_for(&snap, &lead, "art-1").is_ok());
        }
    }

    #[test]
    fn only_owner_or_planner_may_upload_prototypes() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.requirements[0].owner_id = "u-owner".to_string();
        let owner = user("u-owner", &["product"]);
        let other_product = user("u-other", &["product"]);
        let dev = user("u-dev", &["dev"]);
        let input = || ArtifactInput {
            name: "prototype/a.html".to_string(),
            content_type: "text/html".to_string(),
            content: "<html></html>".to_string(),
            encoding: String::new(),
            kind: "prototype".to_string(),
            design_version: None,
        };
        assert!(add_artifact(&mut snap, &owner, "S1-001", input()).is_ok());
        assert!(add_artifact(&mut snap, &other_product, "S1-001", input()).is_err());
        assert!(add_artifact(&mut snap, &dev, "S1-001", input()).is_err());
    }

    #[test]
    fn only_testers_may_upload_test_reports() {
        let mut snap = snapshot_with(STATUS_TESTING, &["S1-001"]);
        let dev = user("u-dev", &["dev"]);
        let qa = user("u-qa", &["qa"]);
        let input = || ArtifactInput {
            name: "report.html".to_string(),
            content_type: "text/html".to_string(),
            content: "<html></html>".to_string(),
            encoding: String::new(),
            kind: "test-report".to_string(),
            design_version: None,
        };
        assert!(add_artifact(&mut snap, &dev, "S1-001", input()).is_err());
        assert!(add_artifact(&mut snap, &qa, "S1-001", input()).is_ok());
    }

    #[test]
    fn document_edits_are_owner_scoped() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.requirements[0].owner_id = "u-owner".to_string();
        let owner = user("u-owner", &["product"]);
        let other_product = user("u-other", &["product"]);
        let lead = user("u-lead", &["lead"]);
        let body = || DocumentInput {
            summary: Some("摘要".to_string()),
            acceptance_criteria: None,
            body: None,
            expected_version: None,
        };
        assert!(update_requirement_document(&mut snap, &owner, "S1-001", body()).is_ok());
        assert!(update_requirement_document(&mut snap, &other_product, "S1-001", body()).is_err());
        assert!(update_requirement_document(&mut snap, &lead, "S1-001", body()).is_ok());
    }

    #[test]
    fn set_scope_restores_in_progress_and_dev_done() {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.requirements[0].in_scope = true;
        snap.requirements[0].dev_tasks = vec![DevTask {
            id: "dt-1".to_string(),
            platform_id: "web".to_string(),
            assignee_id: Some("u-dev".to_string()),
            status: DEV_IN_PROGRESS.to_string(),
            branch: None,
            mr_url: None,
            pipeline_status: None,
            pipeline_url: None,
            note: String::new(),
            started_at: Some("2026-11-01T00:00:00Z".to_string()),
            finished_at: None,
            claimed_at: None,
            estimate_days: None,
            planned_start_date: None,
            planned_end_date: None,
            actual_days: None,
            blocked_reason: None,
            workspace_path: None,
            workspace_initialized_at: None,
            self_tests: Vec::new(),
            handoff_summary: String::new(),
            handoff_at: None,
        }];
        let lead = user("u-lead", &["lead"]);
        let out = set_scope(
            &mut snap,
            &lead,
            "S1-001",
            ScopeInput {
                in_scope: false,
                reason: "暂缓".to_string(),
            },
        )
        .expect("move out");
        assert_eq!(out.status, STATUS_BACKLOG);
        let back = set_scope(
            &mut snap,
            &lead,
            "S1-001",
            ScopeInput {
                in_scope: true,
                reason: "恢复".to_string(),
            },
        )
        .expect("restore");
        assert_eq!(back.status, STATUS_IN_PROGRESS);
    }

    #[test]
    fn archive_session_prefers_requirement_session_and_iteration_blocks_pending() {
        let mut snap = snapshot_with(STATUS_PUBLISHED, &["S1-001"]);
        snap.iterations.push(Iteration {
            id: "iter-2".to_string(),
            project_id: snap.iterations[0].project_id.clone(),
            code: "2026-S2".to_string(),
            short_code: "S2".to_string(),
            name: "Iter 2".to_string(),
            phase: "需求".to_string(),
            status: "planning".to_string(),
            start_date: String::new(),
            end_date: String::new(),
            owner_id: None,
            archived: false,
            closed_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
        });
        snap.requirements[0].sessions = vec![
            SessionRecord {
                id: "s-dev".to_string(),
                kind: "dev".to_string(),
                label: "开发".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                created_by: Some("u-dev".to_string()),
                archived: false,
            },
            SessionRecord {
                id: "s-req-1".to_string(),
                kind: "requirement".to_string(),
                label: "主需求".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                created_by: Some("u-lead".to_string()),
                archived: false,
            },
            SessionRecord {
                id: "s-req-2".to_string(),
                kind: "requirement".to_string(),
                label: "备用需求".to_string(),
                created_at: "2026-01-02T00:00:00Z".to_string(),
                created_by: Some("u-lead".to_string()),
                archived: false,
            },
        ];
        snap.requirements[0].primary_session_id = Some("s-req-1".to_string());
        let lead = user("u-lead", &["lead"]);
        let updated = archive_session(&mut snap, &lead, "S1-001", "s-req-1", true).unwrap();
        assert_eq!(updated.primary_session_id.as_deref(), Some("s-req-2"));

        let err = archive_iteration(&mut snap, &lead, "it-1", true)
            .expect_err("pending_review iteration must not archive");
        assert_eq!(err.status, axum::http::StatusCode::CONFLICT);
    }

    #[test]
    fn sqlite_deleted_artifact_does_not_resurrect_and_webhook_dedups() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        let owner = user("u-owner", &["product"]);
        snap.users.push(owner.clone());
        snap.requirements[0].owner_id = owner.id.clone();
        let art = add_artifact(
            &mut snap,
            &owner,
            "S1-001",
            ArtifactInput {
                name: "prototype/a.html".to_string(),
                content_type: "text/html".to_string(),
                content: "<h1>A</h1>".to_string(),
                encoding: String::new(),
                kind: "prototype".to_string(),
                design_version: None,
            },
        )
        .unwrap();
        snap.push_event(
            None,
            "integration.gitlab_pipeline",
            Some("req-1"),
            None,
            json!({ "delivery": "uuid-delivery-1" }),
        );
        crate::db::save_snapshot(&conn, &mut snap).unwrap();
        let seen = |delivery: &str| -> bool {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM webhook_deliveries WHERE delivery = ?1)",
                rusqlite::params![delivery],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
                != 0
        };
        assert!(seen("uuid-delivery-1"));
        assert!(!seen("uuid-delivery-2"));

        delete_artifact(&mut snap, &owner, &art.id).unwrap();
        crate::db::save_snapshot(&conn, &mut snap).unwrap();
        assert!(crate::db::artifact_content(&conn, &art.id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn update_iteration_tracks_closed_at() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        let lead = user("u-lead", &["lead"]);
        let done = update_iteration(
            &mut snap,
            &lead,
            "it-1",
            IterationInput {
                code: None,
                name: None,
                phase: None,
                status: Some("done".to_string()),
                start_date: None,
                end_date: None,
                project_id: None,
            },
        )
        .unwrap();
        assert!(done.closed_at.is_some());
        let reopened = update_iteration(
            &mut snap,
            &lead,
            "it-1",
            IterationInput {
                code: None,
                name: None,
                phase: None,
                status: Some("in_progress".to_string()),
                start_date: None,
                end_date: None,
                project_id: None,
            },
        )
        .unwrap();
        assert!(reopened.closed_at.is_none());
    }

    // ---- 2026-11-26 审查修复的回归测试 ----

    fn dev_ready(status: &str) -> (Snapshot, Requirement) {
        let mut snap = snapshot_with(status, &["S1-001"]);
        snap.users = vec![
            user("u-1", &["product"]),
            user("u-lead", &["lead", "admin"]),
            user("u-dev-a", &["dev"]),
            user("u-dev-b", &["dev"]),
            user("u-qa", &["qa"]),
        ];
        snap.platforms = vec![serde_json::from_value(json!({
            "id": "web", "groupId": "g", "name": "web", "shortName": "web",
            "order": 1, "active": true, "leadIds": []
        }))
        .unwrap()];
        snap.groups = vec![serde_json::from_value(json!({
            "id": "g", "name": "组", "order": 1, "active": true
        }))
        .unwrap()];
        snap.requirements[0].platform_ids = vec!["web".into()];
        snap.requirements[0].in_scope = true;
        snap.requirements[0].ensure_dev_tasks();
        snap.requirements[0]
            .dev_task_mut("web")
            .unwrap()
            .assignee_id = Some("u-dev-a".into());
        let requirement = snap.requirements[0].clone();
        (snap, requirement)
    }

    #[test]
    fn drafts_are_invisible_to_non_planners_on_every_mutation() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        let owner = user("u-1", &["product"]);
        // 设计角色对草稿本来就有操作权限，这样才能验证挡住它的是可见性而不是角色。
        let designer = user("u-9", &["design"]);
        let lead = user("u-lead", &["lead"]);
        snap.users = vec![owner.clone(), designer.clone(), lead.clone()];
        // 非负责人连“存在”都不能知道：统一 404，而不是 403。
        let error = claim_design(&mut snap, &designer, "S1-001", &WorkPlanInput::default())
            .expect_err("draft must be hidden");
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);
        // 提交之后（不再是草稿）同一个设计就能认领了：挡住它的确实是可见性，不是角色。
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        snap.requirements[0].design_status = DESIGN_UNCLAIMED.into();
        assert!(claim_design(&mut snap, &designer, "S1-001", &WorkPlanInput::default()).is_ok());
        // 创建人和负责人仍然可以操作草稿。
        snap.requirements[0].status = STATUS_DRAFT.into();
        assert!(record_session(&mut snap, &owner, "S1-001", "requirement", "").is_ok());
        assert!(record_session(&mut snap, &lead, "S1-001", "requirement", "").is_ok());
    }

    #[test]
    fn delete_is_blocked_once_others_have_worked_on_it() {
        let owner = user("u-1", &["product"]);
        let mut fresh = snapshot_with(STATUS_PUBLISHED, &["S1-001"]);
        assert!(delete_requirement(&mut fresh, &owner, "S1-001").is_ok());

        let mut claimed = snapshot_with(STATUS_PUBLISHED, &["S1-001"]);
        claimed.requirements[0].designer_id = Some("u-designer".into());
        let error =
            delete_requirement(&mut claimed, &owner, "S1-001").expect_err("claimed work stays");
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);

        let mut published = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        assert!(delete_requirement(&mut published, &owner, "S1-001").is_err());
    }

    #[test]
    fn session_labels_are_bounded() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        let owner = user("u-1", &["product"]);
        let long = "标".repeat(81);
        assert!(record_session(&mut snap, &owner, "S1-001", "requirement", &long).is_err());
        let (_, record) =
            record_session(&mut snap, &owner, "S1-001", "requirement", "  需求会话  ").unwrap();
        assert_eq!(record.label, "需求会话");
        let designer = user("u-2", &["design"]);
        snap.users = vec![designer.clone()];
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let (_, record) = record_session(&mut snap, &designer, "S1-001", "design", "").unwrap();
        assert_eq!(record.label, session_type_label("design"));
    }

    #[test]
    fn default_platforms_come_from_group_order_not_demo_ids() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.groups = ["back", "front", "hidden"]
            .iter()
            .enumerate()
            .map(|(index, id)| {
                serde_json::from_value(json!({
                    "id": id, "name": id, "order": index + 1, "active": id != &"hidden"
                }))
                .unwrap()
            })
            .collect();
        // 存储顺序故意打乱，同一组里有多个平台，排第一的不是先存进来的那个。
        snap.platforms = [
            ("beta", "back", 2),
            ("gamma", "front", 1),
            ("alpha", "back", 1),
            ("lost", "hidden", 1),
            ("delta", "front", 2),
            ("off", "back", 0),
        ]
        .iter()
        .map(|(id, group, order)| {
            serde_json::from_value(json!({
                "id": id, "groupId": group, "name": id, "shortName": id,
                "order": order, "active": id != &"off", "leadIds": []
            }))
            .unwrap()
        })
        .collect();
        let actor = user("u-1", &["product"]);
        // back 组取 alpha（已停用的 off 不算），front 组取 gamma；已归档的 hidden 组不参与。
        assert_eq!(
            default_platform_ids(&snap, &actor),
            vec!["alpha".to_string(), "gamma".to_string()]
        );
    }

    #[test]
    fn reopening_dev_tells_the_owner_and_the_other_devs() {
        let (mut snap, _) = dev_ready(STATUS_DEV_DONE);
        let dev = user("u-dev-a", &["dev"]);
        let reopened = dev_reopen(&mut snap, &dev, "S1-001", "web").unwrap();
        assert_eq!(reopened.status, STATUS_IN_PROGRESS);
        let told: Vec<&str> = snap
            .pending_notifications
            .iter()
            .filter(|item| item.kind == "requirement.dev_reopened")
            .map(|item| item.user_id.as_str())
            .collect();
        assert_eq!(told, vec!["u-1"]);
    }

    #[test]
    fn only_the_claimed_tester_starts_a_test() {
        let (mut snap, _) = dev_ready(STATUS_DEV_DONE);
        let task = snap.requirements[0].dev_task_mut("web").unwrap();
        task.status = DEV_DONE.into();
        task.started_at = Some("2026-01-01T00:00:00Z".into());
        task.finished_at = Some("2026-01-02T00:00:00Z".into());
        let qa = user("u-qa", &["qa"]);
        claim_test(&mut snap, &qa, "S1-001", &WorkPlanInput::default()).unwrap();
        let other_qa = user("u-qa-2", &["qa"]);
        snap.users.push(other_qa.clone());
        let error =
            test_start(&mut snap, &other_qa, "S1-001").expect_err("claimed by someone else");
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        assert!(test_start(&mut snap, &qa, "S1-001").is_ok());
    }

    #[test]
    fn failed_test_without_a_note_reads_naturally_and_reaches_leads() {
        let (mut snap, _) = dev_ready(STATUS_DEV_DONE);
        {
            let task = snap.requirements[0].dev_task_mut("web").unwrap();
            task.status = DEV_DONE.into();
            task.started_at = Some("2026-01-01T00:00:00Z".into());
            task.finished_at = Some("2026-01-02T00:00:00Z".into());
        }
        let qa = user("u-qa", &["qa"]);
        test_start(&mut snap, &qa, "S1-001").unwrap();
        snap.pending_notifications.clear();
        test_fail(
            &mut snap,
            &qa,
            "S1-001",
            TestResultInput {
                note: "   ".into(),
                bug_url: None,
            },
        )
        .unwrap();
        let failed: Vec<&NotificationDraft> = snap
            .pending_notifications
            .iter()
            .filter(|item| item.kind == "test_failed")
            .collect();
        assert!(failed.iter().any(|item| item.user_id == "u-lead"));
        assert!(
            failed.iter().all(|item| !item.body.starts_with('。')),
            "a missing note must not leave a stray full stop"
        );
    }

    #[test]
    fn later_design_deliveries_do_not_restamp_older_artifacts() {
        let mut snap = snapshot_with_artifact("design", "u-1");
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        let designer = user("u-1", &["design"]);
        let input = || DeliverDesignInput {
            summary: String::new(),
            files: Vec::new(),
            artifact_ids: vec!["art-1".to_string()],
        };
        deliver_design(&mut snap, &designer, "S1-001", input()).unwrap();
        assert_eq!(
            snap.requirements[0].artifacts[0].design_version.as_deref(),
            Some("d1")
        );
        deliver_design(&mut snap, &designer, "S1-001", input()).unwrap();
        assert_eq!(
            snap.requirements[0].artifacts[0].design_version.as_deref(),
            Some("d1"),
            "a file delivered again keeps the version it was first delivered in"
        );
        assert_eq!(snap.requirements[0].design_versions.len(), 2);
    }

    #[test]
    fn uploads_do_not_guess_a_design_version() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        let designer = user("u-1", &["design"]);
        let upload = || ArtifactInput {
            name: "design/a.html".to_string(),
            content_type: "text/html".to_string(),
            content: "<html></html>".to_string(),
            encoding: String::new(),
            kind: "design".to_string(),
            design_version: None,
        };
        let deliver = |snap: &mut Snapshot, id: &str| {
            deliver_design(
                snap,
                &designer,
                "S1-001",
                DeliverDesignInput {
                    summary: String::new(),
                    files: vec!["design/a.html".to_string()],
                    artifact_ids: vec![id.to_string()],
                },
            )
            .unwrap();
        };
        let first = add_artifact(&mut snap, &designer, "S1-001", upload()).unwrap();
        deliver(&mut snap, &first.id);
        assert_eq!(first.design_version, None, "上传时不该猜版本");
        // 第二版交付前上传的稿子不能提前标成 d1；交付那一刻才归入 d2。
        let second = add_artifact(&mut snap, &designer, "S1-001", upload()).unwrap();
        assert_eq!(second.design_version, None);
        deliver(&mut snap, &second.id);
        let tagged = snap.requirements[0]
            .artifacts
            .iter()
            .find(|artifact| artifact.id == second.id)
            .unwrap();
        assert_eq!(tagged.design_version.as_deref(), Some("d2"));
    }

    #[test]
    fn design_updated_flag_needs_dev_already_started() {
        let mut snap = snapshot_with_artifact("design", "u-1");
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        snap.requirements[0].platform_ids = vec!["web".into()];
        snap.requirements[0].ensure_dev_tasks();
        let designer = user("u-1", &["design"]);
        let input = || DeliverDesignInput {
            summary: String::new(),
            files: Vec::new(),
            artifact_ids: vec!["art-1".to_string()],
        };
        // 开发还没开工：交到第二版也只是改设计，不存在返工。
        deliver_design(&mut snap, &designer, "S1-001", input()).unwrap();
        deliver_design(&mut snap, &designer, "S1-001", input()).unwrap();
        assert_eq!(snap.requirements[0].design_updated_at, None);
        // 开发开工后再交付的设计才标记「设计已更新」。
        snap.requirements[0].dev_tasks = Vec::new();
        snap.requirements[0].ensure_dev_tasks();
        snap.requirements[0].dev_task_mut("web").unwrap().started_at =
            Some("2026-01-01T00:00:00Z".into());
        deliver_design(&mut snap, &designer, "S1-001", input()).unwrap();
        assert!(snap.requirements[0].design_updated_at.is_some());
    }

    #[test]
    fn design_delivery_with_files_but_no_attachments_is_rejected() {
        let mut snap = snapshot_with_artifact("design", "u-1");
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        let designer = user("u-1", &["design"]);
        let error = deliver_design(
            &mut snap,
            &designer,
            "S1-001",
            DeliverDesignInput {
                summary: String::new(),
                files: vec!["design/01-overview.html".into()],
                artifact_ids: Vec::new(),
            },
        )
        .expect_err("上传路径写错导致的空版本不能交付");
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(snap.requirements[0].design_versions.is_empty());
    }

    #[test]
    fn reset_design_clears_claim_files_and_archives_sessions() {
        let mut snap = snapshot_with_artifact("design", "u-owner");
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        snap.requirements[0].sessions.push(
            serde_json::from_value(json!({
                "id": "sess-design",
                "type": "design",
                "createdBy": "u-1",
                "createdAt": "2026-01-01T00:00:00Z"
            }))
            .expect("design session fixture"),
        );
        snap.requirements[0].primary_session_id = Some("sess-design".into());
        let designer = user("u-1", &["design"]);
        let requirement = reset_design(&mut snap, &designer, "S1-001").expect("designer can reset");

        assert_eq!(requirement.design_status, DESIGN_UNCLAIMED);
        assert!(requirement.designer_id.is_none());
        assert!(requirement
            .artifacts
            .iter()
            .all(|item| item.kind != "design"));
        assert!(
            snap.pending_artifact_writes.is_empty(),
            "artifact bodies must not linger"
        );
        assert!(snap.pending_artifact_deletes.iter().any(|id| id == "art-1"));
        assert!(requirement.sessions[0].archived);
        assert!(requirement.primary_session_id.is_none());
        assert!(snap
            .pending_events
            .iter()
            .any(|event| event.kind == "design.reset"));
    }

    #[test]
    fn delivered_design_cannot_be_reset() {
        let mut snap = snapshot_with_artifact("design", "u-owner");
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        snap.requirements[0].design_status = DESIGN_DELIVERED.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        let designer = user("u-1", &["design"]);
        let error = reset_design(&mut snap, &designer, "S1-001")
            .expect_err("a delivered design must stay intact");
        assert_eq!(error.status, StatusCode::CONFLICT);
    }

    #[test]
    fn only_holder_or_plan_can_reset_design() {
        let mut snap = snapshot_with_artifact("design", "u-owner");
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        snap.requirements[0].design_status = DESIGN_DESIGNING.into();
        snap.requirements[0].designer_id = Some("u-1".into());
        let stranger = user("u-2", &["design"]);
        let error = reset_design(&mut snap, &stranger, "S1-001")
            .expect_err("another designer must not reset someone else's claim");
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let lead = user("u-lead", &["lead"]);
        assert!(reset_design(&mut snap, &lead, "S1-001").is_ok());
    }

    #[test]
    fn referenced_artifacts_cannot_be_deleted() {
        let mut snap = snapshot_with_artifact("prototype", "u-1");
        snap.requirements[0]
            .prototype_versions
            .push(PrototypeVersion {
                version: 1,
                files: vec![PrototypeVersionFile {
                    name: "首页.md".into(),
                    artifact_id: "art-1".into(),
                }],
                created_at: "2026-01-01T00:00:00Z".into(),
                created_by: "u-1".into(),
            });
        let owner = user("u-1", &["product"]);
        let error =
            delete_artifact(&mut snap, &owner, "art-1").expect_err("snapshot must stay intact");
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    }

    #[test]
    fn text_limits_count_characters_not_bytes() {
        // 4000 个汉字是 12000 字节：按字节算会被误拒。
        let summary = "摘".repeat(4000);
        assert!(bounded_text(&summary, "需求摘要", 4_000).is_ok());
        assert!(bounded_text(&format!("{summary}多"), "需求摘要", 4_000).is_err());
        assert_eq!(bounded_text("  正文  ", "正文", 10).unwrap(), "正文");
    }

    #[test]
    fn platform_people_must_be_real_users() {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.users = vec![user("u-1", &["lead"])];
        snap.groups = vec![serde_json::from_value(json!({
            "id": "g", "name": "组", "order": 1, "active": true
        }))
        .unwrap()];
        let lead = user("u-1", &["lead"]);
        let input = |owner: Option<&str>, leads: Vec<&str>| PlatformInput {
            name: Some("新平台".into()),
            short_name: None,
            group_id: Some("g".into()),
            order: None,
            active: None,
            owner_id: owner.map(str::to_string),
            lead_ids: Some(leads.into_iter().map(str::to_string).collect()),
            gitlab_project_id: None,
            gitlab_project_path: None,
        };
        let error = create_platform(&mut snap, &lead, input(Some("ghost"), vec![]))
            .expect_err("unknown owner");
        assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
        let created =
            create_platform(&mut snap, &lead, input(Some(" u-1 "), vec!["u-1", "u-1"])).unwrap();
        assert_eq!(created.owner_id.as_deref(), Some("u-1"));
        assert_eq!(
            created.lead_ids,
            vec!["u-1".to_string()],
            "duplicates and blanks are dropped"
        );
    }

    #[test]
    fn append_only_tables_are_pruned_but_unread_notifications_stay() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::init_schema(&conn).unwrap();
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        // 700 条已读 + 1 条未读，全部属于同一个用户：已读只留最近 500 条。
        for index in 0..700 {
            snap.push_event(
                None,
                "requirement.created",
                Some("req-0"),
                None,
                json!({ "index": index }),
            );
            snap.notify(
                "u-1",
                "test_failed",
                Some("req-0"),
                "t",
                &format!("read {index}"),
            );
        }
        crate::db::save_snapshot(&conn, &mut snap).unwrap();
        conn.execute("UPDATE notifications SET read = 1", [])
            .unwrap();
        snap.notify("u-1", "test_failed", Some("req-0"), "t", "unread one");
        crate::db::save_snapshot(&conn, &mut snap).unwrap();

        let kept = conn
            .query_row("SELECT COUNT(*) FROM notifications", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(
            kept, 501,
            "500 newest read notifications plus the unread one"
        );
        let unread = crate::db::unread_notifications(&conn, "u-1").unwrap();
        assert_eq!(unread, 1);
        // 700 条事件远低于 20000 的上限，一条都不该删。
        let events = conn
            .query_row("SELECT COUNT(*) FROM events", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(events, 700);
    }

    // ---- 认领驱动排期的回归测试 ----

    /// 已发布的迭代：迭代 1/5 开始，产品、设计、两个开发、测试各一位。
    fn claimable_snapshot() -> Snapshot {
        let mut snap = snapshot_with(STATUS_DRAFT, &["S1-001"]);
        snap.iterations[0].start_date = "2026-01-05".into();
        snap.iterations[0].end_date = "2026-01-20".into();
        snap.users = vec![
            user("u-1", &["product"]),
            user("u-design", &["design"]),
            user("u-dev-a", &["dev"]),
            user("u-dev-b", &["dev"]),
            user("u-qa", &["qa"]),
        ];
        snap.groups = vec![serde_json::from_value(json!({
            "id": "g", "name": "组", "order": 1, "active": true
        }))
        .unwrap()];
        snap.platforms = vec![platform("web", "web"), platform("ios", "ios")];
        snap.requirements[0].design_status = DESIGN_UNCLAIMED.into();
        snap.requirements[0].in_scope = true;
        snap
    }

    #[test]
    fn publishing_needs_no_assignments_or_reviewers() {
        let mut snap = claimable_snapshot();
        let owner = user("u-1", &["product"]);
        let published = submit_requirement(&mut snap, &owner, "S1-001", Some("首版"), vec![])
            .expect("产品可以直接发布");
        assert_eq!(published.status, STATUS_PUBLISHED);
        assert!(published.published_at.is_some());
        // 不预设端和人：平台为空、没有开发任务、设计和测试都没认领。
        assert!(published.platform_ids.is_empty());
        assert!(published.dev_tasks.is_empty());
        assert!(published.designer_id.is_none());
        assert!(published.tester_id.is_none());
        assert_eq!(published.versions.len(), 1);
    }

    #[test]
    fn dev_claim_adds_the_platform_and_writes_the_plan() {
        let mut snap = claimable_snapshot();
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let dev = user("u-dev-a", &["dev"]);
        let plan = WorkPlanInput {
            estimate_days: Some(3.0),
            ..WorkPlanInput::default()
        };
        let claimed = dev_claim(&mut snap, &dev, "S1-001", "web", &plan).expect("认领 web");
        assert_eq!(claimed.platform_ids, vec!["web".to_string()]);
        let task = claimed
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .expect("web 任务被建出来");
        assert_eq!(task.assignee_id.as_deref(), Some("u-dev-a"));
        assert_eq!(task.estimate_days, Some(3.0));
        // 从迭代开始日排起：3 人天 → 01-05 ~ 01-07。
        assert_eq!(task.planned_start_date.as_deref(), Some("2026-01-05"));
        assert_eq!(task.planned_end_date.as_deref(), Some("2026-01-07"));
        assert_eq!(claimed.status, STATUS_PUBLISHED);
    }

    #[test]
    fn test_can_be_claimed_before_dev_finishes() {
        let mut snap = claimable_snapshot();
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let qa = user("u-qa", &["qa"]);
        let plan = WorkPlanInput {
            estimate_days: Some(2.0),
            ..WorkPlanInput::default()
        };
        // 开发还没认领、更没完成，测试照样能认领。
        let claimed = claim_test(&mut snap, &qa, "S1-001", &plan).expect("测试不必等开发");
        assert_eq!(claimed.tester_id.as_deref(), Some("u-qa"));
        assert_eq!(claimed.test_estimate_days, Some(2.0));
        assert_eq!(
            claimed.test_planned_start_date.as_deref(),
            Some("2026-01-05")
        );
        assert_eq!(claimed.test_planned_end_date.as_deref(), Some("2026-01-06"));
    }

    #[test]
    fn end_date_derives_the_estimate_and_empty_estimate_stays_tbd() {
        let mut snap = claimable_snapshot();
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let designer = user("u-design", &["design"]);
        let claimed = claim_design(
            &mut snap,
            &designer,
            "S1-001",
            &WorkPlanInput {
                end_date: Some("2026-01-08".into()),
                ..WorkPlanInput::default()
            },
        )
        .expect("按结束日期认领设计");
        // 01-05 起算、到 01-08 结束 = 4 个日历日。
        assert_eq!(claimed.design_estimate_days, Some(4.0));
        assert_eq!(
            claimed.design_planned_end_date.as_deref(),
            Some("2026-01-08")
        );

        // 清空工期 → 待定：不参与排期，但认领还在。
        let cleared = update_work_plan(
            &mut snap,
            &designer,
            "S1-001",
            WorkPlanInput {
                kind: Some("design".into()),
                clear_estimate: true,
                ..WorkPlanInput::default()
            },
        )
        .expect("清空工期");
        assert_eq!(cleared.design_estimate_days, None);
        assert_eq!(cleared.design_planned_start_date, None);
        assert_eq!(cleared.designer_id.as_deref(), Some("u-design"));
    }

    #[test]
    fn same_person_serializes_across_requirements_and_people_run_in_parallel() {
        let mut snap = claimable_snapshot();
        snap.requirements.push(
            serde_json::from_value(json!({
                "id": "req-1",
                "code": "S1-002",
                "title": "需求 1",
                "iterationId": "it-1",
                "status": STATUS_PUBLISHED,
                "designStatus": "not_needed",
                "inScope": true,
                "ownerId": "u-1",
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z"
            }))
            .unwrap(),
        );
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let dev = user("u-dev-a", &["dev"]);
        let plan = WorkPlanInput {
            estimate_days: Some(2.0),
            ..WorkPlanInput::default()
        };
        // 同一个人认领两条需求的同一个端：第二条排在第一条后面。
        dev_claim(&mut snap, &dev, "S1-001", "web", &plan).unwrap();
        dev_claim(&mut snap, &dev, "S1-002", "web", &plan).unwrap();
        let first = snap.requirements[0]
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .unwrap()
            .clone();
        let second = snap.requirements[1]
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .unwrap()
            .clone();
        assert_eq!(first.planned_start_date.as_deref(), Some("2026-01-05"));
        assert_eq!(first.planned_end_date.as_deref(), Some("2026-01-06"));
        assert_eq!(second.planned_start_date.as_deref(), Some("2026-01-07"));

        // 另一个人认领另一个端：和上面并行，不排队。
        let other = user("u-dev-b", &["dev"]);
        let claimed = dev_claim(&mut snap, &other, "S1-002", "ios", &plan).unwrap();
        let ios = claimed
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "ios")
            .unwrap();
        assert_eq!(ios.planned_start_date.as_deref(), Some("2026-01-05"));
    }

    #[test]
    fn moving_the_iteration_start_reshuffles_claims() {
        let mut snap = claimable_snapshot();
        snap.requirements[0].status = STATUS_PUBLISHED.into();
        let dev = user("u-dev-a", &["dev"]);
        dev_claim(
            &mut snap,
            &dev,
            "S1-001",
            "web",
            &WorkPlanInput {
                estimate_days: Some(2.0),
                ..WorkPlanInput::default()
            },
        )
        .unwrap();
        let lead = user("u-lead", &["lead"]);
        snap.users.push(lead.clone());
        update_iteration(
            &mut snap,
            &lead,
            "it-1",
            IterationInput {
                start_date: Some("2026-02-02".into()),
                end_date: Some("2026-02-20".into()),
                ..IterationInput::default()
            },
        )
        .expect("改迭代开始日");
        let task = snap.requirements[0]
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .unwrap();
        assert_eq!(task.planned_start_date.as_deref(), Some("2026-02-02"));
        assert_eq!(task.planned_end_date.as_deref(), Some("2026-02-03"));
    }

    fn platform(id: &str, name: &str) -> Platform {
        serde_json::from_value(json!({
            "id": id, "groupId": "g", "name": name, "shortName": name,
            "order": 1, "active": true, "leadIds": []
        }))
        .expect("fixture platform")
    }

    #[test]
    fn create_platform_validates_gitlab_project_id_and_path() {
        let mut snap = snapshot_with(STATUS_PUBLISHED, &["S1-001"]);
        snap.groups.push(
            serde_json::from_value(json!({
                "id": "g",
                "name": "Group",
                "order": 1,
                "active": true,
            }))
            .unwrap(),
        );
        let lead = user("u-lead", &["lead"]);
        let bad_id: PlatformInput = serde_json::from_value(json!({
            "groupId": "g",
            "name": "Web",
            "shortName": "web",
            "order": 1,
            "gitlabProjectId": "12/../../users",
        }))
        .unwrap();
        assert!(create_platform(&mut snap, &lead, bad_id).is_err());

        let bad_path: PlatformInput = serde_json::from_value(json!({
            "groupId": "g",
            "name": "Web",
            "shortName": "web",
            "order": 1,
            "gitlabProjectPath": "group/../secret",
        }))
        .unwrap();
        assert!(create_platform(&mut snap, &lead, bad_path).is_err());

        let good: PlatformInput = serde_json::from_value(json!({
            "groupId": "g",
            "name": "Web",
            "shortName": "web",
            "order": 1,
            "gitlabProjectId": "12345",
            "gitlabProjectPath": "org/web-app",
        }))
        .unwrap();
        let created = create_platform(&mut snap, &lead, good).unwrap();
        assert_eq!(created.gitlab_project_id.as_deref(), Some("12345"));
        assert_eq!(created.gitlab_project_path.as_deref(), Some("org/web-app"));
    }

    #[test]
    fn dev_start_requires_dev_role_and_platform_ownership() {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.platforms.push(platform("web", "Web"));
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        let mut dev_web = user("u-dev-web", &["dev"]);
        dev_web.platforms = vec!["web".to_string()];
        let mut dev_ios = user("u-dev-ios", &["dev"]);
        dev_ios.platforms = vec!["ios".to_string()];
        let qa = user("u-qa", &["test"]);
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev-web",
            "status": DEV_ASSIGNED,
        }))
        .unwrap()];

        assert!(dev_start(&mut snap, &qa, "S1-001", "web").is_err());
        assert!(dev_start(&mut snap, &dev_ios, "S1-001", "web").is_err());
        assert!(dev_start(&mut snap, &dev_web, "S1-001", "web").is_ok());
    }

    #[test]
    fn dev_workspace_requires_claim_and_safe_relative_path_and_ref() {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.platforms.push(platform("web", "Web"));
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_IN_PROGRESS,
            "branch": "existing/branch",
        }))
        .unwrap()];
        let dev = user("u-dev", &["dev"]);
        let other = user("u-other", &["dev"]);
        let input = |path: &str| DevWorkspaceInput {
            platform_id: "web".to_string(),
            workspace_path: path.to_string(),
            branch: None,
        };

        assert_eq!(
            dev_workspace(&mut snap, &other, "S1-001", input("repos/trade-server"))
                .unwrap_err()
                .status,
            axum::http::StatusCode::FORBIDDEN
        );
        for bad in [
            "",
            "/tmp/repo",
            "C:/repo",
            "../repo",
            "repos/../repo",
            "repos//repo",
            "repos/./repo",
            "repos\\repo",
            ".git/repo",
            ".local/repo",
            ".env",
            "repos/.git",
            "a/b/c/d/e",
            "repos/\u{1}repo",
        ] {
            assert!(
                dev_workspace(&mut snap, &dev, "S1-001", input(bad)).is_err(),
                "{bad:?}"
            );
        }
        let updated = dev_workspace(&mut snap, &dev, "S1-001", input("repos/trade-server"))
            .expect("safe relative path");
        let task = updated
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .unwrap();
        assert_eq!(task.workspace_path.as_deref(), Some("repos/trade-server"));
        assert!(task.workspace_initialized_at.is_some());
        assert_eq!(task.branch.as_deref(), Some("existing/branch"));

        for bad in [
            "-branch",
            "feature..x",
            "feature x",
            "feature~x",
            "feature^x",
            "feature:x",
            "feature?x",
            "feature*x",
            "feature[x",
            "feature\\x",
            "feature@{x",
            "feature.",
            "feature.lock",
            "feature//x",
            "feature/",
            "@",
        ] {
            let branch_input = DevWorkspaceInput {
                platform_id: "web".to_string(),
                workspace_path: "repos/trade-server".to_string(),
                branch: Some(bad.to_string()),
            };
            assert!(
                dev_workspace(&mut snap, &dev, "S1-001", branch_input).is_err(),
                "{bad:?}"
            );
        }
        let updated = dev_workspace(
            &mut snap,
            &dev,
            "S1-001",
            DevWorkspaceInput {
                platform_id: "web".to_string(),
                workspace_path: "repos/trade-server".to_string(),
                branch: Some("feature/safe-branch".to_string()),
            },
        )
        .unwrap();
        assert_eq!(
            updated
                .dev_tasks
                .iter()
                .find(|task| task.platform_id == "web")
                .unwrap()
                .branch
                .as_deref(),
            Some("feature/safe-branch")
        );
        assert!(snap
            .pending_events
            .iter()
            .any(|event| event.kind == "requirement.dev_workspace_updated"));
    }

    #[test]
    fn dev_self_tests_upsert_by_command_and_validate_batch_and_output_atomically() {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.platforms.push(platform("web", "Web"));
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_IN_PROGRESS,
        }))
        .unwrap()];
        let dev = user("u-dev", &["dev"]);
        let test = |command: &str, status: &str, output: &str| DevSelfTestInput {
            command: command.to_string(),
            status: status.to_string(),
            output: output.to_string(),
        };
        let body = |tests: Vec<DevSelfTestInput>| DevSelfTestsInput {
            platform_id: "web".to_string(),
            tests,
        };
        let out = dev_self_tests(
            &mut snap,
            &dev,
            "S1-001",
            body(vec![test("cargo test", "failed", "first")]),
        )
        .unwrap();
        let first_id = out.dev_tasks[0].self_tests[0].id.clone();
        let out = dev_self_tests(
            &mut snap,
            &dev,
            "S1-001",
            body(vec![
                test("cargo test", "passed", "latest"),
                test("cargo clippy", "skipped", ""),
            ]),
        )
        .unwrap();
        assert_eq!(out.dev_tasks[0].self_tests.len(), 2);
        let cargo_test = out.dev_tasks[0]
            .self_tests
            .iter()
            .find(|test| test.command == "cargo test")
            .unwrap();
        assert_eq!(cargo_test.status, "passed");
        assert_eq!(cargo_test.output, "latest");
        assert_ne!(cargo_test.id, first_id);
        assert!(!cargo_test.at.is_empty());

        let bad_batch = body(vec![test("cargo test", "failed", "must not persist"); 21]);
        assert!(dev_self_tests(&mut snap, &dev, "S1-001", bad_batch).is_err());
        for bad in [
            test("", "passed", ""),
            test("x", "running", ""),
            test("x", "passed", &"x".repeat(4001)),
        ] {
            let err = dev_self_tests(
                &mut snap,
                &dev,
                "S1-001",
                body(vec![test("cargo test", "failed", "must not persist"), bad]),
            );
            assert!(err.is_err());
        }
        assert_eq!(
            snap.requirements[0].dev_tasks[0]
                .self_tests
                .iter()
                .find(|test| test.command == "cargo test")
                .unwrap()
                .status,
            "passed"
        );
        assert!(snap
            .pending_events
            .iter()
            .any(|event| event.kind == "requirement.dev_self_tests"));
    }

    #[test]
    fn dev_blocker_trims_sets_clears_and_records_events() {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.platforms.push(platform("web", "Web"));
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_IN_PROGRESS,
        }))
        .unwrap()];
        let dev = user("u-dev", &["dev"]);
        let body = |reason: &str| DevBlockerInput {
            platform_id: "web".to_string(),
            reason: reason.to_string(),
        };
        assert!(dev_blocker(&mut snap, &dev, "S1-001", body(&"x".repeat(1001))).is_err());
        let blocked = dev_blocker(&mut snap, &dev, "S1-001", body("  等待接口  ")).unwrap();
        assert_eq!(
            blocked.dev_tasks[0].blocked_reason.as_deref(),
            Some("等待接口")
        );
        let cleared = dev_blocker(&mut snap, &dev, "S1-001", body("  ")).unwrap();
        assert_eq!(cleared.dev_tasks[0].blocked_reason, None);
        assert!(snap
            .pending_events
            .iter()
            .any(|event| event.kind == "requirement.dev_blocked"));
        assert!(snap
            .pending_events
            .iter()
            .any(|event| event.kind == "requirement.dev_unblocked"));
    }

    #[test]
    fn publish_gate_rejects_incomplete_gate_atomically() {
        let mut snap = snapshot_with(STATUS_TEST_PASSED, &["S1-001"]);
        let lead = user("u-lead", &["lead"]);
        snap.requirements[0].document.acceptance_criteria = String::new();
        assert!(freeze(&mut snap, &lead, "S1-001", true).is_err());
        assert!(release(
            &mut snap,
            &lead,
            "S1-001",
            ReleaseInput {
                version: "1.0.0".to_string(),
            },
            true
        )
        .is_err());

        snap.requirements[0].document.acceptance_criteria = "AC 1".to_string();
        snap.requirements[0].design_status = DESIGN_DELIVERED.to_string();
        assert!(freeze(&mut snap, &lead, "S1-001", true).is_ok());
        assert!(release(
            &mut snap,
            &lead,
            "S1-001",
            ReleaseInput {
                version: "1.0.0".to_string(),
            },
            true
        )
        .is_ok());
    }

    fn dev_finish_fixture() -> (Snapshot, User) {
        let mut snap = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        let dev = user("u-dev", &["dev"]);
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_IN_PROGRESS,
            "branch": "custom/branch",
        }))
        .unwrap()];
        (snap, dev)
    }

    fn finish_input(summary: Option<&str>) -> DevFinishInput {
        DevFinishInput {
            platform_id: "web".to_string(),
            note: String::new(),
            actual_days: None,
            blocked_reason: None,
            handoff_summary: summary.map(String::from),
            self_tests: None,
        }
    }

    fn add_test_to_task(snap: &mut Snapshot) {
        snap.requirements[0]
            .dev_task_mut("web")
            .unwrap()
            .self_tests
            .push(DevSelfTest {
                id: "test-1".to_string(),
                command: "cargo test".to_string(),
                status: "passed".to_string(),
                output: "ok".to_string(),
                at: "2026-01-01T00:00:00Z".to_string(),
            });
    }

    #[test]
    fn dev_finish_validates_days_reason_and_preserves_custom_branch() {
        let (mut snap, dev) = dev_finish_fixture();
        snap.requirements[0]
            .dev_task_mut("web")
            .unwrap()
            .workspace_path = Some("repos/trade-server".to_string());
        add_test_to_task(&mut snap);

        let mut invalid_days = finish_input(Some("done"));
        invalid_days.actual_days = Some(0.0);
        assert!(dev_finish(&mut snap, &dev, "S1-001", invalid_days, true).is_err());
        let mut invalid_days = finish_input(Some("done"));
        invalid_days.actual_days = Some(400.0);
        assert!(dev_finish(&mut snap, &dev, "S1-001", invalid_days, true).is_err());
        let mut invalid_reason = finish_input(Some("done"));
        invalid_reason.blocked_reason = Some("x".repeat(1001));
        assert!(dev_finish(&mut snap, &dev, "S1-001", invalid_reason, true).is_err());
        let overlong_summary = finish_input(Some(&"x".repeat(6001)[..]));
        assert!(dev_finish(&mut snap, &dev, "S1-001", overlong_summary, true).is_err());
        let mut invalid_tests = finish_input(Some("done"));
        invalid_tests.self_tests = Some(vec![DevSelfTestInput {
            command: "cargo test".to_string(),
            status: "running".to_string(),
            output: String::new(),
        }]);
        assert!(dev_finish(&mut snap, &dev, "S1-001", invalid_tests, true).is_err());

        let mut updated = dev_finish(
            &mut snap,
            &dev,
            "S1-001",
            DevFinishInput {
                note: "legacy note".to_string(),
                actual_days: Some(2.0),
                ..finish_input(None)
            },
            true,
        )
        .unwrap();
        let task = updated.dev_task_mut("web").unwrap();
        assert_eq!(task.branch.as_deref(), Some("custom/branch"));
        assert_eq!(task.handoff_summary, "legacy note");
    }

    #[test]
    fn dev_finish_handoff_gate_rejects_missing_workspace_tests_and_summary() {
        let (mut snap, dev) = dev_finish_fixture();
        let error =
            dev_finish(&mut snap, &dev, "S1-001", finish_input(Some("done")), true).unwrap_err();
        assert!(error.message.contains("工作区"));
        assert_eq!(snap.requirements[0].dev_tasks[0].status, DEV_IN_PROGRESS);
        assert!(snap.requirements[0].dev_tasks[0].handoff_at.is_none());

        snap.requirements[0]
            .dev_task_mut("web")
            .unwrap()
            .workspace_path = Some("repos/trade-server".to_string());
        let error =
            dev_finish(&mut snap, &dev, "S1-001", finish_input(Some("done")), true).unwrap_err();
        assert!(error.message.contains("自测"));
        let error =
            dev_finish(&mut snap, &dev, "S1-001", finish_input(Some("  ")), true).unwrap_err();
        assert!(error.message.contains("摘要"));
        let error = dev_finish(&mut snap, &dev, "S1-001", finish_input(None), true).unwrap_err();
        assert!(error.message.contains("摘要") || error.message.contains("说明"));
        assert!(snap.requirements[0].dev_tasks[0].handoff_at.is_none());
    }

    #[test]
    fn dev_finish_success_sets_handoff_clears_blocker_and_notifies_only_assigned_tester() {
        let (mut snap, dev) = dev_finish_fixture();
        snap.requirements[0].tester_id = Some("u-qa-assigned".to_string());
        snap.users.push(user("u-qa-assigned", &["qa"]));
        snap.users.push(user("u-qa-other", &["qa"]));
        let task = snap.requirements[0].dev_task_mut("web").unwrap();
        task.workspace_path = Some("repos/trade-server".to_string());
        task.blocked_reason = Some("等待接口".to_string());
        add_test_to_task(&mut snap);

        let mut input = finish_input(Some("已完成接口与页面，自测通过"));
        input.self_tests = Some(vec![
            DevSelfTestInput {
                command: "cargo test".to_string(),
                status: "passed".to_string(),
                output: "ok".to_string(),
            },
            DevSelfTestInput {
                command: "npm run lint".to_string(),
                status: "failed".to_string(),
                output: "one warning".to_string(),
            },
            DevSelfTestInput {
                command: "npm run e2e".to_string(),
                status: "skipped".to_string(),
                output: String::new(),
            },
        ]);
        let out = dev_finish(&mut snap, &dev, "S1-001", input, true).unwrap();
        let task = out
            .dev_tasks
            .iter()
            .find(|task| task.platform_id == "web")
            .unwrap();
        assert!(task.handoff_at.is_some());
        assert_eq!(task.handoff_summary, "已完成接口与页面，自测通过");
        assert_eq!(task.note, task.handoff_summary);
        assert_eq!(task.blocked_reason, None);
        assert_eq!(task.self_tests.len(), 3);
        let notice = snap
            .pending_notifications
            .iter()
            .find(|notice| notice.kind == "test_requested")
            .unwrap();
        assert_eq!(notice.user_id, "u-qa-assigned");
        assert!(notice.body.contains("已完成接口与页面，自测通过"));
        assert!(notice.body.contains("通过 1，失败 1，跳过 1"));
        assert!(!snap
            .pending_notifications
            .iter()
            .any(|notice| notice.user_id == "u-qa-other"));

        let mut unassigned = snapshot_with(STATUS_IN_PROGRESS, &["S1-001"]);
        unassigned.requirements[0].platform_ids = vec!["web".to_string()];
        unassigned.users.push(user("u-qa", &["qa"]));
        unassigned.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_IN_PROGRESS,
            "workspacePath": "repos/trade-server",
            "selfTests": [{"id": "t1", "command": "cargo test", "status": "passed", "output": "ok", "at": "2026-01-01T00:00:00Z"}],
        }))
        .unwrap()];
        let _ = dev_finish(
            &mut unassigned,
            &dev,
            "S1-001",
            finish_input(Some("done")),
            true,
        )
        .unwrap();
        assert!(unassigned
            .pending_notifications
            .iter()
            .any(|notice| notice.user_id == "u-qa" && notice.kind == "test_requested"));
    }

    #[test]
    fn finish_test_enforces_tester_or_owner_or_planner() {
        let mut snap = snapshot_with(STATUS_TESTING, &["S1-001"]);
        let other_qa = user("u-qa-other", &["qa"]);
        let qa = user("u-qa", &["qa"]);
        snap.requirements[0].tester_id = Some("u-qa".to_string());
        snap.requirements[0].test_runs.push(
            serde_json::from_value(json!({
                "id": "run-1",
                "status": "running",
                "startedAt": "2026-01-01T00:00:00Z",
                "by": "u-qa",
            }))
            .unwrap(),
        );

        let err = test_pass(
            &mut snap,
            &other_qa,
            "S1-001",
            TestResultInput {
                note: String::new(),
                bug_url: None,
            },
        )
        .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::FORBIDDEN);
        assert!(test_pass(
            &mut snap,
            &qa,
            "S1-001",
            TestResultInput {
                note: "ok".to_string(),
                bug_url: None,
            }
        )
        .is_ok());
    }

    #[test]
    fn backlog_requirement_cannot_be_claimed_and_released_cannot_cancel() {
        let mut snap = snapshot_with(STATUS_BACKLOG, &["S1-001"]);
        let mut dev = user("u-dev", &["dev"]);
        dev.platforms = vec!["web".to_string()];
        assert!(dev_claim(&mut snap, &dev, "S1-001", "web", &WorkPlanInput::default()).is_err());

        let mut released_snap = snapshot_with(STATUS_RELEASED, &["S1-002"]);
        let lead = user("u-lead", &["lead"]);
        assert!(cancel_requirement(&mut released_snap, &lead, "S1-002").is_err());
    }

    #[test]
    fn dev_reopen_aborts_running_test_run_and_uses_platform_name() {
        let mut snap = snapshot_with(STATUS_TESTING, &["S1-001"]);
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        snap.platforms.push(platform("web", "Web端"));
        let mut dev = user("u-dev", &["dev"]);
        dev.platforms = vec!["web".to_string()];
        snap.users.push(dev.clone());
        snap.requirements[0].owner_id = "u-owner".to_string();
        snap.requirements[0].dev_tasks = vec![serde_json::from_value(json!({
            "id": "dt-1",
            "platformId": "web",
            "assigneeId": "u-dev",
            "status": DEV_DONE,
        }))
        .unwrap()];
        snap.requirements[0].test_runs.push(
            serde_json::from_value(json!({
                "id": "run-1",
                "status": "running",
                "startedAt": "2026-01-01T00:00:00Z",
                "by": "u-qa",
            }))
            .unwrap(),
        );

        let updated = dev_reopen(&mut snap, &dev, "S1-001", "web").unwrap();
        let run = &updated.test_runs[0];
        assert_eq!(run.status, "aborted");
        assert!(run.finished_at.is_some());
        assert!(snap
            .pending_notifications
            .iter()
            .any(|n| n.body.contains("Web端")));
    }

    #[test]
    fn concurrent_dev_claim_threads_allow_only_single_winner() {
        let mut snap = snapshot_with(STATUS_PUBLISHED, &["S1-001"]);
        snap.requirements[0].platform_ids = vec!["web".to_string()];
        snap.platforms.push(platform("web", "Web端"));
        let mut devs = Vec::new();
        for i in 0..4 {
            let mut dev = user(&format!("u-dev-{i}"), &["dev"]);
            dev.platforms = vec!["web".to_string()];
            snap.users.push(dev.clone());
            devs.push(dev);
        }

        let shared = std::sync::Arc::new(std::sync::Mutex::new(snap));
        let results: Vec<Result<Requirement, ApiError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = devs
                .iter()
                .map(|dev| {
                    let shared = std::sync::Arc::clone(&shared);
                    scope.spawn(move || {
                        let mut guard = shared.lock().unwrap();
                        dev_claim(&mut guard, dev, "S1-001", "web", &WorkPlanInput::default())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });

        let ok_count = results.iter().filter(|r| r.is_ok()).count();
        let rejected_count = results
            .iter()
            .filter(|r| matches!(r, Err(err) if err.status == axum::http::StatusCode::FORBIDDEN && err.message.contains("已指派给")))
            .count();
        assert_eq!(ok_count, 1, "only one concurrent claim may succeed");
        assert_eq!(
            rejected_count, 3,
            "other concurrent claims must be rejected"
        );
        let final_snap = shared.lock().unwrap();
        assert_eq!(final_snap.requirements[0].dev_tasks.len(), 1);
    }
}
