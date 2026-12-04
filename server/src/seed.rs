use crate::models::*;
use serde_json::json;

pub const DEFAULT_PROJECT_ID: &str = "project-default";

/// 旧数据库没有项目时也用它兜底：所有已有迭代自动归到「研发项目」。
pub fn default_project() -> Project {
    Project {
        id: DEFAULT_PROJECT_ID.to_string(),
        name: "研发项目".to_string(),
        description: "默认项目，可在项目菜单里重命名。".to_string(),
        owner_id: Some("zhangsan".to_string()),
        archived: false,
        created_at: "2026-11-01T08:00:00.000Z".to_string(),
    }
}

pub fn projects() -> Vec<Project> {
    vec![default_project()]
}

pub fn users() -> Vec<User> {
    let ids = [
        ("zhangsan", "张三", vec![ROLE_LEAD], vec![]),
        ("lisi", "李四", vec![ROLE_PRODUCT], vec![]),
        ("wangwu", "王五", vec![ROLE_DESIGN], vec![]),
        (
            "zhaoliu",
            "赵六",
            vec![ROLE_DEV],
            vec!["trade-server", "user-server"],
        ),
        ("sunba", "孙八", vec![ROLE_DEV], vec!["web", "miniprogram"]),
        ("qianqi", "钱七", vec![ROLE_QA], vec![]),
        (
            "zhoujiu",
            "周九",
            vec![ROLE_DEV],
            vec!["ios", "android", "harmony"],
        ),
        ("admin", "管理员", vec![ROLE_ADMIN], vec![]),
    ];
    ids.into_iter()
        .map(|(id, name, roles, platforms)| {
            let role_list: Vec<String> = roles.iter().map(|value| value.to_string()).collect();
            let platform_list: Vec<String> =
                platforms.iter().map(|value| value.to_string()).collect();
            User {
                id: id.to_string(),
                name: name.to_string(),
                roles: role_list.clone(),
                platforms: platform_list.clone(),
                active_platform_ids: platform_list,
                active_role: role_list.first().cloned(),
                active: true,
                onboarding_completed_at: Some("2026-11-01T02:00:00.000Z".to_string()),
                folder_configured: true,
                dingtalk_user_id: None,
                dingtalk_union_id: None,
                dingtalk_open_id: None,
                mobile: None,
                avatar_url: None,
                title: None,
                department_ids: Vec::new(),
                current_iteration_id: Some("iteration-2026-s11".to_string()),
                current_project_id: Some(DEFAULT_PROJECT_ID.to_string()),
                disabled_by_admin: false,
                name_by_admin: false,
            }
        })
        .collect()
}

pub fn platform_groups() -> Vec<PlatformGroup> {
    vec![
        PlatformGroup {
            id: "server".into(),
            name: "服务端组".into(),
            order: 1,
            active: true,
            supports_api_doc: true,
        },
        PlatformGroup {
            id: "frontend".into(),
            name: "前端组".into(),
            order: 2,
            active: true,
            supports_api_doc: false,
        },
        PlatformGroup {
            id: "client".into(),
            name: "客户端组".into(),
            order: 3,
            active: true,
            supports_api_doc: false,
        },
        PlatformGroup {
            id: "middle".into(),
            name: "中台组".into(),
            order: 4,
            active: false,
            supports_api_doc: true,
        },
    ]
}

pub fn platforms() -> Vec<Platform> {
    let rows = [
        ("trade-server", "server", "交易服务端", "交易", 1, true),
        ("goods-server", "server", "商品服务端", "商品", 2, true),
        ("user-server", "server", "用户服务端", "用户", 3, true),
        ("web", "frontend", "Web", "Web", 1, true),
        ("miniprogram", "frontend", "小程序", "小程序", 2, true),
        ("ios", "client", "iOS", "iOS", 1, true),
        ("android", "client", "Android", "Android", 2, true),
        ("harmony", "client", "鸿蒙", "鸿蒙", 3, true),
        ("middle-platform", "middle", "中台", "中台", 1, false),
    ];
    rows.into_iter()
        .map(|(id, group_id, name, short_name, order, active)| Platform {
            id: id.into(),
            group_id: group_id.into(),
            name: name.into(),
            short_name: short_name.into(),
            order,
            active,
            owner_id: None,
            lead_ids: Vec::new(),
            gitlab_project_id: None,
            gitlab_project_path: None,
        })
        .collect()
}

