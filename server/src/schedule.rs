//! 迭代内自动排期：同一人串行、同一端多人并行、从迭代开始日固定起算。
//!
//! 工期按人天填写，落成计划时按日历日推进（2.5 人天占 3 个日历日）。
//! 工期为空的认领标记为待定，不占时间也不推进该人的游标。

use chrono::{Duration, NaiveDate};
use std::collections::HashMap;

/// 一条认领：设计 / 某个端上的开发 / 测试。
#[derive(Debug, Clone)]
pub struct PlanClaim {
    /// "reqId|design" / "reqId|dev|platformId" / "reqId|test"
    pub key: String,
    pub user_id: String,
    pub estimate_days: Option<f64>,
    pub claimed_at: Option<String>,
    /// 同一时刻认领时的稳定排序：需求编码 + 角色 + 平台。
    pub sort_key: String,
}

impl PlanClaim {
    fn order(&self) -> (u8, i64, String, String) {
        match self.claimed_at.as_deref().map(str::trim) {
            Some(at) if !at.is_empty() => {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(at) {
                    return (
                        0,
                        dt.timestamp_nanos_opt().unwrap_or_else(|| dt.timestamp_millis() * 1_000_000),
                        String::new(),
                        self.sort_key.clone(),
                    );
                }
                (1, 0, at.to_string(), self.sort_key.clone())
            }
            _ => (2, 0, String::new(), self.sort_key.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlannedWindow {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
}

/// 解析 `YYYY-MM-DD` 或 ISO 时间戳中的日期。
pub fn parse_day(value: &str) -> Option<NaiveDate> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(day);
    }
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|stamp| stamp.date_naive())
}

/// 日历日跨度：人天向上取整，最少 1 天。
pub fn span_days(days: f64) -> Option<i64> {
    if !days.is_finite() || days <= 0.0 || days > 365.0 {
        return None;
    }
    Some(days.ceil() as i64)
}

pub fn add_days(day: NaiveDate, days: i64) -> NaiveDate {
    day + Duration::days(days)
}

/// 纯函数：给定迭代开始日和全部认领，返回每个认领的计划窗口。
pub fn plan_iteration(
    start: Option<NaiveDate>,
    claims: &[PlanClaim],
) -> HashMap<String, PlannedWindow> {
    let mut result: HashMap<String, PlannedWindow> = HashMap::new();
    // 每人一个游标；不同人互不影响，从而同一端多人并行。
    let mut cursors: HashMap<String, Option<NaiveDate>> = HashMap::new();
    let mut ordered: Vec<&PlanClaim> = claims.iter().collect();
    ordered.sort_by(|left, right| left.order().cmp(&right.order()));

    for claim in ordered {
        let cursor = *cursors.entry(claim.user_id.clone()).or_insert(start);
        let window = match (cursor, claim.estimate_days.and_then(span_days)) {
            (Some(first), Some(span)) => {
                let end = add_days(first, span - 1);
                cursors.insert(claim.user_id.clone(), Some(add_days(end, 1)));
                PlannedWindow {
                    start: Some(first),
                    end: Some(end),
                }
            }
            // 待定：不占时间，也不推进该人的游标。
            _ => PlannedWindow::default(),
        };
        result.insert(claim.key.clone(), window);
    }
    result
}

/// 某人在已有认领排完之后的下一个可用开工日；用于按结束日期反推工期。
pub fn next_free_date(
    start: Option<NaiveDate>,
    claims: &[PlanClaim],
    user_id: &str,
) -> Option<NaiveDate> {
    let windows = plan_iteration(start, claims);
    let mut cursor = start;
    for claim in claims.iter().filter(|claim| claim.user_id == user_id) {
        if let Some(window) = windows.get(&claim.key) {
            if let Some(end) = window.end {
                let next = add_days(end, 1);
                cursor = Some(cursor.map_or(next, |current| current.max(next)));
            }
        }
    }
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    fn claim(key: &str, user: &str, days: Option<f64>, at: &str) -> PlanClaim {
        PlanClaim {
            key: key.to_string(),
            user_id: user.to_string(),
            estimate_days: days,
            claimed_at: Some(at.to_string()),
            sort_key: key.to_string(),
        }
    }

    #[test]
    fn serial_claims_for_same_person_across_requirements() {
        let claims = vec![
            claim("req1|dev|web", "u1", Some(3.0), "2026-11-02T01:00:00Z"),
            claim("req2|dev|web", "u1", Some(2.0), "2026-11-02T02:00:00Z"),
        ];
        let plan = plan_iteration(Some(day("2026-11-02")), &claims);
        let first = plan["req1|dev|web"];
        let second = plan["req2|dev|web"];
        assert_eq!(first.start, Some(day("2026-11-02")));
        assert_eq!(first.end, Some(day("2026-11-04")));
        assert_eq!(second.start, Some(day("2026-11-05")));
        assert_eq!(second.end, Some(day("2026-11-06")));
    }

    #[test]
    fn parallel_claims_on_same_platform_by_different_people() {
        let claims = vec![
            claim("req1|dev|web", "u1", Some(2.0), "2026-11-02T01:00:00Z"),
            claim("req2|dev|web", "u2", Some(3.0), "2026-11-02T02:00:00Z"),
        ];
        let plan = plan_iteration(Some(day("2026-11-02")), &claims);
        assert_eq!(plan["req1|dev|web"].start, Some(day("2026-11-02")));
        assert_eq!(plan["req2|dev|web"].start, Some(day("2026-11-02")));
        assert_eq!(plan["req2|dev|web"].end, Some(day("2026-11-04")));
    }

    #[test]
    fn missing_estimate_is_tbd_and_does_not_advance_cursor() {
        let claims = vec![
            claim("req1|dev|web", "u1", Some(3.0), "2026-11-02T01:00:00Z"),
            claim("req2|dev|web", "u1", None, "2026-11-02T02:00:00Z"),
            claim("req3|dev|web", "u1", Some(2.0), "2026-11-02T03:00:00Z"),
        ];
        let plan = plan_iteration(Some(day("2026-11-02")), &claims);
        assert!(plan["req2|dev|web"].start.is_none());
        assert_eq!(plan["req3|dev|web"].start, Some(day("2026-11-05")));
    }

    #[test]
    fn decimal_days_round_up_to_calendar_days() {
        let claims = vec![claim("req1|design", "u1", Some(2.5), "2026-11-02T01:00:00Z")];
        let plan = plan_iteration(Some(day("2026-11-02")), &claims);
        assert_eq!(plan["req1|design"].end, Some(day("2026-11-04")));
    }

    #[test]
    fn no_iteration_start_means_all_tbd() {
        let claims = vec![claim("req1|test", "u1", Some(2.0), "2026-11-02T01:00:00Z")];
        let plan = plan_iteration(None, &claims);
        assert!(plan["req1|test"].start.is_none());
    }

    #[test]
    fn claim_order_uses_claimed_at_then_sort_key() {
        let mut later = claim("b|dev|web", "u1", Some(1.0), "2026-11-02T02:00:00Z");
        later.sort_key = "b".into();
        let mut earlier = claim("a|dev|web", "u1", Some(1.0), "2026-11-02T01:00:00Z");
        earlier.sort_key = "a".into();
        let plan = plan_iteration(Some(day("2026-11-02")), &[later, earlier]);
        assert_eq!(plan["a|dev|web"].start, Some(day("2026-11-02")));
        assert_eq!(plan["b|dev|web"].start, Some(day("2026-11-03")));

        // 跨时区比较：+08:00 17:00 == UTC 09:00，早于 UTC 10:00
        let tz_earlier = claim("k1", "u1", Some(1.0), "2026-05-01T17:00:00+08:00");
        let utc_later = claim("k2", "u1", Some(1.0), "2026-05-01T10:00:00Z");
        assert!(tz_earlier.order() < utc_later.order());
    }

    #[test]
    fn next_free_date_uses_max_end_even_when_input_unsorted() {
        let start = Some(day("2026-05-01"));
        let claims = vec![
            claim("late", "u1", Some(2.0), "2026-05-02T10:00:00Z"),
            claim("early", "u1", Some(1.0), "2026-05-01T10:00:00Z"),
        ];
        assert_eq!(next_free_date(start, &claims, "u1"), Some(day("2026-05-04")));
    }

    #[test]
    fn next_free_date_skips_existing_claims() {
        let claims = vec![claim("req1|dev|web", "u1", Some(2.0), "2026-11-02T01:00:00Z")];
        assert_eq!(
            next_free_date(Some(day("2026-11-02")), &claims, "u1"),
            Some(day("2026-11-04"))
        );
        assert_eq!(
            next_free_date(Some(day("2026-11-02")), &claims, "u2"),
            Some(day("2026-11-02"))
        );
    }
}
