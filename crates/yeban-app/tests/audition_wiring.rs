// @ui-declaration-guard: 本文件含声明面契约判据（读源码核声明/注册），行为判据在同文件活窗口测试中；声明判据以 contract_ 命名。
//! **盲听接线的源码契约与守卫**（T-FIX-259，`[ARCH-RT-005]` 的宿主一半）。
//!
//! ## 这一文件钉什么
//!
//! 新 UI 重构后行为侧判据统一降级为**源码契约审计**（`tests/live_ui_mcp.rs` 同款口径）：
//! 本文件用同一只眼睛核对盲听接线在**四个装配面**都在场，并钉住
//! 落点 3 的守卫 —— `audition` 模块的公开入口**必须有至少一个非测试调用点**
//! （接线前全仓为 0，`d9a885c2` 时代只有注释提到它）。
//!
//! ## 这条怎么变红（删哪一行哪一条红）
//!
//! - 删掉 `engine_host.rs` 的 `toggle_audition`（或其中的 `audition::project_branch` /
//!   `attach_audition_branch` / `begin_audition` 调用）⇒ 守卫第一条红
//!   （公开入口回到 0 个非测试调用点）；
//! - 删掉按键臂的 `ui.invoke_audition_toggle()` ⇒ 契约②红（键不再进同一条链）；
//! - 删掉 `wire_audition_toggle` 的注册（`ui.on_audition_toggle`）⇒ 契约②红；
//! - 从 `main.rs` / `live_surface.rs` 任一装配摘掉 `wire_audition_toggle` ⇒ 契约④红
//!   （产品与判据装配又回到"键在表上、链不在场"的旧形态）；
//! - 在别处第二份实现 op 施加（不走领域 `proposal_project_after`）⇒ 契约⑤红。
//!
//! ## 运行时行为
//!
//! 控制驱动形态的 Started / Stopped / Refused / Unavailable 四态由
//! `crates/yeban-app/src/engine_host.rs` 的单元判据直接在产品宿主上见证；
//! 空态 / 拒绝的逐字文案由 [`crate::host`] 的常量唯一出处 + 本文件的引用对账钉住。

use std::path::PathBuf;

fn src(relative: &str) -> String {
    std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join(relative),
    )
    .unwrap_or_else(|error| panic!("读 src/{relative} 失败: {error}"))
}

/// **守卫（落点 3）**：`crate::audition` 的公开入口必须有**至少一个非测试调用点**。
///
/// 接线前（`d9a885c2` 时代）这一格是 0：490 行控制面 + 引擎原语全在，但没有任何
/// 非测试代码调用它们 —— "文档说有 ⇒ 可验证"（T-FIX-142 同款思路）。
/// 本判据把"接线"从注释声明升格为**机械事实**：删掉 `engine_host.rs` 的
/// `toggle_audition` 里任何一步（投影 / attach / begin）都会红。
#[test]
fn audition_public_entry_has_a_non_test_call_site() {
    let engine_host = src("engine_host.rs");
    // 投影：`project_branch`（audition.rs 的纯构造入口）在非测试代码里被调用。
    assert!(
        engine_host.contains("audition::project_branch("),
        "engine_host.rs 必须调用 audition::project_branch（非测试调用点 ①）"
    );
    // 挂分支：`attach_audition_branch`（引擎只持有的入口）。
    assert!(
        engine_host.contains("attach_audition_branch("),
        "engine_host.rs 必须调用 attach_audition_branch（非测试调用点 ②）"
    );
    // 准入：`begin_audition`（拓扑比对 + 预滚计划）。
    assert!(
        engine_host.contains("begin_audition("),
        "engine_host.rs 必须调用 begin_audition（非测试调用点 ③）"
    );
    // 开关与读数：`audition::is_running` / `audition::stop`。
    assert!(
        engine_host.contains("audition::is_running(") && engine_host.contains("audition::stop("),
        "engine_host.rs 必须调用 audition::is_running 与 audition::stop（非测试调用点 ④⑤）"
    );
    // 这些调用必须住在 `toggle_audition`（唯一产品口）里，而不是散在判据辅助函数里。
    let toggle_start = engine_host
        .find("pub fn toggle_audition(")
        .expect("engine_host.rs 必须有 toggle_audition");
    let toggle_body = &engine_host[toggle_start..];
    for needle in [
        "audition::project_branch(",
        "attach_audition_branch(",
        "begin_audition(",
    ] {
        let body_end = toggle_body.find("\n    /// ").unwrap_or(toggle_body.len());
        assert!(
            toggle_body[..body_end].contains(needle),
            "`toggle_audition` 体内必须调用 {needle}"
        );
    }
}

