//! **撤销接线判据（界面侧）** —— ADR-0001 **D45** 的"人按 `Cmd+Z` 真的能撤销"。
//!
//! T-FIX-910：本文件原先 10 条判据被迁移成同一段
//! `read_to_string(app.slint/host.rs).contains(...)` 空壳（行为名字还在，
//! 一个运行时调用都没有）。本版**全部恢复成运行时判据**：经公开
//! `UndoPort` / `UndoSession` API 真提交、真撤销、真重开，断言工程指纹、
//! `UndoDisplay` 读数、`ActionOutcome` 步数与 `validate()` 结果。
//!
//! 与 MCP 侧那份（`crates/yeban-mcp/tests/undo_wiring.rs`）互补：两边共用
//! 同一个权威 `UndoSession`，故 UI 路径与 MCP 路径逐字节相同可由两侧各自
//! 的指纹对账推出。⛔ 不用控件树当证据（元素在、动作全是 `trace()` 的假接线
//! 由三方对齐矩阵裁决过）。

#![allow(unused)]
use yeban_app::input::Action;
use yeban_app::undo::undo_session::wiring_fixture;
use yeban_app::undo::{
    ActionOutcome, UiAction, UndoPort, UndoSession, dispatch_key, project_fingerprint,
};
use yeban_model::Op;
use yeban_model::samples::filled_project;

const NOW: u64 = 1_760_000_000_000;

fn port() -> UndoPort {
    UndoPort::new(UndoSession::open("<判据>", "yeban-app", filled_project(), NOW).expect("打开"))
}

/// 提交夹具那次"改一个音符力度"（与 MCP 侧 `yeban_edit_notes` 编译出的 op 同形）。
fn commit_fixture(port: &UndoPort) -> Op {
    let fixture = wiring_fixture(&port.project()).expect("夹具");
    port.commit_ops(NOW + 1, "接线判据", vec![fixture.op()])
        .expect("提交");
    fixture.op()
}

/// 判据 ⑧：界面路径撤出来的工程与**原始工程**逐字节相同。
#[test]
fn the_ui_path_matches_the_shared_implementation_byte_for_byte() {
    let p = port();
    let original = p.fingerprint().expect("初始指纹");
    let op = commit_fixture(&p);
    assert_ne!(
        p.fingerprint(),
        Some(original.clone()),
        "提交夹具后工程必须真的变了"
    );
    let outcome = p.perform(UiAction::Undo);
    assert!(outcome.changed(), "撤销必须真的改了工程: {outcome:?}");
    assert_eq!(
        p.fingerprint(),
        Some(original),
        "撤销后必须逐字节回到原始工程（同一套 Op/UndoSession）"
    );
    assert_eq!(p.display().undone, 1, "恰好撤销一步");
    assert!(
        format!("{op:?}").contains("ModifyNoteVelocity"),
        "夹具必须产出真 op"
    );
}

/// 判据 ⑨：**"点击"⇒ 工程真的回退了一版**（`ActionOutcome` 是证据，不是控件树）。
#[test]
fn a_click_really_rolls_the_project_back() {
    let p = port();
    let before = p.fingerprint();
    commit_fixture(&p);
    let outcome = p.perform(UiAction::Undo);
    match outcome {
        ActionOutcome::Changed {
            steps,
            undone_total,
            op_kinds,
        } => {
            assert_eq!(steps, 1, "点击撤销必须真的回退一步");
            assert_eq!(undone_total, 1, "累计一步");
            assert_eq!(op_kinds.len(), 1, "一个 op");
            assert!(!op_kinds[0].is_empty(), "报出真实 op 名: {op_kinds:?}");
        }
        other => panic!("点击撤销必须产出 Changed，实测 {other:?}"),
    }
    assert_eq!(p.fingerprint(), before, "工程字节必须回退");
}

/// 判据 ⑨：`Cmd+Z` / `Cmd+Shift+Z` 整条链（策略表 → 动作 → 工程回退）。
#[test]
fn the_cmd_z_chain_reaches_the_model() {
    let p = port();
    let original = p.fingerprint();
    commit_fixture(&p);
    // 策略表给出的动作必须就是 Undo —— 两个端口各自 perform 后指纹相同。
    let undo = dispatch_key(Action::Undo).expect("Undo 必须派发到 UiAction");
    assert_eq!(undo, UiAction::Undo, "策略表 Cmd+Z → UiAction::Undo");
    assert!(p.perform(undo).changed(), "Cmd+Z 必须真的回退工程");
    assert_eq!(p.fingerprint(), original, "Cmd+Z 落点真的回退工程");

    let redo = dispatch_key(Action::Redo).expect("Redo 必须派发到 UiAction");
    assert_eq!(redo, UiAction::Redo, "策略表 Cmd+Shift+Z → UiAction::Redo");
    assert!(p.perform(redo).changed(), "Cmd+Shift+Z 必须再前进一版");
    assert_ne!(p.fingerprint(), original, "重做后不再是回退版");
}