pub fn iterations() -> Vec<Iteration> {
    vec![
        Iteration {
            id: "iteration-2026-s11".into(),
            project_id: Some(DEFAULT_PROJECT_ID.into()),
            code: "2026-S11".into(),
            short_code: "S11".into(),
            name: "双十一会员增长".into(),
            phase: "需求 / 设计 / 开发 / 测试".into(),
            status: "in_progress".into(),
            start_date: "2026-11-02".into(),
            end_date: "2026-11-29".into(),
            owner_id: Some("zhangsan".into()),
            archived: false,
            closed_at: None,
            created_at: "2026-11-01T09:00:00.000Z".into(),
        },
        Iteration {
            id: "iteration-2026-s12".into(),
            project_id: Some(DEFAULT_PROJECT_ID.into()),
            code: "2026-S12".into(),
            short_code: "S12".into(),
            name: "双十二会员增长".into(),
            phase: "需求 / 设计".into(),
            status: "planning".into(),
            start_date: "2026-12-01".into(),
            end_date: "2026-12-31".into(),
            owner_id: Some("zhangsan".into()),
            archived: false,
            closed_at: None,
            created_at: "2026-11-21T08:00:00.000Z".into(),
        },
    ]
}

fn base_requirement(id: &str, code: &str, title: &str, iteration_id: &str) -> Requirement {
    Requirement {
        id: id.into(),
        code: code.into(),
        title: title.into(),
        iteration_id: iteration_id.into(),
        status: STATUS_DRAFT.into(),
        design_status: DESIGN_UNCLAIMED.into(),
        platform_ids: vec![],
        owner_id: "lisi".into(),
        designer_id: None,
        tester_id: None,
        in_scope: false,
        versions: vec![],
        design_versions: vec![],
        scope_changes: vec![],
        sessions: vec![],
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
        dev_tasks: vec![],
        test_runs: vec![],
        release: None,
        document: RequirementDocument::default(),
        artifacts: vec![],
        prototype_versions: vec![],
        create_error: None,
        created_at: "2026-11-16T09:20:00.000Z".into(),
        updated_at: "2026-11-22T02:15:00.000Z".into(),
    }
}

fn version(version: u32, summary: &str, at: &str) -> Version {
    Version {
        version,
        summary: summary.into(),
        at: at.into(),
        by: "lisi".into(),
        document: None,
    }
}

fn design_version(version: u32, summary: &str, at: &str) -> DesignVersion {
    DesignVersion {
        version,
        summary: summary.into(),
        at: at.into(),
        by: "wangwu".into(),
        files: vec![],
        artifact_ids: vec![],
    }
}

fn dev_task(
    platform_id: &str,
    assignee: Option<&str>,
    status: &str,
    started_at: Option<&str>,
    finished_at: Option<&str>,
) -> DevTask {
    DevTask {
        id: format!("dev-{}", uuid::Uuid::new_v4()),
        platform_id: platform_id.into(),
        assignee_id: assignee.map(String::from),
        status: status.into(),
        started_at: started_at.map(String::from),
        finished_at: finished_at.map(String::from),
        claimed_at: started_at
            .or(finished_at)
            .map(String::from)
            .or_else(|| Some("2026-11-16T09:00:00.000Z".into())),
        estimate_days: Some(2.0),
        planned_start_date: None,
        planned_end_date: None,
        actual_days: None,
        blocked_reason: None,
        workspace_path: None,
        workspace_initialized_at: None,
        self_tests: Vec::new(),
        handoff_summary: String::new(),
        handoff_at: None,
        branch: if status == DEV_DONE {
            Some(format!("feature/{platform_id}-s11"))
        } else {
            None
        },
        mr_url: if status == DEV_DONE {
            Some(format!(
                "https://gitlab.example.com/member/workbench/-/merge_requests/{}",
                platform_id.len() + 120
            ))
        } else {
            None
        },
        pipeline_status: if status == DEV_DONE {
            Some("success".into())
        } else if status == DEV_IN_PROGRESS {
            Some("running".into())
        } else {
            None
        },
        pipeline_url: if status == DEV_DONE || status == DEV_IN_PROGRESS {
            Some("https://gitlab.example.com/member/workbench/-/pipelines/8801".into())
        } else {
            None
        },
        note: String::new(),
    }
}

