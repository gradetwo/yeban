//! 宏面板的**级联呈现**判据（审计 `T-FIX-88` 项 1）。
//!
//! 台账 `docs/ledger/feature-alignment.md` 第 116 行当时记 GUI 列「无」——
//! 实测已过期：宏面板（`ui/dialogs/macro_panel.slint`）与滑块写入面
//! （`host::wire_macro_panel`）都在，缺的是**入口不通**（面板从未被 `MainWindow`
//! 实例化、下舱也没有按钮）与**级联去向不呈现**（投影只带 name/value）。
//!
//! 本文件钉四件事：
//! 1. 投影把 `MacroParameter::mappings` 逐条带出来（目标显示名 + 带符号 depth，
//!    顺序 = 模型顺序），与 name/value 同索引集；
//! 2. 空映射 ⇒ 摘要为空串（界面画「无映射」，⛔ 不画假箭头）；
//! 3. 面板**可达**：`app.slint` 里有 `if root.macro-panel-open` 的实例化、
//!    下舱有 `macro-open-button` 与 `open-macro-panel` 回调；
//! 4. 写通路**已存在**（T-FIX-96 落地 `Op::SetMacroMappings`）：判据断言 `Op` 枚举体
//!    含 `SetMacroMappings` 且带 `old`/`new` 陈旧载荷校验 ⇒ 宏映射的建立 / 改绑 /
//!    删除有了唯一写入载体；⛔ 界面不能绕过它直改内存模型。
//! 5. 面板入口**已接线**（T-FIX-257）：`ui/dialogs/macro_panel.slint` 的
//!    `macro-mapping-*` 回调经 `ui/app.slint` 转发到 `host::wire_macro_panel`，
//!    后者用 `Op::SetMacroMappings` 提交；三个纯函数（建立 / 改绑 / 删除）的
//!    深度与去重口径由本文件的行为判据钉住。

use std::path::PathBuf;

use yeban_app::bridge::{
    MACRO_MAPPING_PANEL_NOT_WIRED, MacroRowView, ViewState, automation_target_display,
    macro_depth_display,
};
use yeban_model::YebanProjectV1;
use yeban_model::project::AutomationTarget;

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    let path = crate_root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("读不到 {relative}: {error}"))
}

#[test]
fn the_projection_carries_every_mapping_in_model_order() {
    let project: YebanProjectV1 = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&project).expect("规范样本必须能投影");

    let names = view.macro_names();
    let values = view.macro_values();
    let summaries = view.macro_mapping_summaries();
    assert_eq!(
        names.len(),
        summaries.len(),
        "级联摘要必须与宏名**同索引集**（少一格就会串行）"
    );
    assert_eq!(values.len(), summaries.len());

    // 规范样本的 lead 轨：1 个宏 "Brightness"，1 条到 DeviceParam{slot 0, param 0}
    // 的映射，depth = 0.8。
    let brightness = names
        .iter()
        .position(|name| name == "Brightness")
        .expect("规范样本必须有 Brightness 宏");
    assert_eq!(
        summaries[brightness], "设备 0 参数 0 +0.8",
        "级联摘要必须逐字写出目标与带符号深度（模型顺序 = 投影顺序）"
    );
}

#[test]
fn an_empty_mapping_list_renders_as_an_empty_summary() {
    // 直接构造一行：没有映射 ⇒ 摘要空串（界面据此画「无映射」），
    // 且无障碍标签**不**多出一个空箭头。
    let row = MacroRowView {
        macro_index: 0,
        name: "Empty".to_owned(),
        value: 0.25,
        value_display: "25%".to_owned(),
        mappings: Vec::new(),
    };
    assert_eq!(row.mapping_summary(), "");
    assert_eq!(row.accessible_label(), "Empty · 25%");
    assert_eq!(row.label(), "Empty · 25%");
}

