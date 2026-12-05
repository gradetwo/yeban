//! **版本 DAG / 时光机的诚实呈现判据（T-FIX-1927）**。
//!
//! 本文件只做**源码文本**判据（不装 Slint 平台、不碰活窗口、不重录 golden），
//! 钉住两件事：
//!
//! 1. 真正会被编译进 UI 的 `dialogs/undo_tree_modal.slint` 只宣称**线性撤销**；
//!    提交 / 回滚 / 分支切换必须作为**未接线**事实出现，且文案带
//!    `commitModel: none`（与 MCP 的只读契约逐字一致）。
//! 2. legacy `transport.slint`（当前未被 `app.slint` import）里的分支 / 提交位
//!    不得再伪装成 `combobox` / `button` 或带 `TouchArea`；回滚位只保留真实的
//!    “线性撤销一步”，不得宣称“回滚到 Commit”。
//!
//! 这两条互补：只改可见文案、或只删按钮形状，都会有一条红。

const UNDO_TREE: &str = include_str!("../ui/dialogs/undo_tree_modal.slint");
const TRANSPORT: &str = include_str!("../ui/transport.slint");
const APP: &str = include_str!("../ui/app.slint");

/// 从 `accessible-id` 标记开始，取到下一个 `accessible-id` 之前的源码块。
fn block<'a>(source: &'a str, id: &str, next_id: &str) -> &'a str {
    let marker = format!("accessible-id: \"{id}\";");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("{id} 必须留在源码里"));
    // `accessible-role` 写在 `accessible-id` 之前，块必须从所属 Rectangle 起算。
    let block_start = source[..start].rfind("Rectangle {").unwrap_or(start);
    let rest = &source[block_start..];
    let end = rest
        .find(&format!("accessible-id: \"{next_id}\";"))
        .unwrap_or_else(|| panic!("{next_id} 必须紧跟 {id} 之后"));
    &rest[..end]
}

/// 抽出所有 `@tr("…")` 的**可见/可访问文案**（不含源码注释）。
fn tr_texts(source: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = source;
    while let Some(start) = rest.find("@tr(\"") {
        let after = &rest[start + 5..];
        let Some(end) = after.find('"') else { break };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    out
}

/// 去掉 Slint 源码里的 `//` 行注释，避免把“没有 TouchArea”的说明当成控件。
fn code_only(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_time_machine_claims_linear_undo_only_and_names_commit_model_none() {
    // ① 时光机只能叫“线性撤销”，不能叫“版本 DAG / 版本图谱”。
    assert!(
        UNDO_TREE.contains("@tr(\"编曲时光机 · 线性撤销\")"),
        "标题必须明确为线性撤销"
    );
    assert!(
        UNDO_TREE.contains("@tr(\"编曲线性撤销历史（提交、回滚、分支切换均未接线）\")"),
        "无障碍名称必须把未接线范围说全"
    );
    let visible = tr_texts(UNDO_TREE);
    assert!(!visible.is_empty(), "撤销树必须有可见文案");
    for banned in ["版本 DAG", "版本图谱", "分支 {}", "提交 {} 条"] {
        assert!(
            visible.iter().all(|text| !text.contains(banned)),
            "时光机的可见/可访问文案不得再出现旧宣称 `{banned}`"
        );
    }

    // ② 可见文案必须把“提交 / 回滚 / 分支切换未接线”和 `commitModel: none`
    //    同时说给用户看，不能只藏在注释或 accessible-label 里。
    assert!(
        UNDO_TREE.contains("提交 / 回滚 / 分支切换未接线 · commitModel: none"),
        "必须有一行可见文案同时说明三件事未接线与 commitModel 取值"
    );
    assert!(
        UNDO_TREE.contains("`commitModel`") || UNDO_TREE.contains("commitModel: none"),
        "源码注释或可见文案必须提到 commitModel"
    );

    // ③ 真实接线仍在：撤销 / 重做 / 节点跳转是线性撤销，不许被这轮“诚实化”删掉。
    for wired in [
        "callback undo-step();",
        "callback redo-step();",
        "callback node-selected(int);",
        "root.undo-step()",
        "root.redo-step()",
    ] {
        assert!(
            UNDO_TREE.contains(wired),
            "线性撤销的真实接线 `{wired}` 不得丢失"
        );
    }
}

#[test]
fn the_legacy_transport_does_not_pretend_branch_or_commit_are_actionable() {
    // ① 提交位：没有 TouchArea、没有 clicked，角色是只读 text，可见文案直说“提交未接线”。
    assert!(
        !TRANSPORT.contains("commit_area"),
        "提交位不得再保留只换底色的空壳 TouchArea"
    );
    let commit_raw = block(
        TRANSPORT,
        "transport-commit-button",
        "transport-revert-button",
    );
    let commit = code_only(commit_raw);
    assert!(
        commit.contains("accessible-role: text;"),
        "提交位必须是只读 text"
    );
    assert!(
        commit.contains("提交未接线"),
        "提交位必须有可见的未接线文案"
    );
    for banned in ["TouchArea", "clicked", "accessible-action-default"] {
        assert!(
            !commit.contains(banned),
            "提交位不得出现 `{banned}`（后端没有待提交编辑能力）"
        );
    }

    // ② 分支位：不是 combobox，没有点击源，可见文案写“只读”。
    let branch_raw = block(
        TRANSPORT,
        "transport-branch-button",
        "transport-commit-button",
    );
    let branch = code_only(branch_raw);
    assert!(
        branch.contains("accessible-role: text;"),
        "分支位必须是只读 text"
    );
    assert!(branch.contains("只读"), "分支位必须可见地标注只读");
    for banned in ["combobox", "TouchArea", "clicked"] {
        assert!(
            !branch.contains(banned),
            "分支位不得出现 `{banned}`（没有切换分支的 API）"
        );
    }

    // ③ 回滚位：保留真实线性撤销，但不得再宣称“回滚到 Commit”。
    let revert = block(
        TRANSPORT,
        "transport-revert-button",
        "transport-save-button",
    );
    assert!(
        revert.contains("@tr(\"线性撤销一步（不是版本回滚）\")"),
        "回滚位的可访问名称必须如实写成线性撤销"
    );
    assert!(
        !revert.contains("回滚到上一个 Commit"),
        "回滚位不得再宣称版本回滚"
    );
    assert!(
        revert.contains("root.revert-to-last-commit()")
            && revert.contains("accessible-action-default"),
        "线性撤销的真实动作不得丢失"
    );

    // ④ 契约层不得为提交 / 分支声明回调或转发。
    for name in ["commit", "branch"] {
        assert!(
            !TRANSPORT.contains(&format!("callback {name}")),
            "transport 不得声明 `callback {name}`"
        );
        assert!(
            !APP.lines().any(|line| {
                line.trim_start()
                    .strip_prefix(name)
                    .and_then(|rest| rest.trim_start().strip_prefix("=>"))
                    .is_some()
            }),
            "app.slint 不得转发 `{name} =>`"
        );
    }
}