pub fn requirements() -> Vec<Requirement> {
    let mut out = Vec::new();

    let mut r1 = base_requirement(
        "req-seed-001",
        "S11-001",
        "会员积分改版",
        "iteration-2026-s11",
    );
    r1.status = STATUS_IN_PROGRESS.into();
    r1.design_status = DESIGN_DELIVERED.into();
    r1.platform_ids = vec![
        "trade-server".into(),
        "goods-server".into(),
        "web".into(),
        "ios".into(),
    ];
    r1.designer_id = Some("wangwu".into());
    r1.in_scope = true;
    r1.versions = vec![
        version(
            1,
            "初始需求：积分获取、抵扣与过期规则",
            "2026-11-16T09:20:00.000Z",
        ),
        version(
            2,
            "补充抵扣上限 20%，新增积分明细入口",
            "2026-11-20T15:10:00.000Z",
        ),
    ];
    r1.design_versions = vec![
        design_version(1, "积分首页与明细页初稿", "2026-11-17T07:40:00.000Z"),
        design_version(
            2,
            "积分明细页补充抵扣上限与过期提示",
            "2026-11-21T09:10:00.000Z",
        ),
    ];
    r1.design_delivered_at = Some("2026-11-17T07:40:00.000Z".into());
    r1.design_updated_at = Some("2026-11-21T09:10:00.000Z".into());
    r1.planned_start_date = Some("2026-11-18".into());
    r1.planned_end_date = Some("2026-11-24".into());
    r1.dev_tasks = vec![
        dev_task(
            "trade-server",
            Some("zhaoliu"),
            DEV_DONE,
            Some("2026-11-18T02:00:00.000Z"),
            Some("2026-11-20T09:30:00.000Z"),
        ),
        dev_task(
            "goods-server",
            Some("zhaoliu"),
            DEV_DONE,
            Some("2026-11-18T03:00:00.000Z"),
            Some("2026-11-20T10:00:00.000Z"),
        ),
        dev_task(
            "web",
            Some("sunba"),
            DEV_IN_PROGRESS,
            Some("2026-11-19T02:30:00.000Z"),
            None,
        ),
        dev_task("ios", Some("zhoujiu"), DEV_ASSIGNED, None, None),
    ];
    out.push(r1);

    let mut r2 = base_requirement(
        "req-seed-002",
        "S11-002",
        "积分规则说明页",
        "iteration-2026-s11",
    );
    r2.status = STATUS_PUBLISHED.into();
    r2.design_status = DESIGN_NONE.into();
    r2.platform_ids = vec!["goods-server".into(), "web".into()];
    r2.versions = vec![version(
        1,
        "规则说明页初稿，无需设计",
        "2026-11-21T08:40:00.000Z",
    )];
    out.push(r2);

    let mut r3 = base_requirement(
        "req-seed-003",
        "S11-003",
        "会员中心改版",
        "iteration-2026-s11",
    );
    r3.status = STATUS_TEST_FAILED.into();
    r3.design_status = DESIGN_DELIVERED.into();
    r3.platform_ids = vec!["user-server".into(), "ios".into(), "android".into()];
    r3.designer_id = Some("wangwu".into());
    r3.in_scope = true;
    r3.versions = vec![version(
        1,
        "会员中心信息架构与首页改版",
        "2026-11-14T06:30:00.000Z",
    )];
    r3.design_versions = vec![design_version(
        1,
        "会员中心首页、权益页与积分页",
        "2026-11-15T11:05:00.000Z",
    )];
    r3.design_delivered_at = Some("2026-11-15T11:05:00.000Z".into());
    r3.planned_start_date = Some("2026-11-16".into());
    r3.planned_end_date = Some("2026-11-22".into());
    r3.dev_tasks = vec![
        dev_task(
            "user-server",
            Some("zhaoliu"),
            DEV_DONE,
            Some("2026-11-16T02:00:00.000Z"),
            Some("2026-11-19T08:00:00.000Z"),
        ),
        dev_task(
            "ios",
            Some("zhoujiu"),
            DEV_DONE,
            Some("2026-11-16T03:00:00.000Z"),
            Some("2026-11-20T09:00:00.000Z"),
        ),
        dev_task(
            "android",
            Some("zhoujiu"),
            DEV_DONE,
            Some("2026-11-16T03:00:00.000Z"),
            Some("2026-11-20T09:30:00.000Z"),
        ),
    ];
    r3.test_runs = vec![TestRun {
        id: "test-seed-003".into(),
        status: "failed".into(),
        started_at: "2026-11-22T01:00:00.000Z".into(),
        finished_at: Some("2026-11-22T02:04:00.000Z".into()),
        by: "qianqi".into(),
        note: "iOS 权益页切换账号后闪退；Android 积分明细为空".into(),
        bug_url: Some("https://bug.example.com/BUG-2211".into()),
    }];
    out.push(r3);

    let mut r4 = base_requirement(
        "req-seed-004",
        "S11-004",
        "积分商城入口",
        "iteration-2026-s11",
    );
    r4.status = STATUS_PUBLISHED.into();
    r4.platform_ids = vec!["trade-server".into(), "web".into()];
    r4.in_scope = true;
    r4.versions = vec![version(
        1,
        "积分商城入口与跳转规则",
        "2026-11-19T03:20:00.000Z",
    )];
    r4.planned_start_date = Some("2026-11-24".into());
    r4.planned_end_date = Some("2026-11-28".into());
    r4.dev_tasks = vec![
        dev_task("trade-server", None, DEV_UNASSIGNED, None, None),
        dev_task("web", None, DEV_UNASSIGNED, None, None),
    ];
    out.push(r4);

    let mut r5 = base_requirement(
        "req-seed-005",
        "S11-005",
        "会员等级体系",
        "iteration-2026-s11",
    );
    r5.status = STATUS_BACKLOG.into();
    r5.design_status = DESIGN_DELIVERED.into();
    r5.platform_ids = vec!["goods-server".into(), "miniprogram".into()];
    r5.designer_id = Some("wangwu".into());
    r5.versions = vec![version(
        1,
        "会员等级与成长值方案",
        "2026-11-12T04:20:00.000Z",
    )];
    r5.design_versions = vec![design_version(
        1,
        "等级体系概念稿",
        "2026-11-13T09:00:00.000Z",
    )];
    r5.design_delivered_at = Some("2026-11-13T09:00:00.000Z".into());
    r5.scope_changes = vec![ScopeChange {
        at: "2026-11-20T08:00:00.000Z".into(),
        by: "zhangsan".into(),
        in_scope: false,
        reason: "本期服务端资源不足，顺延到下个迭代".into(),
    }];
    out.push(r5);

    let mut r6 = base_requirement(
        "req-seed-006",
        "S11-006",
        "积分过期提醒",
        "iteration-2026-s11",
    );
    r6.design_status = DESIGN_UNCLAIMED.into();
    r6.platform_ids = vec!["user-server".into(), "web".into()];
    r6.created_at = "2026-11-22T01:30:00.000Z".into();
    r6.updated_at = "2026-11-22T01:30:00.000Z".into();
    out.push(r6);

    let mut r7 = base_requirement(
        "req-seed-007",
        "S11-007",
        "会员权益说明",
        "iteration-2026-s11",
    );
    r7.status = STATUS_TEST_PASSED.into();
    r7.design_status = DESIGN_DELIVERED.into();
    r7.platform_ids = vec!["trade-server".into(), "web".into()];
    r7.designer_id = Some("wangwu".into());
    r7.in_scope = true;
    r7.versions = vec![version(
        1,
        "权益说明页与领取规则",
        "2026-11-16T07:00:00.000Z",
    )];
    r7.design_versions = vec![design_version(
        1,
        "权益说明页设计稿",
        "2026-11-18T03:00:00.000Z",
    )];
    r7.design_delivered_at = Some("2026-11-18T03:00:00.000Z".into());
    r7.planned_start_date = Some("2026-11-19".into());
    r7.planned_end_date = Some("2026-11-22".into());
    r7.dev_tasks = vec![
        dev_task(
            "trade-server",
            Some("zhaoliu"),
            DEV_DONE,
            Some("2026-11-19T02:00:00.000Z"),
            Some("2026-11-20T06:00:00.000Z"),
        ),
        dev_task(
            "web",
            Some("sunba"),
            DEV_DONE,
            Some("2026-11-19T03:00:00.000Z"),
            Some("2026-11-20T08:00:00.000Z"),
        ),
    ];
    r7.test_runs = vec![TestRun {
        id: "test-seed-007".into(),
        status: "passed".into(),
        started_at: "2026-11-21T01:00:00.000Z".into(),
        finished_at: Some("2026-11-21T02:10:00.000Z".into()),
        by: "qianqi".into(),
        note: "主流程与异常分支通过".into(),
        bug_url: None,
    }];
    out.push(r7);

    let mut r8 = base_requirement(
        "req-seed-008",
        "S11-008",
        "会员日投放页",
        "iteration-2026-s11",
    );
    r8.status = STATUS_RELEASED.into();
    r8.design_status = DESIGN_DELIVERED.into();
    r8.platform_ids = vec![
        "trade-server".into(),
        "miniprogram".into(),
        "ios".into(),
        "android".into(),
    ];
    r8.designer_id = Some("wangwu".into());
    r8.in_scope = true;
    r8.versions = vec![version(
        1,
        "会员日投放页与优惠券承接",
        "2026-11-08T06:00:00.000Z",
    )];
    r8.design_versions = vec![design_version(
        1,
        "投放页三端设计稿",
        "2026-11-10T05:00:00.000Z",
    )];
    r8.design_delivered_at = Some("2026-11-10T05:00:00.000Z".into());
    r8.planned_start_date = Some("2026-11-10".into());
    r8.planned_end_date = Some("2026-11-14".into());
    r8.dev_tasks = vec![
        dev_task(
            "trade-server",
            Some("zhaoliu"),
            DEV_DONE,
            Some("2026-11-10T02:00:00.000Z"),
            Some("2026-11-11T08:00:00.000Z"),
        ),
        dev_task(
            "miniprogram",
            Some("sunba"),
            DEV_DONE,
            Some("2026-11-10T03:00:00.000Z"),
            Some("2026-11-11T09:00:00.000Z"),
        ),
        dev_task(
            "ios",
            Some("zhoujiu"),
            DEV_DONE,
            Some("2026-11-10T03:00:00.000Z"),
            Some("2026-11-12T06:00:00.000Z"),
        ),
        dev_task(
            "android",
            Some("zhoujiu"),
            DEV_DONE,
            Some("2026-11-10T03:00:00.000Z"),
            Some("2026-11-12T06:30:00.000Z"),
        ),
    ];
    r8.test_runs = vec![TestRun {
        id: "test-seed-008".into(),
        status: "passed".into(),
        started_at: "2026-11-12T07:00:00.000Z".into(),
        finished_at: Some("2026-11-12T08:30:00.000Z".into()),
        by: "qianqi".into(),
        note: "投放与领券链路通过".into(),
        bug_url: None,
    }];
    r8.release = Some(ReleaseInfo {
        version: "v1.2.0".into(),
        at: "2026-11-13T02:00:00.000Z".into(),
        by: "zhangsan".into(),
    });
    out.push(r8);

    let mut r9 = base_requirement(
        "req-seed-s12-001",
        "S12-001",
        "双十二会场",
        "iteration-2026-s12",
    );
    r9.status = STATUS_PUBLISHED.into();
    r9.platform_ids = vec!["trade-server".into(), "web".into(), "ios".into()];
    r9.versions = vec![version(
        1,
        "双十二会场结构、互动玩法与承接链路",
        "2026-11-21T09:20:00.000Z",
    )];
    r9.created_at = "2026-11-21T09:20:00.000Z".into();
    r9.updated_at = "2026-11-21T10:00:00.000Z".into();
    out.push(r9);

    out
}