#[test]
fn every_automation_target_has_a_stable_display_name() {
    use yeban_model::EntityId;
    let track = EntityId::new();
    let cases = [
        (AutomationTarget::TrackVolume { track_id: track }, "音量"),
        (AutomationTarget::TrackPan { track_id: track }, "声相"),
        (
            AutomationTarget::SendGain {
                track_id: track,
                edge_id: EntityId::new(),
            },
            "发送增益",
        ),
        (
            AutomationTarget::DeviceParam {
                track_id: track,
                slot_index: 2,
                param_index: 7,
            },
            "设备 2 参数 7",
        ),
        (
            AutomationTarget::Macro {
                track_id: track,
                macro_index: 3,
            },
            "宏 3",
        ),
        (
            AutomationTarget::MidiCc {
                track_id: track,
                controller: 74,
                channel: None,
            },
            "CC 74",
        ),
    ];
    for (target, expected) in cases {
        assert_eq!(automation_target_display(&target), expected);
    }
    // 深度恒带符号：正数 +、负数 −、零 +0。
    assert_eq!(macro_depth_display(6.0), "+6");
    assert_eq!(macro_depth_display(-0.5), "-0.5");
    assert_eq!(macro_depth_display(0.0), "+0");
}

#[test]
fn the_panel_is_reachable_from_the_live_window() {
    let app = read("ui/app.slint");
    assert!(
        app.contains("if root.macro-panel-open : macro_panel := MacroPanel {"),
        "宏面板必须在 MainWindow 里**实例化**（否则那三个数组与回调全是死接线）"
    );
    assert!(
        app.contains("macro-mapping-summaries: root.macro-mapping-summaries;"),
        "面板必须拿到级联摘要数组"
    );
    assert!(
        app.contains("open-macro-panel => { root.macro-panel-open = true; }"),
        "下舱按钮的上抛必须落到打开状态"
    );

    let dock = read("ui/lower_dock.slint");
    assert!(
        dock.contains("accessible-id: \"macro-open-button\""),
        "下舱必须有可命中的「宏 (N)」按钮（判据按无障碍 ID 找它）"
    );
    assert!(
        dock.contains("callback open-macro-panel();"),
        "下舱必须把打开手势上抛给宿主"
    );

    let panel = read("ui/dialogs/macro_panel.slint");
    assert!(
        panel.contains("in property <[string]> macro-mapping-summaries: [];"),
        "面板必须声明级联摘要的数据面"
    );
    assert!(
        panel.contains("\"-mappings\""),
        "每个宏行必须有一个 `macro-N-mappings` 的无障碍节点（判据与读屏都按它找）"
    );
}