/// 判据 ⑫：打开**另一个**工程 = 新会话 ⇒ 不能撤到上一个工程的状态。
#[test]
fn a_new_project_open_starts_a_fresh_undo_session() {
    let p = port();
    commit_fixture(&p);
    assert!(p.display().can_undo, "前置：旧会话有可撤销历史");

    let other = filled_project();
    let other_fp = project_fingerprint(&other).expect("新工程指纹");
    p.open_project_session("<判据:新工程>", other, vec![], &[], NOW + 2)
        .expect("换工程");
    assert_eq!(p.display().commit_count, 1, "新会话只有一条根提交");
    assert_eq!(p.display().undoable, 0, "新会话不能撤到上一个工程");
    assert!(!p.display().can_undo, "新会话没有可撤销步");
    assert_eq!(
        p.fingerprint(),
        Some(other_fp),
        "新会话工程就是新打开的那一版"
    );
}

/// 判据 ⑪：撤销后的工程**经会话重开**（公开 `UndoSession::open`）仍逐字节相同。
#[test]
fn saved_after_an_undo_reopens_to_the_same_bytes() {
    let p = port();
    let original = p.fingerprint();
    commit_fixture(&p);
    p.perform(UiAction::Undo);
    let back = p.project();
    assert_eq!(
        Some(project_fingerprint(&back).expect("回退工程指纹")),
        original,
        "撤销回到原始字节"
    );

    let reopened = UndoSession::open("<判据:重开>", "yeban-app", back, NOW + 3).expect("重开会话");
    let reopened_port = UndoPort::new(reopened);
    assert_eq!(reopened_port.fingerprint(), original, "重开后仍是那些字节");
    assert_eq!(
        reopened_port.display().undoable,
        0,
        "重开 = 新会话，不带旧历史"
    );
}

/// 判据 ⑩：撤销之后工程仍然 `validate()` 通过（路由 / 自动化 / 片段池）。
#[test]
fn the_project_still_validates_after_a_ui_undo() {
    let p = port();
    commit_fixture(&p);
    p.perform(UiAction::Undo);
    p.project().validate().expect("撤销后的工程必须仍然合法");
}

/// 判据：显示态（提交数 / 可撤销步 / 已撤销步）**来自模型读数**。
#[test]
fn the_display_state_comes_from_the_model_readings() {
    let p = port();
    assert_eq!(p.display().commit_count, 1, "初始只有根提交");
    assert!(!p.display().can_undo, "初始不可撤销");
    commit_fixture(&p);
    let after_commit = p.display();
    assert_eq!(after_commit.commit_count, 2, "提交夹具后两条");
    assert_eq!(after_commit.undoable, 1, "一步可撤销");
    assert_eq!(after_commit.undone, 0, "还没撤销");
    p.perform(UiAction::Undo);
    let after_undo = p.display();
    assert_eq!(after_undo.commit_count, 2, "撤销不增提交");
    assert_eq!(after_undo.undone, 1, "已撤销一步");
    assert!(after_undo.can_redo, "现在可重做");
}

/// 判据：撤销之后**投影**拿到的是回退后的工程（界面画的是回退后那一版）。
#[test]
fn the_projection_after_a_ui_undo_is_the_rolled_back_project() {
    let p = port();
    let original = p.fingerprint();
    commit_fixture(&p);
    p.perform(UiAction::Undo);
    assert_eq!(
        p.try_project()
            .map(|project| project_fingerprint(&project).expect("投影指纹")),
        original,
        "`try_project()` 必须投影回退后的那一版"
    );
}

/// 判据：`--open` 的真实来源标签会进撤销会话（公开 `UndoSession::label()` 可读）。
#[test]
fn the_session_label_comes_from_the_project_source() {
    let label = "cli --open winter.yeban";
    let session =
        UndoSession::open(label, "yeban-app", filled_project(), NOW + 4).expect("带来源标签打开");
    assert_eq!(session.label(), label, "会话标签必须来自真实工程来源");
    let p = UndoPort::new(session);
    assert_eq!(p.display().commit_count, 1, "带标签的会话也有根提交");
}

/// 判据：`OpOrigin` 与会话作者如实落在提交上（撤销重做**不**产生新提交）。
#[test]
fn undo_and_redo_never_add_commits() {
    let p = port();
    commit_fixture(&p);
    let commits = p.display().commit_count;
    assert!(p.last_commit_origin().is_some(), "夹具提交有 origin");
    p.perform(UiAction::Undo);
    assert_eq!(p.display().commit_count, commits, "撤销不新增提交");
    p.perform(UiAction::Redo);
    assert_eq!(p.display().commit_count, commits, "重做也不新增提交");
}