fn skill_content(name: &str) -> &'static str {
    match name {
        "req-submit" => "# 发布需求 / 发布变更\n\n1. 确认需求编号和状态；已发布后再发布会生成新版本（v2、v3…），不清掉已有认领。\n2. 不要问「涉及哪些端」「指派给谁」「要不要设计」：发布后由设计、各端开发、测试自己认领。\n3. 调用 `workbench_submit_requirement` 发布并写摘要。\n4. 只汇报工具返回的状态、版本号；不要替别人安排分工。",
        "req-plan" => "# 调整工期\n\n1. 确认要改的是设计 / 某端开发 / 测试。\n2. 调用 `workbench_update_work_plan`，传 kind 和 estimateDays（或 endDate，人天优先）；清空传 clearEstimate。\n3. 排期由服务端按同一人串行、不同人并行自动重算。",
        "req-scope" => "# 范围调整\n\n1. 确认纳入还是移出以及原因。\n2. 调用 `workbench_scope_requirement`。\n3. 范围变更会记录历史。",
        "req-move" => "# 跨迭代移动\n\n1. 确认目标和原因。\n2. 调用 `workbench_move_requirement`，服务端会按目标迭代重新编号。",
        "iteration-plan" => "# 迭代排期概览\n\n调用 `workbench_iteration_status` 看无人认领、工期待定和自动排期；需要改工期时用 `workbench_update_work_plan`。",
        "iteration-edit" => "# 迭代管理\n\n调用 `workbench_iteration_update` 修改名称、阶段、状态或日期；改开始日期会让已认领的工期重新排。结束后提醒归档。",
        "design-claim" => "# 认领设计\n\n调用 `workbench_claim_design`，可同时传 estimateDays 或 endDate；已有其他设计负责人时会被拒绝。",
        "design-start" => "# 开始设计\n\n1. 调用 `workbench_design_context` 读取需求、设计状态和已有文件。\n2. 调用 `workbench_claim_design` 认领设计并报工期（已有其他设计负责人时会被拒绝）。\n3. 在需求文件夹里产出 HTML 设计稿并预览自查。",
        "design-deliver" => "# 交付设计\n\n1. 确认需求文件夹和设计文件。\n2. 调用 `workbench_deliver_design`。\n3. 开发开始后交付会标记设计已更新。",
        "dev-claim" => "# 认领开发\n\n调用 `workbench_dev_action`，action 传 claim 并给出 platformId，可同时传 estimateDays 或 endDate；认领哪个端，哪个端才进入需求范围。",
        "dev-start" => "# 开始开发\n\n调用 `workbench_dev_action`，action 传 start 并给出 platformId；服务端记录真实开发开始时间，用于判断晚到设计。",
        "dev-finish" => "# 完成开发\n\n调用 `workbench_dev_action`，action 传 finish 并给出 platformId，note 写改动说明。配置了 GitLab 时会创建分支和合并请求；没配置时只记录完成。全部平台完成后需求进入待测试。",
        "test-verify" => "# 测试验证\n\n1. 调用 `workbench_test_action`，action 传 claim 认领测试（可传 estimateDays / endDate），再传 start 开始测试；不必等开发完成。\n2. 通过用 action 为 pass；不通过用 action 为 fail，note 写明失败原因，bugUrl 填缺陷链接。",
        "release-freeze" => "# 冻结与发布\n\n调用 `workbench_release_action`：测试通过后 action 传 freeze；发布时传 release 并给出 version。",
        _ => "# 技能\n\n按描述执行。",
    }
}