/// **契约②**：app.slint 声明回调、host.rs 注册它、按键臂触发它 —— 三点一线。
#[test]
fn contract_app_slint_declares_and_host_registers_the_audition_toggle() {
    let app =
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"))
            .expect("读 ui/app.slint");
    let host = src("host.rs");
    assert!(
        app.contains("callback audition-toggle() -> bool;"),
        "新 UI 契约面必须声明 callback audition-toggle() -> bool;"
    );
    assert!(
        host.contains("ui.on_audition_toggle("),
        "宿主接线层必须注册 on_audition_toggle（wire_audition_toggle 是唯一注册者）"
    );
    assert!(
        host.contains("ui.invoke_audition_toggle()"),
        "按键臂必须触发 invoke_audition_toggle（与 AcceptAiSuggestion 同款：臂只触发，不写第二份逻辑）"
    );
    // `action_has_implementation` 的挡下臂必须已经移出（两条盲听动作有落点）。
    let has_impl = &host[host
        .find("pub fn action_has_implementation")
        .expect("host.rs 必须有 action_has_implementation")..];
    let has_impl_body = &has_impl[..has_impl
        .find("\n}\n")
        .expect("action_has_implementation 函数体必须闭合")];
    assert!(
        !has_impl_body.contains("return false"),
        "action_has_implementation 不得再把盲听两条挡在门外（接线后它们有落点）"
    );
}

/// **契约③**：盲听气泡文案是**一处常量**（判据逐字引用的出处），不在调用点现拼。
#[test]
fn the_audition_toasts_are_literals_in_one_place() {
    let host = src("host.rs");
    for constant in [
        "AUDITION_TOAST_NO_PROPOSAL",
        "AUDITION_TOAST_STARTED",
        "AUDITION_TOAST_STOPPED",
        "AUDITION_TOAST_UNAVAILABLE",
    ] {
        assert!(
            host.contains(&format!("pub const {constant}: &str =")),
            "host.rs 必须有 pub const {constant}（气泡文案的唯一出处）"
        );
    }
    // 空态那句必须逐字含 "暂无 AI 提案"（任务验收判据 ① 的空态措辞）。
    assert!(
        host.contains("暂无 AI 提案"),
        "空态文案必须逐字含 `暂无 AI 提案`"
    );
}

/// **契约④**：两条装配（产品 `main.rs` 与无头 `live_surface.rs`）都接同一条线。
#[test]
fn wire_audition_toggle_is_wired_in_both_assemblies() {
    let main_rs = src("main.rs");
    let live_surface = src("live_surface.rs");
    assert!(
        main_rs.contains("host::wire_audition_toggle("),
        "产品装配（main.rs）必须调用 host::wire_audition_toggle"
    );
    assert!(
        live_surface.contains("host::wire_audition_toggle("),
        "无头装配（live_surface.rs）必须调用 host::wire_audition_toggle（判据注入与用户按键同一条链）"
    );
}

/// **契约⑤**：提案分支只有**一条**干跑路径 —— 领域 `proposal_project_after`
/// 复用 `Plan::project_after`（与真合并同一套施加机制），⛔ 不在宿主侧第二份模拟。
#[test]
fn contract_proposal_branch_comes_from_the_single_dryrun_path() {
    let domain = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../yeban-mcp/src/domain/mod.rs")
            .canonicalize()
            .expect("定位 yeban-mcp domain"),
    )
    .expect("读 yeban-mcp/src/domain/mod.rs");
    let start = domain
        .find("pub fn proposal_project_after(")
        .expect("yeban-mcp 必须有 pub fn proposal_project_after");
    let body = &domain[start..];
    let body_end = body.find("\npub fn ").unwrap_or(body.len());
    let body = &body[..body_end];
    assert!(
        body.contains("merge_plan(domain, id, None)?"),
        "proposal_project_after 必须经 merge_plan 构造（与 yeban_merge_proposal 同一个构造点）"
    );
    assert!(
        body.contains("plan.project_after(domain)"),
        "proposal_project_after 必须走 Plan::project_after（与真合并同一套模拟，⛔ 不第二份施加）"
    );
    let proposals_rs = src("proposals.rs");
    assert!(
        proposals_rs.contains("authority.proposal_project_after(selected_id)"),
        "proposals.rs 的盲听读面必须经权威的 proposal_project_after（⛔ 不自带模拟）"
    );
}