/// `Op` 枚举体**有** `SetMacroMappings` 变体 ⇒ 宏映射的写入通路已存在。
///
/// 历史：T-FIX-88 发现缺口（本判据旧版断言 `!enum_body.contains("mappings")`）；
/// T-FIX-96（2026-11-24）落地 `Op::SetMacroMappings`（陈旧载荷校验 =
/// `old_mappings` 逐项相等），MCP 工具面经 `yeban_set_macro` 的可选 `mappings`
/// 参数接线。**仍然有效的纪律**：GUI 改映射必须走 `Op` 这条唯一写入载体
/// （`ADR-0031` D1），不许绕过它直接改内存模型 —— 面板的建立 / 改绑 / 删除
/// 入口接线即本判据的下一步（待后续线承接）。
#[test]
fn the_op_enum_has_a_macro_mapping_write_path() {
    let ops = read("../yeban-model/src/ops.rs");
    // ⚠ 锚点必须带花括号：`pub enum Op` 是 `pub enum OpOrigin` 的前缀，
    // 只按前缀找会截到 `OpOrigin` 的体内（那里的第一个断言会"恰好"通过）。
    let start = ops
        .find("\npub enum Op {")
        .expect("ops.rs 必须有 `pub enum Op {`");
    let body = &ops[start..];
    // 枚举体在本文件里以 `\n}\n` 结束（rustfmt 下顶层 `}` 行首）。
    let end = body.find("\n}\n").expect("枚举体必须以行首 } 结束");
    let enum_body = &body[..end];

    assert!(
        enum_body.contains("SetMacroMappings"),
        "`Op` 里没有 SetMacroMappings ⇒ 宏映射写路径被移除了，请同步面板与台账"
    );
    assert!(
        enum_body.contains("old_mappings") && enum_body.contains("new_mappings"),
        "SetMacroMappings 必须带陈旧载荷校验的 old/new 载荷"
    );
    assert!(
        enum_body.contains("SetMacro"),
        "前提判据自身失效：SetMacro 变体都找不到，说明切片的锚点不对"
    );
    assert!(
        MACRO_MAPPING_PANEL_NOT_WIRED.contains("写路径已存在")
            && MACRO_MAPPING_PANEL_NOT_WIRED.contains("T-FIX-96")
            && !MACRO_MAPPING_PANEL_NOT_WIRED.contains("写路径不存在"),
        "常量必须给用户一句话事实：写路径已存在（T-FIX-96），仅面板入口未接线；实际：{MACRO_MAPPING_PANEL_NOT_WIRED}"
    );
}
/// T-FIX-257：面板的映射编辑入口必须真的接在 `Op::SetMacroMappings` 上。
///
/// 反向验证（交付回执里实测）：删掉 `ui/app.slint` 里任意一条
/// `root.macro-mapping-*` 转发行，本判据当场变红。
#[test]
fn the_panel_reports_mapping_edit_entries_that_commit_through_the_op() {
    let panel = read("ui/dialogs/macro_panel.slint");
    let app = read("ui/app.slint");
    let host = read("src/host.rs");

    for needle in [
        "callback macro-mapping-open(int);",
        "callback macro-mapping-select(int);",
        "callback macro-mapping-remove(int);",
        "callback macro-mapping-target(string);",
        "in property <int> mapping-edit-macro: -1;",
        "\"macro-\" + macro_index + \"-mappings-edit\"",
        "accessible-id: \"macro-mapping-editor\";",
    ] {
        assert!(
            panel.contains(needle),
            "宏面板缺 `{needle}`：映射的建立 / 改绑 / 删除入口没有接线"
        );
    }

    for needle in [
        "root.macro-mapping-open(i)",
        "root.macro-mapping-select(i)",
        "root.macro-mapping-remove(i)",
        "root.macro-mapping-target(key)",
        "mapping-edit-macro: root.macro-mapping-edit-macro;",
    ] {
        assert!(
            app.contains(needle),
            "`ui/app.slint` 缺 `{needle}`：面板的映射回调没有转发到 MainWindow"
        );
    }

    for needle in [
        "on_macro_mapping_open",
        "on_macro_mapping_select",
        "on_macro_mapping_remove",
        "on_macro_mapping_target",
    ] {
        assert!(
            host.contains(needle),
            "宿主没有注册 `{needle}`：面板回调会落到空实现"
        );
    }

    let start = host
        .find("fn commit_macro_mapping_edit")
        .expect("宿主必须有唯一的宏映射提交口");
    let body = &host[start..];
    assert!(
        body.contains("yeban_model::Op::SetMacroMappings"),
        "提交口必须经 `Op::SetMacroMappings`（ADR-0031 D1 的唯一写入载体）"
    );
    assert!(
        body.contains("old_mappings") && body.contains("new_mappings"),
        "提交口必须带陈旧载荷校验的 old/new 列表"
    );
}