fn seed_skill(
    name: &str,
    description: &str,
    role_packs: Vec<&str>,
    scope: &str,
    status: &str,
    decision: Option<&str>,
) -> Skill {
    let version = SkillVersion {
        version: 1,
        content: skill_content(name).into(),
        summary: "初始版本".into(),
        at: "2026-11-01T03:00:00.000Z".into(),
        by: "zhangsan".into(),
        decision: decision.map(String::from),
        comment: if decision == Some("approved") {
            "内置技能，随工作台发布".into()
        } else {
            String::new()
        },
        reviewed_by: decision.map(|_| "zhangsan".to_string()),
        reviewed_at: decision.map(|_| "2026-11-01T03:10:00.000Z".to_string()),
    };
    Skill {
        id: format!("skill-{name}"),
        name: name.into(),
        description: description.into(),
        role_packs: role_packs.into_iter().map(String::from).collect(),
        scope: scope.into(),
        status: status.into(),
        owner_id: "zhangsan".into(),
        versions: vec![version],
        usage_count: 0,
        disabled_projects: Vec::new(),
        created_at: "2026-11-01T03:00:00.000Z".into(),
        updated_at: "2026-11-01T03:10:00.000Z".into(),
    }
}

pub fn skills() -> Vec<Skill> {
    let mut out = vec![
        seed_skill(
            "req-submit",
            "发布需求，进入已发布等各端认领",
            vec!["product", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "req-plan",
            "调整设计 / 开发 / 测试的预计工期",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "req-scope",
            "调整需求本期范围",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "req-move",
            "需求跨迭代移动",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "iteration-plan",
            "迭代排期概览与逐条调整",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "iteration-edit",
            "迭代编辑、结束与归档",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "design-claim",
            "认领设计任务",
            vec!["design", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "design-start",
            "读取需求上下文并产出设计稿",
            vec!["design", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "design-deliver",
            "交付设计版本并标记晚到设计",
            vec!["design", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "dev-claim",
            "按平台认领开发并报工期",
            vec!["dev", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "dev-start",
            "开始开发并记录真实开始时间",
            vec!["dev", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "dev-finish",
            "完成开发并生成 MR / 流水线状态",
            vec!["dev", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "test-verify",
            "测试开始、通过与失败回退",
            vec!["qa", "lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
        seed_skill(
            "release-freeze",
            "测试通过后冻结与发布",
            vec!["lead", "admin"],
            "global",
            "active",
            Some("approved"),
        ),
    ];
    out.push(seed_skill(
        "req-acceptance",
        "需求验收清单（个人上传示例，等待负责人审核）",
        vec!["product"],
        "personal",
        "pending_review",
        None,
    ));
    out
}

// 种子按列顺序返回元组；字段含义写在函数内的注释里，类型别名只为可读性。
type NotificationSeed = (String, String, String, Option<String>, String, String, bool);
type EventSeed = (
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    serde_json::Value,
);

pub fn notifications() -> Vec<NotificationSeed> {
    // user_id, at, kind, requirement_id, title, body, read
    vec![
        (
            "wangwu".into(),
            "2026-11-21T10:00:00.000Z".into(),
            "requirement.published".into(),
            Some("req-seed-s12-001".into()),
            "S12-001 已发布，可认领".into(),
            "双十二会场：设计、各端开发、测试都可以自己认领并填工期。".into(),
            false,
        ),
        (
            "lisi".into(),
            "2026-11-21T10:00:00.000Z".into(),
            "requirement.published".into(),
            Some("req-seed-s12-001".into()),
            "S12-001 已发布，可认领".into(),
            "双十二会场：认领你负责的端并填写预计工期。".into(),
            false,
        ),
        (
            "lisi".into(),
            "2026-11-22T02:04:00.000Z".into(),
            "test_failed".into(),
            Some("req-seed-003".into()),
            "S11-003 测试不通过".into(),
            "iOS 权益页切换账号后闪退；Android 积分明细为空。".into(),
            false,
        ),
        (
            "lisi".into(),
            "2026-11-21T09:10:00.000Z".into(),
            "design_updated".into(),
            Some("req-seed-001".into()),
            "S11-001 设计已更新".into(),
            "开发开始后设计有新版本，请同步研发查看。".into(),
            false,
        ),
        (
            "wangwu".into(),
            "2026-11-22T03:00:00.000Z".into(),
            "design_unclaimed".into(),
            Some("req-seed-004".into()),
            "S11-004 设计待认领".into(),
            "积分商城入口已排期，等待设计认领。".into(),
            false,
        ),
    ]
}

pub fn events_seed() -> Vec<EventSeed> {
    vec![
        (
            Some("lisi".into()),
            "requirement.published".into(),
            Some("req-seed-s12-001".into()),
            Some("iteration-2026-s12".into()),
            json!({"code": "S12-001", "version": 1}),
        ),
        (
            Some("qianqi".into()),
            "requirement.test_failed".into(),
            Some("req-seed-003".into()),
            Some("iteration-2026-s11".into()),
            json!({"note": "iOS 权益页切换账号后闪退"}),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// host 插件（index.js）实际注册的工作台工具。技能文本里只能引用这些名字，
    /// 否则模型会去调一个不存在的工具。改工具名时这里要一起改。
    const KNOWN_TOOLS: &[&str] = &[
        "workbench_claim_design",
        "workbench_deliver_design",
        "workbench_design_context",
        "workbench_dev_action",
        "workbench_experience",
        "workbench_gitlab_retry",
        "workbench_iteration_status",
        "workbench_iteration_update",
        "workbench_move_requirement",
        "workbench_overview",
        "workbench_release_action",
        "workbench_requirement_status",
        "workbench_scope_requirement",
        "workbench_submit_requirement",
        "workbench_test_action",
        "workbench_update_document",
        "workbench_update_work_plan",
        "workbench_version_diff",
    ];

    #[test]
    fn skill_texts_only_reference_registered_tools() {
        let mut checked = 0;
        for skill in skills() {
            let name = skill.name.as_str();
            let text = skill
                .latest()
                .map(|version| version.content.as_str())
                .unwrap_or_default();
            let mut unknown = Vec::new();
            for word in text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_')) {
                if word.starts_with("workbench_") && !KNOWN_TOOLS.contains(&word) {
                    unknown.push(word.to_string());
                }
            }
            assert!(
                unknown.is_empty(),
                "技能 {name} 引用了未注册的工具：{unknown:?}"
            );
            checked += 1;
        }
        assert!(checked >= 10, "expected the seeded skills to be inspected");
    }
}
