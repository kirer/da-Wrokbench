//! GitLab Webhook 接收与投递去重（从 api.rs 拆出）。

use crate::api::{AppState, Config};
use crate::clientip::ClientIp;
use crate::domain::ApiError;
use crate::gitlab;
use crate::store_ops::mutate_webhook_delivery;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde_json::{json, Value};

pub(crate) fn sanitize_gitlab_url(config: &Config, raw: Option<&str>) -> Option<String> {
    let raw = raw.map(str::trim).filter(|value| !value.is_empty())?;
    let parsed = reqwest::Url::parse(raw).ok()?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return None;
    }
    if let Some(base) = config.gitlab_base_url.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        if let Ok(base_url) = reqwest::Url::parse(base) {
            if parsed.host_str() != base_url.host_str() {
                return None;
            }
        }
    }
    Some(parsed.to_string())
}

pub(crate) async fn gitlab_webhook(
    State(state): State<AppState>,
    ip: ClientIp,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    // 令牌错误的请求也要限流：否则可以用 8 MB 请求体持续打解析前的比较路径。
    if !state.allow(&ip.key("webhook"), 120.0, 1.0) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "Webhook 请求过于频繁",
        ));
    }
    let token = headers
        .get("x-gitlab-token")
        .and_then(|value| value.to_str().ok());
    // 先验令牌，再解析 JSON：否则未认证请求可以用 8 MB 请求体反复消耗解析 CPU。
    if !gitlab::webhook_authorized(&state.config, token) {
        return Err(ApiError::unauthorized("GitLab Webhook 令牌无效"));
    }
    let payload: Value =
        serde_json::from_slice(&body).map_err(|_| ApiError::bad("Webhook 请求体不是合法 JSON"))?;
    let delivery = headers
        .get("x-gitlab-event-uuid")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .trim()
        .to_string();
    let project_id = payload
        .pointer("/project/id")
        .and_then(Value::as_i64)
        .map(|id| id.to_string());
    let project_path = payload
        .pointer("/project/path_with_namespace")
        .and_then(Value::as_str)
        .map(String::from);
    let kind = payload
        .get("object_kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if kind != "pipeline" && kind != "merge_request" {
        return Ok(Json(json!({ "ok": true, "ignored": kind })));
    }
    let attrs = payload
        .get("object_attributes")
        .cloned()
        .unwrap_or(Value::Null);
    let branch = if kind == "pipeline" {
        attrs.get("ref").and_then(Value::as_str)
    } else {
        attrs.get("source_branch").and_then(Value::as_str)
    }
    .unwrap_or_default()
    .to_string();
    if branch.is_empty() {
        return Ok(Json(json!({ "ok": true, "ignored": "no branch" })));
    }
    let status = attrs
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // merge_request 的 url 是 API 地址（/api/v4/...），点进浏览器会 404；必须优先用 web_url。
    let raw_url = if kind == "merge_request" {
        attrs
            .get("web_url")
            .and_then(Value::as_str)
            .or_else(|| attrs.get("url").and_then(Value::as_str))
    } else {
        attrs
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| attrs.get("web_url").and_then(Value::as_str))
    };
    let url = sanitize_gitlab_url(&state.config, raw_url);
    let mr_iid = attrs.get("iid").and_then(Value::as_i64);

    let delivery_for_event = delivery.clone();
    let result = mutate_webhook_delivery(&state, &delivery, move |snapshot| {
        let mut found: Option<(String, String)> = None;
        let platforms = snapshot.platforms.clone();
        for requirement in snapshot.requirements.iter_mut() {
            for task in requirement.dev_tasks.iter_mut() {
                if task.branch.as_deref() != Some(branch.as_str()) {
                    continue;
                }
                // 同名分支在不同 GitLab 项目里很常见；只接受显式配置了项目 ID 或路径的平台，
                // 避免未配置项目的平台或跨项目 Webhook 改写任务。
                let project_ok = platforms
                    .iter()
                    .find(|platform| platform.id == task.platform_id)
                    .map(|platform| {
                        let configured_id = platform
                            .gitlab_project_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|v| !v.is_empty());
                        let configured_path = platform
                            .gitlab_project_path
                            .as_deref()
                            .map(str::trim)
                            .filter(|v| !v.is_empty());
                        if configured_id.is_none() && configured_path.is_none() {
                            return false;
                        }
                        let id_ok = match configured_id {
                            Some(configured) => project_id.as_deref() == Some(configured),
                            None => true,
                        };
                        let path_ok = match configured_path {
                            Some(configured) => project_path.as_deref() == Some(configured),
                            None => true,
                        };
                        id_ok && path_ok
                    })
                    .unwrap_or(false);
                if !project_ok {
                    continue;
                }
                if kind == "pipeline" && !status.is_empty() {
                    task.pipeline_status = Some(status.clone());
                    task.pipeline_url = url.clone();
                }
                if kind == "merge_request" {
                    if let Some(url) = url.clone() {
                        task.mr_url = Some(url);
                    }
                }
                found = Some((requirement.id.clone(), task.platform_id.clone()));
                break;
            }
            if found.is_some() {
                break;
            }
        }
        if let Some((requirement_id, platform_id)) = &found {
            snapshot.push_event(
                None,
                if kind == "pipeline" {
                    "integration.gitlab_pipeline"
                } else {
                    "integration.gitlab_mr_update"
                },
                Some(requirement_id),
                None,
                json!({
                    "platformId": platform_id,
                    "branch": branch,
                    "status": status,
                    "url": url,
                    "iid": mr_iid,
                    "delivery": delivery_for_event,
                }),
            );
        }
        Ok(json!({ "found": found.is_some() }))
    })
    .await?;

    let updated = result
        .as_ref()
        .and_then(|value| value.get("found").and_then(Value::as_bool))
        .unwrap_or(false);
    Ok(Json(json!({
        "ok": true,
        "updated": updated,
        "duplicated": result.is_none()
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn webhook_test_config(gitlab_base_url: Option<&str>) -> Config {
        Config {
            auth_provider: "mock".to_string(),
            auth_secret: "test-secret".to_string(),
            internal_token: "test-internal".to_string(),
            public_url: None,
            dingtalk_client_id: None,
            dingtalk_client_secret: None,
            dingtalk_agent_id: None,
            dingtalk_work_notify: false,
            dingtalk_api_base: "https://oapi.dingtalk.com".to_string(),
            dingtalk_oauth_base: "https://api.dingtalk.com".to_string(),
            dingtalk_default_roles: vec![],
            dingtalk_sync_root_dept: 1,
            dingtalk_disable_missing: false,
            gitlab_base_url: gitlab_base_url.map(str::to_string),
            gitlab_token: None,
            gitlab_webhook_secret: None,
            gitlab_default_branch: "main".to_string(),
            gitlab_branch_template: None,
            publish_gate: false,
            token_ttl_seconds: 3600,
            allow_remote_internal: false,
        }
    }

    #[test]
    fn sanitize_gitlab_url_checks_scheme_and_host() {
        let cfg = webhook_test_config(Some("https://git.example.com"));
        assert_eq!(
            sanitize_gitlab_url(&cfg, Some("https://git.example.com/org/repo/-/pipelines/1"))
                .as_deref(),
            Some("https://git.example.com/org/repo/-/pipelines/1")
        );
        assert_eq!(
            sanitize_gitlab_url(&cfg, Some("javascript:alert(1)")),
            None
        );
        assert_eq!(
            sanitize_gitlab_url(&cfg, Some("https://evil.example.com/org/repo")),
            None
        );
    }
}