/// T-FIX-257：三个纯函数（建立 / 改绑 / 删除）的深度与去重口径。
#[test]
fn the_mapping_mutations_seed_depth_by_unit_and_keep_it_across_a_rebind() {
    use yeban_app::bridge::{
        add_macro_mapping, macro_mapping_choices, rebind_macro_mapping, remove_macro_mapping,
    };
    use yeban_model::project::MacroMapping;

    let project = yeban_model::samples::filled_project();
    let track = project
        .tracks
        .values()
        .find(|track| track.macros.iter().any(|m| m.name == "Brightness"))
        .expect("规范样本必须有 Brightness 宏");
    let macro_index = track
        .macros
        .iter()
        .position(|m| m.name == "Brightness")
        .expect("Brightness 必须在 macros 里");

    let choices = macro_mapping_choices(&project, track, macro_index);
    assert!(
        choices.iter().any(|choice| choice.key == "volume"),
        "候选表必须含「音量」"
    );
    assert!(
        choices.iter().any(|choice| choice.key == "pan"),
        "候选表必须含「声相」"
    );
    assert!(
        choices.iter().any(|choice| choice.key.starts_with("send-")),
        "规范样本的 lead 有一条 SendToAux 边 ⇒ 候选表必须含一条发送"
    );
    assert!(
        !choices
            .iter()
            .any(|choice| choice.key == format!("macro-{macro_index}")),
        "正在编辑的宏不能成为它自己的目标（反馈环）"
    );
    let mut keys: Vec<&str> = choices.iter().map(|choice| choice.key.as_str()).collect();
    let unique = keys.len();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(unique, keys.len(), "候选键必须唯一");

    let volume = choices
        .iter()
        .find(|choice| choice.key == "volume")
        .expect("音量候选")
        .target;
    let pan = choices
        .iter()
        .find(|choice| choice.key == "pan")
        .expect("声相候选")
        .target;
    let send = choices
        .iter()
        .find(|choice| choice.key.starts_with("send-"))
        .expect("发送候选")
        .target;

    let empty: Vec<MacroMapping> = Vec::new();
    let one = add_macro_mapping(&empty, volume).expect("建立音量映射");
    assert_eq!(one.len(), 1);
    assert!(
        (one[0].depth - 6.0).abs() < f32::EPSILON,
        "dB 目标的种子深度必须是 +6，实际 {}",
        one[0].depth
    );
    assert!(
        add_macro_mapping(&one, volume).is_none(),
        "同一目标不许建立第二条"
    );

    let same_unit = rebind_macro_mapping(&one, 0, send).expect("音量 → 发送：同单位改绑");
    assert!(
        (same_unit[0].depth - 6.0).abs() < f32::EPSILON,
        "同单位改绑必须保留原深度，实际 {}",
        same_unit[0].depth
    );
    let cross_unit = rebind_macro_mapping(&one, 0, pan).expect("音量 → 声相：跨单位改绑");
    assert!(
        (cross_unit[0].depth - 0.5).abs() < f32::EPSILON,
        "跨单位改绑必须重新种下新单位的深度，实际 {}",
        cross_unit[0].depth
    );
    assert!(
        rebind_macro_mapping(&one, 0, volume).is_none(),
        "目标没变 ⇒ 没有可提交的改动"
    );

    let two = add_macro_mapping(&one, pan).expect("建立声相映射");
    assert_eq!(two.len(), 2);
    assert!(
        (two[1].depth - 0.5).abs() < f32::EPSILON,
        "双极目标的种子深度必须是 0.5，实际 {}",
        two[1].depth
    );
    assert!(
        rebind_macro_mapping(&two, 0, two[1].target).is_none(),
        "目标已被另一行占用 ⇒ 不许造重复"
    );
    assert!(
        rebind_macro_mapping(&two, 9, choices[0].target).is_none(),
        "下标失效 ⇒ 没有可提交的改动"
    );

    let removed = remove_macro_mapping(&two, 0).expect("删除第 0 条");
    assert_eq!(removed.len(), 1);
    assert_eq!(
        removed[0].target, two[1].target,
        "删除后剩下的必须是原第 1 条"
    );
    assert!(remove_macro_mapping(&two, 9).is_none(), "下标失效 ⇒ 不提交");
}
